//! APKPure metadata scraping: version markers and embedded download
//! URLs in the binary metadata blob. Rust port of
//! src/update/apkpure_provider.cc. Everything operates on raw bytes
//! (the blob is protobuf-flavoured and not valid UTF-8). The trusted-URL
//! test stays in C++ (libcurl URL parsing) and is invoked through a
//! callback; with no callback, no URL is trusted (fail closed).
//! Error strings match the C++ exactly.

use std::ffi::{CStr, CString};
use std::io::Read;
use std::os::raw::{c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub const MAX_EXACT_CANDIDATES: usize = 4;

/// Returns non-zero when the URL is trusted. `ctx` is opaque to Rust.
pub type TrustFn = unsafe extern "C" fn(*const c_char, *mut c_void) -> i32;

#[derive(Clone, Copy)]
pub struct TrustCheck {
    pub func: Option<TrustFn>,
    pub ctx: *mut c_void,
}

impl TrustCheck {
    fn trusted(&self, url: &str) -> bool {
        let Some(func) = self.func else { return false };
        let Ok(cs) = CString::new(url) else { return false };
        let rc = unsafe { func(cs.as_ptr(), self.ctx) };
        rc != 0
    }
}

fn version_character(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'_' | b'-')
}

#[derive(Clone, Debug)]
pub struct VersionMarker {
    pub begin: usize,
    pub colon: usize,
    pub value: String,
}

pub fn version_markers(metadata: &[u8]) -> Vec<VersionMarker> {
    let mut markers = Vec::new();
    let mut index = 0;
    while index < metadata.len() {
        if !metadata[index].is_ascii_digit()
            || (index > 0 && version_character(metadata[index - 1]))
        {
            index += 1;
            continue;
        }
        let mut end = index;
        let mut dot = false;
        while end < metadata.len() && version_character(metadata[end]) {
            dot = dot || metadata[end] == b'.';
            end += 1;
        }
        if dot && end < metadata.len() && metadata[end] == b':' {
            markers.push(VersionMarker {
                begin: index,
                colon: end,
                value: String::from_utf8_lossy(&metadata[index..end]).to_string(),
            });
            index = end;
        }
        index += 1;
    }
    markers
}

fn url_character(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-@:%._+~#=?&/()".contains(&b)
}

pub fn downloads_in_record(record: &[u8], trust: TrustCheck) -> Vec<(String, bool)> {
    let mut downloads = Vec::new();
    let mut index = 0;
    while index < record.len() {
        let mut xapk = false;
        let mut url_begin: Option<usize> = None;
        if record.len() - index >= 5 && &record[index..index + 5] == b"XAPKJ" && index + 7 < record.len() {
            xapk = true;
            url_begin = Some(index + 7);
        } else if record.len() - index >= 4 && &record[index..index + 4] == b"APKJ" && index + 6 < record.len() {
            url_begin = Some(index + 6);
        }
        let Some(url_begin) = url_begin else {
            index += 1;
            continue;
        };
        if record.len() - url_begin < 8 || &record[url_begin..url_begin + 8] != b"https://" {
            index += 1;
            continue;
        }
        let mut url_end = url_begin;
        while url_end < record.len() && url_character(record[url_end]) {
            url_end += 1;
        }
        let url = String::from_utf8_lossy(&record[url_begin..url_end]).to_string();
        if trust.trusted(&url) {
            downloads.push((url, xapk));
        }
        index = url_end + 1;
    }
    downloads
}

