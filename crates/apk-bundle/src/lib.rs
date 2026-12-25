//! APK bundle preparation: snapshot provider archives, inspect
//! candidates against the expected identity, verify signing
//! certificates against the trust manifest, extract the guest
//! libraries and assets, validate the ELF, and write payload metadata.
//! Rust port of src/update/apk_bundle.cc. Zip listing/extraction and
//! manifest parsing go through callbacks (the C++ wrappers are backed
//! by the Rust zip-archive/android-manifest crates); signature
//! verification stays a C++ callback (APK Sig Scheme v2/v3).

use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const MAX_APK_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ASSET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_CANDIDATES: usize = 64;

pub const REQUIRED_EXPORTS: &[&str] = &[
    "JNI_OnLoad",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeGameGlobalInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeUpdateAdapterInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2InitWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeStartLuaAppDM",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2StartAppWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2UpdateSurfaceAppWithPlatformParams",
];

const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn format_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(data.len() * 2);
    for &byte in data {
        hex.push(HEX[(byte >> 4) as usize & 0xf] as char);
        hex.push(HEX[byte as usize & 0xf] as char);
    }
    hex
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
    Ok(format_hex(&hasher.finalize()))
}

pub fn hash_asset_tree(root: &Path) -> Result<(String, u64), String> {
    let root_meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(_) => return Err("asset root is not a real directory".to_string()),
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err("asset root is not a real directory".to_string());
    }
    fn walk(dir: &Path, prefix: &[u8], files: &mut Vec<(PathBuf, Vec<u8>)>) -> Result<(), String> {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return Err("cannot enumerate asset tree".to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|_| "cannot enumerate asset tree".to_string())?;
            let meta = std::fs::symlink_metadata(entry.path())
                .map_err(|_| "cannot enumerate asset tree".to_string())?;
            let mut rel = prefix.to_vec();
            if !rel.is_empty() {
                rel.push(b'/');
            }
            rel.extend_from_slice(entry.file_name().as_bytes());
            if meta.file_type().is_symlink() {
                return Err("asset tree contains a symbolic link".to_string());
            } else if meta.is_file() {
                files.push((entry.path(), rel));
            } else if meta.is_dir() {
                walk(&entry.path(), &rel, files)?;
            } else {
                return Err("asset tree contains a non-regular entry".to_string());
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, b"", &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let mut hasher = Sha256::new();
    for (path, rel) in &files {
        let digest = hash_regular_file(path)?;
        hasher.update(digest.as_bytes());
        hasher.update(b"  ");
        hasher.update(rel);
        hasher.update([0u8]);
    }
    Ok((format_hex(&hasher.finalize()), files.len() as u64))
}

fn read_regular_bounded(path: &Path, maximum: u64) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err(format!("cannot open regular file: {}", path.display())),
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= maximum => {}
        _ => return Err(format!("file exceeds its size limit: {}", path.display())),
    }
    let mut contents = Vec::new();
    loop {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => contents.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(format!(
                    "cannot read regular file: {}",
                    path.display()
                ))
            }
        }
    }
    Ok(String::from_utf8_lossy(&contents).to_string())
}

extern "C" {
    fn fsync(fd: i32) -> i32;
}

fn write_private_file(path: &Path, contents: &[u8]) -> Result<(), String> {
    use std::os::unix::io::AsRawFd;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW | O_CLOEXEC)
        .mode(0o600);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err("cannot create payload metadata".to_string()),
    };
    let mut offset = 0;
    while offset < contents.len() {
        match file.write(&contents[offset..]) {
            Ok(0) => return Err("cannot write payload metadata".to_string()),
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("cannot write payload metadata".to_string()),
        }
    }
    if unsafe { fsync(file.as_raw_fd()) } != 0 {
        return Err("cannot persist payload metadata".to_string());
    }
    Ok(())
}

fn utc_timestamp_now() -> String {
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc_timestamp(epoch)
}

fn utc_timestamp(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86400);
    let secs = epoch_secs.rem_euclid(86400);
    let (hour, minute, second) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn copy_regular(source: &Path, destination: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(source) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        _ => return Err("APK candidate is not a regular file".to_string()),
    }
    let size = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
    if size == 0 || size > MAX_APK_BYTES {
        return Err("APK candidate exceeds its size limit".to_string());
    }
    if std::fs::hard_link(source, destination).is_ok() {
        return Ok(());
    }
    // copy_file(none) semantics: refuse to overwrite an existing file.
    if std::fs::symlink_metadata(destination).is_ok() {
        return Err("cannot snapshot APK candidate".to_string());
    }
    std::fs::copy(source, destination)
        .map_err(|_| "cannot snapshot APK candidate".to_string())?;
    Ok(())
}

// ------------------------------------------------------------- callbacks --

pub type ListEntriesFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type ReadEntryFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    u64,
    *mut *mut u8,
    *mut usize,
    *mut std::ffi::c_void,
) -> i32;
pub type ExtractEntryFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    u64,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type ExtractPrefixFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    u64,
    *mut usize,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type ParseManifestFn =
    unsafe extern "C" fn(*const u8, usize, *mut std::ffi::c_void) -> *mut c_char;
pub type VerifySigFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type InspectFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;

#[derive(Clone, Debug, Default)]
struct ZipEntryInfo {
    name: String,
    uncompressed_size: u64,
    directory: bool,
    symbolic_link: bool,
}

fn callback_json<F>(f: Option<F>, call: impl FnOnce(F) -> *mut c_char) -> serde_json::Value
where
    F: Copy,
{
    let Some(f) = f else { return serde_json::Value::Null };
    let raw = call(f);
    if raw.is_null() {
        return serde_json::Value::Null;
    }
    let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
    unsafe {
        let _ = CString::from_raw(raw);
    }
    serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
}

fn callback_string<F>(f: Option<F>, call: impl FnOnce(F) -> *mut c_char) -> String
where
    F: Copy,
{
    let Some(f) = f else { return String::new() };
    let raw = call(f);
    if raw.is_null() {
        return String::new();
    }
    let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
    unsafe {
        let _ = CString::from_raw(raw);
    }
    text
}

fn cpath(p: &Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).unwrap_or_default()
}

