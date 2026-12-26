//! Melon self-release parsing and signature verification.
//! Rust port of src/update/melon_release.cc with identical semantics and
//! error strings. The C++ header/API is unchanged; the .cc is a thin FFI
//! wrapper. Ed25519 keys are read from the standard SubjectPublicKeyInfo
//! PEM (`-----BEGIN PUBLIC KEY-----`, 44-byte DER) the release key ships
//! in; anything else is rejected as a non-Ed25519 key, matching the
//! OpenSSL EVP_PKEY_ED25519 check for the key formats Melon distributes.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

pub const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/dissering/Melon/releases/download/";

#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MelonRelease {
    pub version: String,
    pub page: String,
    pub assets: Vec<ReleaseAsset>,
}

impl MelonRelease {
    pub fn find<'a>(&'a self, name: &str) -> Option<&'a ReleaseAsset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

pub fn parse_version(text: &str) -> Option<[u64; 3]> {
    // Build metadata after '+' (the commit hash in 0.7.3+g5bb3147) does not
    // take part in version comparisons.
    let text = text.split('+').next().unwrap_or(text);
    let mut parts = [0u64; 3];
    let mut rest = text;
    for (i, part) in parts.iter_mut().enumerate() {
        let token_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if token_len == 0 || token_len > 6 {
            return None;
        }
        *part = rest[..token_len].parse().ok()?;
        rest = &rest[token_len..];
        if i + 1 < 3 {
            if !rest.starts_with('.') {
                return None;
            }
            rest = &rest[1..];
        }
    }
    if !rest.is_empty() {
        return None;
    }
    Some(parts)
}

pub fn compare_versions(a: &str, b: &str) -> Option<i32> {
    let left = parse_version(a)?;
    let right = parse_version(b)?;
    Some(match left.cmp(&right) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Equal => 0,
    })
}

fn plain_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 || name.starts_with('.') {
        return false;
    }
    name.bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'+'))
}

fn lower_hex64(text: &str) -> Option<String> {
    if text.len() != 64 {
        return None;
    }
    let mut lower = String::with_capacity(64);
    for c in text.chars() {
        match c {
            '0'..='9' | 'a'..='f' => lower.push(c),
            'A'..='F' => lower.push(c.to_ascii_lowercase()),
            _ => return None,
        }
    }
    Some(lower)
}

fn true_flag(object: &serde_json::Value, key: &str) -> bool {
    match object.get(key) {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => true,
    }
}

fn text_of(object: &serde_json::Value, key: &str) -> String {
    match object.get(key) {
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

pub fn parse_latest_release(body: &str) -> Result<MelonRelease, String> {
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    if !json.is_object() {
        return Err("GitHub returned no usable release".to_string());
    }
    if true_flag(&json, "draft") || true_flag(&json, "prerelease") {
        return Err("the latest release is not final".to_string());
    }
    let tag = text_of(&json, "tag_name");
    let version = tag.strip_prefix('v').filter(|_| tag.len() >= 2);
    match version {
        Some(v) if parse_version(v).is_some() => {}
        _ => {
            return Err(format!("the latest release tag {tag} is not vX.Y.Z"));
        }
    }
    let version = version.unwrap().to_string();
    // GitHub's browser_download_url percent-encodes the tag and asset names
    // (e.g. '+' in 0.7.3+g1234567 becomes %2B), so accept both spellings.
    let encode = |text: &str| -> String {
        text.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~') {
                    (b as char).to_string()
                } else {
                    format!("%{:02X}", b)
                }
            })
            .collect()
    };
    let prefix = format!("{RELEASE_DOWNLOAD_PREFIX}{tag}/");
    let encoded_prefix = format!("{RELEASE_DOWNLOAD_PREFIX}{}/", encode(&tag));
    let assets = match json.get("assets") {
        Some(serde_json::Value::Array(items)) => items.clone(),
        _ => return Err("the latest release lists no files".to_string()),
    };
    let mut release = MelonRelease {
        version,
        page: text_of(&json, "html_url"),
        assets: Vec::new(),
    };
    for item in &assets {
        if !item.is_object() {
            return Err("the latest release lists a malformed file".to_string());
        }
        let name = text_of(item, "name");
        let url = text_of(item, "browser_download_url");
        let size = item.get("size").and_then(|s| s.as_u64());
        let url_ok = url == format!("{prefix}{name}") ||
                     url == format!("{encoded_prefix}{}", encode(&name)) ||
                     url == format!("{prefix}{}", encode(&name));
        match size {
            Some(size) if plain_name(&name) && url_ok => {
                release.assets.push(ReleaseAsset { name, url, size });
            }
            _ => {
                return Err(format!(
                    "the latest release lists an unexpected file {name}"
                ))
            }
        }
    }
    Ok(release)
}

