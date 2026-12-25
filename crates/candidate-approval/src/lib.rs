//! Candidate approval: build and validate the probation approval
//! artifacts (profile/compat copies, canary attestations, receipt)
//! binding a derived HostAbi profile to exact payload bytes.
//! Rust port of src/update/candidate_approval.cc with identical error
//! strings and artifact formats. ELF build-id reading is native
//! (section/note walk), replacing libelf.

use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_APPROVAL_BYTES: u64 = 1024 * 1024;
const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn is_lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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

fn hash_text(text: &[u8], max_hex_chars: usize) -> String {
    format_hex(&Sha256::digest(text), max_hex_chars)
}

fn hash_regular_file(path: &Path) -> Result<String, String> {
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

extern "C" {
    fn geteuid() -> u32;
    fn fchmod(fd: i32, mode: u32) -> i32;
    fn fsync(fd: i32) -> i32;
}

fn read_regular(path: &Path, require_immutable: bool) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => {
            return Err(format!(
                "cannot open approval artifact: {}",
                path.display()
            ))
        }
    };
    let perm_error = "approval artifact ownership or permissions are invalid".to_string();
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(_) => return Err(perm_error),
    };
    let mode = meta.mode();
    if !meta.is_file()
        || meta.uid() != unsafe { geteuid() }
        || meta.len() > MAX_APPROVAL_BYTES
        || mode & 0o022 != 0
        || (require_immutable && mode & 0o200 != 0)
    {
        return Err(perm_error);
    }
    let mut contents = vec![0u8; meta.len() as usize];
    let mut offset = 0;
    while offset < contents.len() {
        match file.read(&mut contents[offset..]) {
            Ok(0) => return Err("cannot read approval artifact".to_string()),
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("cannot read approval artifact".to_string()),
        }
    }
    Ok(String::from_utf8_lossy(&contents).to_string())
}

fn parse_json_object(contents: &str) -> Result<serde_json::Value, String> {
    let document: serde_json::Value = serde_json::from_str(contents).unwrap_or(serde_json::Value::Null);
    if !document.is_object() {
        return Err("approval artifact is not a JSON object".to_string());
    }
    Ok(document)
}

fn steady_nanos() -> i64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as i64
}

fn write_exclusive(path: &Path, contents: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|_| "cannot create approval artifact directory".to_string())?;
        }
    }
    if path.exists() {
        match read_regular(path, mode == 0o444) {
            Ok(existing) if existing.as_bytes() == contents => return Ok(()),
            _ => return Err("immutable approval generation collision".to_string()),
        }
    }
    let parent = path.parent().unwrap_or(Path::new(""));
    let temporary = parent.join(format!(
        ".approval-{}-{}",
        std::process::id(),
        steady_nanos()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW | O_CLOEXEC)
        .mode(0o600);
    let mut file = match opts.open(&temporary) {
        Ok(f) => f,
        Err(_) => return Err("cannot create approval artifact".to_string()),
    };
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    let mut offset = 0;
    let mut write_failed = false;
    while offset < contents.len() {
        match file.write(&contents[offset..]) {
            Ok(0) => {
                write_failed = true;
                break;
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                write_failed = true;
                break;
            }
        }
    }
    if write_failed {
        drop(file);
        let _ = std::fs::remove_file(&temporary);
        return Err("cannot write approval artifact".to_string());
    }
    let locked = unsafe { fchmod(fd, mode) } == 0 && unsafe { fsync(fd) } == 0;
    drop(file);
    if !locked {
        let _ = std::fs::remove_file(&temporary);
        return Err("cannot make approval artifact immutable".to_string());
    }
    std::fs::rename(&temporary, path)
        .map_err(|_| "cannot publish approval artifact".to_string())?;
    Ok(())
}

fn copy_immutable(source: &Path, destination: &Path) -> Result<(), String> {
    let contents = read_regular(source, false)?;
    write_exclusive(destination, contents.as_bytes(), 0o444)
}

fn utc_timestamp(epoch_secs: i64) -> String {
    // Civil-from-days algorithm (Howard Hinnant), UTC.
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

fn extract_generation(relative: &str, directory: &str, payload_id: &str, suffix: &str) -> Option<String> {
    let prefix = format!("{directory}/{payload_id}-");
    if relative.len() != prefix.len() + 40 + suffix.len()
        || !relative.starts_with(&prefix)
        || !relative.ends_with(suffix)
    {
        return None;
    }
    let generation = &relative[prefix.len()..prefix.len() + 40];
    if is_lower_hex(generation, 40) {
        Some(generation.to_string())
    } else {
        None
    }
}

fn validate_relative_approval_path(
    root: &Path,
    path: &Path,
    directory: &str,
    payload_id: &str,
    generation: &str,
) -> Result<PathBuf, String> {
    let expected = Path::new(directory).join(format!("{payload_id}-{generation}.json"));
    if path.is_absolute() || *path != expected {
        return Err("approval reference is outside its generated directory".to_string());
    }
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|_| "approval store root cannot be resolved safely".to_string())?;
    let canonical = std::fs::canonicalize(root.join(path))
        .map_err(|_| "approval reference cannot be resolved safely".to_string())?;
    if canonical.parent() != Some(canonical_root.join(directory).as_path())
        || canonical.file_name() != path.file_name()
    {
        return Err("approval reference cannot be resolved safely".to_string());
    }
    Ok(canonical)
}