pub fn version_code(metadata: &[u8], marker: &VersionMarker) -> u64 {
    let bound = marker.begin.saturating_sub(128);
    for position in (bound..marker.begin).rev() {
        if metadata[position] != 0x2a || position + 3 >= marker.begin {
            continue;
        }
        let length = metadata[position + 1] as usize;
        let code_begin = position + 2;
        let name_tag = code_begin + length;
        if length == 0
            || length > 20
            || name_tag + 2 != marker.begin
            || metadata[name_tag] != 0x32
            || metadata[name_tag + 1] as usize != marker.value.len()
        {
            continue;
        }
        let digits = &metadata[code_begin..name_tag];
        if !digits.is_empty() && digits.iter().all(|b| b.is_ascii_digit()) {
            if let Ok(code) = std::str::from_utf8(digits).unwrap_or("").parse::<u64>() {
                return code;
            }
        }
    }
    0
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LatestVersion {
    pub version_name: String,
    pub version_code: u64,
    pub error: String,
}

pub fn parse_latest_metadata(metadata: &[u8], trust: TrustCheck) -> LatestVersion {
    let mut result = LatestVersion::default();
    let markers = version_markers(metadata);
    for (index, marker) in markers.iter().enumerate() {
        let code = version_code(metadata, marker);
        let end = markers.get(index + 1).map(|m| m.begin).unwrap_or(metadata.len());
        if code > result.version_code
            && !downloads_in_record(&metadata[marker.colon + 1..end], trust).is_empty()
        {
            result.version_name = marker.value.clone();
            result.version_code = code;
        }
    }
    if result.version_name.is_empty() || result.version_code == 0 {
        result.error = "APKPure metadata contains no downloadable version identity".to_string();
    }
    result
}

pub fn parse_exact_download_urls(
    metadata: &[u8],
    version: &str,
    version_code: u64,
    trust: TrustCheck,
) -> Result<Vec<String>, String> {
    let mut result: Vec<String> = Vec::new();
    let markers = version_markers(metadata);
    for (index, marker) in markers.iter().enumerate() {
        if marker.value != version
            || (version_code != 0 && version_code_of(metadata, marker) != version_code)
        {
            continue;
        }
        let record_end = markers
            .get(index + 1)
            .map(|m| m.begin)
            .unwrap_or(metadata.len());
        let downloads = downloads_in_record(&metadata[marker.colon + 1..record_end], trust);
        if let Some((first, _)) = downloads.first() {
            if !result.contains(first) {
                result.push(first.clone());
            }
        }
    }
    if result.is_empty() {
        return Err("APKPure does not offer the requested exact version".to_string());
    }
    if result.len() > MAX_EXACT_CANDIDATES {
        return Err("APKPure returned too many candidates".to_string());
    }
    Ok(result)
}

fn version_code_of(metadata: &[u8], marker: &VersionMarker) -> u64 {
    version_code(metadata, marker)
}

pub fn zip_magic(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() {
        return false;
    }
    magic[0] == b'P'
        && magic[1] == b'K'
        && matches!(magic[2], 3 | 5 | 7)
        && matches!(magic[3], 4 | 6 | 8)
}

/// Mirrors the C++ VersionCharacter predicate (also used by the wrapper
/// to validate requested version names).
pub fn version_character_byte(b: u8) -> bool {
    version_character(b)
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn bytes_from<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

fn trust_from(addr: usize, ctx: *mut c_void) -> TrustCheck {
    TrustCheck {
        func: if addr == 0 {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy(&addr) })
        },
        ctx,
    }
}

