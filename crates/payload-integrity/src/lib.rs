//! Payload integrity: SHA-256 file/text/tree hashing and prepared
//! payload layout/metadata validation. Rust port of
//! src/update/payload_integrity.cc (VerifyPreparedPayload orchestration
//! and its digest-record cache stay in the C++ wrapper). Error strings
//! match the C++ exactly. Notes: the C++ FileDigest could be invalid if
//! OpenSSL init failed; the Rust hasher is always valid. Asset-tree
//! hashing is sequential here (the C++ parallelizes per-file hashing;
//! results are identical, and the first error in sorted order wins).

use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::io::Read;
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;
const MAX_METADATA_BYTES: u64 = 1024 * 1024;

fn lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn format_hex(data: &[u8], max_chars: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let limit = if max_chars > 0 && max_chars < data.len() * 2 {
        max_chars
    } else {
        data.len() * 2
    };
    let mut hex = String::with_capacity(limit);
    for &byte in data {
        if hex.len() >= limit {
            break;
        }
        hex.push(HEX[(byte >> 4) as usize & 0xf] as char);
        if hex.len() < limit {
            hex.push(HEX[byte as usize & 0xf] as char);
        }
    }
    hex
}

// ------------------------------------------------------------- digest --

pub struct FileDigest {
    hasher: Sha256,
}

impl FileDigest {
    pub fn new() -> FileDigest {
        FileDigest { hasher: Sha256::new() }
    }
    pub fn update(&mut self, data: &[u8]) -> bool {
        self.hasher.update(data);
        true
    }
    pub fn final_hex(&self, max_chars: usize) -> String {
        let digest = self.hasher.clone().finalize();
        format_hex(&digest, max_chars)
    }
}

pub fn hash_text(text: &[u8], max_hex_chars: usize) -> String {
    let digest = Sha256::digest(text);
    format_hex(&digest, max_hex_chars)
}

pub fn hash_regular_file(path: &Path) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => {
            return Err(format!(
                "cannot open regular file for hashing: {}",
                path.display()
            ))
        }
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() => {}
        _ => {
            return Err(format!(
                "hash input is not a regular file: {}",
                path.display()
            ))
        }
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(format!(
                    "cannot hash regular file: {}",
                    path.display()
                ))
            }
        }
    }
    Ok(format_hex(&hasher.finalize(), 0))
}

// ----------------------------------------------------------- asset tree --

fn collect_tree_files(root: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    // Returns (absolute path, relative generic bytes) per regular file.
    let mut files = Vec::new();
    fn walk(dir: &Path, prefix: &[u8], files: &mut Vec<(PathBuf, Vec<u8>)>) -> Result<(), String> {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return Err("cannot enumerate asset tree".to_string()),
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => return Err("cannot enumerate asset tree".to_string()),
            };
            let meta = match std::fs::symlink_metadata(entry.path()) {
                Ok(m) => m,
                Err(_) => return Err("cannot enumerate asset tree".to_string()),
            };
            let file_type = meta.file_type();
            let name = entry.file_name();
            let mut rel = prefix.to_vec();
            if !rel.is_empty() {
                rel.push(b'/');
            }
            rel.extend_from_slice(name.as_bytes());
            if file_type.is_symlink() {
                return Err("asset tree contains a symbolic link".to_string());
            } else if file_type.is_file() {
                files.push((entry.path(), rel));
            } else if file_type.is_dir() {
                walk(&entry.path(), &rel, files)?;
            } else {
                return Err("asset tree contains a non-regular entry".to_string());
            }
        }
        Ok(())
    }
    walk(root, b"", &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(files)
}

pub fn hash_asset_tree(root: &Path) -> Result<(String, u64), String> {
    let root_meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(_) => return Err("asset root is not a real directory".to_string()),
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err("asset root is not a real directory".to_string());
    }
    let files = collect_tree_files(root)?;
    let mut digests: Vec<String> = Vec::with_capacity(files.len());
    for (path, _) in &files {
        digests.push(hash_regular_file(path)?);
    }
    let mut tree = Sha256::new();
    for ((_, rel), digest) in files.iter().zip(digests.iter()) {
        tree.update(digest.as_bytes());
        tree.update(b"  ");
        tree.update(rel);
        tree.update([0u8]);
    }
    Ok((format_hex(&tree.finalize(), 0), files.len() as u64))
}