// ------------------------------------------------------------ ELF build-id --

pub fn read_elf_build_id(path: &Path) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("ELF path is empty".to_string());
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            return Err(format!(
                "open({}): {}",
                path.display(),
                errno_text(&e)
            ))
        }
    };
    let not_elf = || format!("{} is not an ELF object", path.display());
    if bytes.len() < 16 || &bytes[..4] != b"\x7fELF" {
        return Err(not_elf());
    }
    let is_64 = bytes[4] == 2;
    let little = bytes[5] != 2; // EI_DATA: 1=LE, 2=BE
    let u16_at = |off: usize| -> Option<u16> {
        let s = bytes.get(off..off + 2)?;
        Some(if little {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let u32_at = |off: usize| -> Option<u32> {
        let s = bytes.get(off..off + 4)?;
        Some(if little {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };
    let u64_at = |off: usize| -> Option<u64> {
        let s = bytes.get(off..off + 8)?;
        Some(if little {
            u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        } else {
            u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        })
    };
    // Section header table location differs by class.
    let (shoff, shentsize, shnum) = if is_64 {
        (
            u64_at(40).ok_or_else(not_elf)? as usize,
            u16_at(58).ok_or_else(not_elf)? as usize,
            u16_at(60).ok_or_else(not_elf)? as usize,
        )
    } else {
        (
            u32_at(32).ok_or_else(not_elf)? as usize,
            u16_at(46).ok_or_else(not_elf)? as usize,
            u16_at(48).ok_or_else(not_elf)? as usize,
        )
    };
    if shoff == 0 || shentsize == 0 {
        return Err(format!("{} has no GNU build ID", path.display()));
    }
    let read_sh = |index: usize| -> Option<(u32, u64, u64)> {
        // (type, offset, size) for both classes.
        let base = shoff.checked_add(index.checked_mul(shentsize)?)?;
        if is_64 {
            Some((
                u32_at(base + 4)?,
                u64_at(base + 24)?,
                u64_at(base + 32)?,
            ))
        } else {
            Some((
                u32_at(base + 4)?,
                u32_at(base + 16)? as u64,
                u32_at(base + 20)? as u64,
            ))
        }
    };
    for index in 0..shnum {
        let Some((sh_type, sh_offset, sh_size)) = read_sh(index) else {
            continue;
        };
        if sh_type != 7 {
            continue; // SHT_NOTE
        }
        let start = sh_offset as usize;
        let end = start.saturating_add(sh_size as usize).min(bytes.len());
        let mut cursor = start;
        while cursor + 12 <= end {
            let (Some(namesz), Some(descsz), Some(note_type)) = (
                u32_at(cursor),
                u32_at(cursor + 4),
                u32_at(cursor + 8),
            ) else {
                break;
            };
            let name_start = cursor + 12;
            let desc_start = name_start + ((namesz as usize + 3) & !3);
            let desc_end = desc_start + descsz as usize;
            if desc_end > end {
                break;
            }
            let name = bytes.get(name_start..name_start + namesz as usize).unwrap_or(&[]);
            if note_type == 3 && name.starts_with(b"GNU") {
                let desc = &bytes[desc_start..desc_end];
                return Ok(format_hex(desc, 0));
            }
            cursor = desc_start + ((descsz as usize + 3) & !3);
        }
    }
    Err(format!("{} has no GNU build ID", path.display()))
}

// --------------------------------------------------------------- payload --

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PayloadInfo {
    pub payload_id: String,
    pub error: String,
    pub version_name: String,
    pub version_code: u64,
    pub build_id: String,
    pub library_sha256: String,
    pub base_apk_sha256: String,
    pub split_apk_sha256: String,
    pub webrtc_library_sha256: String,
    pub asset_tree_sha256: String,
    pub asset_file_count: u64,
}

impl PayloadInfo {
    pub fn from_json(v: &serde_json::Value) -> PayloadInfo {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        PayloadInfo {
            payload_id: s("payload_id"),
            error: s("error"),
            version_name: s("version_name"),
            version_code: v.get("version_code").and_then(|x| x.as_u64()).unwrap_or(0),
            build_id: s("build_id"),
            library_sha256: s("library_sha256"),
            base_apk_sha256: s("base_apk_sha256"),
            split_apk_sha256: s("split_apk_sha256"),
            webrtc_library_sha256: s("webrtc_library_sha256"),
            asset_tree_sha256: s("asset_tree_sha256"),
            asset_file_count: v.get("asset_file_count").and_then(|x| x.as_u64()).unwrap_or(0),
        }
    }
    pub fn valid(&self) -> bool {
        self.error.is_empty()
    }
}

pub fn payload_runtime_fingerprint(
    payload_directory: &Path,
    payload: &PayloadInfo,
    split_apk_hash_key: &str,
) -> Result<String, String> {
    if !payload.valid() || payload.payload_id.is_empty() {
        return Err("cannot fingerprint an invalid payload".to_string());
    }
    let metadata = hash_regular_file(&payload_directory.join("roblox_payload.json"))?;
    let evidence = format!(
        "payload_id={}\nmetadata={}\nlibroblox={}\nbase_apk={}\n{split_apk_hash_key}_split={}\nassets={}\n",
        payload.payload_id,
        metadata,
        payload.library_sha256,
        payload.base_apk_sha256,
        payload.split_apk_sha256,
        payload.asset_tree_sha256
    );
    Ok(hash_text(evidence.as_bytes(), 64))
}

fn validate_profile_binding(
    profile: &serde_json::Value,
    compatibility: &serde_json::Value,
    payload: &PayloadInfo,
) -> Result<(), String> {
    let binding_error = "derived approval profile is not bound to exact payload bytes".to_string();
    let field = |obj: &serde_json::Value, key: &str| -> String {
        obj.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    let entry_ok = profile.get("schema_version").and_then(|v| v.as_i64()) == Some(1)
        && field(profile, "payload_id") == payload.payload_id
        && field(profile, "payload_path") == format!("payloads/{}", payload.payload_id)
        && field(profile, "elf_build_id") == payload.build_id
        && field(profile, "payload_sha256") == payload.library_sha256
        && matches!(profile.get("profile"), Some(serde_json::Value::Object(_)))
        && field(profile.get("profile").unwrap_or(&serde_json::Value::Null), "elf_build_id")
            == payload.build_id
        && matches!(profile.get("reference"), Some(serde_json::Value::Object(_)));
    if !entry_ok || !compatibility.is_object() {
        return Err(binding_error);
    }
    let manifest_error =
        "candidate compatibility manifest is not exact probation metadata".to_string();
    if compatibility.get("schema_version").and_then(|v| v.as_i64()) != Some(1) {
        return Err(manifest_error);
    }
    let profiles = compatibility
        .get("profiles")
        .and_then(|v| v.as_array())
        .ok_or_else(|| manifest_error.clone())?;
    if profiles.len() != 1 {
        return Err(manifest_error);
    }
    let entry = &profiles[0];
    let entry_bool = |k: &str, default: bool| {
        entry.get(k).and_then(|v| v.as_bool()).unwrap_or(default)
    };
    if !entry.is_object()
        || field(entry, "version_name") != payload.version_name
        || entry.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0) != payload.version_code
        || field(entry, "elf_build_id") != payload.build_id
        || field(entry, "status") != "experimental"
        || !entry_bool("default_allowed", false)
        || entry_bool("allow_legacy_binary_patches", true)
        || !entry_bool("allow_host_abi_bridges", false)
        || !entry_bool("allow_host_constructor_replay", false)
    {
        return Err(manifest_error);
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct ApprovalOptions {
    pub store_root: PathBuf,
    pub payload_directory: PathBuf,
    pub profile: PathBuf,
    pub compatibility_manifest: PathBuf,
    pub runtime_binary: PathBuf,
    pub canary_logs: [PathBuf; 2],
}

#[derive(Clone, Debug, Default)]
pub struct ApprovalResult {
    pub generation: String,
    pub profile: String,
    pub compatibility_manifest: String,
    pub receipt: String,
    pub error: String,
}

pub fn create_candidate_approval(
    options: &ApprovalOptions,
    payload: &PayloadInfo,
    split_apk_hash_key: &str,
) -> ApprovalResult {
    let mut result = ApprovalResult::default();
    if !payload.valid()
        || payload.payload_id.is_empty()
        || options.payload_directory.file_name().map(|f| f.to_string_lossy().to_string())
            != Some(payload.payload_id.clone())
    {
        result.error = "candidate approval requires a preverified exact payload".to_string();
        return result;
    }
    if !options.canary_logs[0].as_os_str().is_empty()
        && options.canary_logs[0] == options.canary_logs[1]
    {
        result.error = "candidate approval requires two distinct canary logs".to_string();
        return result;
    }
    let profile_bytes = read_regular(&options.profile, false);
    let compatibility_bytes = read_regular(&options.compatibility_manifest, false);
    let (profile_bytes, compatibility_bytes) = match (profile_bytes, compatibility_bytes) {
        (Ok(p), Ok(c)) => (p, c),
        (Err(e), _) => {
            result.error = e;
            return result;
        }
        (Ok(_), Err(e)) => {
            result.error = e;
            return result;
        }
    };
    let profile_json = match parse_json_object(&profile_bytes) {
        Ok(v) => v,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let compatibility_json = match parse_json_object(&compatibility_bytes) {
        Ok(v) => v,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    if let Err(e) = validate_profile_binding(&profile_json, &compatibility_json, payload) {
        result.error = e;
        return result;
    }
    let profile_sha256 = hash_text(profile_bytes.as_bytes(), 64);
    let compatibility_sha256 = hash_text(compatibility_bytes.as_bytes(), 64);
    let runtime_sha256 = match hash_regular_file(&options.runtime_binary) {
        Ok(s) => s,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    let runtime_build_id = read_elf_build_id(&options.runtime_binary);
    let fingerprint = payload_runtime_fingerprint(
        &options.payload_directory,
        payload,
        split_apk_hash_key,
    );
    let (runtime_build_id, fingerprint) = match (runtime_build_id, fingerprint) {
        (Ok(id), Ok(fp)) => {
            if !is_lower_hex(&id, 40) {
                result.error = format!("{} has no GNU build ID", options.runtime_binary.display());
                return result;
            }
            (id, fp)
        }
        (Err(e), _) => {
            result.error = e;
            return result;
        }
        (Ok(_), Err(e)) => {
            result.error = e;
            return result;
        }
    };
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut successful_runs = 0;
    let mut attestations = [String::new(), String::new()];
    let mut attestation_hashes = [String::new(), String::new()];
    for index in 0..2 {
        let passed = !options.canary_logs[index].as_os_str().is_empty();
        let log_sha256 = if passed {
            match hash_regular_file(&options.canary_logs[index]) {
                Ok(s) => s,
                Err(e) => {
                    result.error = e;
                    return result;
                }
            }
        } else {
            String::new()
        };
        if passed {
            successful_runs += 1;
        }
        let run = index + 1;
        let run_id = format!(
            "{}-{}-{}-{}",
            payload.payload_id,
            run,
            epoch,
            std::process::id()
        );
        let attestation = serde_json::json!({
            "schema_version": 1,
            "status": if passed { "passed" } else { "not-passed" },
            "canary_tier": "C",
            "run": run,
            "run_id": run_id,
            "payload_id": payload.payload_id,
            "payload_fingerprint": fingerprint,
            "profile_sha256": profile_sha256,
            "compatibility_manifest_sha256": compatibility_sha256,
            "runtime_sha256": runtime_sha256,
            "runtime_build_id": runtime_build_id,
            "readiness_log_sha256": log_sha256,
        });
        let mut text = serde_json::to_string_pretty(&attestation).unwrap_or_default();
        text.push('\n');
        attestation_hashes[index] = hash_text(text.as_bytes(), 64);
        attestations[index] = text;
    }
    let generation_evidence = format!(
        "runtime_build_id={runtime_build_id}\npayload={fingerprint}\nprofile={profile_sha256}\ncompatibility={compatibility_sha256}\ncanary_1={}\ncanary_2={}\n",
        attestation_hashes[0], attestation_hashes[1]
    );
    result.generation = hash_text(generation_evidence.as_bytes(), 40);
    let stem = format!("{}-{}", payload.payload_id, result.generation);
    result.profile = options
        .store_root
        .join("host_abi_profiles")
        .join(format!("{stem}.json"))
        .display()
        .to_string();
    result.compatibility_manifest = options
        .store_root
        .join("compatibility_profiles")
        .join(format!("{stem}.json"))
        .display()
        .to_string();
    result.receipt = options
        .store_root
        .join("approvals")
        .join(format!("{stem}.json"))
        .display()
        .to_string();
    let attestation_paths = [
        options
            .store_root
            .join("approvals")
            .join(format!("{stem}.canary-1.json")),
        options
            .store_root
            .join("approvals")
            .join(format!("{stem}.canary-2.json")),
    ];
    let copies: Result<(), String> = (|| {
        copy_immutable(&options.profile, Path::new(&result.profile))?;
        copy_immutable(
            &options.compatibility_manifest,
            Path::new(&result.compatibility_manifest),
        )?;
        write_exclusive(&attestation_paths[0], attestations[0].as_bytes(), 0o444)?;
        write_exclusive(&attestation_paths[1], attestations[1].as_bytes(), 0o444)?;
        Ok(())
    })();
    if let Err(e) = copies {
        result.error = e;
        return result;
    }
    let canonical_library =
        match std::fs::canonicalize(options.payload_directory.join("libroblox.so")) {
            Ok(p) => p,
            Err(_) => {
                result.error = "cannot canonicalize approved payload library".to_string();
                return result;
            }
        };
    let receipt = serde_json::json!({
        "schema_version": 1,
        "status": "approved",
        "payload_id": payload.payload_id,
        "generation": result.generation,
        "payload_path": canonical_library.display().to_string(),
        "elf_build_id": payload.build_id,
        "payload_sha256": payload.library_sha256,
        "payload_fingerprint": fingerprint,
        "profile_sha256": profile_sha256,
        "compatibility_manifest_sha256": compatibility_sha256,
        "canary_runtime_sha256": runtime_sha256,
        "runtime_sha256": runtime_sha256,
        "runtime_build_id": runtime_build_id,
        "canary_tier": "C",
        "successful_runs": successful_runs,
        "canary_attestation_sha256": [attestation_hashes[0], attestation_hashes[1]],
        "approved_at": utc_timestamp(epoch),
    });
    let mut receipt_text = serde_json::to_string_pretty(&receipt).unwrap_or_default();
    receipt_text.push('\n');
    if let Err(e) = write_exclusive(Path::new(&result.receipt), receipt_text.as_bytes(), 0o444) {
        result.error = e;
    }
    result
}

pub fn validate_candidate_approval(
    store_root: &Path,
    activation_json: &str,
    payload: &PayloadInfo,
    split_apk_hash_key: &str,
) -> Result<ApprovalResult, String> {
    let activation = parse_json_object(activation_json)?;
    let field = |obj: &serde_json::Value, key: &str| -> String {
        obj.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    let approval_ref = field(&activation, "approval_path");
    let profile_ref = field(&activation, "host_abi_profile_path");
    let compatibility_ref = field(&activation, "compatibility_manifest_path");
    let generation = extract_generation(&approval_ref, "approvals", &payload.payload_id, ".json");
    let Some(generation) = generation else {
        return Err("approved payload manifest has invalid approval references".to_string());
    };
    if profile_ref != format!("host_abi_profiles/{}-{generation}.json", payload.payload_id)
        || compatibility_ref
            != format!("compatibility_profiles/{}-{generation}.json", payload.payload_id)
    {
        return Err("approved payload manifest has invalid approval references".to_string());
    }
    let mut approval = ApprovalResult {
        generation: generation.clone(),
        ..Default::default()
    };
    approval.receipt = validate_relative_approval_path(
        store_root,
        Path::new(&approval_ref),
        "approvals",
        &payload.payload_id,
        &generation,
    )?
    .display()
    .to_string();
    approval.profile = validate_relative_approval_path(
        store_root,
        Path::new(&profile_ref),
        "host_abi_profiles",
        &payload.payload_id,
        &generation,
    )?
    .display()
    .to_string();
    approval.compatibility_manifest = validate_relative_approval_path(
        store_root,
        Path::new(&compatibility_ref),
        "compatibility_profiles",
        &payload.payload_id,
        &generation,
    )?
    .display()
    .to_string();
    let receipt_bytes = read_regular(Path::new(&approval.receipt), true)?;
    let profile_bytes = read_regular(Path::new(&approval.profile), true)?;
    let compatibility_bytes = read_regular(Path::new(&approval.compatibility_manifest), true)?;
    let receipt = parse_json_object(&receipt_bytes)?;
    let profile = parse_json_object(&profile_bytes)?;
    let compatibility = parse_json_object(&compatibility_bytes)?;
    validate_profile_binding(&profile, &compatibility, payload)?;
    let fingerprint = payload_runtime_fingerprint(
        &store_root.join("payloads").join(&payload.payload_id),
        payload,
        split_apk_hash_key,
    )?;
    let profile_sha256 = hash_text(profile_bytes.as_bytes(), 64);
    let compatibility_sha256 = hash_text(compatibility_bytes.as_bytes(), 64);
    let canary_runtime_sha256 = field(&receipt, "canary_runtime_sha256");
    let runtime_sha256 = field(&receipt, "runtime_sha256");
    let runtime_build_id = field(&receipt, "runtime_build_id");
    let canonical_library = std::fs::canonicalize(
        store_root
            .join("payloads")
            .join(&payload.payload_id)
            .join("libroblox.so"),
    )
    .map_err(|_| "cannot canonicalize approved payload library".to_string())?;
    let receipt_ok = receipt.get("schema_version").and_then(|v| v.as_i64()) == Some(1)
        && field(&receipt, "status") == "approved"
        && field(&receipt, "payload_id") == payload.payload_id
        && field(&receipt, "generation") == generation
        && field(&receipt, "payload_path") == canonical_library.display().to_string()
        && field(&receipt, "elf_build_id") == payload.build_id
        && field(&receipt, "payload_sha256") == payload.library_sha256
        && field(&receipt, "payload_fingerprint") == fingerprint
        && field(&receipt, "profile_sha256") == profile_sha256
        && field(&receipt, "compatibility_manifest_sha256") == compatibility_sha256
        && is_lower_hex(&canary_runtime_sha256, 64)
        && runtime_sha256 == canary_runtime_sha256
        && is_lower_hex(&runtime_build_id, 40)
        && field(&receipt, "canary_tier") == "C"
        && receipt.get("successful_runs").map(|v| v.is_i64() || v.is_u64()).unwrap_or(false)
        && receipt
            .get("canary_attestation_sha256")
            .and_then(|v| v.as_array())
            .map(|a| a.len() == 2)
            .unwrap_or(false);
    if !receipt_ok {
        return Err("approval receipt does not authorize exact payload evidence".to_string());
    }
    let receipt_hashes = receipt
        .get("canary_attestation_sha256")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut attestation_hashes = [String::new(), String::new()];
    let mut run_ids = [String::new(), String::new()];
    let mut passed_runs = 0;
    for index in 0..2 {
        let attestation_path = store_root.join("approvals").join(format!(
            "{}-{generation}.canary-{}.json",
            payload.payload_id,
            index + 1
        ));
        let bytes = read_regular(&attestation_path, true)?;
        let attestation = parse_json_object(&bytes)?;
        attestation_hashes[index] = hash_text(bytes.as_bytes(), 64);
        run_ids[index] = field(&attestation, "run_id");
        let status = field(&attestation, "status");
        let log_sha256 = field(&attestation, "readiness_log_sha256");
        let passed = status == "passed";
        if passed {
            passed_runs += 1;
        }
        let status_ok = if passed {
            is_lower_hex(&log_sha256, 64)
        } else {
            status == "not-passed" && log_sha256.is_empty()
        };
        let attestation_ok = attestation.get("schema_version").and_then(|v| v.as_i64()) == Some(1)
            && status_ok
            && field(&attestation, "canary_tier") == "C"
            && attestation.get("run").and_then(|v| v.as_u64()).unwrap_or(0) == (index + 1) as u64
            && field(&attestation, "payload_id") == payload.payload_id
            && field(&attestation, "payload_fingerprint") == fingerprint
            && field(&attestation, "profile_sha256") == profile_sha256
            && field(&attestation, "compatibility_manifest_sha256") == compatibility_sha256
            && field(&attestation, "runtime_sha256") == canary_runtime_sha256
            && field(&attestation, "runtime_build_id") == runtime_build_id
            && receipt_hashes
                .get(index)
                .and_then(|v| v.as_str())
                .map(|s| s == attestation_hashes[index])
                .unwrap_or(false);
        if !attestation_ok {
            return Err("canary attestation does not match approval evidence".to_string());
        }
    }
    if receipt.get("successful_runs").and_then(|v| v.as_i64()).unwrap_or(-1) != passed_runs {
        return Err("approval receipt does not match its canary runs".to_string());
    }
    if run_ids[0].is_empty() || run_ids[0] == run_ids[1] {
        return Err("approval canaries do not have distinct run identities".to_string());
    }
    let generation_evidence = format!(
        "runtime_build_id={runtime_build_id}\npayload={fingerprint}\nprofile={profile_sha256}\ncompatibility={compatibility_sha256}\ncanary_1={}\ncanary_2={}\n",
        attestation_hashes[0], attestation_hashes[1]
    );
    if hash_text(generation_evidence.as_bytes(), 40) != generation {
        return Err("approval evidence generation does not match".to_string());
    }
    Ok(approval)
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn payload_from_input(input: &serde_json::Value) -> PayloadInfo {
    input
        .get("payload")
        .map(PayloadInfo::from_json)
        .unwrap_or_default()
}

#[no_mangle]
pub extern "C" fn melon_ca_create(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let get_path = |k: &str| PathBuf::from(input.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    let canary_logs: [PathBuf; 2] = [
        input
            .get("canary_log1")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_default(),
        input
            .get("canary_log2")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_default(),
    ];
    let options = ApprovalOptions {
        store_root: get_path("store_root"),
        payload_directory: get_path("payload_directory"),
        profile: get_path("profile"),
        compatibility_manifest: get_path("compatibility_manifest"),
        runtime_binary: get_path("runtime_binary"),
        canary_logs,
    };
    let payload = payload_from_input(&input);
    let split_key = input
        .get("split_apk_hash_key")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let r = create_candidate_approval(&options, &payload, split_key);
    let doc = serde_json::json!({
        "generation": r.generation,
        "profile": r.profile,
        "compatibility_manifest": r.compatibility_manifest,
        "receipt": r.receipt,
        "error": r.error,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ca_validate(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let root = PathBuf::from(
        input.get("store_root").and_then(|v| v.as_str()).unwrap_or(""),
    );
    let activation = input
        .get("activation_json")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let payload = payload_from_input(&input);
    let split_key = input
        .get("split_apk_hash_key")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let doc = match validate_candidate_approval(&root, activation, &payload, split_key) {
        Ok(a) => serde_json::json!({
            "error": "", "generation": a.generation, "profile": a.profile,
            "compatibility_manifest": a.compatibility_manifest, "receipt": a.receipt,
        }),
        Err(error) => serde_json::json!({"error": error, "generation": "", "profile": "", "compatibility_manifest": "", "receipt": ""}),
    };
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ca_fingerprint(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let dir = PathBuf::from(
        input.get("payload_directory").and_then(|v| v.as_str()).unwrap_or(""),
    );
    let payload = payload_from_input(&input);
    let split_key = input
        .get("split_apk_hash_key")
        .and_then(|v| v.as_str()).unwrap_or("");
    let doc = match payload_runtime_fingerprint(&dir, &payload, split_key) {
        Ok(fp) => serde_json::json!({"error": "", "fingerprint": fp}),
        Err(error) => serde_json::json!({"error": error, "fingerprint": ""}),
    };
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ca_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-ca-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn payload_info(id: &str, lib_sha: &str) -> PayloadInfo {
        PayloadInfo {
            payload_id: id.into(),
            error: String::new(),
            version_name: "2.7".into(),
            version_code: 7,
            build_id: "a".repeat(40),
            library_sha256: lib_sha.into(),
            base_apk_sha256: "b".repeat(64),
            split_apk_sha256: "c".repeat(64),
            webrtc_library_sha256: String::new(),
            asset_tree_sha256: "d".repeat(64),
            asset_file_count: 3,
        }
    }

    struct Fixture {
        root: PathBuf,
        payload_dir: PathBuf,
        profile: PathBuf,
        compat: PathBuf,
        runtime: PathBuf,
        log1: PathBuf,
        log2: PathBuf,
        payload: PayloadInfo,
    }

    fn fixture(name: &str) -> Fixture {
        let dir = temp_root(name);
        let id = format!("7-{}", "a".repeat(40));
        let payload_dir = dir.join("store/payloads").join(&id);
        std::fs::create_dir_all(&payload_dir).unwrap();
        std::fs::write(payload_dir.join("libroblox.so"), b"lib-bytes").unwrap();
        std::fs::write(payload_dir.join("roblox_payload.json"), b"{\"meta\":1}").unwrap();
        let lib_sha = hash_text(b"lib-bytes", 64);
        let profile = dir.join("profile.json");
        std::fs::write(&profile, serde_json::json!({
            "schema_version": 1,
            "payload_id": id,
            "payload_path": format!("payloads/{id}"),
            "elf_build_id": "a".repeat(40),
            "payload_sha256": lib_sha,
            "profile": {"elf_build_id": "a".repeat(40)},
            "reference": {"x": 1}
        }).to_string()).unwrap();
        let compat = dir.join("compat.json");
        std::fs::write(&compat, serde_json::json!({
            "schema_version": 1,
            "profiles": [{
                "version_name": "2.7", "version_code": 7,
                "elf_build_id": "a".repeat(40), "status": "experimental",
                "default_allowed": true,
                "allow_legacy_binary_patches": false,
                "allow_host_abi_bridges": true,
                "allow_host_constructor_replay": true
            }]
        }).to_string()).unwrap();
        let log1 = dir.join("canary1.log");
        let log2 = dir.join("canary2.log");
        std::fs::write(&log1, b"run one passed").unwrap();
        std::fs::write(&log2, b"run two passed").unwrap();
        Fixture {
            root: dir.join("store"),
            payload_dir,
            profile,
            compat,
            runtime: std::env::current_exe().unwrap(),
            log1,
            log2,
            payload: payload_info(&id, &lib_sha),
        }
    }

    fn options(f: &Fixture) -> ApprovalOptions {
        ApprovalOptions {
            store_root: f.root.clone(),
            payload_directory: f.payload_dir.clone(),
            profile: f.profile.clone(),
            compatibility_manifest: f.compat.clone(),
            runtime_binary: f.runtime.clone(),
            canary_logs: [f.log1.clone(), f.log2.clone()],
        }
    }

    #[test]
    fn create_then_validate_roundtrip() {
        // The test binary must carry a GNU build ID for creation to pass;
        // skip gracefully on linkers that omit it.
        if read_elf_build_id(&std::env::current_exe().unwrap()).is_err() {
            return;
        }
        let f = fixture("roundtrip");
        let created = create_candidate_approval(&options(&f), &f.payload, "x86_64_split_apk");
        assert!(created.error.is_empty(), "{}", created.error);
        assert_eq!(created.generation.len(), 40);
        for p in [&created.profile, &created.compatibility_manifest, &created.receipt] {
            let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o444, "{p}");
        }
        let activation = serde_json::json!({
            "approval_path": format!("approvals/{}-{}.json", f.payload.payload_id, created.generation),
            "host_abi_profile_path": format!("host_abi_profiles/{}-{}.json", f.payload.payload_id, created.generation),
            "compatibility_manifest_path": format!("compatibility_profiles/{}-{}.json", f.payload.payload_id, created.generation),
        }).to_string();
        let validated = validate_candidate_approval(&f.root, &activation, &f.payload, "x86_64_split_apk");
        assert!(validated.is_ok(), "{validated:?}");
        let approval = validated.unwrap();
        assert_eq!(approval.generation, created.generation);
    }

    #[test]
    fn create_guards() {
        let f = fixture("guards");
        // Payload directory named differently than payload id.
        let mut opts = options(&f);
        opts.payload_directory = f.root.join("payloads/other-id");
        let r = create_candidate_approval(&opts, &f.payload, "x86_64_split_apk");
        assert_eq!(r.error, "candidate approval requires a preverified exact payload");
        // Same log twice.
        let mut opts = options(&f);
        opts.canary_logs = [f.log1.clone(), f.log1.clone()];
        let r = create_candidate_approval(&opts, &f.payload, "x86_64_split_apk");
        assert_eq!(r.error, "candidate approval requires two distinct canary logs");
        // Invalid payload.
        let mut bad = f.payload.clone();
        bad.error = "boom".into();
        let r = create_candidate_approval(&options(&f), &bad, "x86_64_split_apk");
        assert_eq!(r.error, "candidate approval requires a preverified exact payload");
        // Unbound profile (wrong sha).
        let dir = temp_root("guards-profile");
        let f2 = fixture("guards2");
        let mut payload = f2.payload.clone();
        payload.library_sha256 = "0".repeat(64);
        let r = create_candidate_approval(&options(&f2), &payload, "x86_64_split_apk");
        assert_eq!(r.error, "derived approval profile is not bound to exact payload bytes");
        let _ = dir;
    }

    #[test]
    fn validate_rejects_tampering() {
        if read_elf_build_id(&std::env::current_exe().unwrap()).is_err() {
            return;
        }
        let f = fixture("tamper");
        let created = create_candidate_approval(&options(&f), &f.payload, "x86_64_split_apk");
        assert!(created.error.is_empty(), "{}", created.error);
        let activation = |gen: &str, id: &str| {
            serde_json::json!({
                "approval_path": format!("approvals/{id}-{gen}.json"),
                "host_abi_profile_path": format!("host_abi_profiles/{id}-{gen}.json"),
                "compatibility_manifest_path": format!("compatibility_profiles/{id}-{gen}.json"),
            }).to_string()
        };
        // Wrong generation in references.
        let bad_gen = "0".repeat(40);
        let err = validate_candidate_approval(
            &f.root,
            &activation(&bad_gen, &f.payload.payload_id),
            &f.payload,
            "x86_64_split_apk",
        ).unwrap_err();
        assert_eq!(err, "approval reference cannot be resolved safely", "{err}");
        // Escape attempt via ../ in generation path shape.
        let err = validate_candidate_approval(
            &f.root,
            &activation(&created.generation, "../escape"),
            &f.payload,
            "x86_64_split_apk",
        ).unwrap_err();
        assert_eq!(err, "approved payload manifest has invalid approval references", "{err}");
        // Tamper with the receipt (make writable, flip a field).
        let receipt_path = Path::new(&created.receipt);
        std::fs::set_permissions(receipt_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut receipt: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(receipt_path).unwrap()).unwrap();
        receipt["status"] = serde_json::json!("pending");
        std::fs::write(receipt_path, serde_json::to_string_pretty(&receipt).unwrap()).unwrap();
        std::fs::set_permissions(receipt_path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let err = validate_candidate_approval(
            &f.root,
            &activation(&created.generation, &f.payload.payload_id),
            &f.payload,
            "x86_64_split_apk",
        ).unwrap_err();
        assert_eq!(err, "approval receipt does not authorize exact payload evidence", "{err}");
    }

    #[test]
    fn fingerprint_and_timestamp() {
        let f = fixture("fingerprint");
        let fp = payload_runtime_fingerprint(&f.payload_dir, &f.payload, "x86_64_split_apk").unwrap();
        assert_eq!(fp.len(), 64);
        let fp2 = payload_runtime_fingerprint(&f.payload_dir, &f.payload, "x86_64_split_apk").unwrap();
        assert_eq!(fp, fp2);
        let mut bad = f.payload.clone();
        bad.error = "broken".into();
        assert_eq!(
            payload_runtime_fingerprint(&f.payload_dir, &bad, "x86_64_split_apk").unwrap_err(),
            "cannot fingerprint an invalid payload"
        );
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_timestamp(1700000000), "2023-11-14T22:13:20Z");
        assert_eq!(utc_timestamp(-1), "1969-12-31T23:59:59Z");
    }

    #[test]
    fn elf_build_id_parsing() {
        // Synthetic ELF64 LE with one .note.gnu.build-id section.
        let dir = temp_root("elf");
        let mut bytes: Vec<u8> = Vec::new();
        // e_ident
        bytes.extend_from_slice(b"\x7fELF");
        bytes.push(2); // 64-bit
        bytes.push(1); // LE
        bytes.push(1); // version
        bytes.push(0); // osabi
        bytes.extend_from_slice(&[0u8; 8]);
        // rest of header (64 bytes total): type, machine, version, entry,
        // phoff, shoff(placeholder), flags, ehsize, phentsize, phnum,
        // shentsize=64, shnum=3, shstrndx=2
        let mut header_tail = Vec::new();
        header_tail.extend_from_slice(&2u16.to_le_bytes()); // ET_DYN
        header_tail.extend_from_slice(&62u16.to_le_bytes()); // x86-64
        header_tail.extend_from_slice(&1u32.to_le_bytes());
        header_tail.extend_from_slice(&0u64.to_le_bytes()); // entry
        header_tail.extend_from_slice(&0u64.to_le_bytes()); // phoff
        header_tail.extend_from_slice(&0u64.to_le_bytes()); // shoff (patched below)
        header_tail.extend_from_slice(&0u32.to_le_bytes()); // flags
        header_tail.extend_from_slice(&64u16.to_le_bytes()); // ehsize
        header_tail.extend_from_slice(&0u16.to_le_bytes()); // phentsize
        header_tail.extend_from_slice(&0u16.to_le_bytes()); // phnum
        header_tail.extend_from_slice(&64u16.to_le_bytes()); // shentsize
        header_tail.extend_from_slice(&3u16.to_le_bytes()); // shnum
        header_tail.extend_from_slice(&2u16.to_le_bytes()); // shstrndx
        bytes.extend_from_slice(&header_tail);
        assert_eq!(bytes.len(), 64);
        // Note: namesz=4 "GNU\0", descsz=20, type=3
        let note_offset = bytes.len();
        let mut note = Vec::new();
        note.extend_from_slice(&4u32.to_le_bytes());
        note.extend_from_slice(&20u32.to_le_bytes());
        note.extend_from_slice(&3u32.to_le_bytes());
        note.extend_from_slice(b"GNU\0");
        note.extend_from_slice(&[0xabu8; 20]);
        bytes.extend_from_slice(&note);
        // shstrtab
        let shstr = b"\0.note.gnu.build-id\0.shstrtab\0";
        let shstr_offset = bytes.len();
        bytes.extend_from_slice(shstr);
        let shoff = bytes.len();
        // patch e_shoff at 40
        bytes[40..48].copy_from_slice(&(shoff as u64).to_le_bytes());
        // section headers: null, note, shstrtab
        let sh = |name: u32, ty: u32, offset: u64, size: u64| -> Vec<u8> {
            let mut s = Vec::new();
            s.extend_from_slice(&name.to_le_bytes());
            s.extend_from_slice(&ty.to_le_bytes());
            s.extend_from_slice(&0u64.to_le_bytes());
            s.extend_from_slice(&0u64.to_le_bytes());
            s.extend_from_slice(&offset.to_le_bytes());
            s.extend_from_slice(&size.to_le_bytes());
            s.extend_from_slice(&0u32.to_le_bytes());
            s.extend_from_slice(&0u32.to_le_bytes());
            s.extend_from_slice(&1u64.to_le_bytes());
            s.extend_from_slice(&0u64.to_le_bytes());
            s
        };
        bytes.extend_from_slice(&sh(0, 0, 0, 0));
        bytes.extend_from_slice(&sh(1, 7, note_offset as u64, note.len() as u64));
        bytes.extend_from_slice(&sh(20, 3, shstr_offset as u64, shstr.len() as u64));
        let path = dir.join("fake.elf");
        std::fs::write(&path, &bytes).unwrap();
        let id = read_elf_build_id(&path).unwrap();
        assert_eq!(id, "ab".repeat(20));
        // Not an ELF.
        let junk = dir.join("junk");
        std::fs::write(&junk, b"hello").unwrap();
        assert_eq!(read_elf_build_id(&junk).unwrap_err(), format!("{} is not an ELF object", junk.display()));
        // Empty path.
        assert_eq!(read_elf_build_id(Path::new("")).unwrap_err(), "ELF path is empty");
    }
}
