//! GitHub release parsing for the Android updater provider.
//! Rust port of the pure logic in src/update/github_provider.cc
//! (latest-release parsing, per-tag release parsing, asset naming,
//! ZIP magic check). The C++ class, HTTP fetch, URL trust check, and
//! download orchestration stay in the wrapper behind the unchanged
//! header API. Error strings match the C++ exactly.

use std::ffi::{CStr, CString};
use std::io::Read;
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub const API_BASE: &str =
    "https://api.github.com/repos/Roblox-DeployHistory-Updates/android-runner";

pub fn asset_name_for_code(version_code: u64) -> String {
    format!("com.roblox.client-{version_code}.apk")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LatestRelease {
    pub version_code: u64,
    pub version_name: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub name: String,
    pub asset_url: String,
    pub error: String,
}

/// Mirrors std::from_chars for unsigned long: digits only, no sign,
/// full-string consumption, overflow rejected.
fn parse_from_chars_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

fn text_of(object: &serde_json::Value, key: &str) -> String {
    match object.get(key) {
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

pub fn parse_latest_release(json_text: &str) -> LatestRelease {
    let mut result = LatestRelease::default();
    let doc: serde_json::Value =
        serde_json::from_str(json_text).unwrap_or(serde_json::Value::Null);
    if !doc.is_object() {
        result.error = "GitHub release metadata is not JSON".to_string();
        return result;
    }
    let tag = text_of(&doc, "tag_name");
    let code = parse_from_chars_u64(&tag).filter(|c| *c != 0);
    let Some(code) = code else {
        result.error = format!("GitHub latest release tag is not a version code: {tag}");
        return result;
    };
    let mut name = text_of(&doc, "name");
    if let Some(paren) = name.find(" (") {
        name.truncate(paren);
    }
    result.version_code = code;
    result.version_name = if name.is_empty() { tag } else { name };
    result
}

pub fn parse_release(json_text: &str, wanted_code: u64) -> ReleaseInfo {
    let mut info = ReleaseInfo::default();
    let doc: serde_json::Value =
        serde_json::from_str(json_text).unwrap_or(serde_json::Value::Null);
    if !doc.is_object() {
        info.error = "GitHub release metadata is not JSON".to_string();
        return info;
    }
    info.tag = text_of(&doc, "tag_name");
    info.name = text_of(&doc, "name");
    let wanted = asset_name_for_code(wanted_code);
    if let Some(serde_json::Value::Array(assets)) = doc.get("assets") {
        for asset in assets {
            if text_of(asset, "name") == wanted {
                info.asset_url = text_of(asset, "browser_download_url");
                break;
            }
        }
    }
    if info.asset_url.is_empty() {
        info.error = format!("GitHub release has no {wanted} asset");
    }
    info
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

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn json_out(doc: &serde_json::Value) -> *mut c_char {
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ghp_parse_latest(json_text: *const c_char) -> *mut c_char {
    let parsed = parse_latest_release(&cstr(json_text));
    json_out(&serde_json::json!({
        "error": parsed.error,
        "version_code": parsed.version_code,
        "version_name": parsed.version_name,
    }))
}

#[no_mangle]
pub extern "C" fn melon_ghp_parse_release(json_text: *const c_char, wanted_code: u64) -> *mut c_char {
    let info = parse_release(&cstr(json_text), wanted_code);
    json_out(&serde_json::json!({
        "error": info.error,
        "tag": info.tag,
        "name": info.name,
        "asset_url": info.asset_url,
    }))
}

#[no_mangle]
pub extern "C" fn melon_ghp_asset_name(version_code: u64) -> *mut c_char {
    CString::new(asset_name_for_code(version_code)).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ghp_zip_magic(path: *const c_char) -> i32 {
    if path.is_null() {
        return 0;
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    bool_int(zip_magic(p))
}

#[no_mangle]
pub extern "C" fn melon_ghp_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

fn bool_int(b: bool) -> i32 { if b { 1 } else { 0 } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn latest_parsing() {
        let r = parse_latest_release(r#"{"tag_name":"25104","name":"Roblox 2.750.2046 (25104)"}"#);
        assert!(r.error.is_empty());
        assert_eq!(r.version_code, 25104);
        assert_eq!(r.version_name, "Roblox 2.750.2046");
        // Missing name falls back to the tag; " (" prefix truncates to empty.
        let r = parse_latest_release(r#"{"tag_name":"25104"}"#);
        assert_eq!(r.version_name, "25104");
        let r = parse_latest_release(r#"{"tag_name":"25104","name":" (25104)"}"#);
        assert_eq!(r.version_name, "25104");
        // Name without the parenthetical is kept whole.
        let r = parse_latest_release(r#"{"tag_name":"9","name":"Plain Name"}"#);
        assert_eq!(r.version_name, "Plain Name");
    }

    #[test]
    fn latest_errors() {
        assert_eq!(parse_latest_release("nope").error, "GitHub release metadata is not JSON");
        assert_eq!(parse_latest_release("[1]").error, "GitHub release metadata is not JSON");
        assert_eq!(parse_latest_release(r#"{"tag_name":"v25104"}"#).error, "GitHub latest release tag is not a version code: v25104");
        assert_eq!(parse_latest_release(r#"{"tag_name":"0"}"#).error, "GitHub latest release tag is not a version code: 0");
        assert_eq!(parse_latest_release(r#"{"tag_name":""}"#).error, "GitHub latest release tag is not a version code: ");
        assert_eq!(parse_latest_release(r#"{}"#).error, "GitHub latest release tag is not a version code: ");
        assert_eq!(parse_latest_release(r#"{"tag_name":"+25104"}"#).error, "GitHub latest release tag is not a version code: +25104");
        assert_eq!(parse_latest_release(r#"{"tag_name":"99999999999999999999"}"#).error, "GitHub latest release tag is not a version code: 99999999999999999999");
        assert_eq!(parse_latest_release(r#"{"tag_name":"25104 "}"#).error, "GitHub latest release tag is not a version code: 25104 ");
        // Leading zeros parse like from_chars.
        assert_eq!(parse_latest_release(r#"{"tag_name":"025104","name":"x"}"#).version_code, 25104);
    }

    #[test]
    fn release_asset_lookup() {
        let doc = r#"{"tag_name":"25104","name":"Rel","assets":[
            {"name":"other.apk","browser_download_url":"https://example.test/other.apk"},
            {"name":"com.roblox.client-25104.apk","browser_download_url":"https://example.test/wanted.apk"},
            {"name":"com.roblox.client-25104.apk","browser_download_url":"https://example.test/second.apk"}
        ]}"#;
        let info = parse_release(doc, 25104);
        assert!(info.error.is_empty());
        assert_eq!(info.tag, "25104");
        assert_eq!(info.asset_url, "https://example.test/wanted.apk");
        // Missing asset names the wanted file.
        let info = parse_release(doc, 999);
        assert_eq!(info.error, "GitHub release has no com.roblox.client-999.apk asset");
        // First match with empty url still errors (break semantics).
        let info = parse_release(r#"{"assets":[{"name":"com.roblox.client-5.apk"}]}"#, 5);
        assert_eq!(info.error, "GitHub release has no com.roblox.client-5.apk asset");
        assert_eq!(parse_release("[]", 1).error, "GitHub release metadata is not JSON");
        assert_eq!(asset_name_for_code(25104), "com.roblox.client-25104.apk");
    }

    #[test]
    fn zip_magic_cases() {
        let dir = std::env::temp_dir().join(format!("melon-ghp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, bytes: &[u8]| -> PathBuf {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        assert!(zip_magic(&write("a.apk", b"PK\x03\x04rest")));
        assert!(zip_magic(&write("empty.zip", b"PK\x05\x06")));
        assert!(zip_magic(&write("span.zip", b"PK\x07\x08xx")));
        assert!(!zip_magic(&write("bad.apk", b"PK\x03\x05xx")));
        assert!(!zip_magic(&write("short.apk", b"PK\x03")));
        assert!(!zip_magic(&dir.join("missing.apk")));
    }
}