fn list_entries(
    f: Option<ListEntriesFn>,
    ctx: *mut std::ffi::c_void,
    archive: &Path,
) -> Result<Vec<ZipEntryInfo>, String> {
    let v = callback_json(f, |f| {
        let cs = cpath(archive);
        unsafe { f(cs.as_ptr(), ctx) }
    });
    let error = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
    if !error.is_empty() {
        return Err(error.to_string());
    }
    let entries = v
        .get("entries")
        .and_then(|x| x.as_array())
        .map(|items| {
            items
                .iter()
                .map(|e| ZipEntryInfo {
                    name: e.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    uncompressed_size: e
                        .get("uncompressed_size")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0),
                    directory: e.get("directory").and_then(|x| x.as_bool()).unwrap_or(false),
                    symbolic_link: e
                        .get("symbolic_link")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(entries)
}

fn read_entry(
    f: Option<ReadEntryFn>,
    ctx: *mut std::ffi::c_void,
    archive: &Path,
    entry: &str,
    maximum: u64,
) -> Option<Vec<u8>> {
    let f = f?;
    let archive_cs = cpath(archive);
    let entry_cs = CString::new(entry).ok()?;
    let mut out_ptr: *mut u8 = std::ptr::null_mut();
    let mut out_len: usize = 0;
    let ok = unsafe {
        f(
            archive_cs.as_ptr(),
            entry_cs.as_ptr(),
            maximum,
            &mut out_ptr,
            &mut out_len,
            ctx,
        )
    };
    if ok == 0 {
        return None;
    }
    let data = if out_ptr.is_null() || out_len == 0 {
        Vec::new()
    } else {
        let slice = unsafe { std::slice::from_raw_parts(out_ptr, out_len) };
        let copy = slice.to_vec();
        extern "C" {
            fn free(p: *mut std::ffi::c_void);
        }
        unsafe { free(out_ptr as *mut _) };
        copy
    };
    Some(data)
}

fn extract_entry(
    f: Option<ExtractEntryFn>,
    ctx: *mut std::ffi::c_void,
    archive: &Path,
    entry: &str,
    destination: &Path,
    maximum: u64,
) -> Result<(), String> {
    let text = callback_string(f, |f| {
        let archive_cs = cpath(archive);
        let entry_cs = CString::new(entry).unwrap_or_default();
        let dest_cs = cpath(destination);
        unsafe {
            f(
                archive_cs.as_ptr(),
                entry_cs.as_ptr(),
                dest_cs.as_ptr(),
                maximum,
                ctx,
            )
        }
    });
    if text.is_empty() {
        Ok(())
    } else {
        Err(text)
    }
}

#[derive(Clone, Debug, Default)]
struct ManifestIdentity {
    package_name: String,
    version_name: String,
    split_name: String,
    version_code: u64,
    error: String,
}

fn parse_manifest(
    f: Option<ParseManifestFn>,
    ctx: *mut std::ffi::c_void,
    bytes: &[u8],
) -> ManifestIdentity {
    let v = callback_json(f, |f| {
        unsafe { f(bytes.as_ptr(), bytes.len(), ctx) }
    });
    ManifestIdentity {
        package_name: v.get("package_name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        version_name: v.get("version_name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        split_name: v.get("split_name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        version_code: v.get("version_code").and_then(|x| x.as_u64()).unwrap_or(0),
        error: v.get("error").and_then(|x| x.as_str()).unwrap_or("").to_string(),
    }
}

#[derive(Clone, Debug, Default)]
struct ApkCandidate {
    path: PathBuf,
    identity: ManifestIdentity,
    has_guest_library: bool,
    has_assets: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ExpectedIdentity {
    pub version_name: String,
    pub version_code: u64,
    pub exact_build_id: Option<String>,
}

fn collect_candidates(
    archives: &[PathBuf],
    directory: &Path,
    guest_lib_entry: &str,
    list: Option<ListEntriesFn>,
    list_ctx: *mut std::ffi::c_void,
    extract: Option<ExtractEntryFn>,
    extract_ctx: *mut std::ffi::c_void,
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(directory)
        .map_err(|_| "cannot create APK candidate directory".to_string())?;
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut candidate_number: usize = 0;
    for archive in archives {
        let entries = list_entries(list, list_ctx, archive)?;
        if entries.iter().any(|e| e.name == "AndroidManifest.xml") {
            candidate_number += 1;
            if candidate_number > MAX_CANDIDATES {
                return Err("provider produced too many APK candidates".to_string());
            }
            let destination = directory.join(format!("candidate-{candidate_number}.apk"));
            copy_regular(archive, &destination)?;
            candidates.push(destination);
            continue;
        }
        for entry in &entries {
            if entry.directory || !entry.name.ends_with(".apk") {
                continue;
            }
            candidate_number += 1;
            if candidate_number > MAX_CANDIDATES || entry.uncompressed_size > MAX_APK_BYTES {
                return Err("provider bundle has excessive APK candidates".to_string());
            }
            let destination = directory.join(format!("candidate-{candidate_number}.apk"));
            extract_entry(
                extract,
                extract_ctx,
                archive,
                &entry.name,
                &destination,
                MAX_APK_BYTES,
            )?;
            candidates.push(destination);
        }
    }
    if candidates.is_empty() {
        return Err("provider output contains no APK candidates".to_string());
    }
    Ok(candidates)
}

#[allow(clippy::too_many_arguments)]
fn inspect_candidates(
    paths: &[PathBuf],
    expected: &ExpectedIdentity,
    guest_lib_entry: &str,
    list: Option<ListEntriesFn>,
    list_ctx: *mut std::ffi::c_void,
    read: Option<ReadEntryFn>,
    read_ctx: *mut std::ffi::c_void,
    parse_manifest_cb: Option<ParseManifestFn>,
    manifest_ctx: *mut std::ffi::c_void,
) -> Result<Vec<ApkCandidate>, String> {
    let mut candidates: Vec<ApkCandidate> = Vec::new();
    for path in paths {
        let Ok(entries) = list_entries(list, list_ctx, path) else {
            continue;
        };
        let Some(manifest_bytes) =
            read_entry(read, read_ctx, path, "AndroidManifest.xml", MAX_MANIFEST_BYTES as u64)
        else {
            continue;
        };
        let identity = parse_manifest(parse_manifest_cb, manifest_ctx, &manifest_bytes);
        if !identity.error.is_empty()
            || identity.package_name != "com.roblox.client"
            || identity.version_code != expected.version_code
            || (identity.version_name != expected.version_name
                && !(identity.version_name.is_empty() && !identity.split_name.is_empty()))
        {
            continue;
        }
        candidates.push(ApkCandidate {
            has_guest_library: entries.iter().any(|e| e.name == guest_lib_entry),
            has_assets: entries
                .iter()
                .any(|e| e.name.len() > 7 && e.name.starts_with("assets/")),
            path: path.clone(),
            identity,
        });
    }
    if candidates.is_empty() {
        return Err("no APK matches the requested Roblox version".to_string());
    }
    Ok(candidates)
}

fn trusted_certificates(manifest_path: &Path) -> Result<BTreeSet<String>, String> {
    let contents = read_regular_bounded(manifest_path, 1024 * 1024)?;
    let document: serde_json::Value =
        serde_json::from_str(&contents).unwrap_or(serde_json::Value::Null);
    let invalid = || "Roblox signing trust manifest is invalid".to_string();
    if !document.is_object()
        || document.get("schema_version").and_then(|v| v.as_i64()) != Some(1)
        || document.get("package").and_then(|v| v.as_str()) != Some("com.roblox.client")
    {
        return Err(invalid());
    }
    let Some(list) = document.get("trusted_sha256").and_then(|v| v.as_array()) else {
        return Err(invalid());
    };
    let mut trusted: BTreeSet<String> = BTreeSet::new();
    for value in list {
        let Some(digest) = value.as_str() else {
            return Err(
                "Roblox signing trust manifest contains a non-string digest".to_string(),
            );
        };
        let lowered: String = digest.chars().map(|c| c.to_ascii_lowercase()).collect();
        let valid = lowered.len() == 64
            && lowered
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid {
            return Err("Roblox signing trust manifest contains an invalid digest".to_string());
        }
        trusted.insert(lowered);
    }
    if trusted.is_empty() {
        return Err("Roblox signing trust manifest is empty".to_string());
    }
    Ok(trusted)
}

fn verify_signature(
    f: Option<VerifySigFn>,
    ctx: *mut std::ffi::c_void,
    path: &Path,
) -> Result<Vec<String>, String> {
    let v = callback_json(f, |f| {
        let cs = cpath(path);
        unsafe { f(cs.as_ptr(), ctx) }
    });
    let error = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
    if !error.is_empty() {
        return Err(error.to_string());
    }
    Ok(v
        .get("certificates")
        .and_then(|x| x.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default())
}

fn common_trusted_certificates(
    base: &Path,
    split: &Path,
    trusted: &BTreeSet<String>,
    guest_abi: &str,
    verify_sig: Option<VerifySigFn>,
    verify_ctx: *mut std::ffi::c_void,
) -> Result<Vec<String>, String> {
    let base_signature = verify_signature(verify_sig, verify_ctx, base)
        .map_err(|e| format!("base APK signature: {e}"))?;
    let split_signature = if base == split {
        base_signature.clone()
    } else {
        verify_signature(verify_sig, verify_ctx, split)
            .map_err(|e| format!("{guest_abi} APK signature: {e}"))?
    };
    let accepted: Vec<String> = base_signature
        .iter()
        .filter(|cert| trusted.contains(*cert) && split_signature.contains(cert))
        .cloned()
        .collect();
    if accepted.is_empty() {
        return Err("APK pair has no common trusted Roblox signing certificate".to_string());
    }
    Ok(accepted)
}

// ------------------------------------------------------------------- ELF --

struct ElfReader {
    file: std::fs::File,
    little: bool,
}

impl ElfReader {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Option<()> {
        self.file.read_exact_at(buf, offset).ok()
    }
    fn u16_at(&self, offset: u64) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read_at(offset, &mut b)?;
        Some(if self.little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }
    fn u32_at(&self, offset: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read_at(offset, &mut b)?;
        Some(if self.little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }
    fn u64_at(&self, offset: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read_at(offset, &mut b)?;
        Some(if self.little {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        })
    }
    fn bytes_at(&self, offset: u64, size: u64) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; size as usize];
        self.read_at(offset, &mut buf)?;
        Some(buf)
    }
    fn cstr_at(&self, offset: u64, limit: u64) -> Option<String> {
        // Read until NUL or limit bytes, whichever first.
        let mut out = Vec::new();
        let mut chunk = [0u8; 256];
        let mut pos = 0u64;
        while (pos as u64) < limit {
            let want = ((limit - pos) as usize).min(chunk.len());
            self.read_at(offset + pos, &mut chunk[..want])?;
            for (i, byte) in chunk[..want].iter().enumerate() {
                if *byte == 0 {
                    return Some(String::from_utf8_lossy(&out).to_string());
                }
                out.push(*byte);
                let _ = i;
            }
            pos += want as u64;
            if want == 0 {
                break;
            }
        }
        None
    }
}

struct Section {
    name_offset: u32,
    ty: u32,
    offset: u64,
    size: u64,
    link: u32,
    entsize: u64,
}

fn elf_sections(reader: &ElfReader, header: &[u8]) -> Option<Vec<Section>> {
    // header is the 64-byte ELF header already validated by caller.
    let get_u16 = |off: usize| -> Option<u16> {
        let s = header.get(off..off + 2)?;
        Some(if reader.little {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let get_u64 = |off: usize| -> Option<u64> {
        let s = header.get(off..off + 8)?;
        Some(if reader.little {
            u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        } else {
            u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        })
    };
    let shoff = get_u64(40)?;
    let shentsize = get_u16(58)? as u64;
    let mut shnum = get_u16(60)? as u64;
    let mut shstrndx = get_u16(62)? as u64;
    let read_section = |index: u64| -> Option<Section> {
        let base = shoff.checked_add(index.checked_mul(shentsize)?)?;
        Some(Section {
            name_offset: reader.u32_at(base)?,
            ty: reader.u32_at(base + 4)?,
            offset: reader.u64_at(base + 24)?,
            size: reader.u64_at(base + 32)?,
            link: reader.u32_at(base + 40)?,
            entsize: reader.u64_at(base + 56)?,
        })
    };
    if shnum == 0 && shoff != 0 {
        shnum = read_section(0)?.size;
    }
    if shstrndx == 0xffff {
        shstrndx = read_section(0)?.link as u64;
    }
    let mut sections = Vec::new();
    for index in 0..shnum {
        sections.push(read_section(index)?);
    }
    let _ = shstrndx;
    Some(sections)
}

fn section_name(
    reader: &ElfReader,
    sections: &[Section],
    shstrndx: usize,
    section: &Section,
) -> Option<String> {
    let strtab = sections.get(shstrndx)?;
    let start = strtab.offset.checked_add(section.name_offset as u64)?;
    reader.cstr_at(start, strtab.size.saturating_sub(section.name_offset as u64))
}

fn find_build_id_in_notes(reader: &ElfReader, section: &Section) -> Option<String> {
    let mut cursor = section.offset;
    let end = section.offset.checked_add(section.size)?;
    while cursor + 12 <= end {
        let namesz = reader.u32_at(cursor)? as u64;
        let descsz = reader.u32_at(cursor + 4)? as u64;
        let note_type = reader.u32_at(cursor + 8)?;
        let name_start = cursor + 12;
        let desc_start = name_start + ((namesz + 3) & !3);
        let desc_end = desc_start.checked_add(descsz)?;
        if desc_end > end {
            return None;
        }
        let name = reader.bytes_at(name_start, namesz)?;
        if note_type == 3 && name.starts_with(b"GNU") {
            let desc = reader.bytes_at(desc_start, descsz)?;
            return Some(format_hex(&desc));
        }
        cursor = desc_start + ((descsz + 3) & !3);
    }
    None
}

pub fn read_elf_build_id(path: &Path) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("ELF path is empty".to_string());
    }
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return Err(format!(
                "open({}): {}",
                path.display(),
                errno_text(&e)
            ))
        }
    };
    let mut ident = [0u8; 16];
    if file.read_exact_at(&mut ident, 0).is_err() || &ident[..4] != b"\x7fELF" {
        return Err(format!("{} is not an ELF object", path.display()));
    }
    let little = ident[5] != 2;
    let reader = ElfReader { file, little };
    let mut header = vec![0u8; 64];
    if reader.read_at(0, &mut header).is_none() {
        return Err(format!("{} is not an ELF object", path.display()));
    }
    let sections = elf_sections(&reader, &header);
    let Some(sections) = sections else {
        return Err(format!("{} has no GNU build ID", path.display()));
    };
    for section in &sections {
        if section.ty != 7 {
            continue;
        }
        if let Some(id) = find_build_id_in_notes(&reader, section) {
            return Ok(id);
        }
    }
    Err(format!("{} has no GNU build ID", path.display()))
}

pub fn validate_elf(path: &Path, guest_machine: u16, guest_abi: &str) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err("cannot open extracted libroblox.so".to_string()),
    };
    let mut ident = [0u8; 16];
    if file.read_exact_at(&mut ident, 0).is_err() || &ident[..4] != b"\x7fELF" {
        return Err("extracted libroblox.so is not ELF".to_string());
    }
    let little = ident[5] != 2;
    let reader = ElfReader { file, little };
    let mut header = vec![0u8; 64];
    let machine_ok = reader.read_at(0, &mut header).is_some()
        && reader.u16_at(18) == Some(guest_machine)
        && ident[4] == 2;
    if !machine_ok {
        return Err(format!("libroblox.so is not a {guest_abi} ELF"));
    }
    let shstrndx = {
        let s = &header[62..64];
        if little {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        }
    } as usize;
    let sections = match elf_sections(&reader, &header) {
        Some(s) => s,
        None => return Err("cannot inspect libroblox.so sections".to_string()),
    };
    let mut android_note = false;
    let mut exports: BTreeSet<String> = BTreeSet::new();
    for section in &sections {
        match section_name(&reader, &sections, shstrndx, section) {
            Some(name) => {
                if name == ".note.android.ident" {
                    android_note = true;
                }
            }
            None => {}
        }
        if section.ty != 11 || section.entsize == 0 {
            continue;
        }
        let Some(strtab) = sections.get(section.link as usize) else {
            continue;
        };
        let count = section.size / section.entsize;
        for index in 0..count {
            let base = section.offset + index * section.entsize;
            let (Some(st_name), Some(st_shndx)) = (reader.u32_at(base), reader.u16_at(base + 6))
            else {
                continue;
            };
            if st_name == 0 || st_shndx == 0 {
                continue;
            }
            let name_start = strtab.offset + st_name as u64;
            if let Some(name) = reader.cstr_at(name_start, strtab.size.saturating_sub(st_name as u64)) {
                exports.insert(name);
            }
        }
    }
    if !android_note {
        return Err("libroblox.so has no Android identity note".to_string());
    }
    for required in REQUIRED_EXPORTS {
        if !exports.contains(*required) {
            return Err(format!("libroblox.so is missing required export: {required}"));
        }
    }
    let build_id = read_elf_build_id(path)?;
    if build_id.len() != 40 {
        return Err("libroblox.so Build ID is not 20 bytes".to_string());
    }
    Ok(build_id)
}

// ------------------------------------------------------------ prepare --

#[derive(Clone, Debug, Default)]
pub struct PreparedOutcome {
    pub directory: String,
    pub payload_id: String,
    pub version_name: String,
    pub version_code: u64,
    pub build_id: String,
    pub error: String,
}

#[allow(clippy::too_many_arguments)]
pub fn prepare_payload_from_archives(
    archives: &[PathBuf],
    expected: &ExpectedIdentity,
    signing_trust_manifest: &Path,
    workspace: &Path,
    source: &str,
    guest_abi: &str,
    guest_split_name: &str,
    guest_split_file: &str,
    guest_split_hash_key: &str,
    guest_lib_prefix: &str,
    guest_machine: u16,
    list: Option<ListEntriesFn>,
    list_ctx: *mut std::ffi::c_void,
    read: Option<ReadEntryFn>,
    read_ctx: *mut std::ffi::c_void,
    extract: Option<ExtractEntryFn>,
    extract_ctx: *mut std::ffi::c_void,
    parse_manifest_cb: Option<ParseManifestFn>,
    manifest_ctx: *mut std::ffi::c_void,
    verify_sig: Option<VerifySigFn>,
    verify_sig_ctx: *mut std::ffi::c_void,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    extract_prefix: Option<ExtractPrefixFn>,
    extract_prefix_ctx: *mut std::ffi::c_void,
) -> PreparedOutcome {
    let mut result = PreparedOutcome::default();
    if archives.is_empty() {
        result.error = "provider returned no archives".to_string();
        return result;
    }
    if std::fs::create_dir_all(workspace).is_err()
        || std::fs::read_dir(workspace).map(|mut d| d.next().is_some()).unwrap_or(true)
    {
        result.error = "payload preparation workspace must be empty".to_string();
        return result;
    }
    let guest_lib_entry = format!("{guest_lib_prefix}{guest_abi}/libroblox.so");
    let candidates_paths = match collect_candidates(
        archives,
        &workspace.join("candidates"),
        &guest_lib_entry,
        list,
        list_ctx,
        extract,
        extract_ctx,
    ) {
        Ok(p) => p,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let candidates = match inspect_candidates(
        &candidates_paths,
        expected,
        &guest_lib_entry,
        list,
        list_ctx,
        read,
        read_ctx,
        parse_manifest_cb,
        manifest_ctx,
    ) {
        Ok(c) => c,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let base = candidates
        .iter()
        .find(|c| c.identity.split_name.is_empty() && c.has_assets);
    let split = candidates.iter().find(|c| {
        c.has_guest_library
            && (c.identity.split_name == guest_split_name || c.identity.split_name.is_empty())
    });
    let (Some(base), Some(split)) = (base, split) else {
        result.error =
            format!("no matching Roblox base and {guest_abi} APK pair was found");
        return result;
    };
    let trusted = match trusted_certificates(signing_trust_manifest) {
        Ok(t) => t,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let accepted = match common_trusted_certificates(
        &base.path,
        &split.path,
        &trusted,
        guest_abi,
        verify_sig,
        verify_sig_ctx,
    ) {
        Ok(a) => a,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let prepared = workspace.join("prepared");
    let sober_apk = prepared.join("sober_apk");
    if std::fs::create_dir_all(&sober_apk).is_err() {
        result.error = "cannot create prepared payload".to_string();
        return result;
    }
    if let Err(e) = copy_regular(&base.path, &sober_apk.join("base.apk")) {
        result.error = e;
        return result;
    }
    if let Err(e) = copy_regular(&split.path, &sober_apk.join(guest_split_file)) {
        result.error = e;
        return result;
    }
    if let Err(e) = extract_entry(
        extract,
        extract_ctx,
        &split.path,
        &guest_lib_entry,
        &prepared.join("libroblox.so"),
        MAX_APK_BYTES,
    ) {
        result.error = e;
        return result;
    }
    let webrtc_entry = format!("{guest_lib_prefix}{guest_abi}/librobloxwebrtc.so");
    let split_entries = match list_entries(list, list_ctx, &split.path) {
        Ok(entries) => entries,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let has_webrtc = split_entries.iter().any(|e| e.name == webrtc_entry);
    if has_webrtc {
        if let Err(e) = extract_entry(
            extract,
            extract_ctx,
            &split.path,
            &webrtc_entry,
            &prepared.join("librobloxwebrtc.so"),
            MAX_APK_BYTES,
        ) {
            result.error = e;
            return result;
        }
    }
    let asset_count = extract_zip_prefix(
        extract_prefix,
        extract_prefix_ctx,
        &base.path,
        "assets/",
        &prepared.join("assets"),
        MAX_ASSET_BYTES,
    );
    let asset_count = match asset_count {
        Ok(0) => {
            result.error = "base APK contains no assets".to_string();
            return result;
        }
        Ok(n) => n,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let _ = asset_count;
    let build_id = match validate_elf(&prepared.join("libroblox.so"), guest_machine, guest_abi) {
        Ok(id) => id,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    if let Some(expected_id) = &expected.exact_build_id {
        if build_id != *expected_id {
            result.error = "downloaded Roblox Build ID is not exact-supported".to_string();
            return result;
        }
    }
    let (asset_tree_hash, asset_count_verified) = match hash_asset_tree(&prepared.join("assets")) {
        Ok(v) => v,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let mut hash_error = String::new();
    let mut hash_one = |path: &Path| -> String {
        match hash_regular_file(path) {
            Ok(h) => h,
            Err(e) => {
                if hash_error.is_empty() {
                    hash_error = e;
                }
                String::new()
            }
        }
    };
    let library_hash = hash_one(&prepared.join("libroblox.so"));
    let base_hash = hash_one(&sober_apk.join("base.apk"));
    let split_hash = hash_one(&sober_apk.join(guest_split_file));
    let webrtc_hash = if has_webrtc {
        hash_one(&prepared.join("librobloxwebrtc.so"))
    } else {
        String::new()
    };
    if !hash_error.is_empty() {
        result.error = hash_error;
        return result;
    }
    let mut metadata = serde_json::json!({
        "schema_version": 1,
        "package": "com.roblox.client",
        "version_name": expected.version_name,
        "version_code": expected.version_code,
        "abi": guest_abi,
        "elf_build_id": build_id,
        "sha256": {
            "libroblox": library_hash,
            "base_apk": base_hash,
            guest_split_hash_key: split_hash,
        },
        "signing_certificates_sha256": accepted,
        "assets": {
            "file_count": asset_count_verified,
            "sha256_tree": asset_tree_hash,
        },
        "source": source,
        "imported_at": utc_timestamp_now(),
        "compatibility_status": if expected.exact_build_id.is_some() {
            "exact-supported"
        } else {
            "verified-candidate"
        },
        "apk_layout": if base.path == split.path { "monolithic" } else { "split" },
    });
    if has_webrtc {
        metadata["sha256"]["librobloxwebrtc"] = serde_json::json!(webrtc_hash);
    }
    let mut metadata_text = serde_json::to_string_pretty(&metadata).unwrap_or_default();
    metadata_text.push('\n');
    if let Err(e) = write_private_file(&prepared.join("roblox_payload.json"), metadata_text.as_bytes()) {
        result.error = e;
        return result;
    }
    let verified = callback_json(inspect, |f| {
        let cs = cpath(&prepared);
        unsafe { f(cs.as_ptr(), inspect_ctx) }
    });
    let expected_id = format!("{}-{build_id}", expected.version_code);
    let verified_error = verified.get("error").and_then(|v| v.as_str()).unwrap_or("");
    let verified_id = verified.get("payload_id").and_then(|v| v.as_str()).unwrap_or("");
    if !verified_error.is_empty() || verified_id != expected_id {
        result.error = if verified_error.is_empty() {
            "prepared payload identity changed".to_string()
        } else {
            verified_error.to_string()
        };
        return result;
    }
    result.directory = prepared.display().to_string();
    result.payload_id = expected_id;
    result.version_name = expected.version_name.clone();
    result.version_code = expected.version_code;
    result.build_id = build_id;
    result
}

fn extract_zip_prefix(
    f: Option<ExtractPrefixFn>,
    ctx: *mut std::ffi::c_void,
    archive: &Path,
    prefix: &str,
    destination: &Path,
    maximum_total: u64,
) -> Result<usize, String> {
    let Some(f) = f else {
        return Err("cannot create extracted ZIP directory".to_string());
    };
    let archive_cs = cpath(archive);
    let prefix_cs = CString::new(prefix).unwrap_or_default();
    let dest_cs = cpath(destination);
    let mut files: usize = 0;
    let raw = unsafe {
        f(
            archive_cs.as_ptr(),
            prefix_cs.as_ptr(),
            dest_cs.as_ptr(),
            maximum_total,
            &mut files,
            ctx,
        )
    };
    let error = if raw.is_null() {
        String::new()
    } else {
        let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
        unsafe {
            let _ = CString::from_raw(raw);
        }
        text
    };
    if error.is_empty() {
        Ok(files)
    } else {
        Err(error)
    }
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ab_prepare(
    input_json: *const c_char,
    list_addr: usize,
    list_ctx: *mut std::ffi::c_void,
    read_addr: usize,
    read_ctx: *mut std::ffi::c_void,
    extract_addr: usize,
    extract_ctx: *mut std::ffi::c_void,
    prefix_addr: usize,
    prefix_ctx: *mut std::ffi::c_void,
    manifest_addr: usize,
    manifest_ctx: *mut std::ffi::c_void,
    verifysig_addr: usize,
    verifysig_ctx: *mut std::ffi::c_void,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let paths: Vec<PathBuf> = input
        .get("archives")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(PathBuf::from))
                .collect()
        })
        .unwrap_or_default();
    let expected = ExpectedIdentity {
        version_name: input
            .get("expected")
            .and_then(|e| e.get("version_name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        version_code: input
            .get("expected")
            .and_then(|e| e.get("version_code"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        exact_build_id: input
            .get("expected")
            .and_then(|e| e.get("exact_build_id"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    };
    let get_path = |k: &str| {
        PathBuf::from(input.get(k).and_then(|v| v.as_str()).unwrap_or(""))
    };
    let get_str = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let outcome = prepare_payload_from_archives(
        &paths,
        &expected,
        &get_path("signing_trust_manifest"),
        &get_path("workspace"),
        &get_str("source"),
        &get_str("guest_abi"),
        &get_str("guest_split_name"),
        &get_str("guest_split_file"),
        &get_str("guest_split_hash_key"),
        &get_str("guest_lib_prefix"),
        input.get("guest_machine").and_then(|v| v.as_u64()).unwrap_or(62) as u16,
        fn_from_addr(list_addr),
        list_ctx,
        fn_from_addr(read_addr),
        read_ctx,
        fn_from_addr(extract_addr),
        extract_ctx,
        fn_from_addr(manifest_addr),
        manifest_ctx,
        fn_from_addr(verifysig_addr),
        verifysig_ctx,
        fn_from_addr(inspect_addr),
        inspect_ctx,
        fn_from_addr(prefix_addr),
        prefix_ctx,
    );
    let doc = serde_json::json!({
        "error": outcome.error,
        "directory": outcome.directory,
        "payload_id": outcome.payload_id,
        "version_name": outcome.version_name,
        "version_code": outcome.version_code,
        "build_id": outcome.build_id,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

fn fn_from_addr<T>(addr: usize) -> Option<T>
where
    T: Copy,
{
    if addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&addr) })
    }
}

#[no_mangle]
pub extern "C" fn melon_ab_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;

    extern "C" {
        fn malloc(size: usize) -> *mut std::ffi::c_void;
        fn free(p: *mut std::ffi::c_void);
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-ab-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        for (name, data) in entries {
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            if name.ends_with('/') {
                writer.add_directory(*name, options).unwrap();
            } else {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
        }
        writer.finish().unwrap();
    }

    fn build_elf(machine: u16, exports: &[&str], build_id_byte: u8) -> Vec<u8> {
        // Sections: 0 null, 1 .note.android.ident, 2 .dynsym, 3 .dynstr,
        // 4 .note.gnu.build-id, 5 .shstrtab
        let mut dynstr: Vec<u8> = vec![0];
        let mut name_offsets: Vec<u32> = Vec::new();
        for name in exports {
            name_offsets.push(dynstr.len() as u32);
            dynstr.extend_from_slice(name.as_bytes());
            dynstr.push(0);
        }
        let mut dynsym: Vec<u8> = vec![0u8; 24]; // null symbol
        for off in &name_offsets {
            let mut sym = vec![0u8; 24];
            sym[0..4].copy_from_slice(&off.to_le_bytes());
            sym[6..8].copy_from_slice(&1u16.to_le_bytes()); // st_shndx=1 (defined)
            dynsym.extend_from_slice(&sym);
        }
        let mut android_note = Vec::new();
        android_note.extend_from_slice(&0u32.to_le_bytes()); // namesz
        android_note.extend_from_slice(&0u32.to_le_bytes()); // descsz
        android_note.extend_from_slice(&0u32.to_le_bytes()); // type
        let mut build_note = Vec::new();
        build_note.extend_from_slice(&4u32.to_le_bytes());
        build_note.extend_from_slice(&20u32.to_le_bytes());
        build_note.extend_from_slice(&3u32.to_le_bytes());
        build_note.extend_from_slice(b"GNU\0");
        build_note.extend_from_slice(&[build_id_byte; 20]);
        let shstrtab = b"\0.note.android.ident\0.dynsym\0.dynstr\0.note.gnu.build-id\0.shstrtab\0";
        let name_at = |needle: &str| -> u32 {
            shstrtab.windows(needle.len()).position(|w| w == needle.as_bytes()).unwrap() as u32
        };

        let ehdr_size = 64usize;
        let android_off = ehdr_size;
        let dynsym_off = android_off + android_note.len();
        let dynstr_off = dynsym_off + dynsym.len();
        let build_off = dynstr_off + dynstr.len();
        let shstr_off = build_off + build_note.len();
        let shoff = shstr_off + shstrtab.len();
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"\x7fELF");
        out.push(2); // 64-bit
        out.push(1); // LE
        out.push(1);
        out.push(0);
        out.extend_from_slice(&[0u8; 8]);
        out.extend_from_slice(&3u16.to_le_bytes()); // ET_DYN
        out.extend_from_slice(&machine.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes()); // entry
        out.extend_from_slice(&0u64.to_le_bytes()); // phoff
        out.extend_from_slice(&(shoff as u64).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // flags
        out.extend_from_slice(&64u16.to_le_bytes()); // ehsize
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&64u16.to_le_bytes()); // shentsize
        out.extend_from_slice(&6u16.to_le_bytes()); // shnum
        out.extend_from_slice(&5u16.to_le_bytes()); // shstrndx
        assert_eq!(out.len(), ehdr_size);
        out.extend_from_slice(&android_note);
        out.extend_from_slice(&dynsym);
        out.extend_from_slice(&dynstr);
        out.extend_from_slice(&build_note);
        out.extend_from_slice(shstrtab);
        assert_eq!(out.len(), shoff);
        let sh = |name: u32, ty: u32, offset: u64, size: u64, link: u32, entsize: u64| -> Vec<u8> {
            let mut s = Vec::new();
            s.extend_from_slice(&name.to_le_bytes());
            s.extend_from_slice(&ty.to_le_bytes());
            s.extend_from_slice(&0u64.to_le_bytes());
            s.extend_from_slice(&0u64.to_le_bytes());
            s.extend_from_slice(&offset.to_le_bytes());
            s.extend_from_slice(&size.to_le_bytes());
            s.extend_from_slice(&link.to_le_bytes());
            s.extend_from_slice(&0u32.to_le_bytes());
            s.extend_from_slice(&1u64.to_le_bytes());
            s.extend_from_slice(&entsize.to_le_bytes());
            s
        };
        out.extend_from_slice(&sh(0, 0, 0, 0, 0, 0));
        out.extend_from_slice(&sh(name_at(".note.android.ident"), 7, android_off as u64, android_note.len() as u64, 0, 0));
        out.extend_from_slice(&sh(name_at(".dynsym"), 11, dynsym_off as u64, dynsym.len() as u64, 3, 24));
        out.extend_from_slice(&sh(name_at(".dynstr"), 3, dynstr_off as u64, dynstr.len() as u64, 0, 0));
        out.extend_from_slice(&sh(name_at(".note.gnu.build-id"), 7, build_off as u64, build_note.len() as u64, 0, 0));
        out.extend_from_slice(&sh(name_at(".shstrtab"), 3, shstr_off as u64, shstrtab.len() as u64, 0, 0));
        out
    }

    fn all_exports() -> Vec<&'static str> {
        REQUIRED_EXPORTS.to_vec()
    }

    #[test]
    fn elf_validation() {
        let dir = temp_root("elf");
        let good = dir.join("libroblox.so");
        std::fs::write(&good, build_elf(62, &all_exports(), 0xab)).unwrap();
        let id = validate_elf(&good, 62, "x86_64").unwrap();
        assert_eq!(id, "ab".repeat(20));
        // Wrong machine.
        let wrong = dir.join("wrong.so");
        std::fs::write(&wrong, build_elf(183, &all_exports(), 0xab)).unwrap();
        assert_eq!(
            validate_elf(&wrong, 62, "x86_64").unwrap_err(),
            "libroblox.so is not a x86_64 ELF"
        );
        // Missing one export.
        let missing = dir.join("missing.so");
        let mut exports = all_exports();
        exports.retain(|e| *e != "JNI_OnLoad");
        std::fs::write(&missing, build_elf(62, &exports, 0xab)).unwrap();
        assert_eq!(
            validate_elf(&missing, 62, "x86_64").unwrap_err(),
            "libroblox.so is missing required export: JNI_OnLoad"
        );
        // Not ELF at all.
        let text = dir.join("text.so");
        std::fs::write(&text, b"hello").unwrap();
        assert_eq!(
            validate_elf(&text, 62, "x86_64").unwrap_err(),
            "extracted libroblox.so is not ELF"
        );
    }

    // ----- fake callbacks backed by the real zip crate -----

    unsafe extern "C" fn fake_list(path: *const c_char, _ctx: *mut std::ffi::c_void) -> *mut c_char {
        let p = unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string();
        let file = match std::fs::File::open(&p) {
            Ok(f) => f,
            Err(_) => {
                let doc = serde_json::json!({"error": format!("ZIP archive is not a regular file: {p}"), "entries": []});
                return CString::new(doc.to_string()).unwrap().into_raw();
            }
        };
        let mut archive = match zip::ZipArchive::new(file) {
            Ok(a) => a,
            Err(_) => {
                let doc = serde_json::json!({"error": format!("cannot open ZIP archive: {p}"), "entries": []});
                return CString::new(doc.to_string()).unwrap().into_raw();
            }
        };
        let mut items = Vec::new();
        for i in 0..archive.len() {
            if let Ok(entry) = archive.by_index(i) {
                items.push(serde_json::json!({
                    "name": String::from_utf8_lossy(entry.name_raw()).to_string(),
                    "uncompressed_size": entry.size(),
                    "directory": entry.is_dir(),
                    "symbolic_link": entry.unix_mode().map(|m| m & 0o170000 == 0o120000).unwrap_or(false),
                }));
            }
        }
        let doc = serde_json::json!({"error": "", "entries": items});
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    unsafe extern "C" fn fake_read(
        archive_path: *const c_char,
        entry: *const c_char,
        maximum: u64,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
        _ctx: *mut std::ffi::c_void,
    ) -> i32 {
        let p = unsafe { CStr::from_ptr(archive_path) }.to_string_lossy().to_string();
        let name = unsafe { CStr::from_ptr(entry) }.to_string_lossy().to_string();
        let Ok(file) = std::fs::File::open(&p) else { return 0 };
        let Ok(mut archive) = zip::ZipArchive::new(file) else { return 0 };
        for i in 0..archive.len() {
            let Ok(mut entry_file) = archive.by_index(i) else { continue };
            if entry_file.name_raw() == name.as_bytes() {
                let mut data = Vec::new();
                if entry_file.read_to_end(&mut data).is_err() || data.len() as u64 > maximum {
                    return 0;
                }
                let raw = unsafe { malloc(data.len().max(1)) } as *mut u8;
                if raw.is_null() {
                    return 0;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), raw, data.len());
                    *out_ptr = raw;
                    *out_len = data.len();
                }
                return 1;
            }
        }
        0
    }

    unsafe extern "C" fn fake_extract(
        archive_path: *const c_char,
        entry: *const c_char,
        destination: *const c_char,
        maximum: u64,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let p = unsafe { CStr::from_ptr(archive_path) }.to_string_lossy().to_string();
        let name = unsafe { CStr::from_ptr(entry) }.to_string_lossy().to_string();
        let dest = unsafe { CStr::from_ptr(destination) }.to_string_lossy().to_string();
        let err = (|| -> Result<(), String> {
            let file = std::fs::File::open(&p).map_err(|_| "cannot open ZIP archive".to_string())?;
            let mut archive = zip::ZipArchive::new(file).map_err(|_| "cannot open ZIP archive".to_string())?;
            for i in 0..archive.len() {
                let mut entry_file = archive.by_index(i).map_err(|_| "cannot open compressed ZIP entry".to_string())?;
                if entry_file.name_raw() == name.as_bytes() {
                    if entry_file.is_dir() || entry_file.size() > maximum {
                        return Err("ZIP entry is invalid or too large".to_string());
                    }
                    let mut data = Vec::new();
                    entry_file.read_to_end(&mut data).map_err(|_| "cannot decompress ZIP entry".to_string())?;
                    if let Some(parent) = Path::new(&dest).parent() {
                        std::fs::create_dir_all(parent).map_err(|_| "cannot create extracted ZIP entry".to_string())?;
                    }
                    std::fs::write(&dest, &data).map_err(|_| "cannot create extracted ZIP entry".to_string())?;
                    return Ok(());
                }
            }
            Err(format!("ZIP entry is missing: {name}"))
        })();
        CString::new(err.err().unwrap_or_default()).unwrap().into_raw()
    }

    unsafe extern "C" fn fake_extract_prefix(
        archive_path: *const c_char,
        prefix: *const c_char,
        destination: *const c_char,
        maximum_total: u64,
        files_out: *mut usize,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let p = unsafe { CStr::from_ptr(archive_path) }.to_string_lossy().to_string();
        let prefix_s = unsafe { CStr::from_ptr(prefix) }.to_string_lossy().to_string();
        let dest = unsafe { CStr::from_ptr(destination) }.to_string_lossy().to_string();
        let result = (|| -> Result<usize, String> {
            let file = std::fs::File::open(&p).map_err(|_| "cannot open ZIP archive".to_string())?;
            let mut archive = zip::ZipArchive::new(file).map_err(|_| "cannot open ZIP archive".to_string())?;
            let mut files = 0usize;
            let mut total = 0u64;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|_| "cannot open compressed ZIP entry".to_string())?;
                let name = String::from_utf8_lossy(entry.name_raw()).to_string();
                if !name.starts_with(&prefix_s) {
                    continue;
                }
                let rel = &name[prefix_s.len()..];
                if rel.is_empty() {
                    continue;
                }
                if entry.size() > maximum_total || total > maximum_total - entry.size() {
                    return Err("ZIP prefix contains an unsafe or oversized entry".to_string());
                }
                let out = Path::new(&dest).join(rel);
                if entry.is_dir() {
                    std::fs::create_dir_all(&out).map_err(|_| "cannot create extracted ZIP directory".to_string())?;
                } else {
                    let mut data = Vec::new();
                    entry.read_to_end(&mut data).map_err(|_| "cannot decompress ZIP entry".to_string())?;
                    if let Some(parent) = out.parent() {
                        std::fs::create_dir_all(parent).map_err(|_| "cannot create extracted ZIP directory".to_string())?;
                    }
                    std::fs::write(&out, &data).map_err(|_| "cannot create extracted ZIP entry".to_string())?;
                    total += entry.size();
                    files += 1;
                }
            }
            Ok(files)
        })();
        match result {
            Ok(files) => {
                if !files_out.is_null() {
                    unsafe { *files_out = files };
                }
                CString::new("").unwrap().into_raw()
            }
            Err(e) => CString::new(e).unwrap().into_raw(),
        }
    }

    unsafe extern "C" fn fake_manifest(data: *const u8, len: usize, _ctx: *mut std::ffi::c_void) -> *mut c_char {
        let bytes = if data.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(data, len) } };
        let text = String::from_utf8_lossy(bytes).to_string();
        // Toy format used by fixtures: PKG=..;VER=..;CODE=..;SPLIT=..
        let get = |key: &str| -> String {
            for part in text.split(';') {
                if let Some(v) = part.strip_prefix(key) {
                    return v.to_string();
                }
            }
            String::new()
        };
        let doc = serde_json::json!({
            "error": "",
            "package_name": get("PKG="),
            "version_name": get("VER="),
            "split_name": get("SPLIT="),
            "version_code": get("CODE=").parse::<u64>().unwrap_or(0),
        });
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    unsafe extern "C" fn fake_verify_sig(path: *const c_char, _ctx: *mut std::ffi::c_void) -> *mut c_char {
        let p = unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string();
        let doc = if p.contains("badcert") {
            serde_json::json!({"error": "signature invalid", "certificates": []})
        } else {
            serde_json::json!({"error": "", "certificates": ["a".repeat(64)]})
        };
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    unsafe extern "C" fn fake_inspect_prepared(dir: *const c_char, _ctx: *mut std::ffi::c_void) -> *mut c_char {
        let d = unsafe { CStr::from_ptr(dir) }.to_string_lossy().to_string();
        let meta_path = Path::new(&d).join("roblox_payload.json");
        let Ok(text) = std::fs::read_to_string(&meta_path) else {
            let doc = serde_json::json!({"error": "payload metadata is unavailable"});
            return CString::new(doc.to_string()).unwrap().into_raw();
        };
        let meta: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        let code = meta.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0);
        let build = meta.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or("");
        let doc = serde_json::json!({
            "error": "", "payload_id": format!("{code}-{build}"),
            "version_name": meta.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
            "version_code": code, "build_id": build,
            "library_sha256": meta.pointer("/sha256/libroblox").and_then(|v| v.as_str()).unwrap_or(""),
            "base_apk_sha256": meta.pointer("/sha256/base_apk").and_then(|v| v.as_str()).unwrap_or(""),
            "split_apk_sha256": meta.pointer("/sha256/x86_64_split_apk").and_then(|v| v.as_str()).unwrap_or(""),
            "webrtc_library_sha256": meta.pointer("/sha256/librobloxwebrtc").and_then(|v| v.as_str()).unwrap_or(""),
            "asset_tree_sha256": meta.pointer("/assets/sha256_tree").and_then(|v| v.as_str()).unwrap_or(""),
            "asset_file_count": meta.pointer("/assets/file_count").and_then(|v| v.as_u64()).unwrap_or(0),
        });
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    fn prepare_with_fakes(
        dir: &Path,
        archives: &[PathBuf],
        expected: &ExpectedIdentity,
        trusted_cert: &str,
    ) -> PreparedOutcome {
        let trust = dir.join("trust.json");
        std::fs::write(&trust, serde_json::json!({
            "schema_version": 1, "package": "com.roblox.client",
            "trusted_sha256": [trusted_cert]
        }).to_string()).unwrap();
        let workspace = dir.join("workspace");
        prepare_payload_from_archives(
            archives,
            expected,
            &trust,
            &workspace,
            "fake-source",
            "x86_64",
            "config.x86_64",
            "split_config.x86_64.apk",
            "x86_64_split_apk",
            "lib/",
            62,
            Some(fake_list),
            std::ptr::null_mut(),
            Some(fake_read),
            std::ptr::null_mut(),
            Some(fake_extract),
            std::ptr::null_mut(),
            Some(fake_manifest),
            std::ptr::null_mut(),
            Some(fake_verify_sig),
            std::ptr::null_mut(),
            Some(fake_inspect_prepared),
            std::ptr::null_mut(),
            Some(fake_extract_prefix),
            std::ptr::null_mut(),
        )
    }

    fn cert_sha() -> String { "a".repeat(64) }

    #[test]
    fn prepare_monolithic() {
        let dir = temp_root("mono");
        let elf = build_elf(62, &all_exports(), 0xab);
        let apk = dir.join("base.apk");
        make_zip(&apk, &[
            ("AndroidManifest.xml", b"PKG=com.roblox.client;VER=2.7;CODE=7;SPLIT="),
            ("assets/a.txt", b"asset-a"),
            ("lib/x86_64/libroblox.so", &elf),
        ]);
        let expected = ExpectedIdentity { version_name: "2.7".into(), version_code: 7, exact_build_id: None };
        let r = prepare_with_fakes(&dir, &[apk], &expected, &cert_sha());
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.build_id, "ab".repeat(20));
        assert_eq!(r.payload_id, format!("7-{}", "ab".repeat(20)));
        let prepared = PathBuf::from(&r.directory);
        assert!(prepared.join("libroblox.so").exists());
        assert!(prepared.join("sober_apk/base.apk").exists());
        assert!(prepared.join("sober_apk/split_config.x86_64.apk").exists());
        assert!(prepared.join("assets/a.txt").exists());
        let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(prepared.join("roblox_payload.json")).unwrap()).unwrap();
        assert_eq!(meta["apk_layout"], "monolithic");
        assert_eq!(meta["compatibility_status"], "verified-candidate");
        assert_eq!(meta["assets"]["file_count"], 1);
    }

    #[test]
    fn prepare_split_pair_and_mismatch() {
        let dir = temp_root("split");
        let elf = build_elf(62, &all_exports(), 0xcd);
        let base = dir.join("base.apk");
        make_zip(&base, &[
            ("AndroidManifest.xml", b"PKG=com.roblox.client;VER=2.7;CODE=7;SPLIT="),
            ("assets/a.txt", b"asset-a"),
        ]);
        let split = dir.join("split.apk");
        make_zip(&split, &[
            ("AndroidManifest.xml", b"PKG=com.roblox.client;VER=2.7;CODE=7;SPLIT=config.x86_64"),
            ("lib/x86_64/libroblox.so", &elf),
            ("lib/x86_64/librobloxwebrtc.so", b"webrtc-lib"),
        ]);
        let expected = ExpectedIdentity { version_name: "2.7".into(), version_code: 7, exact_build_id: None };
        let r = prepare_with_fakes(&dir, &[base.clone(), split.clone()], &expected, &cert_sha());
        assert!(r.error.is_empty(), "{}", r.error);
        let prepared = PathBuf::from(&r.directory);
        assert!(prepared.join("librobloxwebrtc.so").exists());
        let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(prepared.join("roblox_payload.json")).unwrap()).unwrap();
        assert_eq!(meta["apk_layout"], "split");
        assert!(meta["sha256"].get("librobloxwebrtc").is_some());
        // Identity mismatch: wrong expected code.
        let dir2 = temp_root("split-mismatch");
        let expected = ExpectedIdentity { version_name: "2.7".into(), version_code: 999, exact_build_id: None };
        let r = prepare_with_fakes(&dir2, &[base, split], &expected, &cert_sha());
        assert_eq!(r.error, "no APK matches the requested Roblox version");
    }

    #[test]
    fn prepare_guards() {
        let dir = temp_root("guards");
        let expected = ExpectedIdentity { version_name: "2.7".into(), version_code: 7, exact_build_id: None };
        // No archives.
        let r = prepare_with_fakes(&dir, &[], &expected, &cert_sha());
        assert_eq!(r.error, "provider returned no archives");
        // Non-empty workspace.
        let busy = dir.join("base.apk");
        make_zip(&busy, &[("AndroidManifest.xml", b"PKG=com.roblox.client;VER=2.7;CODE=7;SPLIT=")]);
        let dir2 = temp_root("guards2");
        std::fs::create_dir_all(dir2.join("workspace")).unwrap();
        std::fs::write(dir2.join("workspace/stale.txt"), b"x").unwrap();
        let trust = dir2.join("trust.json");
        std::fs::write(&trust, serde_json::json!({"schema_version":1,"package":"com.roblox.client","trusted_sha256":[cert_sha()]}).to_string()).unwrap();
        let r = prepare_payload_from_archives(
            &[busy], &expected, &trust, &dir2.join("workspace"), "src",
            "x86_64", "config.x86_64", "split_config.x86_64.apk", "x86_64_split_apk", "lib/", 62,
            Some(fake_list), std::ptr::null_mut(), Some(fake_read), std::ptr::null_mut(),
            Some(fake_extract), std::ptr::null_mut(), Some(fake_manifest), std::ptr::null_mut(),
            Some(fake_verify_sig), std::ptr::null_mut(), Some(fake_inspect_prepared), std::ptr::null_mut(),
            Some(fake_extract_prefix), std::ptr::null_mut(),
        );
        assert_eq!(r.error, "payload preparation workspace must be empty");
    }
}