/// InstallKind discriminants mirror the C++ enum order:
/// kAppImage=0, kArch=1, kDeb=2, kRpm=3, kFlatpak=4, kNix=5, kSource=6.
pub fn asset_name_for(kind: i32, distro_version: &str, version: &str) -> Option<String> {
    match kind {
        0 => Some("Melon-x86_64.AppImage".to_string()),
        2 => Some(format!("melon_{version}_amd64.deb")),
        3 => {
            if distro_version.is_empty() || !plain_name(distro_version) {
                return None;
            }
            Some(format!("melon-{version}-1.fc{distro_version}.x86_64.rpm"))
        }
        _ => None,
    }
}

pub fn parse_sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut sums = BTreeMap::new();
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        let hash = if line.len() >= 67 {
            lower_hex64(&line[..64])
        } else {
            None
        };
        let bytes = line.as_bytes();
        if hash.is_none() || bytes[64] != b' ' || (bytes[65] != b' ' && bytes[65] != b'*') {
            return Err("SHA256SUMS has a malformed line".to_string());
        }
        let name = &line[66..];
        if !plain_name(name) {
            return Err(format!("SHA256SUMS names an unexpected file {name}"));
        }
        if sums.insert(name.to_string(), hash.unwrap()).is_some() {
            return Err(format!("SHA256SUMS lists {name} twice"));
        }
    }
    Ok(sums)
}

// --------------------------------------------------------- Ed25519 PEM --

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut table = [255u8; 256];
    for (i, &c) in BASE64.iter().enumerate() {
        table[c as usize] = i as u8;
    }
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut nbits = 0u32;
    for &b in text.as_bytes() {
        if b == b'=' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = table[b as usize];
        if v == 255 {
            return None;
        }
        acc = (acc << 6) | v as u32;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    Some(out)
}

/// Extract the 32-byte Ed25519 public key from a SubjectPublicKeyInfo PEM
/// (44-byte DER: fixed prefix + raw key), as `packaging/release/
/// melon-release.pub` ships.
fn ed25519_key_from_pem(pem: &str) -> Option<[u8; 32]> {
    // Ed25519 SPKI: SEQUENCE { SEQUENCE { OID 1.3.101.112 }, BIT STRING }
    const SPKI_PREFIX: [u8; 12] = [
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    let b64: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<Vec<_>>()
        .concat();
    let der = base64_decode(&b64)?;
    if der.len() != SPKI_PREFIX.len() + 32 || der[..SPKI_PREFIX.len()] != SPKI_PREFIX {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&der[SPKI_PREFIX.len()..]);
    Some(key)
}

pub fn verify_ed25519(message: &[u8], signature: &[u8], public_key_pem: &str) -> Result<(), String> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    if signature.len() != 64 {
        return Err("the release signature is not 64 bytes".to_string());
    }
    let Some(key_bytes) = ed25519_key_from_pem(public_key_pem) else {
        return Err("the release key is not an Ed25519 key".to_string());
    };
    let Ok(sig_bytes) = <[u8; 64]>::try_from(signature) else {
        return Err("the release signature is not 64 bytes".to_string());
    };
    let sig = Signature::from_bytes(&sig_bytes);
    let verifying = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|_| "the release key is not an Ed25519 key".to_string())?;
    verifying
        .verify(message, &sig)
        .map_err(|_| "the release signature does not match".to_string())
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn set_err(err_out: *mut *mut c_char, msg: &str) {
    if !err_out.is_null() {
        if let Ok(cs) = CString::new(msg) {
            unsafe { *err_out = cs.into_raw() };
        }
    }
}