fn json_out(doc: &serde_json::Value) -> *mut c_char {
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_apk_parse_latest(
    metadata: *const u8,
    metadata_len: usize,
    trust_addr: usize,
    trust_ctx: *mut c_void,
) -> *mut c_char {
    let parsed = parse_latest_metadata(
        bytes_from(metadata, metadata_len),
        trust_from(trust_addr, trust_ctx),
    );
    json_out(&serde_json::json!({
        "error": parsed.error,
        "version_name": parsed.version_name,
        "version_code": parsed.version_code,
    }))
}

#[no_mangle]
pub extern "C" fn melon_apk_parse_exact(
    metadata: *const u8,
    metadata_len: usize,
    version: *const c_char,
    version_code: u64,
    trust_addr: usize,
    trust_ctx: *mut c_void,
) -> *mut c_char {
    let bytes = bytes_from(metadata, metadata_len).to_vec();
    match parse_exact_download_urls(
        &bytes,
        &cstr(version),
        version_code,
        trust_from(trust_addr, trust_ctx),
    ) {
        Ok(urls) => json_out(&serde_json::json!({"error": "", "urls": urls})),
        Err(error) => json_out(&serde_json::json!({"error": error, "urls": []})),
    }
}

#[no_mangle]
pub extern "C" fn melon_apk_zip_magic(path: *const c_char) -> i32 {
    if path.is_null() {
        return 0;
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    if zip_magic(p) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_apk_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" fn trust_all(_url: *const c_char, _ctx: *mut c_void) -> i32 { 1 }
    unsafe extern "C" fn trust_no_evil(url: *const c_char, _ctx: *mut c_void) -> i32 {
        if url.is_null() {
            return 0;
        }
        let text = unsafe { CStr::from_ptr(url) }.to_string_lossy();
        if text.contains("evil") { 0 } else { 1 }
    }

    fn trust_all_check() -> TrustCheck {
        TrustCheck { func: Some(trust_all), ctx: std::ptr::null_mut() }
    }

    /// `<0x2a, code-len, code, 0x32, name-len, name>:` protobuf-ish record.
    fn record(code: &str, name: &str, rest: &[u8]) -> Vec<u8> {
        let mut v = vec![0x2a, code.len() as u8];
        v.extend_from_slice(code.as_bytes());
        v.push(0x32);
        v.push(name.len() as u8);
        v.extend_from_slice(name.as_bytes());
        v.push(b':');
        v.extend_from_slice(rest);
        v
    }

    fn apk_download(url: &str) -> Vec<u8> {
        let mut v = b"APKJ\x00\x01".to_vec();
        v.extend_from_slice(url.as_bytes());
        v
    }

    #[test]
    fn markers_scan() {
        let markers = version_markers(b"x 2.750.2046: rest 123: a1.5: 9.9");
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].value, "2.750.2046");
        // Token must contain a dot and be followed by ':'.
        assert!(version_markers(b"123:").is_empty());
        assert!(version_markers(b"1.5").is_empty());
        // Digit preceded by a version character is not a marker start.
        assert!(version_markers(b"v1.5:").is_empty());
    }

    #[test]
    fn version_code_extraction() {
        let blob = record("25104", "2.750.2046", b"");
        let markers = version_markers(&blob);
        assert_eq!(markers.len(), 1);
        assert_eq!(version_code(&blob, &markers[0]), 25104);
        // Corrupt the tag byte (after the 5 code digits): no code found.
        let mut bad = blob.clone();
        bad[2 + 5] = 0x33;
        assert_eq!(version_code(&bad, &markers[0]), 0);
    }

    #[test]
    fn downloads_scan_and_trust() {
        let mut rec = apk_download("https://pureapk.com/a.apk");
        rec.extend_from_slice(b"\"XAPKJ\x00\x01https://apkpure.com/b.xapk\"");
        rec.extend_from_slice(b"APKJ\x00\x01http://pureapk.com/c.apk");
        let got = downloads_in_record(&rec, trust_all_check());
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ("https://pureapk.com/a.apk".to_string(), false));
        assert_eq!(got[1], ("https://apkpure.com/b.xapk".to_string(), true));
        // Trust callback filtering.
        let evil = TrustCheck { func: Some(trust_no_evil), ctx: std::ptr::null_mut() };
        let got = downloads_in_record(
            &apk_download("https://evil.pureapk.com/a.apk"),
            evil,
        );
        assert!(got.is_empty());
        // No callback: fail closed.
        let none = TrustCheck { func: None, ctx: std::ptr::null_mut() };
        assert!(downloads_in_record(&apk_download("https://pureapk.com/a.apk"), none).is_empty());
    }

    #[test]
    fn latest_picks_highest_downloadable() {
        let mut blob = record("100", "1.0", &apk_download("https://pureapk.com/old.apk"));
        blob.extend_from_slice(&record("200", "2.0", &apk_download("https://pureapk.com/new.apk")));
        let latest = parse_latest_metadata(&blob, trust_all_check());
        assert!(latest.error.is_empty(), "error: {}", latest.error);
        assert_eq!(latest.version_name, "2.0");
        assert_eq!(latest.version_code, 200);
        // Higher code without downloads does not win.
        let mut blob2 = record("100", "1.0", &apk_download("https://pureapk.com/old.apk"));
        blob2.extend_from_slice(&record("300", "3.0", b"nothing here"));
        let latest = parse_latest_metadata(&blob2, trust_all_check());
        assert_eq!(latest.version_code, 100);
        // Nothing usable.
        let latest = parse_latest_metadata(b"plain text", trust_all_check());
        assert_eq!(latest.error, "APKPure metadata contains no downloadable version identity");
    }

    #[test]
    fn exact_urls_matching_and_limits() {
        let mut blob = record("100", "1.0", &apk_download("https://pureapk.com/a.apk"));
        blob.extend_from_slice(&record("100", "1.0", &apk_download("https://pureapk.com/b.apk")));
        blob.extend_from_slice(&record("100", "1.0", &apk_download("https://pureapk.com/a.apk")));
        blob.extend_from_slice(&record("200", "2.0", &apk_download("https://pureapk.com/c.apk")));
        let urls = parse_exact_download_urls(&blob, "1.0", 100, trust_all_check()).unwrap();
        assert_eq!(urls, vec!["https://pureapk.com/a.apk", "https://pureapk.com/b.apk"]);
        // Code filter excludes.
        let urls = parse_exact_download_urls(&blob, "1.0", 999, trust_all_check()).unwrap_err();
        assert_eq!(urls, "APKPure does not offer the requested exact version");
        // Too many candidates.
        let mut blob = Vec::new();
        for i in 0..5 {
            blob.extend_from_slice(&record(
                "1",
                "1.0",
                &apk_download(&format!("https://pureapk.com/{i}.apk")),
            ));
        }
        let err = parse_exact_download_urls(&blob, "1.0", 0, trust_all_check()).unwrap_err();
        assert_eq!(err, "APKPure returned too many candidates");
    }

    #[test]
    fn zip_magic_cases() {
        let dir = std::env::temp_dir().join(format!("melon-apk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.apk");
        std::fs::write(&p, b"PK\x03\x04xx").unwrap();
        assert!(zip_magic(&p));
        std::fs::write(&p, b"nope").unwrap();
        assert!(!zip_magic(&p));
    }
}