// ------------------------------------------------------------- inspect --

fn read_metadata(path: &Path) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err("payload metadata is unavailable".to_string()),
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_METADATA_BYTES => {}
        _ => return Err("payload metadata is not a bounded regular file".to_string()),
    }
    let mut contents = String::new();
    match file.read_to_string(&mut contents) {
        Ok(_) => Ok(contents),
        Err(_) => Err("cannot read payload metadata".to_string()),
    }
}

fn is_regular_real(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn is_dir_real(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PayloadMetadata {
    pub package_name: String,
    pub version_name: String,
    pub version_code: u64,
    pub build_id: String,
    pub library_sha256: String,
    pub base_apk_sha256: String,
    pub split_apk_sha256: String,
    pub webrtc_library_sha256: String,
    pub asset_file_count: u64,
    pub asset_tree_sha256: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InspectResult {
    pub metadata: PayloadMetadata,
    pub payload_id: String,
    pub error: String,
}

fn field_string(object: &serde_json::Value, key: &str) -> Option<String> {
    match object.get(key) {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

pub fn inspect_prepared_payload(
    directory: &Path,
    split_apk_file: &str,
    split_hash_key: &str,
) -> InspectResult {
    let mut result = InspectResult::default();
    let fail = |result: &mut InspectResult, msg: String| {
        result.error = msg;
        result.clone()
    };
    if !is_dir_real(directory) {
        return fail(&mut result, "payload root is not a real directory".to_string());
    }
    let split_rel = format!("sober_apk/{split_apk_file}");
    for relative in [
        "libroblox.so".to_string(),
        "sober_apk/base.apk".to_string(),
        split_rel.clone(),
        "roblox_payload.json".to_string(),
    ] {
        if !is_regular_real(&directory.join(&relative)) {
            return fail(
                &mut result,
                format!("payload is missing regular file: {relative}"),
            );
        }
    }
    for relative in ["assets", "assets/content"] {
        if !is_dir_real(&directory.join(relative)) {
            return fail(
                &mut result,
                format!("payload is missing real directory: {relative}"),
            );
        }
    }
    let contents = match read_metadata(&directory.join("roblox_payload.json")) {
        Ok(c) => c,
        Err(error) => return fail(&mut result, error),
    };
    let document: serde_json::Value =
        serde_json::from_str(&contents).unwrap_or(serde_json::Value::Null);
    let schema_ok = document.is_object()
        && document.get("schema_version").and_then(|v| v.as_i64()) == Some(1)
        && document.get("version_code").and_then(|v| v.as_u64()).is_some()
        && matches!(document.get("sha256"), Some(serde_json::Value::Object(_)))
        && matches!(document.get("assets"), Some(serde_json::Value::Object(_)));
    if !schema_ok {
        return fail(&mut result, "payload metadata schema is invalid".to_string());
    }
    let identity_error = "payload metadata identity or hashes are invalid".to_string();
    for field in ["package", "version_name", "elf_build_id"] {
        if field_string(&document, field).is_none() {
            return fail(&mut result, identity_error.clone());
        }
    }
    let sha256 = document.get("sha256").cloned().unwrap_or(serde_json::Value::Null);
    for field in ["libroblox", "base_apk", split_hash_key] {
        if field_string(&sha256, field).is_none() {
            return fail(&mut result, identity_error.clone());
        }
    }
    let assets = document.get("assets").cloned().unwrap_or(serde_json::Value::Null);
    if field_string(&assets, "sha256_tree").is_none() {
        return fail(&mut result, identity_error.clone());
    }
    let mut metadata = PayloadMetadata {
        package_name: field_string(&document, "package").unwrap_or_default(),
        version_name: field_string(&document, "version_name").unwrap_or_default(),
        version_code: document.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        build_id: field_string(&document, "elf_build_id").unwrap_or_default(),
        library_sha256: field_string(&sha256, "libroblox").unwrap_or_default(),
        base_apk_sha256: field_string(&sha256, "base_apk").unwrap_or_default(),
        split_apk_sha256: field_string(&sha256, split_hash_key).unwrap_or_default(),
        asset_tree_sha256: field_string(&assets, "sha256_tree").unwrap_or_default(),
        ..Default::default()
    };
    match assets.get("file_count").and_then(|v| v.as_u64()) {
        Some(count) => metadata.asset_file_count = count,
        None => return fail(&mut result, "payload metadata asset count is invalid".to_string()),
    }
    if sha256.get("librobloxwebrtc").is_some() {
        let webrtc = field_string(&sha256, "librobloxwebrtc").unwrap_or_default();
        if !lower_hex(&webrtc, 64) {
            return fail(&mut result, identity_error.clone());
        }
        if !is_regular_real(&directory.join("librobloxwebrtc.so")) {
            return fail(
                &mut result,
                "payload is missing regular file: librobloxwebrtc.so".to_string(),
            );
        }
        metadata.webrtc_library_sha256 = webrtc;
    }
    if metadata.package_name != "com.roblox.client"
        || metadata.version_name.is_empty()
        || metadata.version_code == 0
        || !lower_hex(&metadata.build_id, 40)
        || !lower_hex(&metadata.library_sha256, 64)
        || !lower_hex(&metadata.base_apk_sha256, 64)
        || !lower_hex(&metadata.split_apk_sha256, 64)
        || !lower_hex(&metadata.asset_tree_sha256, 64)
    {
        return fail(&mut result, identity_error);
    }
    result.payload_id = format!("{}-{}", metadata.version_code, metadata.build_id);
    result.metadata = metadata;
    result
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

fn path_str(p: *const c_char) -> String {
    cstr(p)
}

#[no_mangle]
pub extern "C" fn melon_pi_digest_new() -> *mut FileDigest {
    Box::into_raw(Box::new(FileDigest::new()))
}

#[no_mangle]
pub extern "C" fn melon_pi_digest_update(digest: *mut FileDigest, data: *const u8, size: usize) -> i32 {
    if digest.is_null() {
        return 0;
    }
    if size == 0 {
        return 1;
    }
    if data.is_null() {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(data, size) };
    let d = unsafe { &mut *digest };
    if d.update(slice) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_pi_digest_final_hex(digest: *mut FileDigest, max_chars: usize) -> *mut c_char {
    if digest.is_null() {
        return std::ptr::null_mut();
    }
    let d = unsafe { &*digest };
    CString::new(d.final_hex(max_chars)).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_pi_digest_free(digest: *mut FileDigest) {
    if !digest.is_null() {
        unsafe { drop(Box::from_raw(digest)) };
    }
}

#[no_mangle]
pub extern "C" fn melon_pi_hash_text(data: *const u8, size: usize, max_hex_chars: usize) -> *mut c_char {
    let slice = if data.is_null() || size == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(data, size) }
    };
    CString::new(hash_text(slice, max_hex_chars)).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_pi_hash_file(path: *const c_char, err_out: *mut *mut c_char) -> *mut c_char {
    if path.is_null() {
        set_err(err_out, "cannot open regular file for hashing: ");
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    match hash_regular_file(p) {
        Ok(hex) => CString::new(hex).unwrap_or_default().into_raw(),
        Err(e) => {
            set_err(err_out, &e);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_pi_hash_tree(
    path: *const c_char,
    count_out: *mut u64,
    err_out: *mut *mut c_char,
) -> *mut c_char {
    if path.is_null() {
        set_err(err_out, "asset root is not a real directory");
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    match hash_asset_tree(p) {
        Ok((hex, count)) => {
            if !count_out.is_null() {
                unsafe { *count_out = count };
            }
            CString::new(hex).unwrap_or_default().into_raw()
        }
        Err(e) => {
            set_err(err_out, &e);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_pi_inspect(
    directory: *const c_char,
    split_apk_file: *const c_char,
    split_hash_key: *const c_char,
) -> *mut c_char {
    if directory.is_null() {
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(directory) }.to_bytes()));
    let result = inspect_prepared_payload(p, &path_str(split_apk_file), &path_str(split_hash_key));
    let m = &result.metadata;
    let doc = serde_json::json!({
        "error": result.error,
        "payload_id": result.payload_id,
        "package_name": m.package_name,
        "version_name": m.version_name,
        "version_code": m.version_code,
        "build_id": m.build_id,
        "library_sha256": m.library_sha256,
        "base_apk_sha256": m.base_apk_sha256,
        "split_apk_sha256": m.split_apk_sha256,
        "webrtc_library_sha256": m.webrtc_library_sha256,
        "asset_file_count": m.asset_file_count,
        "asset_tree_sha256": m.asset_tree_sha256,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_pi_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPLIT_FILE: &str = "split_config.x86_64.apk";
    const SPLIT_KEY: &str = "x86_64_split_apk";

    #[test]
    fn hash_text_vectors() {
        assert_eq!(
            hash_text(b"", 64),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hash_text(b"abc", 64),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // Truncation mirrors FormatHex, including mid-byte stops.
        assert_eq!(hash_text(b"abc", 40), "ba7816bf8f01cfea414140de5dae2223b00361a3");
        assert_eq!(hash_text(b"abc", 7), "ba7816b");
        assert_eq!(hash_text(b"abc", 0).len(), 64);
        assert_eq!(hash_text(b"abc", 100).len(), 64);
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-pi-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hash_file_cases() {
        let dir = temp_root("file");
        let f = dir.join("a.bin");
        std::fs::write(&f, b"hello").unwrap();
        assert_eq!(hash_regular_file(&f).unwrap(), hash_text(b"hello", 64));
        let missing = dir.join("missing.bin");
        assert_eq!(
            hash_regular_file(&missing).unwrap_err(),
            format!("cannot open regular file for hashing: {}", missing.display())
        );
        assert_eq!(
            hash_regular_file(&dir).unwrap_err(),
            format!("hash input is not a regular file: {}", dir.display())
        );
        // Symlink: NOFOLLOW open fails.
        let link = dir.join("link.bin");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        assert_eq!(
            hash_regular_file(&link).unwrap_err(),
            format!("cannot open regular file for hashing: {}", link.display())
        );
    }

    fn expected_tree(files: &[(&str, &[u8])]) -> String {
        let mut sorted: Vec<(&str, &[u8])> = files.to_vec();
        sorted.sort();
        let mut hasher = Sha256::new();
        for (rel, content) in sorted {
            hasher.update(hash_text(content, 64).as_bytes());
            hasher.update(b"  ");
            hasher.update(rel.as_bytes());
            hasher.update([0u8]);
        }
        format_hex(&hasher.finalize(), 0)
    }

    #[test]
    fn asset_tree_hashing() {
        let dir = temp_root("tree");
        let assets = dir.join("assets");
        std::fs::create_dir_all(assets.join("sub")).unwrap();
        std::fs::write(assets.join("a.txt"), b"alpha").unwrap();
        std::fs::write(assets.join("sub/b.txt"), b"beta").unwrap();
        let (hex, count) = hash_asset_tree(&assets).unwrap();
        assert_eq!(count, 2);
        assert_eq!(hex, expected_tree(&[("a.txt", b"alpha"), ("sub/b.txt", b"beta")]));
        // Empty tree hashes the empty stream.
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let (hex, count) = hash_asset_tree(&empty).unwrap();
        assert_eq!(count, 0);
        assert_eq!(hex, hash_text(b"", 64));
        // Symlink inside the tree is rejected.
        std::os::unix::fs::symlink(assets.join("a.txt"), assets.join("link")).unwrap();
        assert_eq!(hash_asset_tree(&assets).unwrap_err(), "asset tree contains a symbolic link");
        // Symlinked root is not a real directory.
        let rootlink = dir.join("rootlink");
        std::os::unix::fs::symlink(&empty, &rootlink).unwrap();
        assert_eq!(hash_asset_tree(&rootlink).unwrap_err(), "asset root is not a real directory");
        assert_eq!(hash_asset_tree(&dir.join("nope")).unwrap_err(), "asset root is not a real directory");
    }

    fn make_payload(dir: &Path, metadata: &str) -> PathBuf {
        std::fs::create_dir_all(dir.join("sober_apk")).unwrap();
        std::fs::create_dir_all(dir.join("assets/content")).unwrap();
        std::fs::write(dir.join("libroblox.so"), b"lib").unwrap();
        std::fs::write(dir.join("sober_apk/base.apk"), b"base").unwrap();
        std::fs::write(dir.join(format!("sober_apk/{SPLIT_FILE}")), b"split").unwrap();
        std::fs::write(dir.join("roblox_payload.json"), metadata).unwrap();
        dir.to_path_buf()
    }

    fn valid_metadata() -> String {
        let build = "a".repeat(40);
        let sha = "b".repeat(64);
        format!(
            r#"{{"schema_version":1,"package":"com.roblox.client","version_name":"2.750.2046","version_code":25104,"elf_build_id":"{build}","sha256":{{"libroblox":"{sha}","base_apk":"{sha}","{SPLIT_KEY}":"{sha}"}},"assets":{{"file_count":3,"sha256_tree":"{sha}"}}}}"#
        )
    }

    #[test]
    fn inspect_valid() {
        let dir = temp_root("inspect");
        let payload = make_payload(&dir, &valid_metadata());
        let r = inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY);
        assert!(r.error.is_empty(), "error: {}", r.error);
        assert_eq!(r.payload_id, format!("25104-{}", "a".repeat(40)));
        assert_eq!(r.metadata.version_code, 25104);
        assert_eq!(r.metadata.asset_file_count, 3);
        // Webrtc variant.
        let mut meta = valid_metadata();
        meta = meta.replace(
            &format!("\"{SPLIT_KEY}\":\"{}\"", "b".repeat(64)),
            &format!("\"{SPLIT_KEY}\":\"{}\",\"librobloxwebrtc\":\"{}\"", "b".repeat(64), "c".repeat(64)),
        );
        std::fs::write(payload.join("librobloxwebrtc.so"), b"w").unwrap();
        std::fs::write(payload.join("roblox_payload.json"), &meta).unwrap();
        let r = inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY);
        assert!(r.error.is_empty(), "error: {}", r.error);
        assert_eq!(r.metadata.webrtc_library_sha256, "c".repeat(64));
    }

    #[test]
    fn inspect_errors() {
        let dir = temp_root("inspect-err");
        // Missing everything: root exists but files do not.
        let r = inspect_prepared_payload(&dir, SPLIT_FILE, SPLIT_KEY);
        assert_eq!(r.error, "payload is missing regular file: libroblox.so");
        let payload = make_payload(&dir, &valid_metadata());
        // Bad schema version.
        std::fs::write(payload.join("roblox_payload.json"), valid_metadata().replace("\"schema_version\":1", "\"schema_version\":2")).unwrap();
        assert_eq!(inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY).error, "payload metadata schema is invalid");
        // Uppercase build id fails LowerHex identity validation.
        std::fs::write(payload.join("roblox_payload.json"), valid_metadata().replace(&"a".repeat(40), &"A".repeat(40))).unwrap();
        assert_eq!(inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY).error, "payload metadata identity or hashes are invalid");
        // Wrong package.
        std::fs::write(payload.join("roblox_payload.json"), valid_metadata().replace("com.roblox.client", "com.evil.client")).unwrap();
        assert_eq!(inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY).error, "payload metadata identity or hashes are invalid");
        // Bad file_count type.
        std::fs::write(payload.join("roblox_payload.json"), valid_metadata().replace("\"file_count\":3", "\"file_count\":\"3\"")).unwrap();
        assert_eq!(inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY).error, "payload metadata asset count is invalid");
        // Webrtc hash present but file missing.
        let mut meta = valid_metadata();
        meta = meta.replace(
            &format!("\"{SPLIT_KEY}\":\"{}\"", "b".repeat(64)),
            &format!("\"{SPLIT_KEY}\":\"{}\",\"librobloxwebrtc\":\"{}\"", "b".repeat(64), "c".repeat(64)),
        );
        std::fs::write(payload.join("roblox_payload.json"), &meta).unwrap();
        assert_eq!(inspect_prepared_payload(&payload, SPLIT_FILE, SPLIT_KEY).error, "payload is missing regular file: librobloxwebrtc.so");
    }

    #[test]
    fn digest_incremental_matches_text() {
        let mut d = FileDigest::new();
        assert!(d.update(b"ab"));
        assert!(d.update(b"c"));
        assert_eq!(d.final_hex(64), hash_text(b"abc", 64));
        assert_eq!(d.final_hex(10), hash_text(b"abc", 10));
    }
}