fn json_out(doc: &serde_json::Value) -> *mut c_char {
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_rel_parse_latest(body: *const c_char) -> *mut c_char {
    match parse_latest_release(&cstr(body)) {
        Ok(release) => {
            let assets: Vec<serde_json::Value> = release
                .assets
                .iter()
                .map(|a| serde_json::json!({"name": a.name, "url": a.url, "size": a.size}))
                .collect();
            json_out(&serde_json::json!({
                "ok": true, "error": "", "version": release.version,
                "page": release.page, "assets": assets,
            }))
        }
        Err(error) => json_out(&serde_json::json!({"ok": false, "error": error})),
    }
}

#[no_mangle]
pub extern "C" fn melon_rel_compare(a: *const c_char, b: *const c_char, out: *mut i32) -> i32 {
    match compare_versions(&cstr(a), &cstr(b)) {
        Some(v) => {
            if !out.is_null() {
                unsafe { *out = v };
            }
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn melon_rel_asset_name(kind: i32, distro_version: *const c_char, version: *const c_char) -> *mut c_char {
    match asset_name_for(kind, &cstr(distro_version), &cstr(version)) {
        Some(name) => CString::new(name).unwrap_or_default().into_raw(),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_rel_parse_sums(text: *const c_char) -> *mut c_char {
    match parse_sums(&cstr(text)) {
        Ok(sums) => {
            let obj: serde_json::Map<String, serde_json::Value> = sums
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect();
            json_out(&serde_json::json!({"ok": true, "error": "", "sums": obj}))
        }
        Err(error) => json_out(&serde_json::json!({"ok": false, "error": error})),
    }
}

#[no_mangle]
pub extern "C" fn melon_rel_verify(
    message: *const u8,
    message_len: usize,
    signature: *const u8,
    signature_len: usize,
    public_key_pem: *const c_char,
    err_out: *mut *mut c_char,
) -> i32 {
    let msg = if message.is_null() || message_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(message, message_len) }
    };
    let sig = if signature.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(signature, signature_len) }
    };
    match verify_ed25519(msg, sig, &cstr(public_key_pem)) {
        Ok(()) => 1,
        Err(e) => {
            set_err(err_out, &e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_rel_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "tag_name": "v0.8.0", "html_url": "https://example.test/r",
      "draft": false, "prerelease": false,
      "assets": [
        {"name": "Melon-x86_64.AppImage",
         "browser_download_url": "https://github.com/dissering/Melon/releases/download/v0.8.0/Melon-x86_64.AppImage",
         "size": 12345}
      ]
    }"#;

    #[test]
    fn parse_latest_ok_and_rejections() {
        let release = parse_latest_release(SAMPLE).unwrap();
        assert_eq!(release.version, "0.8.0");
        assert_eq!(release.assets.len(), 1);
        assert_eq!(release.assets[0].size, 12345);
        assert!(release.find("Melon-x86_64.AppImage").is_some());
        assert!(release.find("nope").is_none());
        // Draft as JSON true, prerelease as a *string* (TrueFlag semantics).
        assert_eq!(parse_latest_release(&SAMPLE.replace("\"draft\": false", "\"draft\": true")).unwrap_err(), "the latest release is not final");
        assert_eq!(parse_latest_release(&SAMPLE.replace("\"prerelease\": false", "\"prerelease\": \"yes\"")).unwrap_err(), "the latest release is not final");
        assert_eq!(parse_latest_release(&SAMPLE.replace("v0.8.0", "0.8.0")).unwrap_err(), "the latest release tag 0.8.0 is not vX.Y.Z");
        assert_eq!(parse_latest_release(&SAMPLE.replace("v0.8.0/Melon-x86_64.AppImage", "v0.8.0/other.AppImage")).unwrap_err(), "the latest release lists an unexpected file Melon-x86_64.AppImage");
        assert_eq!(parse_latest_release("[]").unwrap_err(), "GitHub returned no usable release");
        assert_eq!(parse_latest_release("{bad").unwrap_err(), "GitHub returned no usable release");
        assert_eq!(parse_latest_release(r#"{"tag_name":"v1.0.0"}"#).unwrap_err(), "the latest release lists no files");
        assert_eq!(parse_latest_release(r#"{"tag_name":"v1.0.0","assets":[7]}"#).unwrap_err(), "the latest release lists a malformed file");
    }

    #[test]
    fn parse_latest_accepts_hash_tag_and_encoded_url() {
        let body = r#"{
          "tag_name": "v0.7.3+g1234567", "html_url": "https://example.test/r",
          "draft": false, "prerelease": false,
          "assets": [
            {"name": "Melon-x86_64.AppImage",
             "browser_download_url": "https://github.com/dissering/Melon/releases/download/v0.7.3%2Bg1234567/Melon-x86_64.AppImage",
             "size": 12345},
            {"name": "SHA256SUMS",
             "browser_download_url": "https://github.com/dissering/Melon/releases/download/v0.7.3%2Bg1234567/SHA256SUMS",
             "size": 10},
            {"name": "melon-0.7.3+g1234567-1.fc45.x86_64.rpm",
             "browser_download_url": "https://github.com/dissering/Melon/releases/download/v0.7.3%2Bg1234567/melon-0.7.3%2Bg1234567-1.fc45.x86_64.rpm",
             "size": 20}
          ]
        }"#;
        let release = parse_latest_release(body).unwrap();
        assert_eq!(release.version, "0.7.3+g1234567");
        assert_eq!(release.assets.len(), 3);
        assert_eq!(release.assets[2].name, "melon-0.7.3+g1234567-1.fc45.x86_64.rpm");
        assert_eq!(release.assets[0].url,
                   "https://github.com/dissering/Melon/releases/download/v0.7.3%2Bg1234567/Melon-x86_64.AppImage");
    }

    #[test]
    fn version_compare_and_parse() {
        assert_eq!(compare_versions("1.2.3", "1.2.10"), Some(-1));
        assert_eq!(compare_versions("1.2.3", "1.2.3"), Some(0));
        assert_eq!(compare_versions("2.0.0", "1.9.9"), Some(1));
        assert_eq!(compare_versions("01.2.3", "1.2.3"), Some(0));
        assert_eq!(compare_versions("1.2", "1.2.3"), None);
        assert_eq!(compare_versions("1.2.3.4", "1.2.3"), None);
        assert_eq!(compare_versions("1234567.0.0", "1.0.0"), None);
        assert_eq!(compare_versions("1..3", "1.0.0"), None);
        assert_eq!(compare_versions("v1.2.3", "1.0.0"), None);
        assert_eq!(parse_version("0.0.0"), Some([0, 0, 0]));
        // Build metadata (the commit hash in the version) is ignored.
        assert_eq!(parse_version("0.7.3+g5bb3147"), Some([0, 7, 3]));
        assert_eq!(compare_versions("0.8.0", "0.7.3+g5bb3147"), Some(1));
        assert_eq!(compare_versions("0.7.3+g5bb3147", "0.7.3"), Some(0));
        assert_eq!(compare_versions("0.7.3+g5bb3147", "0.7.4+g1111111"), Some(-1));
        assert_eq!(parse_version("0.7+gabc"), None);
    }

    #[test]
    fn asset_names() {
        assert_eq!(asset_name_for(0, "", "1.0.0").as_deref(), Some("Melon-x86_64.AppImage"));
        assert_eq!(asset_name_for(2, "", "1.0.0").as_deref(), Some("melon_1.0.0_amd64.deb"));
        assert_eq!(asset_name_for(3, "41", "1.0.0").as_deref(), Some("melon-1.0.0-1.fc41.x86_64.rpm"));
        assert_eq!(asset_name_for(3, "", "1.0.0"), None);
        assert_eq!(asset_name_for(3, ".41", "1.0.0"), None);
        for kind in [1, 4, 5, 6, 99] {
            assert_eq!(asset_name_for(kind, "41", "1.0.0"), None);
        }
    }

    #[test]
    fn sums_parsing() {
        let a = "a".repeat(64);
        let b_upper = "B".repeat(64);
        let text = format!("{a}  Melon-x86_64.AppImage\n{b_upper} *melon_1_amd64.deb\n\n");
        let sums = parse_sums(&text).unwrap();
        assert_eq!(sums["Melon-x86_64.AppImage"], a);
        assert_eq!(sums["melon_1_amd64.deb"], "b".repeat(64));
        assert_eq!(parse_sums(&format!("{a} Melon\n")).unwrap_err(), "SHA256SUMS has a malformed line");
        assert_eq!(parse_sums("short\n").unwrap_err(), "SHA256SUMS has a malformed line");
        assert_eq!(parse_sums(&format!("{a}  .hidden\n")).unwrap_err(), "SHA256SUMS names an unexpected file .hidden");
        assert_eq!(parse_sums(&format!("{a}  dup\n{a}  dup\n")).unwrap_err(), "SHA256SUMS lists dup twice");
    }

    fn hex(bytes: &[u8]) -> Vec<u8> {
        (0..bytes.len()).step_by(2)
            .map(|i| u8::from_str_radix(std::str::from_utf8(&bytes[i..i + 2]).unwrap(), 16).unwrap())
            .collect()
    }

    fn b64_encode(data: &[u8]) -> String {
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let mut buf = [0u8; 3];
            buf[..chunk.len()].copy_from_slice(chunk);
            let n = u32::from_be_bytes([0, buf[0], buf[1], buf[2]]);
            out.push(BASE64[(n >> 18) as usize & 63] as char);
            out.push(BASE64[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 { BASE64[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if chunk.len() > 2 { BASE64[n as usize & 63] as char } else { '=' });
        }
        out
    }

    #[test]
    fn verify_rfc8032_vector() {
        // RFC 8032 test vector 1: empty message.
        let pubkey = hex(b"d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
        let sig = hex(b"e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
        let mut der = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
        der.extend_from_slice(&pubkey);
        let pem = format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", b64_encode(&der));
        assert!(verify_ed25519(b"", &sig, &pem).is_ok());
        assert_eq!(verify_ed25519(b"x", &sig, &pem).unwrap_err(), "the release signature does not match");
        assert_eq!(verify_ed25519(b"", &sig[..63], &pem).unwrap_err(), "the release signature is not 64 bytes");
        assert_eq!(verify_ed25519(b"", &sig, "not a pem").unwrap_err(), "the release key is not an Ed25519 key");
        // The shipped release key parses (from packaging/release/).
        let shipped = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAgTLCAxzYV36bH7svzc0ui2xpHh7f11OiaJfMKlbZkuw=\n-----END PUBLIC KEY-----\n";
        assert!(ed25519_key_from_pem(shipped).is_some());
        assert_eq!(verify_ed25519(b"melon v0.8.0\n", &sig, shipped).unwrap_err(), "the release signature does not match");
    }
}
