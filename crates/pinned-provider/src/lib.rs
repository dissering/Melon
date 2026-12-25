//! Pinned APK source loading: find the catalog profile for one exact
//! Roblox version on one ABI and validate its archive list.
//! Rust port of LoadPinnedApkSource (src/update/pinned_apk_provider.cc).
//! The one check deliberately left to the C++ wrapper is the trusted-URL
//! test (libcurl URL parsing in http_download.cc); every archive-level
//! failure shares the same error string, so deferring that single check
//! does not change observable behaviour. Error strings match exactly.

use std::collections::HashSet;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

pub const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct PinnedArchive {
    pub filename: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PinnedSource {
    pub build_id: String,
    pub archives: Vec<PinnedArchive>,
    pub error: String,
}

fn hex_digest(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// std::filesystem::path::extension() semantics for a plain filename.
fn extension_of(filename: &str) -> &str {
    if filename == ".." {
        return "";
    }
    match filename.rfind('.') {
        Some(0) | None => "",
        Some(at) => &filename[at..],
    }
}

fn field_string(object: &serde_json::Value, key: &str) -> Option<String> {
    match object.get(key) {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn json_equals_u64(value: &serde_json::Value, code: u64) -> bool {
    match value.as_u64() {
        Some(v) => v == code,
        None => match value.as_f64() {
            Some(f) => f == code as f64,
            None => false,
        },
    }
}

pub fn load_pinned_apk_source(
    document: &serde_json::Value,
    version_name: &str,
    version_code: u64,
    abi: &str,
) -> PinnedSource {
    let mut result = PinnedSource::default();
    let invalid_archive = "pinned APK archive has an invalid name, URL, or digest";
    let profiles = match document.get("profiles") {
        Some(serde_json::Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for source in &profiles {
        let matches = source.is_object()
            && matches!(source.get("abi"), Some(serde_json::Value::String(s)) if s == abi)
            && matches!(source.get("version_name"), Some(serde_json::Value::String(s)) if s == version_name)
            && matches!(source.get("version_code"), Some(v) if json_equals_u64(v, version_code))
            && source.get("archives").is_some();
        if !matches {
            continue;
        }
        if !result.archives.is_empty() {
            result.error = "pinned APK source is duplicated".to_string();
            return result;
        }
        let archives = match source.get("archives") {
            Some(serde_json::Value::Array(items)) if !items.is_empty() && items.len() <= 4 => items.clone(),
            _ => {
                result.error = "pinned APK source has invalid identity or archives".to_string();
                return result;
            }
        };
        let build_id = match field_string(source, "elf_build_id") {
            Some(id) if hex_digest(&id, 40) => id,
            _ => {
                result.error = "pinned APK source has invalid identity or archives".to_string();
                return result;
            }
        };
        result.build_id = build_id;
        let mut filenames: HashSet<String> = HashSet::new();
        for entry in &archives {
            let (Some(filename), Some(url), Some(sha256), Some(size)) = (
                field_string(entry, "filename"),
                field_string(entry, "url"),
                field_string(entry, "sha256"),
                entry.get("size").and_then(|v| v.as_u64()),
            ) else {
                result.error = "pinned APK archive is incomplete".to_string();
                return result;
            };
            if filename.is_empty()
                || filename.len() > 128
                || !filename
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
                || extension_of(&filename) != ".apk"
                || !filenames.insert(filename.clone())
                || size == 0
                || size > MAX_ARCHIVE_BYTES
                || !hex_digest(&sha256, 64)
            {
                result.error = invalid_archive.to_string();
                return result;
            }
            result.archives.push(PinnedArchive {
                filename,
                url,
                sha256,
                size,
            });
        }
    }
    if result.archives.is_empty() {
        result.error = format!("no pinned APK source for Roblox {version_name} ({abi})");
    }
    result
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

#[no_mangle]
pub extern "C" fn melon_pin_load(
    document_json: *const c_char,
    version_name: *const c_char,
    version_code: u64,
    abi: *const c_char,
) -> *mut c_char {
    if document_json.is_null() {
        return std::ptr::null_mut();
    }
    let document: serde_json::Value =
        serde_json::from_str(&cstr(document_json)).unwrap_or(serde_json::Value::Null);
    let source = load_pinned_apk_source(&document, &cstr(version_name), version_code, &cstr(abi));
    let archives: Vec<serde_json::Value> = source
        .archives
        .iter()
        .map(|a| {
            serde_json::json!({
                "filename": a.filename, "url": a.url,
                "sha256": a.sha256, "size": a.size,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "error": source.error,
        "build_id": source.build_id,
        "archives": archives,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_pin_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bid() -> String { "a".repeat(40) }
    fn sha() -> String { "b".repeat(64) }

    fn doc(profiles: &str) -> serde_json::Value {
        serde_json::from_str(&format!(r#"{{"schema_version":1,"profiles":[{profiles}]}}"#)).unwrap()
    }

    fn profile(name: &str, code: u64, archives: &str) -> String {
        format!(
            r#"{{"abi":"x86_64","version_name":"{name}","version_code":{code},"elf_build_id":"{}","archives":[{archives}]}}"#,
            bid()
        )
    }

    fn archive(filename: &str) -> String {
        format!(
            r#"{{"filename":"{filename}","url":"https://github.com/x/{filename}","sha256":"{}","size":1234}}"#,
            sha()
        )
    }

    #[test]
    fn valid_source() {
        let d = doc(&profile("2.750.2046", 25104, &archive("com.roblox.client-25104.apk")));
        let s = load_pinned_apk_source(&d, "2.750.2046", 25104, "x86_64");
        assert!(s.error.is_empty(), "error: {}", s.error);
        assert_eq!(s.build_id, bid());
        assert_eq!(s.archives.len(), 1);
        assert_eq!(s.archives[0].size, 1234);
    }

    #[test]
    fn no_match_and_skips() {
        // Wrong abi/name/code, missing archives, non-string abi: all skip.
        let p = format!(
            "{},{},{},{}",
            profile("2.750.2046", 25104, &archive("a.apk")).replace("x86_64", "arm64-v8a"),
            profile("other", 25104, &archive("a.apk")),
            profile("2.750.2046", 999, &archive("a.apk")),
            r#"{"abi":"x86_64","version_name":"2.750.2046","version_code":25104}"#
        );
        let s = load_pinned_apk_source(&doc(&p), "2.750.2046", 25104, "x86_64");
        assert_eq!(s.error, "no pinned APK source for Roblox 2.750.2046 (x86_64)");
    }

    #[test]
    fn duplicate_profile_rejected() {
        let one = profile("r", 1, &archive("a.apk"));
        let s = load_pinned_apk_source(&doc(&format!("{one},{one}")), "r", 1, "x86_64");
        assert_eq!(s.error, "pinned APK source is duplicated");
    }

    #[test]
    fn identity_and_archives_validation() {
        // Uppercase build id fails HexDigest (no lowercasing here).
        let p = profile("r", 1, &archive("a.apk")).replace(&bid(), &"A".repeat(40));
        assert_eq!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error,
                   "pinned APK source has invalid identity or archives");
        // Empty archives array.
        let p = profile("r", 1, "");
        assert_eq!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error,
                   "pinned APK source has invalid identity or archives");
        // More than 4 archives.
        let five = (0..5).map(|i| archive(&format!("a{i}.apk"))).collect::<Vec<_>>().join(",");
        let p = profile("r", 1, &five);
        assert_eq!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error,
                   "pinned APK source has invalid identity or archives");
        // archives not an array.
        let p = format!(r#"{{"abi":"x86_64","version_name":"r","version_code":1,"elf_build_id":"{}","archives":{{}}}}"#, bid());
        assert_eq!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error,
                   "pinned APK source has invalid identity or archives");
    }

    #[test]
    fn archive_incomplete_and_invalid() {
        // Missing sha256.
        let p = profile("r", 1, r#"{"filename":"a.apk","url":"https://x/a.apk","size":10}"#);
        assert_eq!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error,
                   "pinned APK archive is incomplete");
        // Negative size is not number_unsigned.
        let p = profile("r", 1, &format!(r#"{{"filename":"a.apk","url":"https://x/a.apk","sha256":"{}","size":-1}}"#, sha()));
        assert_eq!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error,
                   "pinned APK archive is incomplete");
        let invalid = "pinned APK archive has an invalid name, URL, or digest";
        for (label, a) in [
            ("charset", archive("a b.apk")),
            ("extension", archive("a.zip")),
            ("hidden-name", archive(".apk")),
            ("uppercase-ext", archive("a.APK")),
            ("zero-size", archive("a.apk").replace("1234", "0")),
            ("huge-size", archive("a.apk").replace("1234", "1073741825")),
            ("bad-sha", archive("a.apk").replace(&sha(), &"B".repeat(64))),
            ("short-sha", archive("a.apk").replace(&sha(), "abc")),
        ] {
            let s = load_pinned_apk_source(&doc(&profile("r", 1, &a)), "r", 1, "x86_64");
            assert_eq!(s.error, invalid, "{label}");
        }
        // Duplicate filename within one profile.
        let dup = format!("{},{}", archive("a.apk"), archive("a.apk").replace("1234", "55"));
        assert_eq!(load_pinned_apk_source(&doc(&profile("r", 1, &dup)), "r", 1, "x86_64").error, invalid);
        // Float version_code equal numerically still matches (nlohmann ==).
        let p = profile("r", 1, &archive("a.apk")).replace("\"version_code\":1", "\"version_code\":1.0");
        assert!(load_pinned_apk_source(&doc(&p), "r", 1, "x86_64").error.is_empty());
    }
}
