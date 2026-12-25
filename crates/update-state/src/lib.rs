//! Guarded state-file IO and timed exclusive locking for the updater.
//! Rust port of src/update/state_file.cc and src/update/file_lock.cc with
//! identical semantics and error strings. The C++ headers/API are
//! unchanged; the .cc files are thin FFI wrappers. JSON documents move
//! across the FFI as text; the C++ side re-parses reads into nlohmann
//! objects and dumps writes compactly, so key ordering/content match
//! (both libraries use sorted-key objects).

use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::raw::{c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_STATE_BYTES: u64 = 65536;
const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;
const O_NONBLOCK: i32 = 0o4000;
const O_DIRECTORY: i32 = 0o200000;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn fsync(fd: i32) -> i32;
    fn mkstemp(template: *mut c_char) -> i32;
}

fn errno_text(e: &io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

/// Read a state file: regular file, at most 64 KiB, must parse as a JSON
/// object. Any failure (missing, symlink, oversize, invalid, non-object)
/// yields `None`, matching the C++ nullptr result.
pub fn read_state_file(path: &Path) -> Option<String> {
    let mut opts = OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    let mut file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_STATE_BYTES {
        return None;
    }
    let mut contents = Vec::new();
    // Cap the read one byte past the limit so a growing file is rejected
    // the way the C++ accumulative check rejects it.
    let mut limited = (&mut file).take(MAX_STATE_BYTES + 1);
    if limited.read_to_end(&mut contents).is_err() || contents.len() as u64 > MAX_STATE_BYTES {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_slice(&contents).ok()?;
    match parsed {
        serde_json::Value::Object(_) => Some(parsed.to_string()),
        _ => None,
    }
}

/// Atomically write a JSON document (pretty, 2-space indent, trailing
/// newline) via a `path.XXXXXX` temp file in the same directory, fsync,
/// rename, then fsync the parent directory. Parents are created first.
pub fn write_state_file(path: &Path, document_json: &str) -> bool {
    let parsed: serde_json::Value = match serde_json::from_str(document_json) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let parent = path.parent().unwrap_or(Path::new(""));
    if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let mut contents = serde_json::to_string_pretty(&parsed).unwrap_or_default();
    contents.push('\n');

    let pattern = format!("{}.XXXXXX", path.display());
    let Ok(mut template) = CString::new(pattern) else {
        return false;
    };
    let descriptor = unsafe { mkstemp(template.as_ptr() as *mut c_char) };
    if descriptor < 0 {
        return false;
    }
    let temp_path = unsafe { CStr::from_ptr(template.as_ptr()) }.to_string_lossy().to_string();
    let mut file = unsafe { File::from_raw_fd(descriptor) };
    let write_ok = file.write_all(contents.as_bytes()).is_ok() && file.flush().is_ok();
    let synced = write_ok && unsafe { fsync(descriptor) } == 0;
    drop(file);
    let mut success = synced && std::fs::rename(&temp_path, path).is_ok();
    if !success {
        let _ = std::fs::remove_file(&temp_path);
    }
    if success {
        success = fsync_directory(parent);
    }
    success
}

fn fsync_directory(parent: &Path) -> bool {
    let mut opts = OpenOptions::new();
    opts.read(true).custom_flags(O_DIRECTORY | O_CLOEXEC);
    match opts.open(parent) {
        Ok(dir) => {
            let fd = dir.as_raw_fd();
            let rc = unsafe { fsync(fd) };
            rc == 0
        }
        Err(_) => false,
    }
}

/// Take an exclusive flock, retrying every 250 ms until `wait_ms` elapses.
/// Error strings mirror the C++ implementation exactly.
pub fn lock_exclusive_within(descriptor: i32, wait_ms: u64, what: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut announced = false;
    loop {
        let rc = unsafe { flock(descriptor, LOCK_EX | LOCK_NB) };
        if rc == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(4) {
            continue; // EINTR
        }
        if error.raw_os_error() != Some(11) && error.raw_os_error() != Some(35) {
            return Err(format!("cannot lock {what}: {}", errno_text(&error)));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "another Melon held the {what} for {} s",
                wait_ms / 1000
            ));
        }
        if !announced {
            announced = true;
            eprint!("  [update] waiting for another Melon to release the {what}\n");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

#[no_mangle]
pub extern "C" fn melon_state_read(path: *const c_char) -> *mut c_char {
    if path.is_null() { return std::ptr::null_mut(); }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    match read_state_file(p) {
        Some(text) => CString::new(text).unwrap_or_default().into_raw(),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_state_write(path: *const c_char, document_json: *const c_char) -> c_int {
    if path.is_null() { return 0; }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    bool_to_int(write_state_file(p, &cstr(document_json)))
}

#[no_mangle]
pub extern "C" fn melon_update_lock_within(
    descriptor: i32,
    wait_ms: i64,
    what: *const c_char,
    err_out: *mut *mut c_char,
) -> c_int {
    let wait = if wait_ms < 0 { 0 } else { wait_ms as u64 };
    match lock_exclusive_within(descriptor, wait, &cstr(what)) {
        Ok(()) => 1,
        Err(e) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(e) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_state_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

fn bool_to_int(b: bool) -> c_int { if b { 1 } else { 0 } }


// ------------------------------------------------------- update config --
//
// LoadUpdateConfig port: libyaml node scalars become serde_yaml values
// converted back to scalar text (bool -> "true"/"false", number -> its
// decimal text, string -> itself, null -> "~", containers -> ""). This
// matches the C++ validation outcomes for Melon-written configs, which
// use lowercase booleans; exotic spellings resolved differently by
// serde_yaml (e.g. `True`) may validate where libyaml's raw scalar text
// would not. Error strings are identical.

const MAX_UPDATE_CONFIG_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct UpdateConfig {
    pub automatic: bool,
    pub source: String,
    pub melon: String,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        UpdateConfig {
            automatic: true,
            source: "github".to_string(),
            melon: "auto".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UpdateConfigResult {
    pub config: UpdateConfig,
    pub file_loaded: bool,
    pub warnings: Vec<String>,
    pub error: String,
}

impl Default for UpdateConfigResult {
    fn default() -> Self {
        UpdateConfigResult {
            config: UpdateConfig::default(),
            file_loaded: false,
            warnings: Vec::new(),
            error: String::new(),
        }
    }
}

fn yaml_scalar_text(value: &serde_yaml::Value) -> String {
    match value {
        serde_yaml::Value::Null => "~".to_string(),
        serde_yaml::Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        serde_yaml::Value::Number(n) => n.to_string(),
        serde_yaml::Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn parse_yaml_bool(value: &serde_yaml::Value) -> Option<bool> {
    match yaml_scalar_text(value).as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

enum ReadOutcome {
    Loaded(String),
    Missing,
    Failed(String),
}

fn read_update_config_file(path: &Path) -> ReadOutcome {
    let mut opts = OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(2) => return ReadOutcome::Missing,
        Err(_) => {
            return ReadOutcome::Failed(format!(
                "cannot open update configuration: {}",
                path.display()
            ))
        }
    };
    let oversize = "update configuration must be a regular file no larger than 1 MiB".to_string();
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_UPDATE_CONFIG_BYTES => {}
        _ => return ReadOutcome::Failed(oversize),
    }
    let mut contents = String::new();
    match file.read_to_string(&mut contents) {
        Ok(_) => ReadOutcome::Loaded(contents),
        Err(_) => ReadOutcome::Failed(format!(
            "cannot read update configuration: {}",
            path.display()
        )),
    }
}

pub fn load_update_config(path: &Path) -> UpdateConfigResult {
    let mut result = UpdateConfigResult::default();
    let contents = match read_update_config_file(path) {
        ReadOutcome::Loaded(c) => {
            result.file_loaded = true;
            c
        }
        ReadOutcome::Missing => return result,
        ReadOutcome::Failed(error) => {
            result.error = error;
            return result;
        }
    };

    let document: serde_yaml::Value = match serde_yaml::from_str(&contents) {
        Ok(v) => v,
        Err(_) => {
            result.error = "cannot parse update configuration".to_string();
            return result;
        }
    };
    let root = match &document {
        serde_yaml::Value::Mapping(map) => map.clone(),
        _ => {
            result.error = "configuration root must be a mapping".to_string();
            return result;
        }
    };

    let mut updates: Option<serde_yaml::Value> = None;
    for (key_node, value_node) in &root {
        let key = yaml_scalar_text(key_node);
        if key == "version" {
            if yaml_scalar_text(value_node) != "1" {
                result.error = "only configuration version 1 is supported".to_string();
                break;
            }
        } else if key == "updates" {
            updates = Some(value_node.clone());
        }
    }
    if !result.error.is_empty() || updates.is_none() {
        return result;
    }
    let updates_map = match &updates.unwrap() {
        serde_yaml::Value::Mapping(map) => map.clone(),
        _ => {
            result.error = "updates must be a mapping".to_string();
            return result;
        }
    };

    let mut seen = std::collections::HashSet::new();
    for (key_node, value_node) in &updates_map {
        let key = yaml_scalar_text(key_node);
        if key.is_empty() || !seen.insert(key.clone()) {
            result.error = "updates contains an empty or duplicate key".to_string();
            break;
        }
        match key.as_str() {
            "automatic" => match parse_yaml_bool(value_node) {
                Some(v) => result.config.automatic = v,
                None => {
                    result.error = "updates.automatic must be true or false".to_string();
                    break;
                }
            },
            "testing_latest_only" => {
                if parse_yaml_bool(value_node).is_none() {
                    result.error =
                        "updates.testing_latest_only must be true or false".to_string();
                    break;
                }
                result.warnings.push(
                    "updates.testing_latest_only is no longer supported and is ignored"
                        .to_string(),
                );
            }
            "launch_after_update" => {
                if parse_yaml_bool(value_node).is_none() {
                    result.error =
                        "updates.launch_after_update must be true or false".to_string();
                    break;
                }
                result.warnings.push(
                    "updates.launch_after_update is no longer supported and is ignored"
                        .to_string(),
                );
            }
            "melon" => {
                result.config.melon = yaml_scalar_text(value_node);
                if !matches!(result.config.melon.as_str(), "auto" | "notify" | "off") {
                    result.error = "updates.melon must be auto, notify or off".to_string();
                    break;
                }
            }
            "source" => {
                result.config.source = yaml_scalar_text(value_node);
                // `apk-pure` predates the fallback chain and still selects
                // it, so existing configuration files keep working.
                if !matches!(result.config.source.as_str(), "apk-pure" | "auto" | "github") {
                    result.error =
                        "updates.source must be auto, github or apk-pure in the native updater"
                            .to_string();
                    break;
                }
            }
            _ => {
                result.error = format!("unknown updates key: {key}");
                break;
            }
        }
    }
    result
}

#[no_mangle]
pub extern "C" fn melon_uc_load(path: *const c_char) -> *mut c_char {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    let result = load_update_config(p);
    let warnings: Vec<serde_json::Value> = result
        .warnings
        .iter()
        .map(|w| serde_json::Value::String(w.clone()))
        .collect();
    let doc = serde_json::json!({
        "automatic": result.config.automatic,
        "source": result.config.source,
        "melon": result.config.melon,
        "file_loaded": result.file_loaded,
        "warnings": warnings,
        "error": result.error,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ---------------------------------------------------- roblox update offer --
//
// ReadRobloxUpdateOffer + RobloxCatalogPath port. Catalog loading itself
// (LoadCompatibilityCatalog / PreferredSupportedProfile / archive sizes)
// stays in C++ for now; the wrapper passes the pinned profile and its
// archive byte total across the FFI.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OfferVersion {
    pub name: String,
    pub code: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RobloxUpdateOffer {
    pub installed_name: String,
    pub installed_code: u64,
    pub newer_name: String,
    pub newer_code: u64,
    pub download_bytes: u64,
}

fn json_field<'a>(object: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    static NULL: serde_json::Value = serde_json::Value::Null;
    match object.get(key) {
        Some(v) => v,
        None => &NULL,
    }
}

fn read_version(object: &serde_json::Value) -> OfferVersion {
    let name = json_field(object, "version_name");
    let code = json_field(object, "version_code");
    match (name, code) {
        (serde_json::Value::String(name), c) => match c.as_u64() {
            Some(code) => OfferVersion { name: name.clone(), code },
            None => OfferVersion::default(),
        },
        _ => OfferVersion::default(),
    }
}

fn read_state_json(path: &Path) -> serde_json::Value {
    match read_state_file(path) {
        Some(text) => serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    }
}

pub fn roblox_catalog_path(executable: &Path, fallback: &Path) -> PathBuf {
    for name in ["MELON_UPDATE_COMPATIBILITY_PATH", "MELON_COMPATIBILITY_MANIFEST"] {
        if let Ok(value) = std::env::var(name) {
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
    }
    let directory = executable.parent().unwrap_or(Path::new(""));
    let parent = directory.parent().unwrap_or(Path::new(""));
    let file_name = |p: &Path| p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    let private_binary = file_name(directory) == "melon"
        && matches!(file_name(parent).as_str(), "lib" | "lib64" | "libexec");
    let prefix = if private_binary {
        parent.parent().unwrap_or(Path::new(""))
    } else {
        parent
    };
    for metadata in [prefix.join("share/melon/metadata"), prefix.join("metadata")] {
        let candidate = metadata.join("roblox_compatibility.json");
        if candidate.is_file() {
            return candidate;
        }
    }
    fallback.to_path_buf()
}

pub fn read_roblox_update_offer(
    data_root: &Path,
    runtime_build_id: &str,
    checked: OfferVersion,
    pinned: Option<OfferVersion>,
    pinned_archive_bytes: u64,
) -> RobloxUpdateOffer {
    let mut offer = RobloxUpdateOffer::default();
    let installed = read_version(&read_state_json(&data_root.join("current.json")));
    offer.installed_name = installed.name.clone();
    offer.installed_code = installed.code;
    if installed.code == 0 {
        if pinned.is_some() {
            offer.download_bytes = pinned_archive_bytes;
        }
        return offer;
    }
    let state = read_state_json(&data_root.join("update.json"));
    let mut newest = OfferVersion::default();
    for known in [
        read_version(json_field(&state, "latest_seen")),
        read_version(json_field(&state, "latest_downloaded")),
        checked,
        pinned.unwrap_or_default(),
    ] {
        if known.code > newest.code {
            newest = known;
        }
    }
    if newest.code <= installed.code {
        return offer;
    }
    let rejected = json_field(&state, "latest_rejected");
    let rejected_runtime = json_field(rejected, "runtime_build_id");
    if !runtime_build_id.is_empty() {
        if let serde_json::Value::String(rejected_runtime) = rejected_runtime {
            if rejected_runtime == runtime_build_id
                && read_version(rejected).code >= newest.code
            {
                return offer;
            }
        }
    }
    offer.newer_name = newest.name;
    offer.newer_code = newest.code;
    offer
}

#[no_mangle]
pub extern "C" fn melon_offer_catalog_path(executable: *const c_char, fallback: *const c_char) -> *mut c_char {
    if executable.is_null() || fallback.is_null() {
        return std::ptr::null_mut();
    }
    let exe = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(executable) }.to_bytes()));
    let fb = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(fallback) }.to_bytes()));
    let path = roblox_catalog_path(exe, fb);
    CString::new(path.to_string_lossy().to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_offer_read(
    data_root: *const c_char,
    runtime_build_id: *const c_char,
    checked_name: *const c_char,
    checked_code: u64,
    has_pinned: i32,
    pinned_name: *const c_char,
    pinned_code: u64,
    pinned_archive_bytes: u64,
) -> *mut c_char {
    if data_root.is_null() {
        return std::ptr::null_mut();
    }
    let root = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(data_root) }.to_bytes()));
    let pinned = if has_pinned != 0 {
        Some(OfferVersion { name: cstr(pinned_name), code: pinned_code })
    } else {
        None
    };
    let checked = OfferVersion { name: cstr(checked_name), code: checked_code };
    let offer = read_roblox_update_offer(root, &cstr(runtime_build_id), checked, pinned, pinned_archive_bytes);
    let doc = serde_json::json!({
        "installed_name": offer.installed_name,
        "installed_code": offer.installed_code,
        "newer_name": offer.newer_name,
        "newer_code": offer.newer_code,
        "download_bytes": offer.download_bytes,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------------ compatibility catalog --
//
// Port of src/update/compatibility_catalog.cc. The size bound, schema
// check, and profile filtering are identical; error strings match.
// guest_abi is passed in because the C++ side selects it per build
// (compat::kGuestAbi). JSON documents cross the FFI as text.

const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

fn json_out(doc: &serde_json::Value) -> *mut c_char {
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[derive(Clone, Debug, PartialEq)]
pub struct SupportedProfile {
    pub version_name: String,
    pub version_code: u64,
    pub elf_build_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CatalogReference {
    pub profile: SupportedProfile,
    pub payload_id: String,
    pub sidecar: String,
}

fn lower_build_id(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn read_manifest(path: &Path) -> Result<String, String> {
    let mut opts = OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => {
            return Err(format!(
                "compatibility manifest is unavailable: {}",
                path.display()
            ))
        }
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_MANIFEST_BYTES => {}
        _ => return Err("compatibility manifest is not a bounded regular file".to_string()),
    }
    let mut contents = String::new();
    match file.read_to_string(&mut contents) {
        Ok(_) => Ok(contents),
        Err(_) => Err("cannot read compatibility manifest".to_string()),
    }
}

pub fn read_compatibility_catalog(path: &Path) -> Result<serde_json::Value, String> {
    let contents = read_manifest(path)?;
    let document: serde_json::Value =
        serde_json::from_str(&contents).unwrap_or(serde_json::Value::Null);
    let schema_ok = document
        .get("schema_version")
        .and_then(|v| v.as_i64())
        .map(|v| v == 1)
        .unwrap_or(false);
    let profiles_ok = matches!(document.get("profiles"), Some(serde_json::Value::Array(_)));
    if !document.is_object() || !schema_ok || !profiles_ok {
        return Err("compatibility manifest has an unsupported schema".to_string());
    }
    Ok(document)
}

fn field_string(object: &serde_json::Value, key: &str) -> Option<String> {
    match object.get(key) {
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

pub fn load_compatibility_catalog(path: &Path, guest_abi: &str) -> (Vec<SupportedProfile>, String) {
    let document = match read_compatibility_catalog(path) {
        Ok(d) => d,
        Err(error) => return (Vec::new(), error),
    };
    let mut profiles: Vec<SupportedProfile> = Vec::new();
    let entries = match document.get("profiles") {
        Some(serde_json::Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for profile in &entries {
        if !profile.is_object() {
            continue;
        }
        let flag_error = match profile.get("status") {
            Some(serde_json::Value::String(_)) | None => false,
            Some(_) => true,
        } || match profile.get("default_allowed") {
            Some(serde_json::Value::Bool(_)) | None => false,
            Some(_) => true,
        } || match profile.get("allow_legacy_binary_patches") {
            Some(serde_json::Value::Bool(_)) | None => false,
            Some(_) => true,
        };
        if flag_error {
            return (profiles, "compatibility profile flags have invalid types".to_string());
        }
        let status = field_string(profile, "status").unwrap_or_default();
        let default_allowed = matches!(profile.get("default_allowed"), Some(serde_json::Value::Bool(true)));
        let allow_legacy = match profile.get("allow_legacy_binary_patches") {
            Some(serde_json::Value::Bool(b)) => *b,
            _ => true,
        };
        if status != "supported" || !default_allowed || allow_legacy {
            continue;
        }
        let declared_abi = match profile.get("abi") {
            None => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return (profiles, "supported compatibility profile is incomplete".to_string());
            }
        };
        let profile_abi = declared_abi.as_deref().unwrap_or("x86_64");
        if profile_abi != guest_abi {
            continue;
        }
        let version_name = field_string(profile, "version_name");
        let version_code = profile.get("version_code").and_then(|v| v.as_u64());
        let elf_build_id = field_string(profile, "elf_build_id");
        let (Some(version_name), Some(version_code), Some(elf_build_id)) =
            (version_name, version_code, elf_build_id)
        else {
            return (profiles, "supported compatibility profile is incomplete".to_string());
        };
        let lowered: String = elf_build_id
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if version_name.is_empty() || version_code == 0 || !lower_build_id(&lowered) {
            return (
                profiles,
                "supported compatibility profile has invalid identity".to_string(),
            );
        }
        profiles.push(SupportedProfile {
            version_name,
            version_code,
            elf_build_id: lowered,
        });
    }
    if profiles.is_empty() {
        return (profiles, "compatibility manifest has no default-supported payload".to_string());
    }
    (profiles, String::new())
}

pub fn preferred_supported_profile(profiles: &[SupportedProfile]) -> Option<SupportedProfile> {
    let mut best: Option<&SupportedProfile> = None;
    for profile in profiles {
        match best {
            Some(current) if current.version_code >= profile.version_code => {}
            _ => best = Some(profile),
        }
    }
    best.cloned()
}

pub fn find_supported_profile(
    profiles: &[SupportedProfile],
    version_name: &str,
    version_code: u64,
) -> Option<SupportedProfile> {
    profiles
        .iter()
        .find(|p| p.version_name == version_name && (version_code == 0 || p.version_code == version_code))
        .cloned()
}

pub fn load_catalog_references(path: &Path, guest_abi: &str) -> (Vec<CatalogReference>, String) {
    let document = match read_compatibility_catalog(path) {
        Ok(d) => d,
        Err(error) => return (Vec::new(), error),
    };
    let mut references = Vec::new();
    let mut error = String::new();
    let entries = match document.get("profiles") {
        Some(serde_json::Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for entry in &entries {
        if !entry.is_object() || entry.get("host_abi_reference").is_none() {
            continue;
        }
        let abi = field_string(entry, "abi").unwrap_or_else(|| "x86_64".to_string());
        if abi != guest_abi {
            continue;
        }
        let reference = entry.get("host_abi_reference").cloned().unwrap_or(serde_json::Value::Null);
        let version_name = field_string(entry, "version_name");
        let elf_build_id = field_string(entry, "elf_build_id");
        let version_code = entry.get("version_code").and_then(|v| v.as_u64());
        let valid = reference.is_object()
            && matches!(entry.get("host_abi_profile"), Some(v) if v.is_object())
            && version_name.is_some()
            && elf_build_id.as_deref().map(lower_build_id).unwrap_or(false)
            && version_code.is_some();
        if !valid {
            if !error.is_empty() {
                error.push_str("; ");
            }
            error.push_str("invalid host_abi_reference for ");
            error.push_str(version_name.as_deref().unwrap_or("?"));
            error.push_str(" (");
            match entry.get("version_code") {
                Some(v) => error.push_str(&v.to_string()),
                None => error.push('?'),
            }
            error.push(')');
            continue;
        }
        let version_name = version_name.unwrap();
        let elf_build_id = elf_build_id.unwrap();
        let version_code = version_code.unwrap();
        let payload_id = format!("{version_code}-{elf_build_id}");
        let mut sidecar = match reference {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        sidecar.insert("schema_version".into(), serde_json::json!(1));
        sidecar.insert("elf_build_id".into(), serde_json::Value::String(elf_build_id.clone()));
        sidecar.insert("payload_id".into(), serde_json::Value::String(payload_id.clone()));
        sidecar.insert("payload_path".into(), serde_json::Value::String(format!("payloads/{payload_id}")));
        sidecar.insert(
            "profile".into(),
            entry.get("host_abi_profile").cloned().unwrap_or(serde_json::Value::Null),
        );
        let mut sidecar_text = serde_json::to_string_pretty(&serde_json::Value::Object(sidecar))
            .unwrap_or_default();
        sidecar_text.push('\n');
        references.push(CatalogReference {
            profile: SupportedProfile {
                version_name,
                version_code,
                elf_build_id,
            },
            payload_id,
            sidecar: sidecar_text,
        });
    }
    (references, error)
}

// -------------------------------------------------------------- C ABI --

fn profile_json(profile: &SupportedProfile) -> serde_json::Value {
    serde_json::json!({
        "version_name": profile.version_name,
        "version_code": profile.version_code,
        "elf_build_id": profile.elf_build_id,
    })
}

fn profiles_from_json(text: &str) -> Vec<SupportedProfile> {
    let parsed: serde_json::Value = serde_json::from_str(text).unwrap_or(serde_json::Value::Null);
    let mut profiles = Vec::new();
    if let Some(items) = parsed.as_array() {
        for item in items {
            profiles.push(SupportedProfile {
                version_name: field_string(item, "version_name").unwrap_or_default(),
                version_code: item.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
                elf_build_id: field_string(item, "elf_build_id").unwrap_or_default(),
            });
        }
    }
    profiles
}

fn path_from(p: *const c_char) -> PathBuf {
    PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes()))
}

#[no_mangle]
pub extern "C" fn melon_cat_read_document(path: *const c_char) -> *mut c_char {
    if path.is_null() { return std::ptr::null_mut(); }
    match read_compatibility_catalog(&path_from(path)) {
        Ok(document) => json_out(&serde_json::json!({"ok": true, "error": "", "document": document})),
        Err(error) => json_out(&serde_json::json!({"ok": false, "error": error, "document": null})),
    }
}

#[no_mangle]
pub extern "C" fn melon_cat_load(path: *const c_char, guest_abi: *const c_char) -> *mut c_char {
    if path.is_null() { return std::ptr::null_mut(); }
    let (profiles, error) = load_compatibility_catalog(&path_from(path), &cstr(guest_abi));
    let items: Vec<serde_json::Value> = profiles.iter().map(profile_json).collect();
    json_out(&serde_json::json!({"error": error, "profiles": items}))
}

#[no_mangle]
pub extern "C" fn melon_cat_preferred(profiles_json: *const c_char) -> *mut c_char {
    match preferred_supported_profile(&profiles_from_json(&cstr(profiles_json))) {
        Some(profile) => json_out(&profile_json(&profile)),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_cat_find(profiles_json: *const c_char, version_name: *const c_char, version_code: u64) -> *mut c_char {
    match find_supported_profile(&profiles_from_json(&cstr(profiles_json)), &cstr(version_name), version_code) {
        Some(profile) => json_out(&profile_json(&profile)),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_cat_references(path: *const c_char, guest_abi: *const c_char) -> *mut c_char {
    if path.is_null() { return std::ptr::null_mut(); }
    let (references, error) = load_catalog_references(&path_from(path), &cstr(guest_abi));
    let items: Vec<serde_json::Value> = references
        .iter()
        .map(|r| {
            serde_json::json!({
                "version_name": r.profile.version_name,
                "version_code": r.profile.version_code,
                "elf_build_id": r.profile.elf_build_id,
                "payload_id": r.payload_id,
                "sidecar": r.sidecar,
            })
        })
        .collect();
    json_out(&serde_json::json!({"error": error, "references": items}))
}


// ------------------------------------------------------------- retry store --
//
// Port of RetryStore / StoredVersion from update_coordinator.cc: the
// update.json "retry_after" map holds every build a background run
// leaves alone for 6 hours, importing the legacy "download_failed" map
// and rejections/*.txt markers (read-only; left in place for the older
// build that shares this data). Error-free and total: malformed entries
// are dropped by the prune, matching the C++.

pub const RETRY_AFTER_SECONDS: i64 = 6 * 60 * 60;

fn record_retry(
    retry: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    at: i64,
    reason: &[u8],
) {
    let truncated: String = String::from_utf8_lossy(&reason[..reason.len().min(512)]).to_string();
    retry.insert(
        key.to_string(),
        serde_json::json!({"at": at, "reason": truncated}),
    );
}

fn import_retry(
    retry: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    at: i64,
    reason: &[u8],
) {
    if let Some(existing) = retry.get(key) {
        if existing.is_object() {
            if let Some(existing_at) = existing.get("at").and_then(|v| v.as_i64()) {
                if existing_at >= at {
                    return;
                }
            }
        }
    }
    record_retry(retry, key, at, reason);
}

fn path_extension(file_name: &str) -> Option<String> {
    // std::filesystem::path::extension(): empty for dotfiles with a
    // single leading dot, the suffix after the last dot otherwise.
    if file_name == ".." {
        return None;
    }
    match file_name.rfind('.') {
        Some(0) | None => None,
        Some(at) => Some(file_name[at..].to_string()),
    }
}

fn path_stem(file_name: &str) -> String {
    // std::filesystem::path::stem(): filename minus extension.
    match file_name.rfind('.') {
        Some(0) | None => file_name.to_string(),
        Some(at) => file_name[..at].to_string(),
    }
}

pub fn retry_store(state: &serde_json::Value, data_root: &Path, now: i64) -> serde_json::Value {
    let mut state = state.clone();
    if !matches!(state.get("retry_after"), Some(serde_json::Value::Object(_))) {
        state["retry_after"] = serde_json::Value::Object(serde_json::Map::new());
    }
    // Legacy download_failed map imports first.
    let legacy: Vec<(String, i64)> = match state.get("download_failed") {
        Some(serde_json::Value::Object(map)) => map
            .iter()
            .filter_map(|(k, v)| v.as_i64().map(|at| (k.clone(), at)))
            .collect(),
        _ => Vec::new(),
    };
    {
        let retry = state["retry_after"].as_object_mut().unwrap();
        for (key, at) in legacy {
            import_retry(retry, &format!("download:{key}"), at, b"");
        }
    }
    // Rejection markers: rejections/<stem>.txt first line is the reason,
    // the file mtime is the rejection time.
    if let Ok(entries) = std::fs::read_dir(data_root.join("rejections")) {
        let mut markers: Vec<(String, i64, Vec<u8>)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().to_string();
            if path_extension(&file_name).as_deref() != Some(".txt") {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            use std::os::unix::fs::MetadataExt;
            let reason = std::fs::read(&path)
                .map(|bytes| {
                    let end = bytes.iter().position(|b| *b == b'\n').unwrap_or(bytes.len());
                    bytes[..end].to_vec()
                })
                .unwrap_or_default();
            markers.push((
                format!("rejected:{}", path_stem(&file_name)),
                meta.mtime(),
                reason,
            ));
        }
        markers.sort();
        let retry = state["retry_after"].as_object_mut().unwrap();
        for (key, at, reason) in &markers {
            import_retry(retry, key, *at, reason);
        }
    }
    // Prune expired/malformed entries.
    if let Some(retry) = state.get_mut("retry_after").and_then(|v| v.as_object_mut()) {
        retry.retain(|_, entry| {
            entry.is_object()
                && entry
                    .get("at")
                    .and_then(|v| v.as_i64())
                    .map(|at| now - at < RETRY_AFTER_SECONDS)
                    .unwrap_or(false)
        });
    }
    state
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoredVersion {
    pub name: String,
    pub code: u64,
}

pub fn stored_version(value: &serde_json::Value) -> StoredVersion {
    let name = match value.get("version_name") {
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => return StoredVersion::default(),
    };
    match value.get("version_code").and_then(|v| v.as_u64()) {
        Some(code) => StoredVersion { name, code },
        None => StoredVersion::default(),
    }
}

#[no_mangle]
pub extern "C" fn melon_uc_retry_store(
    state_json: *const c_char,
    data_root: *const c_char,
    now: i64,
) -> *mut c_char {
    if state_json.is_null() || data_root.is_null() {
        return std::ptr::null_mut();
    }
    let state: serde_json::Value =
        serde_json::from_str(&cstr(state_json)).unwrap_or(serde_json::Value::Null);
    let root = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(data_root) }.to_bytes()));
    let updated = retry_store(&state, root, now);
    CString::new(updated.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_uc_stored_version(value_json: *const c_char) -> *mut c_char {
    if value_json.is_null() {
        return std::ptr::null_mut();
    }
    let value: serde_json::Value =
        serde_json::from_str(&cstr(value_json)).unwrap_or(serde_json::Value::Null);
    let version = stored_version(&value);
    let doc = serde_json::json!({"version_name": version.name, "version_code": version.code});
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------------------- update planning --
//
// Port of PlanUpdateCandidates / ResolveReferenceProfile / LocateRuntime /
// LacksFmodBridge from update_coordinator.cc. Inputs arrive as one JSON
// document; filesystem probes mirror the C++ std::filesystem semantics
// (is_directory/is_regular_file follow symlinks).

#[derive(Clone, Debug, PartialEq)]
struct PlanProfile {
    version_name: String,
    version_code: u64,
    elf_build_id: String,
}

fn plan_profile(value: &serde_json::Value) -> PlanProfile {
    PlanProfile {
        version_name: value.get("version_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        version_code: value.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        elf_build_id: value.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    }
}

pub fn plan_update_candidates(input: &serde_json::Value) -> Vec<serde_json::Value> {
    let profiles: Vec<PlanProfile> = input
        .get("profiles")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().map(plan_profile).collect())
        .unwrap_or_default();
    let preferred = input.get("preferred").map(plan_profile).unwrap_or(PlanProfile {
        version_name: String::new(),
        version_code: 0,
        elf_build_id: String::new(),
    });
    let current = input.get("current").cloned().unwrap_or(serde_json::Value::Null);
    let runnable = current.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
    let runnable_code = if runnable {
        current.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0)
    } else {
        0
    };
    let latest = input.get("latest").cloned().unwrap_or(serde_json::Value::Null);
    let latest_present = latest.get("present").and_then(|v| v.as_bool()).unwrap_or(false);
    let latest_valid = latest.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
    let latest_code = latest.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0);
    let latest_name = latest.get("version_name").and_then(|v| v.as_str()).unwrap_or("");
    let latest_known = latest_present && latest_valid && latest_code >= preferred.version_code;

    let mut plans = Vec::new();
    if latest_known && (!runnable || latest_code > runnable_code) {
        let exact = profiles
            .iter()
            .find(|p| p.version_name == latest_name && p.version_code == latest_code);
        let installed = input.get("installed").cloned().unwrap_or(serde_json::Value::Null);
        let reuse_installed = installed.get("valid").and_then(|v| v.as_bool()).unwrap_or(false)
            && installed.get("version_name").and_then(|v| v.as_str()).unwrap_or("") == latest_name
            && installed.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0) == latest_code
            && installed.get("has_host_abi_profile").and_then(|v| v.as_bool()).unwrap_or(false)
            && installed.get("has_compatibility_manifest").and_then(|v| v.as_bool()).unwrap_or(false);
        plans.push(serde_json::json!({
            "version_name": latest_name,
            "version_code": latest_code,
            "exact_build_id": exact.map(|e| e.elf_build_id.as_str()),
            "exact_supported": exact.is_some(),
            "reuse_installed": reuse_installed,
            "origin": "provider latest",
        }));
    } else if !latest_known && (!runnable || preferred.version_code > runnable_code) {
        plans.push(serde_json::json!({
            "version_name": preferred.version_name,
            "version_code": preferred.version_code,
            "exact_build_id": preferred.elf_build_id,
            "exact_supported": true,
            "reuse_installed": false,
            "origin": "supported catalog",
        }));
    }
    plans
}

pub fn resolve_reference_index(
    references: &[serde_json::Value],
    profiles: &[PlanProfile],
    payloads: &Path,
) -> Option<usize> {
    let mut selected: Option<usize> = None;
    let mut selected_staged = false;
    for (index, reference) in references.iter().enumerate() {
        let ref_code = reference.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0);
        let ref_build = reference.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or("");
        let supported = profiles
            .iter()
            .any(|p| p.elf_build_id == ref_build && p.version_code == ref_code);
        if !supported {
            continue;
        }
        let payload_id = reference.get("payload_id").and_then(|v| v.as_str()).unwrap_or("");
        let staged = !payloads.as_os_str().is_empty() && payloads.join(payload_id).is_dir();
        let take = match selected {
            None => true,
            Some(current) => {
                let current_code = references[current]
                    .get("version_code")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                (staged && !selected_staged)
                    || (staged == selected_staged && current_code < ref_code)
            }
        };
        if take {
            selected = Some(index);
            selected_staged = staged;
        }
    }
    selected
}

pub fn locate_runtime(updater: &Path) -> (PathBuf, PathBuf) {
    let directory = updater.parent().unwrap_or(Path::new(""));
    let mut launcher = directory.join("melon");
    let file_name = |p: &Path| {
        p.file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    let parent = directory.parent().unwrap_or(Path::new(""));
    let library = file_name(parent);
    if file_name(directory) == "melon" && matches!(library.as_str(), "lib" | "lib64" | "libexec") {
        let public_runtime = parent.parent().unwrap_or(Path::new("")).join("bin/melon");
        if public_runtime.is_file() {
            launcher = public_runtime;
        }
    }
    let beside = directory.join("melon");
    let binary = if beside.is_file() { beside } else { launcher.clone() };
    (launcher, binary)
}

pub fn lacks_fmod_bridge(manifest_text: &str) -> bool {
    let document: serde_json::Value =
        serde_json::from_str(manifest_text).unwrap_or(serde_json::Value::Null);
    let Some(profiles) = document.get("profiles").and_then(|v| v.as_array()) else {
        return false;
    };
    let Some(first) = profiles.first() else { return false };
    if !first.is_object() {
        return false;
    }
    first.get("fmod_output_device_bridge").is_none()
}

#[no_mangle]
pub extern "C" fn melon_uc_plan_candidates(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let plans = plan_update_candidates(&input);
    let doc = serde_json::json!({"plans": plans});
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_uc_resolve_reference(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let profiles: Vec<PlanProfile> = input
        .get("profiles")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().map(plan_profile).collect())
        .unwrap_or_default();
    let references: Vec<serde_json::Value> = input
        .get("references")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let payloads = PathBuf::from(input.get("payloads").and_then(|v| v.as_str()).unwrap_or(""));
    let index = resolve_reference_index(&references, &profiles, &payloads).map(|i| i as i64).unwrap_or(-1);
    let doc = serde_json::json!({"index": index});
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_uc_locate_runtime(updater: *const c_char) -> *mut c_char {
    if updater.is_null() {
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(updater) }.to_bytes()));
    let (launcher, binary) = locate_runtime(p);
    let doc = serde_json::json!({
        "launcher": launcher.display().to_string(),
        "binary": binary.display().to_string(),
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_uc_lacks_fmod(text: *const c_char) -> i32 {
    if lacks_fmod_bridge(&cstr(text)) { 1 } else { 0 }
}


// --------------------------------------------------------- payload store --
//
// Port of ValidPayloadId / ReadRegular / ReadManifest and the
// CollectGarbage selection logic from payload_store.cc. Tree removal
// and publication stay in C++.

pub fn valid_payload_id(value: &[u8]) -> bool {
    let Some(dash) = value.iter().position(|b| *b == b'-') else {
        return false;
    };
    if dash == 0 || value.len() - dash - 1 != 40 {
        return false;
    }
    value.iter().enumerate().all(|(index, &c)| {
        index == dash
            || if index < dash {
                c.is_ascii_digit()
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
    })
}

fn read_regular_bounded(
    path: &Path,
    maximum: u64,
    missing_ok: bool,
) -> Result<String, String> {
    use std::io::Read as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if missing_ok && e.raw_os_error() == Some(2) => return Ok(String::new()),
        Err(_) => {
            return Err(format!(
                "cannot open payload-store file: {}",
                path.display()
            ))
        }
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= maximum => {}
        _ => return Err("payload-store file is not a bounded regular file".to_string()),
    }
    let mut contents = String::new();
    match file.read_to_string(&mut contents) {
        Ok(_) => Ok(contents),
        Err(_) => Err("cannot read payload-store file".to_string()),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManifestIdentity {
    pub payload_id: String,
    pub contents: String,
    pub error: String,
}

pub fn read_payload_manifest(path: &Path, missing_ok: bool) -> ManifestIdentity {
    let mut result = ManifestIdentity::default();
    match read_regular_bounded(path, 1024 * 1024, missing_ok) {
        Ok(contents) => result.contents = contents,
        Err(error) => {
            result.error = error;
            return result;
        }
    }
    if result.contents.is_empty() {
        return result;
    }
    let document: serde_json::Value =
        serde_json::from_str(&result.contents).unwrap_or(serde_json::Value::Null);
    let schema_ok = document.is_object()
        && document.get("schema_version").and_then(|v| v.as_i64()) == Some(1)
        && matches!(document.get("payload_id"), Some(serde_json::Value::String(_)));
    if !schema_ok {
        result.error = "active payload manifest is invalid".to_string();
        return result;
    }
    result.payload_id = document["payload_id"].as_str().unwrap_or("").to_string();
    let expected_path = format!("payloads/{}", result.payload_id);
    if !valid_payload_id(result.payload_id.as_bytes())
        || document.get("payload_path").and_then(|v| v.as_str()) != Some(expected_path.as_str())
    {
        result.error = "active payload manifest identity is invalid".to_string();
    }
    result
}

pub fn garbage_candidates(root: &Path, keep: &[String]) -> Result<Vec<PathBuf>, String> {
    use std::collections::HashSet;
    let mut retained: HashSet<String> = keep.iter().cloned().collect();
    for manifest in ["current.json", "previous_good.json"] {
        let identity = read_payload_manifest(&root.join(manifest), true);
        if !identity.error.is_empty() {
            return Err(identity.error);
        }
        if !identity.payload_id.is_empty() {
            retained.insert(identity.payload_id);
        }
    }
    let mut superseded: Vec<PathBuf> = Vec::new();
    let mut io_error = false;
    match std::fs::read_dir(root.join("payloads")) {
        Ok(entries) => {
            for entry in entries {
                let entry = match entry {
                    Ok(e) => e,
                    Err(_) => {
                        io_error = true;
                        break;
                    }
                };
                let name_bytes = entry.file_name();
                let name = name_bytes.as_os_str().as_bytes();
                let meta = match std::fs::symlink_metadata(entry.path()) {
                    Ok(m) => m,
                    Err(_) => {
                        io_error = true;
                        break;
                    }
                };
                let collectable = (valid_payload_id(name)
                    && !retained.contains(&entry.file_name().to_string_lossy().to_string()))
                    || name.starts_with(b".stage-");
                if meta.is_dir() && !meta.file_type().is_symlink() && collectable {
                    superseded.push(entry.path());
                }
            }
        }
        Err(_) => io_error = true,
    }
    if io_error {
        return Err("cannot inspect the payload store".to_string());
    }
    // Quarantined trees are never read back; collect them all. Iteration
    // errors here are silent in the C++ (loop just stops).
    if let Ok(entries) = std::fs::read_dir(root.join("quarantine")) {
        for entry in entries.flatten() {
            if let Ok(meta) = std::fs::symlink_metadata(entry.path()) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    superseded.push(entry.path());
                }
            } else {
                break;
            }
        }
    }
    Ok(superseded)
}

#[no_mangle]
pub extern "C" fn melon_ps_valid_payload_id(value: *const c_char) -> i32 {
    if value.is_null() {
        return 0;
    }
    let bytes = unsafe { CStr::from_ptr(value) }.to_bytes();
    if valid_payload_id(bytes) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_ps_read_manifest(path: *const c_char, missing_ok: i32) -> *mut c_char {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    let identity = read_payload_manifest(p, missing_ok != 0);
    let doc = serde_json::json!({
        "payload_id": identity.payload_id,
        "contents": identity.contents,
        "error": identity.error,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ps_garbage_candidates(root: *const c_char, keep_json: *const c_char) -> *mut c_char {
    if root.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let keep: Vec<String> = serde_json::from_str::<Vec<String>>(&cstr(keep_json))
        .unwrap_or_default();
    match garbage_candidates(root_path, &keep) {
        Ok(candidates) => {
            let items: Vec<String> = candidates
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            let doc = serde_json::json!({"error": "", "candidates": items});
            CString::new(doc.to_string()).unwrap_or_default().into_raw()
        }
        Err(error) => {
            let doc = serde_json::json!({"error": error, "candidates": []});
            CString::new(doc.to_string()).unwrap_or_default().into_raw()
        }
    }
}


// ---------------------------------------------------- payload identity --
//
// Port of ActivationManifest / ProbationActivationManifest /
// SamePayloadContent / TimestampSuffix / the ExactSupported profile
// search from payload_store.cc. All pure value construction.

pub fn activation_manifest(
    payload_id: &str,
    version_name: &str,
    version_code: u64,
    build_id: &str,
    library_sha256: &str,
    activated_at_epoch: i64,
    generation: Option<&str>,
) -> serde_json::Value {
    let mut manifest = serde_json::json!({
        "schema_version": 1,
        "payload_id": payload_id,
        "payload_path": format!("payloads/{payload_id}"),
        "version_name": version_name,
        "version_code": version_code,
        "elf_build_id": build_id,
        "payload_sha256": library_sha256,
        "activated_at_epoch": activated_at_epoch,
    });
    if let Some(generation) = generation {
        let stem = format!("{payload_id}-{generation}");
        manifest["approval_path"] = serde_json::json!(format!("approvals/{stem}.json"));
        manifest["host_abi_profile_path"] =
            serde_json::json!(format!("host_abi_profiles/{stem}.json"));
        manifest["compatibility_manifest_path"] =
            serde_json::json!(format!("compatibility_profiles/{stem}.json"));
    }
    manifest
}

fn metadata_field<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

pub fn same_payload_content(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    ["library_sha256", "base_apk_sha256", "split_apk_sha256",
     "webrtc_library_sha256", "asset_tree_sha256"]
        .iter()
        .all(|field| metadata_field(left, field) == metadata_field(right, field))
        && left.get("asset_file_count").and_then(|v| v.as_u64())
            == right.get("asset_file_count").and_then(|v| v.as_u64())
}

pub fn timestamp_suffix_at(epoch_secs: i64, pid: u32) -> String {
    format!("{epoch_secs}-{pid}")
}

pub fn timestamp_suffix_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    timestamp_suffix_at(secs, std::process::id())
}

pub fn exact_supported_find(
    profiles: &[serde_json::Value],
    version_code: u64,
    version_name: &str,
    build_id: &str,
) -> bool {
    profiles.iter().any(|profile| {
        profile.get("version_code").and_then(|v| v.as_u64()) == Some(version_code)
            && profile.get("version_name").and_then(|v| v.as_str()) == Some(version_name)
            && profile.get("elf_build_id").and_then(|v| v.as_str()) == Some(build_id)
    })
}

#[no_mangle]
pub extern "C" fn melon_ps_activation_manifest(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let generation = input
        .get("generation")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let manifest = activation_manifest(
        input.get("payload_id").and_then(|v| v.as_str()).unwrap_or(""),
        input.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
        input.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        input.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or(""),
        input.get("payload_sha256").and_then(|v| v.as_str()).unwrap_or(""),
        input.get("activated_at_epoch").and_then(|v| v.as_i64()).unwrap_or(0),
        generation,
    );
    CString::new(manifest.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ps_same_content(left_json: *const c_char, right_json: *const c_char) -> i32 {
    if left_json.is_null() || right_json.is_null() {
        return 0;
    }
    let left: serde_json::Value =
        serde_json::from_str(&cstr(left_json)).unwrap_or(serde_json::Value::Null);
    let right: serde_json::Value =
        serde_json::from_str(&cstr(right_json)).unwrap_or(serde_json::Value::Null);
    if same_payload_content(&left, &right) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_ps_timestamp_suffix() -> *mut c_char {
    CString::new(timestamp_suffix_now()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ps_exact_supported(
    profiles_json: *const c_char,
    version_code: u64,
    version_name: *const c_char,
    build_id: *const c_char,
) -> i32 {
    if profiles_json.is_null() {
        return 0;
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&cstr(profiles_json)).unwrap_or(serde_json::Value::Null);
    let profiles: Vec<serde_json::Value> = parsed.as_array().cloned().unwrap_or_default();
    if exact_supported_find(&profiles, version_code, &cstr(version_name), &cstr(build_id)) {
        1
    } else {
        0
    }
}


// ------------------------------------------- populated store result --
//
// Port of PopulateInspectedResult's manifest validation and
// PersistPayloadSha256's decision logic from payload_store.cc.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PopulatedResult {
    pub payload_id: String,
    pub payload_directory: String,
    pub version_name: String,
    pub version_code: u64,
    pub build_id: String,
    pub host_abi_profile: String,
    pub compatibility_manifest: String,
    pub approval_receipt: String,
    pub error: String,
}

pub fn populate_inspected(
    root: &Path,
    manifest_payload_id: &str,
    manifest_contents: &str,
    inspect: &serde_json::Value,
) -> PopulatedResult {
    let mut result = PopulatedResult {
        payload_id: manifest_payload_id.to_string(),
        payload_directory: root
            .join("payloads")
            .join(manifest_payload_id)
            .display()
            .to_string(),
        ..Default::default()
    };
    let inspect_error = inspect.get("error").and_then(|v| v.as_str()).unwrap_or("");
    let inspect_id = inspect.get("payload_id").and_then(|v| v.as_str()).unwrap_or("");
    if !inspect_error.is_empty() || inspect_id != manifest_payload_id {
        result.error = if inspect_error.is_empty() {
            "current payload identity mismatch".to_string()
        } else {
            inspect_error.to_string()
        };
        return result;
    }
    let inspect_name = inspect.get("version_name").and_then(|v| v.as_str()).unwrap_or("");
    let inspect_code = inspect.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0);
    let inspect_build = inspect.get("build_id").and_then(|v| v.as_str()).unwrap_or("");
    let inspect_library = inspect.get("library_sha256").and_then(|v| v.as_str()).unwrap_or("");
    result.version_name = inspect_name.to_string();
    result.version_code = inspect_code;
    result.build_id = inspect_build.to_string();

    let document: serde_json::Value =
        serde_json::from_str(manifest_contents).unwrap_or(serde_json::Value::Null);
    let manifest_valid = document.is_object()
        && matches!(document.get("version_name"), Some(serde_json::Value::String(_)))
        && matches!(document.get("elf_build_id"), Some(serde_json::Value::String(_)))
        && document.get("version_code").and_then(|v| v.as_u64()).map(|c| c != 0).unwrap_or(false)
        && document.get("version_name").and_then(|v| v.as_str()).unwrap_or("") == inspect_name
        && document.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0) == inspect_code
        && document.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or("") == inspect_build;
    if !manifest_valid {
        result.error = "active payload manifest is invalid".to_string();
        return result;
    }
    if let Some(cached) = document.get("payload_sha256") {
        if cached.as_str() != Some(inspect_library) {
            result.error = "active payload manifest hash does not match payload".to_string();
            return result;
        }
    }
    for field in ["host_abi_profile_path", "compatibility_manifest_path", "approval_path"] {
        if let Some(value) = document.get(field) {
            if !value.is_string() {
                result.error = "active payload approval reference set is invalid".to_string();
                return result;
            }
        }
    }
    let profile = document.get("host_abi_profile_path").and_then(|v| v.as_str()).unwrap_or("");
    let compatibility = document.get("compatibility_manifest_path").and_then(|v| v.as_str()).unwrap_or("");
    let receipt = document.get("approval_path").and_then(|v| v.as_str()).unwrap_or("");
    if !profile.is_empty() || !compatibility.is_empty() || !receipt.is_empty() {
        if profile.is_empty() || compatibility.is_empty() || receipt.is_empty() {
            result.error = "active payload approval reference set is incomplete".to_string();
            return result;
        }
        result.host_abi_profile = root.join(profile).display().to_string();
        result.compatibility_manifest = root.join(compatibility).display().to_string();
        result.approval_receipt = root.join(receipt).display().to_string();
    }
    result
}

/// Returns (error, needs_write, new_contents_pretty_with_newline).
pub fn persist_sha256_decision(
    manifest_contents: &str,
    library_sha256: &str,
) -> (String, bool, String) {
    let mut document: serde_json::Value =
        serde_json::from_str(manifest_contents).unwrap_or(serde_json::Value::Null);
    if !document.is_object() {
        return ("active payload manifest is invalid".to_string(), false, String::new());
    }
    if let Some(cached) = document.get("payload_sha256") {
        if cached.as_str() != Some(library_sha256) {
            return (
                "active payload manifest hash does not match payload".to_string(),
                false,
                String::new(),
            );
        }
        return (String::new(), false, String::new());
    }
    document["payload_sha256"] = serde_json::Value::String(library_sha256.to_string());
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_default();
    text.push('\n');
    (String::new(), true, text)
}

#[no_mangle]
pub extern "C" fn melon_ps_populate(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let root = PathBuf::from(input.get("root").and_then(|v| v.as_str()).unwrap_or(""));
    let manifest = input.get("manifest").cloned().unwrap_or(serde_json::Value::Null);
    let inspect = input.get("inspect").cloned().unwrap_or(serde_json::Value::Null);
    let r = populate_inspected(
        &root,
        manifest.get("payload_id").and_then(|v| v.as_str()).unwrap_or(""),
        manifest.get("contents").and_then(|v| v.as_str()).unwrap_or(""),
        &inspect,
    );
    let doc = serde_json::json!({
        "error": r.error,
        "payload_id": r.payload_id,
        "payload_directory": r.payload_directory,
        "version_name": r.version_name,
        "version_code": r.version_code,
        "build_id": r.build_id,
        "host_abi_profile": r.host_abi_profile,
        "compatibility_manifest": r.compatibility_manifest,
        "approval_receipt": r.approval_receipt,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ps_persist_sha256(contents: *const c_char, library_sha256: *const c_char) -> *mut c_char {
    if contents.is_null() {
        return std::ptr::null_mut();
    }
    let (error, needs_write, new_contents) =
        persist_sha256_decision(&cstr(contents), &cstr(library_sha256));
    let doc = serde_json::json!({
        "error": error,
        "needs_write": needs_write,
        "contents": new_contents,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------- atomic manifest writes --
//
// Port of WriteAtomic / FlushFilesystem / NoPendingRecovery /
// RemoveRecovery from payload_store.cc. Fault injection arrives via a
// callback (phase: 0 create, 1 write, 2 file fsync, 3 rename), exactly
// like the C++ ManifestWriteFault hook.

use std::sync::atomic::{AtomicU64, Ordering};

pub type FaultFn = unsafe extern "C" fn(*const c_char, i32, *mut std::ffi::c_void) -> i32;

static MANIFEST_GENERATION: AtomicU64 = AtomicU64::new(0);

fn fault_triggered(fault: Option<FaultFn>, ctx: *mut std::ffi::c_void, destination: &Path, phase: i32) -> bool {
    let Some(f) = fault else { return false };
    let dest = CString::new(destination.as_os_str().as_bytes()).unwrap_or_default();
    let rc = unsafe { f(dest.as_ptr(), phase, ctx) };
    rc != 0
}

/// Returns Err(error_message) mirroring the C++ WriteAtomic failures.
pub fn write_atomic(
    root: &Path,
    destination: &Path,
    contents: &[u8],
    fault: Option<FaultFn>,
    fault_ctx: *mut std::ffi::c_void,
) -> Result<(), String> {
    use std::io::Write as _;
    let generation = MANIFEST_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let temporary = root.join(format!(".manifest-{}-{generation}", std::process::id()));
    let create_err = "cannot create atomic payload manifest".to_string();
    if fault_triggered(fault, fault_ctx, destination, 0) {
        return Err(create_err);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW | O_CLOEXEC)
        .mode(0o644);
    let mut file = match opts.open(&temporary) {
        Ok(f) => f,
        Err(_) => return Err(create_err),
    };
    let mut offset = 0;
    while offset < contents.len() {
        if fault_triggered(fault, fault_ctx, destination, 1) {
            let _ = std::fs::remove_file(&temporary);
            return Err("cannot write atomic payload manifest".to_string());
        }
        match file.write(&contents[offset..]) {
            Ok(0) => {
                let _ = std::fs::remove_file(&temporary);
                return Err("cannot write atomic payload manifest".to_string());
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = std::fs::remove_file(&temporary);
                return Err("cannot write atomic payload manifest".to_string());
            }
        }
    }
    let synced = !fault_triggered(fault, fault_ctx, destination, 2) && file.sync_all().is_ok();
    drop(file);
    if !synced {
        let _ = std::fs::remove_file(&temporary);
        return Err("cannot persist atomic payload manifest".to_string());
    }
    let rename_ok = !fault_triggered(fault, fault_ctx, destination, 3)
        && std::fs::rename(&temporary, destination).is_ok();
    if !rename_ok {
        let _ = std::fs::remove_file(&temporary);
        return Err("cannot publish atomic payload manifest".to_string());
    }
    // Best-effort directory fsync, mirroring the C++.
    let mut dir_opts = std::fs::OpenOptions::new();
    dir_opts.read(true).custom_flags(O_DIRECTORY | O_CLOEXEC);
    if let Ok(dir) = dir_opts.open(root) {
        let _ = dir.sync_all();
    }
    Ok(())
}

extern "C" {
    fn syncfs(fd: i32) -> i32;
    fn sync();
}

pub fn flush_filesystem(fd: i32) -> bool {
    let rc = unsafe { syncfs(fd) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(38) {
        // ENOSYS
        return false;
    }
    unsafe { sync() };
    true
}

pub const PREVIOUS_RECOVERY: &str = ".previous_good-recovery.json";
pub const ABSENT_RECOVERY: &str = ".previous_good-recovery.absent";

pub fn no_pending_recovery(root: &Path) -> Result<(), String> {
    for name in [PREVIOUS_RECOVERY, ABSENT_RECOVERY] {
        match std::fs::symlink_metadata(root.join(name)) {
            Ok(_) => {
                return Err(format!(
                    "previous_good recovery is pending: {}",
                    root.join(name).display()
                ))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "cannot inspect previous_good recovery: {}",
                    errno_text(&e)
                ))
            }
        }
    }
    Ok(())
}

/// Mirrors RemoveRecovery: appends to `error` on failure.
pub fn remove_recovery(path: &Path, current_published: bool, error: &str) -> (bool, String) {
    match std::fs::remove_file(path) {
        Ok(()) => (true, error.to_string()),
        Err(e) => {
            let mut message = error.to_string();
            if !message.is_empty() {
                message.push_str("; ");
            }
            if current_published {
                message.push_str("current manifest published; ");
            }
            message.push_str(&format!(
                "cannot remove previous_good recovery: {}; recovery retained at {}",
                errno_text(&e),
                path.display()
            ));
            (false, message)
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_ps_write_atomic(
    root: *const c_char,
    destination: *const c_char,
    contents: *const u8,
    contents_len: usize,
    fault_addr: usize,
    fault_ctx: *mut std::ffi::c_void,
    err_out: *mut *mut c_char,
) -> i32 {
    if root.is_null() || destination.is_null() {
        if !err_out.is_null() {
            if let Ok(cs) = CString::new("cannot create atomic payload manifest") {
                unsafe { *err_out = cs.into_raw() };
            }
        }
        return 0;
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let dest_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(destination) }.to_bytes()));
    let data = if contents.is_null() || contents_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(contents, contents_len) }
    };
    let fault: Option<FaultFn> = if fault_addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&fault_addr) })
    };
    match write_atomic(root_path, dest_path, data, fault, fault_ctx) {
        Ok(()) => 1,
        Err(message) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(message) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_ps_flush_filesystem(fd: i32) -> i32 {
    if flush_filesystem(fd) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_ps_no_pending_recovery(root: *const c_char, err_out: *mut *mut c_char) -> i32 {
    if root.is_null() {
        return 0;
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    match no_pending_recovery(root_path) {
        Ok(()) => 1,
        Err(message) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(message) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_ps_remove_recovery(
    path: *const c_char,
    current_published: i32,
    error_in: *const c_char,
) -> *mut c_char {
    if path.is_null() {
        return CString::new("").unwrap_or_default().into_raw();
    }
    let path_ref = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    let (ok, message) = remove_recovery(path_ref, current_published != 0, &cstr(error_in));
    let doc = serde_json::json!({"ok": ok, "error": message});
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------------------- payload trees --
//
// Port of CloneOrCopyFile / CopyTree / RemovePayloadTree /
// QuarantinePayloadCollision from payload_store.cc. The reflink and
// copy_file_range fast paths are attempted exactly like the C++, with
// the buffered copy as fallback.

use std::io::{Read as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::io::{AsRawFd as _, FromRawFd as _, IntoRawFd as _};

const O_CLOEXEC_: i32 = 0o2000000;
const O_NOFOLLOW_: i32 = 0o400000;
const O_DIRECTORY_: i32 = 0o200000;

extern "C" {
    fn ioctl(fd: i32, request: u64, arg: i32) -> i32;
    fn copy_file_range(
        fd_in: i32,
        off_in: *mut i64,
        fd_out: i32,
        off_out: *mut i64,
        len: usize,
        flags: u32,
    ) -> isize;
    fn close(fd: i32) -> i32;
    fn ftruncate(fd: i32, length: i64) -> i32;
    fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
}

const FICLONE: u64 = 0x4004_9409;
const SEEK_SET: i32 = 0;

fn close_fd(file: std::fs::File) -> bool {
    let fd = file.into_raw_fd();
    let rc = unsafe { close(fd) };
    rc == 0
}

fn plain_copy(input_fd: i32, output_fd: i32) -> bool {
    // Buffered fallback on raw fds (offsets are where the caller left them).
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let mut chunk = [0u8; 0];
        let _ = &mut chunk;
        // SAFETY: read via a File view over the borrowed fd.
        let mut borrowed = unsafe { std::fs::File::from_raw_fd(input_fd) };
        let result = borrowed.read(&mut buffer);
        std::mem::forget(borrowed);
        match result {
            Ok(0) => return true,
            Ok(n) => {
                let mut offset = 0;
                while offset < n {
                    let mut out = unsafe { std::fs::File::from_raw_fd(output_fd) };
                    let written = out.write(&buffer[offset..n]);
                    std::mem::forget(out);
                    match written {
                        Ok(0) => return false,
                        Ok(w) => offset += w,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => return false,
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
}

pub fn clone_or_copy_file(source: &Path, destination: &Path) -> bool {
    let mut in_opts = std::fs::OpenOptions::new();
    in_opts.read(true).custom_flags(O_NOFOLLOW_ | O_CLOEXEC_);
    let input = match in_opts.open(source) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let metadata = match input.metadata() {
        Ok(m) if m.is_file() => m,
        _ => return false,
    };
    let mut out_opts = std::fs::OpenOptions::new();
    out_opts
        .write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW_ | O_CLOEXEC_)
        .mode(0o600);
    let output = match out_opts.open(destination) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let in_fd = input.as_raw_fd();
    let out_fd = output.as_raw_fd();
    let size = metadata.len() as i64;

    let mut copied = false;
    // Reflink attempt (Linux): clone extents, verify resulting size.
    let clone_rc = unsafe { ioctl(out_fd, FICLONE, in_fd) };
    if clone_rc == 0 {
        if let Ok(meta) = output.metadata() {
            copied = meta.len() as i64 == size;
        }
    }
    if !copied {
        // copy_file_range fast path; on partial failure rewind both fds
        // completely before the portable fallback.
        let mut remaining = size;
        let mut cfr_ok = true;
        while remaining > 0 {
            let moved = unsafe {
                copy_file_range(in_fd, std::ptr::null_mut(), out_fd, std::ptr::null_mut(), remaining as usize, 0)
            };
            if moved < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                cfr_ok = false;
                break;
            }
            if moved == 0 {
                cfr_ok = false;
                break;
            }
            remaining -= moved as i64;
        }
        copied = cfr_ok && remaining == 0;
        if !copied {
            let rewind_ok = unsafe { ftruncate(out_fd, 0) } == 0
                && unsafe { lseek(in_fd, 0, SEEK_SET) } == 0
                && unsafe { lseek(out_fd, 0, SEEK_SET) } == 0;
            if !rewind_ok {
                drop(input);
                drop(output);
                let _ = std::fs::remove_file(destination);
                return false;
            }
        }
    }
    if !copied && !plain_copy(in_fd, out_fd) {
        drop(input);
        drop(output);
        let _ = std::fs::remove_file(destination);
        return false;
    }
    drop(input);
    if !close_fd(output) {
        let _ = std::fs::remove_file(destination);
        return false;
    }
    true
}

fn plain_copy_create_new(source: &Path, destination: &Path) -> bool {
    let mut in_opts = std::fs::OpenOptions::new();
    in_opts.read(true).custom_flags(O_NOFOLLOW_ | O_CLOEXEC_);
    let Ok(mut input) = in_opts.open(source) else { return false };
    let mut out_opts = std::fs::OpenOptions::new();
    out_opts
        .write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW_ | O_CLOEXEC_)
        .mode(0o600);
    let Ok(mut output) = out_opts.open(destination) else { return false };
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if output.write_all(&buffer[..n]).is_err() {
                    let _ = std::fs::remove_file(destination);
                    return false;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = std::fs::remove_file(destination);
                return false;
            }
        }
    }
    true
}

pub fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    match std::fs::create_dir(destination) {
        Ok(()) => {}
        Err(_) => return Err("cannot create immutable payload staging directory".to_string()),
    }
    fn walk(src: &Path, dst: &Path) -> Result<(), String> {
        let entries = match std::fs::read_dir(src) {
            Ok(e) => e,
            Err(_) => return Err("cannot copy payload into immutable store".to_string()),
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => return Err("cannot copy payload into immutable store".to_string()),
            };
            let meta = match std::fs::symlink_metadata(entry.path()) {
                Ok(m) => m,
                Err(_) => return Err("cannot copy payload into immutable store".to_string()),
            };
            let file_type = meta.file_type();
            let output = dst.join(entry.file_name());
            if file_type.is_symlink() || !(file_type.is_dir() || file_type.is_file()) {
                return Err("payload tree contains an unsafe entry".to_string());
            }
            if file_type.is_dir() {
                std::fs::create_dir(&output)
                    .map_err(|_| "cannot copy payload into immutable store".to_string())?;
                walk(&entry.path(), &output)?;
            } else if !clone_or_copy_file(&entry.path(), &output) {
                // std::filesystem::copy_file(none) semantics: fails when
                // the destination already exists.
                if std::fs::symlink_metadata(&output).is_ok() || !plain_copy_create_new(&entry.path(), &output) {
                    return Err("cannot copy payload into immutable store".to_string());
                }
            }
        }
        Ok(())
    }
    walk(source, destination)?;
    // Make the whole tree read-only (files 0444, directories 0555).
    fn lock_down(path: &Path) -> Result<(), String> {
        let message = "cannot make staged payload immutable".to_string();
        let meta = std::fs::symlink_metadata(path).map_err(|_| message.clone())?;
        let mode = if meta.is_dir() { 0o555 } else { 0o444 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|_| message.clone())?;
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).map_err(|_| message.clone())? {
                let entry = entry.map_err(|_| message.clone())?;
                lock_down(&entry.path())?;
            }
        }
        Ok(())
    }
    lock_down(destination)
}

pub fn remove_payload_tree(payload: &Path) -> (bool, u64) {
    // Best-effort owner-write on the root, mirroring the C++.
    if let Ok(meta) = std::fs::symlink_metadata(payload) {
        let mode = meta.permissions().mode() | 0o200;
        let _ = std::fs::set_permissions(payload, std::fs::Permissions::from_mode(mode));
    } else if !payload.symlink_metadata().is_ok() {
        // Missing root: remove_all on a nonexistent path is a no-op success.
        return (true, 0);
    }
    fn remove_rec(path: &Path, freed: &mut u64) -> bool {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(_) => return true, // vanished mid-walk: nothing to do
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            if meta.is_file() {
                *freed += meta.len();
            }
            return std::fs::remove_file(path).is_ok();
        }
        // Directory: unlock, recurse, then remove the directory itself.
        let mode = meta.permissions().mode() | 0o200;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        let Ok(entries) = std::fs::read_dir(path) else {
            return false;
        };
        let mut ok = true;
        for entry in entries.flatten() {
            if !remove_rec(&entry.path(), freed) {
                ok = false;
            }
        }
        ok && std::fs::remove_dir(path).is_ok()
    }
    let mut freed = 0u64;
    let ok = remove_rec(payload, &mut freed);
    (ok, if ok { freed } else { 0 })
}

pub fn quarantine_collision(
    root: &Path,
    payload: &Path,
    payload_id: &str,
) -> Result<(), String> {
    let quarantine = root
        .join("quarantine")
        .join(format!("{}-{}", payload_id, timestamp_suffix_now()));
    if let Some(parent) = quarantine.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!("cannot create corrupt payload quarantine: {}", errno_text(&e))
        })?;
    }
    let meta = std::fs::symlink_metadata(payload)
        .map_err(|e| format!("cannot inspect corrupt payload collision: {}", errno_text(&e)))?;
    let read_only_directory = meta.is_dir()
        && !meta.file_type().is_symlink()
        && meta.permissions().mode() & 0o200 == 0;
    let original_mode = meta.permissions().mode();
    if read_only_directory {
        let unlocked = std::fs::Permissions::from_mode(original_mode | 0o200);
        std::fs::set_permissions(payload, unlocked).map_err(|e| {
            format!("cannot unlock corrupt payload collision: {}", errno_text(&e))
        })?;
    }
    if let Err(e) = std::fs::rename(payload, &quarantine) {
        if read_only_directory {
            let _ = std::fs::set_permissions(payload, std::fs::Permissions::from_mode(original_mode));
        }
        return Err(format!(
            "cannot quarantine corrupt payload collision: {}",
            errno_text(&e)
        ));
    }
    if read_only_directory {
        let _ = std::fs::set_permissions(&quarantine, std::fs::Permissions::from_mode(original_mode));
    }
    Ok(())
}

#[no_mangle]
pub extern "C" fn melon_ps_clone_copy(source: *const c_char, destination: *const c_char) -> i32 {
    if source.is_null() || destination.is_null() {
        return 0;
    }
    let s = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(source) }.to_bytes()));
    let d = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(destination) }.to_bytes()));
    if clone_or_copy_file(s, d) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_ps_copy_tree(source: *const c_char, destination: *const c_char, err_out: *mut *mut c_char) -> i32 {
    if source.is_null() || destination.is_null() {
        return 0;
    }
    let s = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(source) }.to_bytes()));
    let d = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(destination) }.to_bytes()));
    match copy_tree(s, d) {
        Ok(()) => 1,
        Err(message) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(message) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_ps_remove_tree(path: *const c_char, freed_out: *mut u64) -> i32 {
    if path.is_null() {
        return 0;
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    let (ok, freed) = remove_payload_tree(p);
    if ok && !freed_out.is_null() {
        unsafe { *freed_out = freed };
    }
    if ok { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_ps_quarantine(
    root: *const c_char,
    payload: *const c_char,
    payload_id: *const c_char,
    err_out: *mut *mut c_char,
) -> i32 {
    if root.is_null() || payload.is_null() {
        return 0;
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let payload_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(payload) }.to_bytes()));
    match quarantine_collision(root_path, payload_path, &cstr(payload_id)) {
        Ok(()) => 1,
        Err(message) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(message) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            0
        }
    }
}


// ------------------------------------------- publication / recovery --
//
// Port of RecoverPublication + PublishActivation orchestration from
// payload_store.cc. The installed-payload proof (PopulateInspectedResult
// + VerifyPreparedPayload) arrives via callback; manifest reads/writes
// and recovery cleanup are the Rust helpers above.

pub type VerifyInstalledFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *mut std::ffi::c_void) -> i32;

fn verify_installed(
    verify: Option<VerifyInstalledFn>,
    verify_ctx: *mut std::ffi::c_void,
    root: &Path,
    manifest: &ManifestIdentity,
) -> bool {
    let Some(f) = verify else { return false };
    let root_cs = CString::new(root.as_os_str().as_bytes()).unwrap_or_default();
    let id_cs = CString::new(manifest.payload_id.as_str()).unwrap_or_default();
    let contents_cs = CString::new(manifest.contents.as_str()).unwrap_or_default();
    let rc = unsafe { f(root_cs.as_ptr(), id_cs.as_ptr(), contents_cs.as_ptr(), verify_ctx) };
    rc != 0
}

pub fn recover_publication(
    root: &Path,
    fault: Option<FaultFn>,
    fault_ctx: *mut std::ffi::c_void,
    verify: Option<VerifyInstalledFn>,
    verify_ctx: *mut std::ffi::c_void,
) -> (bool, String) {
    let mut error = match no_pending_recovery(root) {
        Ok(()) => return (true, String::new()),
        Err(message) => message,
    };
    let current = read_payload_manifest(&root.join("current.json"), true);
    if !current.error.is_empty()
        || current.payload_id.is_empty()
        || !verify_installed(verify, verify_ctx, root, &current)
    {
        return (false, error);
    }
    for name in [PREVIOUS_RECOVERY, ABSENT_RECOVERY] {
        let recovery = root.join(name);
        match std::fs::symlink_metadata(&recovery) {
            Ok(meta) => {
                if !meta.is_file() {
                    return (false, error);
                }
            }
            Err(_) => continue,
        }
        let previous_path = root.join("previous_good.json");
        let previous = read_payload_manifest(&previous_path, true);
        if !previous.error.is_empty() && previous.contents.is_empty() {
            return (false, error);
        }
        let names_current = previous.payload_id == current.payload_id;
        if names_current || !previous.error.is_empty() || previous.payload_id.is_empty() {
            let snapshot = read_payload_manifest(&recovery, false);
            if !snapshot.error.is_empty() && snapshot.contents.is_empty() {
                return (false, error);
            }
            let mut restore_error = String::new();
            if snapshot.error.is_empty() && !snapshot.payload_id.is_empty() {
                if let Err(message) = write_atomic(
                    root,
                    &previous_path,
                    snapshot.contents.as_bytes(),
                    fault,
                    fault_ctx,
                ) {
                    restore_error = message;
                }
            } else if names_current {
                if let Err(e) = std::fs::remove_file(&previous_path) {
                    restore_error = format!(
                        "cannot restore absence of previous_good: {}",
                        errno_text(&e)
                    );
                }
            }
            if !restore_error.is_empty() {
                error.push_str("; ");
                error.push_str(&restore_error);
                return (false, error);
            }
        }
        let (ok, message) = remove_recovery(&recovery, false, &error);
        error = message;
        if !ok {
            return (false, error);
        }
    }
    (true, String::new())
}

pub fn publish_activation(
    root: &Path,
    payload_id: &str,
    contents: &[u8],
    fault: Option<FaultFn>,
    fault_ctx: *mut std::ffi::c_void,
    verify: Option<VerifyInstalledFn>,
    verify_ctx: *mut std::ffi::c_void,
) -> (bool, String) {
    let (ok, error) = recover_publication(root, fault, fault_ctx, verify, verify_ctx);
    if !ok {
        return (false, error);
    }
    let current = read_payload_manifest(&root.join("current.json"), true);
    if !current.error.is_empty() {
        return (false, current.error);
    }
    let current_path = root.join("current.json");
    if current.contents.is_empty() || current.payload_id == payload_id {
        return match write_atomic(root, &current_path, contents, fault, fault_ctx) {
            Ok(()) => (true, String::new()),
            Err(message) => (false, message),
        };
    }
    let previous_path = root.join("previous_good.json");
    let previous_present = match std::fs::symlink_metadata(&previous_path) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return (
                false,
                format!("cannot inspect previous_good manifest: {}", errno_text(&e)),
            )
        }
    };
    let previous = if previous_present {
        match read_regular_bounded(&previous_path, 1024 * 1024, false) {
            Ok(bytes) => bytes,
            Err(message) => return (false, message),
        }
    } else {
        String::new()
    };
    // read_regular_bounded returns String; previous bytes for the snapshot
    // must be the raw file contents (valid UTF-8 in practice: manifests).
    let recovery = root.join(if previous_present {
        PREVIOUS_RECOVERY
    } else {
        ABSENT_RECOVERY
    });
    let snapshot: &[u8] = if previous_present {
        previous.as_bytes()
    } else {
        b"absent\n"
    };
    if let Err(message) = write_atomic(root, &recovery, snapshot, fault, fault_ctx) {
        return (false, message);
    }
    if let Err(message) = write_atomic(root, &previous_path, current.contents.as_bytes(), fault, fault_ctx) {
        let mut error = message;
        let (_, message) = remove_recovery(&recovery, false, &error);
        error = message;
        return (false, error);
    }
    if let Err(message) = write_atomic(root, &current_path, contents, fault, fault_ctx) {
        let mut error = message;
        let mut restore_error = String::new();
        if previous_present {
            if let Err(restore) =
                write_atomic(root, &previous_path, previous.as_bytes(), fault, fault_ctx)
            {
                restore_error = restore;
            }
        } else if let Err(e) = std::fs::remove_file(&previous_path) {
            restore_error = format!(
                "cannot restore absence of previous_good: {}",
                errno_text(&e)
            );
        }
        if !restore_error.is_empty() {
            error.push_str(&format!(
                "; previous_good restoration failed: {restore_error}; recovery retained at {}",
                recovery.display()
            ));
        } else {
            let (_, message) = remove_recovery(&recovery, false, &error);
            error = message;
        }
        return (false, error);
    }
    let (ok, message) = remove_recovery(&recovery, true, "");
    (ok, message)
}

fn set_err_string(err_out: *mut *mut c_char, message: &str) {
    if !err_out.is_null() {
        if let Ok(cs) = CString::new(message) {
            unsafe { *err_out = cs.into_raw() };
        }
    }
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
pub extern "C" fn melon_ps_recover_publication(
    root: *const c_char,
    fault_addr: usize,
    fault_ctx: *mut std::ffi::c_void,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
    err_out: *mut *mut c_char,
) -> i32 {
    if root.is_null() {
        return 0;
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let (ok, error) = recover_publication(
        root_path,
        fn_from_addr(fault_addr),
        fault_ctx,
        fn_from_addr(verify_addr),
        verify_ctx,
    );
    if !ok {
        set_err_string(err_out, &error);
    }
    if ok { 1 } else { 0 }
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ps_publish_activation(
    root: *const c_char,
    payload_id: *const c_char,
    contents: *const u8,
    contents_len: usize,
    fault_addr: usize,
    fault_ctx: *mut std::ffi::c_void,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
    err_out: *mut *mut c_char,
) -> i32 {
    if root.is_null() || payload_id.is_null() {
        return 0;
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let data = if contents.is_null() || contents_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(contents, contents_len) }
    };
    let (ok, error) = publish_activation(
        root_path,
        &cstr(payload_id),
        data,
        fn_from_addr(fault_addr),
        fault_ctx,
        fn_from_addr(verify_addr),
        verify_ctx,
    );
    if !ok {
        set_err_string(err_out, &error);
    }
    if ok { 1 } else { 0 }
}


// ------------------------------------------- store stage/promote flow --
//
// Port of PayloadStore::Stage / Promote / InspectCurrent / Rollback
// orchestration from payload_store.cc. Inspection, verification, and
// candidate-approval validation arrive via callbacks (their C++
// implementations are already Rust-backed or approval-specific).

pub type InspectFn = unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type ValidateApprovalFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *mut std::ffi::c_void) -> *mut c_char;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoreResult {
    pub payload_id: String,
    pub payload_directory: String,
    pub host_abi_profile: String,
    pub compatibility_manifest: String,
    pub approval_receipt: String,
    pub version_name: String,
    pub version_code: u64,
    pub build_id: String,
    pub error: String,
}

fn inspect_json(
    f: Option<InspectFn>,
    ctx: *mut std::ffi::c_void,
    dir: &Path,
) -> serde_json::Value {
    let Some(f) = f else {
        return serde_json::json!({"error": "payload root is not a real directory"});
    };
    let cs = CString::new(dir.as_os_str().as_bytes()).unwrap_or_default();
    let raw = unsafe { f(cs.as_ptr(), ctx) };
    if raw.is_null() {
        return serde_json::json!({"error": "payload root is not a real directory"});
    }
    let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
    unsafe {
        let _ = CString::from_raw(raw);
    }
    serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
}

fn meta_str(inspect: &serde_json::Value, key: &str) -> String {
    inspect.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}
fn meta_code(inspect: &serde_json::Value) -> u64 {
    inspect.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0)
}

fn result_json(r: &StoreResult) -> serde_json::Value {
    serde_json::json!({
        "payload_id": r.payload_id,
        "payload_directory": r.payload_directory,
        "host_abi_profile": r.host_abi_profile,
        "compatibility_manifest": r.compatibility_manifest,
        "approval_receipt": r.approval_receipt,
        "version_name": r.version_name,
        "version_code": r.version_code,
        "build_id": r.build_id,
        "error": r.error,
    })
}

pub fn stage_payload(
    root: &Path,
    prepared: &Path,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    verify: Option<InspectFn>,
    verify_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    let mut result = StoreResult::default();
    let verified = inspect_json(inspect, inspect_ctx, prepared);
    if !meta_str(&verified, "error").is_empty() {
        result.error = meta_str(&verified, "error");
        return result;
    }
    result.payload_id = meta_str(&verified, "payload_id");
    result.payload_directory = root
        .join("payloads")
        .join(&result.payload_id)
        .display()
        .to_string();
    result.version_name = meta_str(&verified, "version_name");
    result.version_code = meta_code(&verified);
    result.build_id = meta_str(&verified, "build_id");
    let destination = PathBuf::from(&result.payload_directory);
    if destination.exists() {
        let existing = inspect_json(verify, verify_ctx, &destination);
        if meta_str(&existing, "error").is_empty()
            && meta_str(&existing, "payload_id") == result.payload_id
            && same_payload_content(&existing, &verified)
        {
            return result;
        }
        if let Err(e) = quarantine_collision(root, &destination, &result.payload_id) {
            result.error = e;
            return result;
        }
    }
    let staging = root
        .join("payloads")
        .join(format!(".stage-{}-{}", result.payload_id, std::process::id()));
    let _ = remove_payload_tree(&staging);
    // Open the payloads directory before copying so flush reports errors.
    let payloads_dir = root.join("payloads");
    let mut dir_opts = std::fs::OpenOptions::new();
    dir_opts.read(true).custom_flags(O_DIRECTORY_ | O_CLOEXEC_);
    let payloads_file = match dir_opts.open(&payloads_dir) {
        Ok(f) => f,
        Err(_) => {
            result.error = "cannot open payload store".to_string();
            return result;
        }
    };
    if let Err(e) = copy_tree(prepared, &staging) {
        let _ = remove_payload_tree(&staging);
        result.error = e;
        return result;
    }
    let staged = inspect_json(verify, verify_ctx, &staging);
    if !meta_str(&staged, "error").is_empty() || meta_str(&staged, "payload_id") != result.payload_id {
        let _ = remove_payload_tree(&staging);
        result.error = if meta_str(&staged, "error").is_empty() {
            "staged payload identity changed".to_string()
        } else {
            meta_str(&staged, "error")
        };
        return result;
    }
    if std::fs::rename(&staging, &destination).is_err() {
        result.error = "cannot publish immutable payload".to_string();
        return result;
    }
    if !flush_filesystem(payloads_file.as_raw_fd()) {
        let _ = remove_payload_tree(&destination);
        result.error = "cannot persist immutable payload".to_string();
    }
    result
}

fn exact_supported_rust(
    compatibility: &Path,
    inspect: &serde_json::Value,
    guest_abi: &str,
) -> Result<bool, String> {
    let (profiles, error) = load_compatibility_catalog(compatibility, guest_abi);
    if !error.is_empty() {
        return Err(error);
    }
    let list: Vec<serde_json::Value> = profiles
        .iter()
        .map(|p| {
            serde_json::json!({
                "version_name": p.version_name,
                "version_code": p.version_code,
                "elf_build_id": p.elf_build_id,
            })
        })
        .collect();
    Ok(exact_supported_find(
        &list,
        meta_code(inspect),
        &meta_str(inspect, "version_name"),
        &meta_str(inspect, "build_id"),
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn promote_payload(
    root: &Path,
    compatibility_manifest: &Path,
    payload_id: &str,
    guest_abi: &str,
    verify: Option<InspectFn>,
    verify_ctx: *mut std::ffi::c_void,
    fault: Option<FaultFn>,
    fault_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    let mut result = StoreResult::default();
    if !valid_payload_id(payload_id.as_bytes()) {
        result.error = "invalid payload ID".to_string();
        return result;
    }
    result.payload_id = payload_id.to_string();
    result.payload_directory = root
        .join("payloads")
        .join(payload_id)
        .display()
        .to_string();
    let payload = inspect_json(verify, verify_ctx, Path::new(&result.payload_directory));
    if !meta_str(&payload, "error").is_empty() || meta_str(&payload, "payload_id") != payload_id {
        result.error = if meta_str(&payload, "error").is_empty() {
            "payload directory identity mismatch".to_string()
        } else {
            meta_str(&payload, "error")
        };
        return result;
    }
    match exact_supported_rust(compatibility_manifest, &payload, guest_abi) {
        Err(e) => {
            result.error = e;
            return result;
        }
        Ok(false) => {
            result.error = "payload is not an exact default-supported profile".to_string();
            return result;
        }
        Ok(true) => {}
    }
    result.version_name = meta_str(&payload, "version_name");
    result.version_code = meta_code(&payload);
    result.build_id = meta_str(&payload, "build_id");
    let manifest = activation_manifest(
        payload_id,
        &result.version_name,
        result.version_code,
        &result.build_id,
        &meta_str(&payload, "library_sha256"),
        now_epoch_secs(),
        None,
    );
    let mut contents = serde_json::to_string_pretty(&manifest).unwrap_or_default();
    contents.push('\n');
    let (ok, error) = publish_activation(
        root,
        payload_id,
        contents.as_bytes(),
        fault,
        fault_ctx,
        None,
        std::ptr::null_mut(),
    );
    if !ok {
        result.error = error;
    }
    result
}

fn now_epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn inspect_current(
    root: &Path,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    let mut result = StoreResult::default();
    let manifest = read_payload_manifest(&root.join("current.json"), false);
    if !manifest.error.is_empty() {
        result.error = manifest.error;
        return result;
    }
    let dir = root.join("payloads").join(&manifest.payload_id);
    let inspected = inspect_json(inspect, inspect_ctx, &dir);
    let populated = populate_inspected(root, &manifest.payload_id, &manifest.contents, &inspected);
    result.payload_id = populated.payload_id;
    result.payload_directory = populated.payload_directory;
    result.version_name = populated.version_name;
    result.version_code = populated.version_code;
    result.build_id = populated.build_id;
    result.host_abi_profile = populated.host_abi_profile;
    result.compatibility_manifest = populated.compatibility_manifest;
    result.approval_receipt = populated.approval_receipt;
    result.error = populated.error;
    result
}

#[allow(clippy::too_many_arguments)]
pub fn rollback_payload(
    root: &Path,
    compatibility_manifest: &Path,
    guest_abi: &str,
    verify: Option<InspectFn>,
    verify_ctx: *mut std::ffi::c_void,
    validate: Option<ValidateApprovalFn>,
    validate_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    let mut result = StoreResult::default();
    let previous = read_payload_manifest(&root.join("previous_good.json"), false);
    if !previous.error.is_empty() {
        result.error = previous.error;
        return result;
    }
    result.payload_id = previous.payload_id.clone();
    result.payload_directory = root
        .join("payloads")
        .join(&previous.payload_id)
        .display()
        .to_string();
    let payload = inspect_json(verify, verify_ctx, Path::new(&result.payload_directory));
    if !meta_str(&payload, "error").is_empty() {
        result.error = meta_str(&payload, "error");
        return result;
    }
    let exact = exact_supported_rust(compatibility_manifest, &payload, guest_abi)
        .unwrap_or(false);
    if !exact {
        let Some(f) = validate else {
            result.error = "active payload manifest is invalid".to_string();
            return result;
        };
        let root_cs = CString::new(root.as_os_str().as_bytes()).unwrap_or_default();
        let contents_cs = CString::new(previous.contents.as_str()).unwrap_or_default();
        let payload_cs = CString::new(payload.to_string()).unwrap_or_default();
        let raw = unsafe { f(root_cs.as_ptr(), contents_cs.as_ptr(), payload_cs.as_ptr(), validate_ctx) };
        if raw.is_null() {
            result.error = "active payload manifest is invalid".to_string();
            return result;
        }
        let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
        unsafe {
            let _ = CString::from_raw(raw);
        }
        let approval: serde_json::Value =
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        let approval_error = approval.get("error").and_then(|v| v.as_str()).unwrap_or("");
        if !approval_error.is_empty() {
            result.error = approval_error.to_string();
            return result;
        }
    }
    if meta_str(&payload, "payload_id") != result.payload_id {
        result.error = "previous-good payload identity mismatch".to_string();
        return result;
    }
    result.version_name = meta_str(&payload, "version_name");
    result.version_code = meta_code(&payload);
    result.build_id = meta_str(&payload, "build_id");
    if let Err(e) = write_atomic(
        root,
        &root.join("current.json"),
        previous.contents.as_bytes(),
        None,
        std::ptr::null_mut(),
    ) {
        result.error = e;
    }
    result
}

fn callback_from(addr: usize) -> Option<InspectFn> {
    if addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&addr) })
    }
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ps_stage(
    root: *const c_char,
    prepared: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if root.is_null() || prepared.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let prepared_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(prepared) }.to_bytes()));
    let r = stage_payload(
        root_path,
        prepared_path,
        callback_from(inspect_addr),
        inspect_ctx,
        callback_from(verify_addr),
        verify_ctx,
    );
    CString::new(result_json(&r).to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ps_promote(
    root: *const c_char,
    compatibility_manifest: *const c_char,
    payload_id: *const c_char,
    guest_abi: *const c_char,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
    fault_addr: usize,
    fault_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if root.is_null() || payload_id.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let compat_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(compatibility_manifest) }.to_bytes()));
    let fault: Option<FaultFn> = fn_from_addr(fault_addr);
    let r = promote_payload(
        root_path,
        compat_path,
        &cstr(payload_id),
        &cstr(guest_abi),
        callback_from(verify_addr),
        verify_ctx,
        fault,
        fault_ctx,
    );
    CString::new(result_json(&r).to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ps_inspect_current(
    root: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if root.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let r = inspect_current(root_path, callback_from(inspect_addr), inspect_ctx);
    CString::new(result_json(&r).to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ps_rollback(
    root: *const c_char,
    compatibility_manifest: *const c_char,
    guest_abi: *const c_char,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
    validate_addr: usize,
    validate_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if root.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let compat_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(compatibility_manifest) }.to_bytes()));
    let validate: Option<ValidateApprovalFn> = if validate_addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&validate_addr) })
    };
    let r = rollback_payload(
        root_path,
        compat_path,
        &cstr(guest_abi),
        callback_from(verify_addr),
        verify_ctx,
        validate,
        validate_ctx,
    );
    CString::new(result_json(&r).to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------- probation / verify flows --
//
// Port of PayloadStore::PromoteProbation and VerifyCurrent orchestration
// from payload_store.cc. Approval creation/validation and the remembered
// digest cache arrive via callbacks.

pub type CreateApprovalFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type RememberedDigestFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *mut std::ffi::c_void) -> *mut c_char;

fn callback_json<F>(f: Option<F>, call: impl FnOnce(F) -> *mut c_char) -> serde_json::Value
where
    F: Copy,
{
    let Some(f) = f else {
        return serde_json::Value::Null;
    };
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

fn cpath(p: &Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub fn promote_probation(
    root: &Path,
    compatibility_manifest: &Path,
    runtime_binary: &str,
    payload_id: &str,
    candidate_profile: &str,
    candidate_compatibility: &str,
    canary_logs: [&str; 2],
    guest_abi: &str,
    verify: Option<InspectFn>,
    verify_ctx: *mut std::ffi::c_void,
    create_approval: Option<CreateApprovalFn>,
    create_ctx: *mut std::ffi::c_void,
    validate: Option<ValidateApprovalFn>,
    validate_ctx: *mut std::ffi::c_void,
    fault: Option<FaultFn>,
    fault_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    let mut result = StoreResult::default();
    if !valid_payload_id(payload_id.as_bytes()) || runtime_binary.is_empty() {
        result.error = "probation promotion requires a valid payload and runtime".to_string();
        return result;
    }
    result.payload_id = payload_id.to_string();
    result.payload_directory = root
        .join("payloads")
        .join(payload_id)
        .display()
        .to_string();
    let payload = inspect_json(verify, verify_ctx, Path::new(&result.payload_directory));
    if !meta_str(&payload, "error").is_empty() || meta_str(&payload, "payload_id") != payload_id {
        result.error = if meta_str(&payload, "error").is_empty() {
            "payload directory identity mismatch".to_string()
        } else {
            meta_str(&payload, "error")
        };
        return result;
    }
    // Exact-supported payloads must use regular promotion. A catalog load
    // failure reads as "not exact" here, matching ExactSupported's bool.
    let exact = matches!(
        exact_supported_rust(compatibility_manifest, &payload, guest_abi),
        Ok(true)
    );
    if exact {
        result.error = "exact-supported payload must use regular promotion".to_string();
        return result;
    }
    let approval = callback_json(create_approval, |f| {
        let root_cs = cpath(root);
        let dir_cs = cpath(Path::new(&result.payload_directory));
        let profile_cs = CString::new(candidate_profile).unwrap_or_default();
        let compat_cs = CString::new(candidate_compatibility).unwrap_or_default();
        let runtime_cs = CString::new(runtime_binary).unwrap_or_default();
        let log1_cs = CString::new(canary_logs[0]).unwrap_or_default();
        let log2_cs = CString::new(canary_logs[1]).unwrap_or_default();
        let payload_cs = CString::new(payload.to_string()).unwrap_or_default();
        unsafe {
            f(
                root_cs.as_ptr(),
                dir_cs.as_ptr(),
                profile_cs.as_ptr(),
                compat_cs.as_ptr(),
                runtime_cs.as_ptr(),
                log1_cs.as_ptr(),
                log2_cs.as_ptr(),
                payload_cs.as_ptr(),
                create_ctx,
            )
        }
    });
    let approval_error = approval.get("error").and_then(|v| v.as_str()).unwrap_or("");
    let generation = approval.get("generation").and_then(|v| v.as_str()).unwrap_or("");
    if !approval_error.is_empty() || generation.is_empty() {
        // Mirrors the C++ `if (!approval)` quirk: an empty generation with
        // no error returns the result untouched (and unpromoted).
        result.error = approval_error.to_string();
        return result;
    }
    let manifest = activation_manifest(
        payload_id,
        &meta_str(&payload, "version_name"),
        meta_code(&payload),
        &meta_str(&payload, "build_id"),
        &meta_str(&payload, "library_sha256"),
        now_epoch_secs(),
        Some(generation),
    );
    let mut contents = serde_json::to_string_pretty(&manifest).unwrap_or_default();
    contents.push('\n');
    let verified = callback_json(validate, |f| {
        let root_cs = cpath(root);
        let contents_cs = CString::new(contents.as_str()).unwrap_or_default();
        let payload_cs = CString::new(payload.to_string()).unwrap_or_default();
        unsafe { f(root_cs.as_ptr(), contents_cs.as_ptr(), payload_cs.as_ptr(), validate_ctx) }
    });
    let verified_error = verified.get("error").and_then(|v| v.as_str()).unwrap_or("");
    if !verified_error.is_empty() {
        result.error = verified_error.to_string();
        return result;
    }
    let (ok, error) = publish_activation(
        root,
        payload_id,
        contents.as_bytes(),
        fault,
        fault_ctx,
        None,
        std::ptr::null_mut(),
    );
    if !ok {
        result.error = error;
        return result;
    }
    result.version_name = meta_str(&payload, "version_name");
    result.version_code = meta_code(&payload);
    result.build_id = meta_str(&payload, "build_id");
    result.host_abi_profile = verified
        .get("profile")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    result.compatibility_manifest = verified
        .get("compatibility_manifest")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    result.approval_receipt = verified
        .get("approval_receipt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    result
}

#[allow(clippy::too_many_arguments)]
pub fn verify_current(
    root: &Path,
    compatibility_manifest: &Path,
    digest_record_directory: &str,
    guest_abi: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    remembered: Option<RememberedDigestFn>,
    remembered_ctx: *mut std::ffi::c_void,
    validate: Option<ValidateApprovalFn>,
    validate_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    let mut result = StoreResult::default();
    let manifest = read_payload_manifest(&root.join("current.json"), false);
    if !manifest.error.is_empty() {
        result.error = manifest.error;
        return result;
    }
    let dir = root.join("payloads").join(&manifest.payload_id);
    let inspected = inspect_json(inspect, inspect_ctx, &dir);
    let populated = populate_inspected(root, &manifest.payload_id, &manifest.contents, &inspected);
    result.payload_id = populated.payload_id.clone();
    result.payload_directory = populated.payload_directory.clone();
    result.version_name = populated.version_name.clone();
    result.version_code = populated.version_code;
    result.build_id = populated.build_id.clone();
    result.host_abi_profile = populated.host_abi_profile.clone();
    result.compatibility_manifest = populated.compatibility_manifest.clone();
    result.approval_receipt = populated.approval_receipt.clone();
    if !populated.error.is_empty() {
        result.error = populated.error;
        return result;
    }
    let remembered_digest = |relative: &str| -> (String, String) {
        let path = format!("{}/{relative}", result.payload_directory);
        let value = callback_json(remembered, |f| {
            let record_cs = CString::new(digest_record_directory).unwrap_or_default();
            let path_cs = CString::new(path.as_str()).unwrap_or_default();
            unsafe { f(record_cs.as_ptr(), path_cs.as_ptr(), remembered_ctx) }
        });
        (
            value.get("digest").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            value.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        )
    };
    let library_sha = meta_str(&inspected, "library_sha256");
    let (digest, digest_error) = remembered_digest("libroblox.so");
    if !digest_error.is_empty() {
        result.error = digest_error;
        return result;
    }
    if digest != library_sha {
        result.error = "current payload library hash mismatch".to_string();
        return result;
    }
    let webrtc_sha = meta_str(&inspected, "webrtc_library_sha256");
    if !webrtc_sha.is_empty() {
        let (digest, digest_error) = remembered_digest("librobloxwebrtc.so");
        if !digest_error.is_empty() {
            result.error = digest_error;
            return result;
        }
        if digest != webrtc_sha {
            result.error = "current payload librobloxwebrtc.so hash mismatch".to_string();
            return result;
        }
    }
    let exact = matches!(
        exact_supported_rust(compatibility_manifest, &inspected, guest_abi),
        Ok(true)
    );
    let persist = |result: &mut StoreResult| -> bool {
        let (error, needs_write, new_contents) =
            persist_sha256_decision(&manifest.contents, &library_sha);
        if !error.is_empty() {
            result.error = error;
            return false;
        }
        if needs_write {
            if let Err(e) = write_atomic(
                root,
                &root.join("current.json"),
                new_contents.as_bytes(),
                None,
                std::ptr::null_mut(),
            ) {
                // PersistPayloadSha256 writes via WriteAtomic(root, ...) whose
                // temp lives in root; errors propagate as-is.
                result.error = e;
                return false;
            }
        }
        true
    };
    if exact {
        if persist(&mut result) {
            result.error.clear();
        }
        return result;
    }
    let approval = callback_json(validate, |f| {
        let root_cs = cpath(root);
        let contents_cs = CString::new(manifest.contents.as_str()).unwrap_or_default();
        let payload_cs = CString::new(inspected.to_string()).unwrap_or_default();
        unsafe { f(root_cs.as_ptr(), contents_cs.as_ptr(), payload_cs.as_ptr(), validate_ctx) }
    });
    let approval_error = approval.get("error").and_then(|v| v.as_str()).unwrap_or("");
    if !approval_error.is_empty() {
        result.error = approval_error.to_string();
        return result;
    }
    if !persist(&mut result) {
        return result;
    }
    result.host_abi_profile = approval
        .get("profile")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    result.compatibility_manifest = approval
        .get("compatibility_manifest")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    result.approval_receipt = approval
        .get("approval_receipt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    result
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ps_promote_probation(
    root: *const c_char,
    compatibility_manifest: *const c_char,
    runtime_binary: *const c_char,
    payload_id: *const c_char,
    candidate_profile: *const c_char,
    candidate_compatibility: *const c_char,
    canary_log1: *const c_char,
    canary_log2: *const c_char,
    guest_abi: *const c_char,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
    create_addr: usize,
    create_ctx: *mut std::ffi::c_void,
    validate_addr: usize,
    validate_ctx: *mut std::ffi::c_void,
    fault_addr: usize,
    fault_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if root.is_null() || payload_id.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let compat_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(compatibility_manifest) }.to_bytes()));
    let create: Option<CreateApprovalFn> = fn_from_addr(create_addr);
    let validate: Option<ValidateApprovalFn> = fn_from_addr(validate_addr);
    let r = promote_probation(
        root_path,
        compat_path,
        &cstr(runtime_binary),
        &cstr(payload_id),
        &cstr(candidate_profile),
        &cstr(candidate_compatibility),
        [&cstr(canary_log1), &cstr(canary_log2)],
        &cstr(guest_abi),
        callback_from(verify_addr),
        verify_ctx,
        create,
        create_ctx,
        validate,
        validate_ctx,
        fn_from_addr(fault_addr),
        fault_ctx,
    );
    CString::new(result_json(&r).to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_ps_verify_current(
    root: *const c_char,
    compatibility_manifest: *const c_char,
    digest_record_directory: *const c_char,
    guest_abi: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    remembered_addr: usize,
    remembered_ctx: *mut std::ffi::c_void,
    validate_addr: usize,
    validate_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if root.is_null() {
        return std::ptr::null_mut();
    }
    let root_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    let compat_path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(compatibility_manifest) }.to_bytes()));
    let remembered: Option<RememberedDigestFn> = fn_from_addr(remembered_addr);
    let validate: Option<ValidateApprovalFn> = fn_from_addr(validate_addr);
    let r = verify_current(
        root_path,
        compat_path,
        &cstr(digest_record_directory),
        &cstr(guest_abi),
        callback_from(inspect_addr),
        inspect_ctx,
        remembered,
        remembered_ctx,
        validate,
        validate_ctx,
    );
    CString::new(result_json(&r).to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------- coordinator download flow --
//
// Port of DownloadCandidate / ResolveReference / RunCandidateCanaries /
// PromoteCandidate orchestration from update_coordinator.cc. Provider
// downloads, payload preparation/staging, canary launches, and store
// promotion arrive via callbacks; the flow decisions (stale-archive
// cleanup, reference selection precedence, canary retry/problem rules)
// live here.

pub type ProgressFn = unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void);
pub type DownloadFn = unsafe extern "C" fn(
    *const c_char,
    u64,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type StageFn = unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type SidecarIdentityFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type WriteStateFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *mut std::ffi::c_void) -> i32;
pub type DownloadCandidateFn =
    unsafe extern "C" fn(*const c_char, i32, *const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type CanaryFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type PromoteFn = unsafe extern "C" fn(
    *const c_char,
    i32,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;

fn callback_result<F>(f: Option<F>, call: impl FnOnce(F) -> *mut c_char) -> serde_json::Value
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

fn progress(progress: Option<ProgressFn>, ctx: *mut std::ffi::c_void, message: &str) {
    if let Some(f) = progress {
        if let Ok(cs) = CString::new(message) {
            unsafe { f(cs.as_ptr(), ctx) };
        }
    }
}

fn store_result_from(value: &serde_json::Value) -> StoreResult {
    let get = |k: &str| value.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    StoreResult {
        payload_id: get("payload_id"),
        payload_directory: get("payload_directory"),
        host_abi_profile: get("host_abi_profile"),
        compatibility_manifest: get("compatibility_manifest"),
        approval_receipt: get("approval_receipt"),
        version_name: get("version_name"),
        version_code: value.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        build_id: get("build_id"),
        error: get("error"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateOutcome {
    pub staged: StoreResult,
    pub version_name: String,
    pub version_code: u64,
    pub exact_build_id: Option<String>,
    pub exact_supported: bool,
    pub profile: String,
    pub compatibility: String,
    pub error: String,
}

impl CandidateOutcome {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "error": self.error,
            "exact_supported": self.exact_supported,
            "profile": self.profile,
            "compatibility": self.compatibility,
            "identity": {
                "version_name": self.version_name,
                "version_code": self.version_code,
                "exact_build_id": self.exact_build_id,
            },
            "staged": result_json(&self.staged),
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn download_candidate(
    cache_root: &Path,
    guest_abi: &str,
    version_name: &str,
    version_code: u64,
    exact_build_id: Option<String>,
    exact_supported: bool,
    download: Option<DownloadFn>,
    download_ctx: *mut std::ffi::c_void,
    stage: Option<StageFn>,
    stage_ctx: *mut std::ffi::c_void,
    progress_fn: Option<ProgressFn>,
    progress_ctx: *mut std::ffi::c_void,
) -> CandidateOutcome {
    let mut result = CandidateOutcome {
        staged: StoreResult::default(),
        version_name: version_name.to_string(),
        version_code,
        exact_build_id,
        exact_supported,
        profile: String::new(),
        compatibility: String::new(),
        error: String::new(),
    };
    progress(progress_fn, progress_ctx, "Downloading Roblox...");
    let archives = cache_root.join("downloads/native-updater/archives");
    let download_directory = archives.join(format!("{guest_abi}-{version_code}"));
    // Clear other versions' download directories before fetching.
    if let Ok(entries) = std::fs::read_dir(&archives) {
        let stale: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| *p != download_directory)
            .collect();
        for entry in stale {
            remove_tree_best_effort(&entry);
        }
    }
    let download_result = callback_result(download, |f| {
        let name_cs = CString::new(version_name).unwrap_or_default();
        let dir_cs = CString::new(download_directory.as_os_str().as_bytes()).unwrap_or_default();
        unsafe { f(name_cs.as_ptr(), version_code, dir_cs.as_ptr(), download_ctx) }
    });
    let download_error = download_result
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !download_error.is_empty() {
        result.error = download_error.to_string();
        return result;
    }
    let prepared_directory = download_result
        .get("prepared_directory")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let staged_json = callback_result(stage, |f| {
        let dir_cs = CString::new(prepared_directory.as_str()).unwrap_or_default();
        unsafe { f(dir_cs.as_ptr(), stage_ctx) }
    });
    result.staged = store_result_from(&staged_json);
    if result.staged.error.is_empty() && result.staged.payload_id.is_empty() {
        // Mirror PayloadStoreResult::operator bool on an empty result.
        result.error = result.staged.error.clone();
        return result;
    }
    if !result.staged.error.is_empty() {
        result.error = result.staged.error.clone();
        return result;
    }
    remove_tree_best_effort(&download_directory);
    result
}

fn remove_tree_best_effort(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            let _ = remove_payload_tree(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReferenceOutcome {
    pub library: String,
    pub profile: String,
    pub compatibility_manifests: Vec<String>,
    pub runtime_fallback_library: String,
    pub error: String,
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_reference(
    compatibility_manifest: &str,
    data_root: &Path,
    workspace: &Path,
    installed: &serde_json::Value,
    references: &[serde_json::Value],
    profiles: &[PlanProfile],
    reference_error: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    sidecar_identity: Option<SidecarIdentityFn>,
    sidecar_ctx: *mut std::ffi::c_void,
    write_state: Option<WriteStateFn>,
    write_state_ctx: *mut std::ffi::c_void,
    download_candidate: Option<DownloadCandidateFn>,
    download_ctx: *mut std::ffi::c_void,
) -> ReferenceOutcome {
    let mut result = ReferenceOutcome::default();
    let payloads = data_root.join("payloads");
    let installed_valid = installed.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
    let installed_profile = installed
        .get("host_abi_profile")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if installed_valid && !installed_profile.is_empty() {
        let identity = callback_result(sidecar_identity, |f| {
            let cs = CString::new(installed_profile).unwrap_or_default();
            unsafe { f(cs.as_ptr(), sidecar_ctx) }
        });
        let identity_ok = identity.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let identity_build = identity.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or("");
        let installed_dir = installed
            .get("payload_directory")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let installed_build = installed.get("build_id").and_then(|v| v.as_str()).unwrap_or("");
        let lib_path = Path::new(installed_dir).join("libroblox.so");
        if identity_ok
            && identity_build == installed_build
            && lib_path.is_file()
        {
            result.library = lib_path.display().to_string();
            result.profile = installed_profile.to_string();
            let installed_compat = installed
                .get("compatibility_manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !installed_compat.is_empty() && Path::new(installed_compat).is_file() {
                result.compatibility_manifests.push(installed_compat.to_string());
            }
            if Path::new(compatibility_manifest).is_file()
                && (result.compatibility_manifests.is_empty()
                    || result.compatibility_manifests[0] != compatibility_manifest)
            {
                result.compatibility_manifests.push(compatibility_manifest.to_string());
            }
            if let Some(shipped) = resolve_reference_index(references, profiles, &payloads) {
                let shipped_ref = &references[shipped];
                let shipped_id = shipped_ref
                    .get("payload_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let installed_id = installed
                    .get("payload_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if shipped_id != installed_id {
                    let shipped_dir = payloads.join(shipped_id);
                    let shipped_payload = inspect_json(inspect, inspect_ctx, &shipped_dir);
                    if meta_str(&shipped_payload, "error").is_empty()
                        && meta_str(&shipped_payload, "payload_id") == shipped_id
                    {
                        result.runtime_fallback_library =
                            shipped_dir.join("libroblox.so").display().to_string();
                    }
                }
            }
            return result;
        }
    }
    let Some(selected) = resolve_reference_index(references, profiles, &payloads) else {
        result.error =
            "no catalog HostAbi reference matches a supported Roblox profile".to_string();
        if !reference_error.is_empty() {
            result.error.push_str(": ");
            result.error.push_str(reference_error);
        }
        return result;
    };
    let reference = &references[selected];
    let reference_id = reference.get("payload_id").and_then(|v| v.as_str()).unwrap_or("");
    let sidecar_path = workspace.join(format!("reference-{reference_id}.json"));
    let sidecar_text = reference.get("sidecar").and_then(|v| v.as_str()).unwrap_or("");
    let wrote = match write_state {
        Some(f) => {
            let path_cs = CString::new(sidecar_path.as_os_str().as_bytes()).unwrap_or_default();
            let text_cs = CString::new(sidecar_text).unwrap_or_default();
            let rc = unsafe { f(path_cs.as_ptr(), text_cs.as_ptr(), write_state_ctx) };
            rc != 0
        }
        None => false,
    };
    if !wrote {
        result.error = format!("cannot stage HostAbi reference {}", sidecar_path.display());
        return result;
    }
    let reference_directory = payloads.join(reference_id);
    let reference_payload = inspect_json(inspect, inspect_ctx, &reference_directory);
    if meta_str(&reference_payload, "error").is_empty()
        && meta_str(&reference_payload, "payload_id") == reference_id
    {
        result.library = reference_directory.join("libroblox.so").display().to_string();
        result.profile = sidecar_path.display().to_string();
        result.compatibility_manifests.push(compatibility_manifest.to_string());
        return result;
    }
    // Download the reference payload (identity = the reference profile).
    let identity_json = serde_json::json!({
        "version_name": reference.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
        "version_code": reference.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        "elf_build_id": reference.get("elf_build_id").and_then(|v| v.as_str()).unwrap_or(""),
    });
    let downloaded = callback_result(download_candidate, |f| {
        let id_cs = CString::new(identity_json.to_string()).unwrap_or_default();
        let ws_cs = CString::new(
            workspace
                .join("reference")
                .as_os_str()
                .as_bytes(),
        )
        .unwrap_or_default();
        unsafe { f(id_cs.as_ptr(), 1, ws_cs.as_ptr(), download_ctx) }
    });
    if downloaded.is_null() {
        result.error = format!(
            "cannot obtain HostAbi derivation reference {}: ",
            identity_json["version_name"].as_str().unwrap_or("")
        );
        return result;
    }
    let downloaded_error = downloaded.get("error").and_then(|v| v.as_str()).unwrap_or("");
    if !downloaded_error.is_empty() {
        result.error = format!(
            "cannot obtain HostAbi derivation reference {}: {}",
            identity_json["version_name"].as_str().unwrap_or(""),
            downloaded_error
        );
        return result;
    }
    let staged_dir = downloaded
        .get("staged")
        .and_then(|s| s.get("payload_directory"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    result.library = Path::new(staged_dir).join("libroblox.so").display().to_string();
    result.profile = sidecar_path.display().to_string();
    result.compatibility_manifests.push(compatibility_manifest.to_string());
    result
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PromoteOutcome {
    pub promoted: StoreResult,
    pub error: String,
    pub test_failed: bool,
    pub test_problem: String,
}

#[allow(clippy::too_many_arguments)]
pub fn promote_candidate(
    input: &serde_json::Value,
    canary: Option<CanaryFn>,
    canary_ctx: *mut std::ffi::c_void,
    promote: Option<PromoteFn>,
    promote_ctx: *mut std::ffi::c_void,
    progress_fn: Option<ProgressFn>,
    progress_ctx: *mut std::ffi::c_void,
) -> PromoteOutcome {
    let mut outcome = PromoteOutcome::default();
    let exact_supported = input
        .get("exact_supported")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let run_canary = input.get("run_canary").and_then(|v| v.as_bool()).unwrap_or(false);
    let staged = input.get("staged").cloned().unwrap_or(serde_json::Value::Null);
    let mut logs: [String; 2] = [String::new(), String::new()];
    if run_canary {
        let runs = if exact_supported { 1 } else { 2 };
        for index in 0..runs {
            progress(
                progress_fn,
                progress_ctx,
                &if exact_supported {
                    "Testing Roblox...".to_string()
                } else {
                    format!("Testing latest Roblox ({}/2)...", index + 1)
                },
            );
            let mut options = input.get("canary_options").cloned().unwrap_or(serde_json::json!({}));
            if let Some(obj) = options.as_object_mut() {
                obj.insert(
                    "payload_directory".into(),
                    serde_json::json!(staged.get("payload_directory").and_then(|v| v.as_str()).unwrap_or("")),
                );
                obj.insert(
                    "compatibility_manifest".into(),
                    serde_json::json!(if exact_supported {
                        input.get("compatibility_manifest").and_then(|v| v.as_str()).unwrap_or("")
                    } else {
                        input.get("compatibility").and_then(|v| v.as_str()).unwrap_or("")
                    }),
                );
                obj.insert(
                    "host_abi_profile".into(),
                    serde_json::json!(input.get("profile").and_then(|v| v.as_str()).unwrap_or("")),
                );
            }
            let canary_result = callback_result(canary, |f| {
                let cs = CString::new(options.to_string()).unwrap_or_default();
                unsafe { f(cs.as_ptr(), canary_ctx) }
            });
            let canary_ok = canary_result.get("error").and_then(|v| v.as_str()).map(|e| e.is_empty()).unwrap_or(false)
                && !canary_result.get("log_path").and_then(|v| v.as_str()).unwrap_or("").is_empty()
                && (canary_result.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(-1) == 0
                    || canary_result.get("teardown_crash").and_then(|v| v.as_bool()).unwrap_or(false));
            if !canary_ok {
                let spawn_error = canary_result.get("spawn_error").and_then(|v| v.as_i64()).unwrap_or(0);
                outcome.test_failed = spawn_error != 11; // EAGAIN
                let mut problem = format!(
                    "{}{}",
                    if outcome.test_failed { "failed its test launch: " } else { "could not be tested: " },
                    canary_result.get("error").and_then(|v| v.as_str()).unwrap_or("")
                );
                let log_path = canary_result.get("log_path").and_then(|v| v.as_str()).unwrap_or("");
                if !log_path.is_empty() {
                    problem.push_str(&format!("; log: {log_path}"));
                }
                outcome.test_problem = problem;
                eprint!(
                    "[native-updater] warning: Roblox {} {}\n",
                    staged.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
                    outcome.test_problem
                );
                break;
            }
            logs[index] = canary_result
                .get("log_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if index + 1 == runs {
                break;
            }
        }
    }
    progress(progress_fn, progress_ctx, "Installing Roblox...");
    let promoted_json = callback_result(promote, |f| {
        let id_cs = CString::new(staged.get("payload_id").and_then(|v| v.as_str()).unwrap_or("")).unwrap_or_default();
        let profile_cs = CString::new(input.get("profile").and_then(|v| v.as_str()).unwrap_or("")).unwrap_or_default();
        let compat_cs = CString::new(input.get("compatibility").and_then(|v| v.as_str()).unwrap_or("")).unwrap_or_default();
        let log1_cs = CString::new(logs[0].as_str()).unwrap_or_default();
        let log2_cs = CString::new(logs[1].as_str()).unwrap_or_default();
        unsafe {
            f(
                id_cs.as_ptr(),
                if exact_supported { 1 } else { 0 },
                profile_cs.as_ptr(),
                compat_cs.as_ptr(),
                log1_cs.as_ptr(),
                log2_cs.as_ptr(),
                promote_ctx,
            )
        }
    });
    outcome.promoted = store_result_from(&promoted_json);
    if !outcome.promoted.error.is_empty() || outcome.promoted.payload_id.is_empty() {
        outcome.error = outcome.promoted.error.clone();
    }
    outcome
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_uc_download_candidate(
    input_json: *const c_char,
    download_addr: usize,
    download_ctx: *mut std::ffi::c_void,
    stage_addr: usize,
    stage_ctx: *mut std::ffi::c_void,
    progress_addr: usize,
    progress_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let cache_root = PathBuf::from(input.get("cache_root").and_then(|v| v.as_str()).unwrap_or(""));
    let outcome = download_candidate(
        &cache_root,
        input.get("guest_abi").and_then(|v| v.as_str()).unwrap_or(""),
        input.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
        input.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        input.get("exact_build_id").and_then(|v| v.as_str()).map(|s| s.to_string()),
        input.get("exact_supported").and_then(|v| v.as_bool()).unwrap_or(false),
        fn_from_addr(download_addr),
        download_ctx,
        fn_from_addr(stage_addr),
        stage_ctx,
        fn_from_addr(progress_addr),
        progress_ctx,
    );
    CString::new(outcome.to_json().to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_uc_resolve_reference_full(
    input_json: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    sidecar_addr: usize,
    sidecar_ctx: *mut std::ffi::c_void,
    write_state_addr: usize,
    write_state_ctx: *mut std::ffi::c_void,
    download_addr: usize,
    download_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let profiles: Vec<PlanProfile> = input
        .get("profiles")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().map(plan_profile).collect())
        .unwrap_or_default();
    let references: Vec<serde_json::Value> = input
        .get("references")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let outcome = resolve_reference(
        input.get("compatibility_manifest").and_then(|v| v.as_str()).unwrap_or(""),
        Path::new(input.get("data_root").and_then(|v| v.as_str()).unwrap_or("")),
        Path::new(input.get("workspace").and_then(|v| v.as_str()).unwrap_or("")),
        input.get("installed").unwrap_or(&serde_json::Value::Null),
        &references,
        &profiles,
        input.get("reference_error").and_then(|v| v.as_str()).unwrap_or(""),
        fn_from_addr(inspect_addr),
        inspect_ctx,
        fn_from_addr(sidecar_addr),
        sidecar_ctx,
        fn_from_addr(write_state_addr),
        write_state_ctx,
        fn_from_addr(download_addr),
        download_ctx,
    );
    let doc = serde_json::json!({
        "error": outcome.error,
        "library": outcome.library,
        "profile": outcome.profile,
        "compatibility_manifests": outcome.compatibility_manifests,
        "runtime_fallback_library": outcome.runtime_fallback_library,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_uc_promote_candidate(
    input_json: *const c_char,
    canary_addr: usize,
    canary_ctx: *mut std::ffi::c_void,
    promote_addr: usize,
    promote_ctx: *mut std::ffi::c_void,
    progress_addr: usize,
    progress_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let outcome = promote_candidate(
        &input,
        fn_from_addr(canary_addr),
        canary_ctx,
        fn_from_addr(promote_addr),
        promote_ctx,
        fn_from_addr(progress_addr),
        progress_ctx,
    );
    let doc = serde_json::json!({
        "error": outcome.error,
        "test_failed": outcome.test_failed,
        "test_problem": outcome.test_problem,
        "promoted": result_json(&outcome.promoted),
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------------------- unsafe latest --
//
// Port of RunUnsafeLatest flow decisions from update_coordinator.cc.
// Provider check/download, staged-candidate lookup, voice-library
// restaging, reference resolution, HostAbi derivation, and the launch
// itself arrive via callbacks.

pub type CheckLatestFn =
    unsafe extern "C" fn(*mut std::ffi::c_void) -> *mut c_char;
pub type FindStagedFn =
    unsafe extern "C" fn(*const c_char, i32, *mut std::ffi::c_void) -> *mut c_char;
pub type AddVoiceFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type ResolveRefFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type DeriveFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type LaunchUnsafeFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;

fn candidate_from_json(value: &serde_json::Value) -> CandidateOutcome {
    let staged = value
        .get("staged")
        .map(store_result_from)
        .unwrap_or_default();
    let identity = value.get("identity").cloned().unwrap_or(serde_json::Value::Null);
    CandidateOutcome {
        staged,
        version_name: identity
            .get("version_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        version_code: identity.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
        exact_build_id: identity
            .get("exact_build_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        exact_supported: value
            .get("exact_supported")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        profile: value.get("profile").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        compatibility: value
            .get("compatibility")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        error: value.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    }
}

fn candidate_ok(candidate: &CandidateOutcome) -> bool {
    candidate.error.is_empty()
        && candidate.staged.error.is_empty()
        && !candidate.staged.payload_id.is_empty()
}

extern "C" {
    fn mkdtemp(template: *mut c_char) -> *mut c_char;
}

pub fn unique_directory(parent: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent)
        .map_err(|_| "cannot create native updater cache".to_string())?;
    let mut pattern = CString::new(
        parent
            .join(".update-XXXXXX")
            .as_os_str()
            .as_bytes(),
    )
    .map_err(|_| "cannot create native updater workspace".to_string())?;
    let created = unsafe { mkdtemp(pattern.as_ptr() as *mut c_char) };
    if created.is_null() {
        return Err("cannot create native updater workspace".to_string());
    }
    Ok(PathBuf::from(
        unsafe { CStr::from_ptr(created) }.to_string_lossy().to_string(),
    ))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UnsafeLatestOutcome {
    pub payload_id: String,
    pub message: String,
    pub error: String,
}

#[allow(clippy::too_many_arguments)]
pub fn run_unsafe_latest(
    input: &serde_json::Value,
    check_latest: Option<CheckLatestFn>,
    check_ctx: *mut std::ffi::c_void,
    find_staged: Option<FindStagedFn>,
    find_ctx: *mut std::ffi::c_void,
    download_candidate: Option<DownloadCandidateFn>,
    download_ctx: *mut std::ffi::c_void,
    add_voice: Option<AddVoiceFn>,
    add_voice_ctx: *mut std::ffi::c_void,
    resolve_ref: Option<ResolveRefFn>,
    resolve_ctx: *mut std::ffi::c_void,
    derive: Option<DeriveFn>,
    derive_ctx: *mut std::ffi::c_void,
    launch: Option<LaunchUnsafeFn>,
    launch_ctx: *mut std::ffi::c_void,
    progress_fn: Option<ProgressFn>,
    progress_ctx: *mut std::ffi::c_void,
) -> UnsafeLatestOutcome {
    let mut outcome = UnsafeLatestOutcome::default();
    if input.get("startup_preflight").and_then(|v| v.as_bool()).unwrap_or(false)
        || !input.get("check_latest").and_then(|v| v.as_bool()).unwrap_or(false)
    {
        outcome.error =
            "unsafe latest launch requires an explicit latest-version check".to_string();
        return outcome;
    }
    progress(progress_fn, progress_ctx, "Checking latest Roblox...");
    let latest = callback_result(check_latest, |f| unsafe { f(check_ctx) });
    let latest_valid = latest.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
    if !latest_valid {
        outcome.error = format!(
            "cannot check latest Roblox for unsafe launch: {}",
            latest.get("error").and_then(|v| v.as_str()).unwrap_or("")
        );
        return outcome;
    }
    let cache_root = PathBuf::from(
        input.get("cache_root").and_then(|v| v.as_str()).unwrap_or(""),
    );
    let workspace = match unique_directory(&cache_root.join("downloads/native-updater")) {
        Ok(w) => w,
        Err(e) => {
            outcome.error = e;
            return outcome;
        }
    };
    let cleanup = |workspace: &Path| {
        remove_tree_best_effort(workspace);
    };

    let latest_name = latest.get("version_name").and_then(|v| v.as_str()).unwrap_or("");
    let latest_code = latest.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0);
    let profiles: Vec<PlanProfile> = input
        .get("profiles")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().map(plan_profile).collect())
        .unwrap_or_default();
    let exact = profiles
        .iter()
        .find(|p| p.version_name == latest_name && p.version_code == latest_code);
    let identity_json = serde_json::json!({
        "version_name": latest_name,
        "version_code": latest_code,
        "exact_build_id": exact.map(|e| e.elf_build_id.as_str()),
    });
    let exact_flag = exact.is_some();

    let mut candidate = {
        let found = callback_result(find_staged, |f| {
            let id_cs = CString::new(identity_json.to_string()).unwrap_or_default();
            unsafe { f(id_cs.as_ptr(), if exact_flag { 1 } else { 0 }, find_ctx) }
        });
        candidate_from_json(&found)
    };
    if !candidate_ok(&candidate) {
        let downloaded = callback_result(download_candidate, |f| {
            let id_cs = CString::new(identity_json.to_string()).unwrap_or_default();
            let ws = workspace.join("candidate");
            let ws_cs = CString::new(ws.as_os_str().as_bytes()).unwrap_or_default();
            unsafe { f(id_cs.as_ptr(), if exact_flag { 1 } else { 0 }, ws_cs.as_ptr(), download_ctx) }
        });
        candidate = candidate_from_json(&downloaded);
    }
    if candidate_ok(&candidate) {
        let restaged = callback_result(add_voice, |f| {
            let staged_cs =
                CString::new(result_json(&candidate.staged).to_string()).unwrap_or_default();
            let id_cs = CString::new(identity_json.to_string()).unwrap_or_default();
            let ws = workspace.join("restage");
            let ws_cs = CString::new(ws.as_os_str().as_bytes()).unwrap_or_default();
            unsafe {
                f(
                    staged_cs.as_ptr(),
                    id_cs.as_ptr(),
                    ws_cs.as_ptr(),
                    add_voice_ctx,
                )
            }
        });
        let restaged_result = store_result_from(&restaged);
        if !(restaged_result.error.is_empty() && !restaged_result.payload_id.is_empty()) {
            candidate.error = restaged_result.error;
        }
    }
    if !candidate_ok(&candidate) {
        outcome.error = format!(
            "cannot prepare latest Roblox for unsafe launch: {}",
            candidate.error
        );
        cleanup(&workspace);
        return outcome;
    }

    if !candidate.exact_supported {
        let reference = callback_result(resolve_ref, |f| {
            let ws_cs = CString::new(workspace.as_os_str().as_bytes()).unwrap_or_default();
            unsafe { f(ws_cs.as_ptr(), resolve_ctx) }
        });
        let ref_ok = reference.get("error").and_then(|v| v.as_str()).map(|e| e.is_empty()).unwrap_or(false)
            && !reference.get("library").and_then(|v| v.as_str()).unwrap_or("").is_empty()
            && !reference.get("profile").and_then(|v| v.as_str()).unwrap_or("").is_empty();
        if !ref_ok {
            outcome.error = format!(
                "cannot prepare latest Roblox for unsafe launch: {}",
                reference.get("error").and_then(|v| v.as_str()).unwrap_or("")
            );
            cleanup(&workspace);
            return outcome;
        }
        let manifests: Vec<serde_json::Value> = reference
            .get("compatibility_manifests")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let derive_options = serde_json::json!({
            "reference_library": reference.get("library").and_then(|v| v.as_str()).unwrap_or(""),
            "reference_profile": reference.get("profile").and_then(|v| v.as_str()).unwrap_or(""),
            "reference_compatibility_manifests": manifests,
            "runtime_fallback_library": reference.get("runtime_fallback_library").and_then(|v| v.as_str()).unwrap_or(""),
            "candidate_payload_directory": candidate.staged.payload_directory,
            "output_directory": workspace.join("derived").display().to_string(),
        });
        let derived = callback_result(derive, |f| {
            let cs = CString::new(derive_options.to_string()).unwrap_or_default();
            unsafe { f(cs.as_ptr(), derive_ctx) }
        });
        let derived_ok = derived.get("error").and_then(|v| v.as_str()).map(|e| e.is_empty()).unwrap_or(false)
            && !derived.get("profile").and_then(|v| v.as_str()).unwrap_or("").is_empty()
            && !derived.get("compatibility_manifest").and_then(|v| v.as_str()).unwrap_or("").is_empty();
        if !derived_ok {
            outcome.error = format!(
                "cannot derive latest Roblox HostAbi profile: {}",
                derived.get("error").and_then(|v| v.as_str()).unwrap_or("")
            );
            cleanup(&workspace);
            return outcome;
        }
        candidate.profile = derived
            .get("profile")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        candidate.compatibility = derived
            .get("compatibility_manifest")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
    }

    let runtime_launcher = input
        .get("runtime_launcher")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let runtime_binary = if runtime_launcher.is_empty() {
        input.get("runtime_binary").and_then(|v| v.as_str()).unwrap_or("")
    } else {
        runtime_launcher
    };
    let launch_options = serde_json::json!({
        "runtime_binary": runtime_binary,
        "payload_directory": candidate.staged.payload_directory,
        "compatibility_manifest": if candidate.exact_supported {
            input.get("compatibility_manifest").and_then(|v| v.as_str()).unwrap_or("")
        } else {
            candidate.compatibility.as_str()
        },
        "host_abi_profile": candidate.profile,
    });
    progress(
        progress_fn,
        progress_ctx,
        "Launching unapproved latest Roblox...",
    );
    let launched = callback_result(launch, |f| {
        let cs = CString::new(launch_options.to_string()).unwrap_or_default();
        unsafe { f(cs.as_ptr(), launch_ctx) }
    });
    outcome.payload_id = candidate.staged.payload_id.clone();
    let launched_ok = launched.get("error").and_then(|v| v.as_str()).map(|e| e.is_empty()).unwrap_or(false)
        && launched.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(-1) == 0;
    if !launched_ok {
        outcome.error = format!(
            "unsafe latest Roblox {} did not complete: {}",
            candidate.staged.version_name,
            launched.get("error").and_then(|v| v.as_str()).unwrap_or("")
        );
        cleanup(&workspace);
        return outcome;
    }
    outcome.message = format!(
        "unsafe latest Roblox {} exited successfully; active payload was not changed",
        candidate.staged.version_name
    );
    cleanup(&workspace);
    outcome
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_uc_unsafe_latest(
    input_json: *const c_char,
    check_addr: usize,
    check_ctx: *mut std::ffi::c_void,
    find_addr: usize,
    find_ctx: *mut std::ffi::c_void,
    download_addr: usize,
    download_ctx: *mut std::ffi::c_void,
    voice_addr: usize,
    voice_ctx: *mut std::ffi::c_void,
    resolve_addr: usize,
    resolve_ctx: *mut std::ffi::c_void,
    derive_addr: usize,
    derive_ctx: *mut std::ffi::c_void,
    launch_addr: usize,
    launch_ctx: *mut std::ffi::c_void,
    progress_addr: usize,
    progress_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let outcome = run_unsafe_latest(
        &input,
        fn_from_addr(check_addr),
        check_ctx,
        fn_from_addr(find_addr),
        find_ctx,
        fn_from_addr(download_addr),
        download_ctx,
        fn_from_addr(voice_addr),
        voice_ctx,
        fn_from_addr(resolve_addr),
        resolve_ctx,
        fn_from_addr(derive_addr),
        derive_ctx,
        fn_from_addr(launch_addr),
        launch_ctx,
        fn_from_addr(progress_addr),
        progress_ctx,
    );
    let doc = serde_json::json!({
        "error": outcome.error,
        "payload_id": outcome.payload_id,
        "message": outcome.message,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------------------------- RunUpdate --
//
// Port of the RunUpdate top-level flow decisions from
// update_coordinator.cc. The store lock and stale-workspace sweep stay
// in the C++ wrapper; everything else (config/catalog gates, current /
// installed resolution, latest discovery, backoff/rejection bookkeeping
// in update.json, candidate loop, promotion outcomes) is mirrored here
// against the same state-file writes (save_phase) the C++ performs.

pub type CheckLatestCb = unsafe extern "C" fn(*mut std::ffi::c_void) -> *mut c_char;
pub type StoreOpCb = unsafe extern "C" fn(*mut std::ffi::c_void) -> *mut c_char;
pub type FindStagedCb =
    unsafe extern "C" fn(*const c_char, i32, i32, *mut std::ffi::c_void) -> *mut c_char;
pub type CandidateDownloadCb =
    unsafe extern "C" fn(*const c_char, i32, *const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type AddVoiceCb = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type ResolveRefCb =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type DeriveCb =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type PromoteCandidateCb =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type NewNativeLibsCb =
    unsafe extern "C" fn(*const c_char, *const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type RejectionKeyCb =
    unsafe extern "C" fn(*const c_char, i32, *mut std::ffi::c_void) -> *mut c_char;
pub type RuntimeIdCb =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type NeedsRepairCb = unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> i32;
pub type LacksFmodCb = unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> i32;
pub type GarbageCb =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type RefIdsCb = unsafe extern "C" fn(*mut std::ffi::c_void) -> *mut c_char;
pub type SaveStateCb = unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void);
pub type UnsafeLatestCb =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;

#[repr(C)]
pub struct RunOps {
    pub check_latest: usize,
    pub check_ctx: *mut std::ffi::c_void,
    pub inspect_current: usize,
    pub inspect_ctx: *mut std::ffi::c_void,
    pub verify_current: usize,
    pub verify_ctx: *mut std::ffi::c_void,
    pub rollback: usize,
    pub rollback_ctx: *mut std::ffi::c_void,
    pub find_staged: usize,
    pub find_ctx: *mut std::ffi::c_void,
    pub download_candidate: usize,
    pub download_ctx: *mut std::ffi::c_void,
    pub add_voice: usize,
    pub add_voice_ctx: *mut std::ffi::c_void,
    pub resolve_ref: usize,
    pub resolve_ctx: *mut std::ffi::c_void,
    pub derive: usize,
    pub derive_ctx: *mut std::ffi::c_void,
    pub promote_candidate: usize,
    pub promote_ctx: *mut std::ffi::c_void,
    pub new_native_libs: usize,
    pub new_native_libs_ctx: *mut std::ffi::c_void,
    pub rejection_key: usize,
    pub rejection_key_ctx: *mut std::ffi::c_void,
    pub runtime_id: usize,
    pub runtime_id_ctx: *mut std::ffi::c_void,
    pub needs_repair: usize,
    pub needs_repair_ctx: *mut std::ffi::c_void,
    pub lacks_fmod: usize,
    pub lacks_fmod_ctx: *mut std::ffi::c_void,
    pub garbage: usize,
    pub garbage_ctx: *mut std::ffi::c_void,
    pub reference_ids: usize,
    pub reference_ids_ctx: *mut std::ffi::c_void,
    pub save_state: usize,
    pub save_state_ctx: *mut std::ffi::c_void,
    pub unsafe_latest: usize,
    pub unsafe_ctx: *mut std::ffi::c_void,
    pub progress: usize,
    pub progress_ctx: *mut std::ffi::c_void,
}

fn ops_fn<T>(addr: usize) -> Option<T>
where
    T: Copy,
{
    if addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&addr) })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunUpdateResult {
    pub changed: bool,
    pub stale: bool,
    pub outdated: bool,
    pub payload_id: String,
    pub message: String,
    pub error: String,
    pub warnings: Vec<String>,
}

struct RunFlow<'a> {
    ops: &'a RunOps,
}

impl RunFlow<'_> {
    fn call_json<F>(&self, f: Option<F>, ctx: *mut std::ffi::c_void, call: impl FnOnce(F) -> *mut c_char) -> serde_json::Value
    where
        F: Copy,
    {
        callback_result(f, call)
    }
    fn progress(&self, message: &str) {
        progress(ops_fn::<ProgressFn>(self.ops.progress), self.ops.progress_ctx, message);
    }
    fn save_phase(&self, state: &mut serde_json::Value, phase: &str) {
        state["phase"] = serde_json::json!(phase);
        state["updated_at"] = serde_json::json!(now_epoch_secs());
        if let Some(f) = ops_fn::<SaveStateCb>(self.ops.save_state) {
            if let Ok(cs) = CString::new(state.to_string()) {
                unsafe { f(cs.as_ptr(), self.ops.save_state_ctx) };
            }
        }
    }
    fn inspect_current(&self) -> StoreResult {
        let v = self.call_json(ops_fn::<StoreOpCb>(self.ops.inspect_current), self.ops.inspect_ctx, |f| {
            unsafe { f(self.ops.inspect_ctx) }
        });
        store_result_from(&v)
    }
    fn verify_current(&self) -> StoreResult {
        let v = self.call_json(ops_fn::<StoreOpCb>(self.ops.verify_current), self.ops.verify_ctx, |f| {
            unsafe { f(self.ops.verify_ctx) }
        });
        store_result_from(&v)
    }
    fn finish(
        &self,
        state: &mut serde_json::Value,
        result: &mut RunUpdateResult,
        supported_version_code: u64,
    ) -> RunUpdateResult {
        let active = self.inspect_current();
        let active_valid = active.error.is_empty() && !active.payload_id.is_empty();
        state["active"] = if active_valid {
            serde_json::json!({
                "payload_id": active.payload_id,
                "version_name": active.version_name,
                "version_code": active.version_code,
            })
        } else {
            serde_json::Value::Null
        };
        let latest_seen_code = stored_version(
            state.get("latest_seen").unwrap_or(&serde_json::Value::Null),
        )
        .code;
        result.stale = active_valid
            && active.version_code < supported_version_code.max(latest_seen_code);
        result.outdated = active_valid && active.version_code < latest_seen_code;
        state["message"] = serde_json::json!(result.message);
        state["error"] = serde_json::json!(result.error);
        state["stale"] = serde_json::json!(result.stale);
        if !result.error.is_empty() {
            self.save_phase(state, "error");
        } else if result.changed {
            self.save_phase(state, if result.stale { "blocked" } else { "current" });
        } else if state.get("phase").and_then(|v| v.as_str()) == Some("checking") {
            let phase = if state.get("metadata_status").and_then(|v| v.as_str()) == Some("unavailable") {
                "metadata-unavailable"
            } else if result.stale {
                "blocked"
            } else {
                "current"
            };
            self.save_phase(state, phase);
        } else {
            let phase = state
                .get("phase")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            self.save_phase(state, &phase);
        }
        result.clone()
    }
    fn collect_garbage_suffix(&self, keep: &[String]) -> String {
        let keep_env = std::env::var("MELON_KEEP_OLD_PAYLOADS").unwrap_or_default();
        if !keep_env.is_empty() && keep_env != "0" {
            return String::new();
        }
        let keep_json = serde_json::Value::Array(
            keep.iter().map(|k| serde_json::Value::String(k.clone())).collect(),
        );
        let collected = self.call_json(ops_fn::<GarbageCb>(self.ops.garbage), self.ops.garbage_ctx, |f| {
            let cs = CString::new(keep_json.to_string()).unwrap_or_default();
            unsafe { f(cs.as_ptr(), self.ops.garbage_ctx) }
        });
        if !collected.get("error").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            return String::new();
        }
        let removed = collected.get("removed_count").and_then(|v| v.as_u64()).unwrap_or(0);
        if removed == 0 {
            return String::new();
        }
        let freed = collected.get("freed_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
        format!(
            "; freed {} MiB from {removed} superseded payload{}",
            freed / (1024 * 1024),
            if removed == 1 { "" } else { "s" }
        )
    }
    fn reference_payload_ids(&self) -> Vec<String> {
        let v = self.call_json(ops_fn::<RefIdsCb>(self.ops.reference_ids), self.ops.reference_ids_ctx, |f| {
            unsafe { f(self.ops.reference_ids_ctx) }
        });
        match v.as_array() {
            Some(items) => items
                .iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect(),
            None => Vec::new(),
        }
    }
    fn runtime_build_id(&self, runtime_binary: &str) -> (bool, String) {
        let v = self.call_json(ops_fn::<RuntimeIdCb>(self.ops.runtime_id), self.ops.runtime_id_ctx, |f| {
            let cs = CString::new(runtime_binary).unwrap_or_default();
            unsafe { f(cs.as_ptr(), self.ops.runtime_id_ctx) }
        });
        (
            v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
            v.get("build_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        )
    }
}

fn retry_insert(state: &mut serde_json::Value, key: &str, at: i64, reason: &str) {
    let truncated: String = String::from_utf8_lossy(&reason.as_bytes()[..reason.len().min(512)]).to_string();
    if !matches!(state.get("retry_after"), Some(serde_json::Value::Object(_))) {
        state["retry_after"] = serde_json::Value::Object(serde_json::Map::new());
    }
    state["retry_after"][key] = serde_json::json!({"at": at, "reason": truncated});
}

fn retry_contains(state: &serde_json::Value, key: &str) -> bool {
    state
        .get("retry_after")
        .and_then(|r| r.as_object())
        .map(|m| m.contains_key(key))
        .unwrap_or(false)
}

pub fn run_update_flow(input: &serde_json::Value, ops: &RunOps) -> RunUpdateResult {
    let flow = RunFlow { ops };
    let mut result = RunUpdateResult::default();
    let mut state = input
        .get("state")
        .filter(|s| s.is_object())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    state["schema_version"] = serde_json::json!(1);
    state["metadata_status"] = serde_json::json!("unchecked");
    let mut supported_version_code: u64 = 0;

    let data_root = PathBuf::from(input.get("data_root").and_then(|v| v.as_str()).unwrap_or(""));
    let cache_root = PathBuf::from(input.get("cache_root").and_then(|v| v.as_str()).unwrap_or(""));
    let compatibility_manifest = input
        .get("compatibility_manifest")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let guest_abi = input.get("guest_abi").and_then(|v| v.as_str()).unwrap_or("");
    let config_file = Path::new(input.get("config_file").and_then(|v| v.as_str()).unwrap_or(""));
    let runtime_binary = input
        .get("runtime_binary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    state["phase"] = serde_json::json!("checking");
    let configured = load_update_config(config_file);
    result.warnings = configured.warnings.clone();
    if !configured.error.is_empty() {
        result.error = configured.error.clone();
        return flow.finish(&mut state, &mut result, supported_version_code);
    }
    if !matches!(configured.config.source.as_str(), "apk-pure" | "auto" | "github") {
        result.error = "native updater supports only the direct APK providers".to_string();
        return flow.finish(&mut state, &mut result, supported_version_code);
    }
    let (profiles, catalog_error) =
        load_compatibility_catalog(Path::new(&compatibility_manifest), guest_abi);
    if !catalog_error.is_empty() {
        result.error = catalog_error;
        return flow.finish(&mut state, &mut result, supported_version_code);
    }
    let Some(preferred) = preferred_supported_profile(&profiles) else {
        result.error = "no preferred supported Roblox profile is available".to_string();
        return flow.finish(&mut state, &mut result, supported_version_code);
    };
    supported_version_code = preferred.version_code;

    let download_only = input.get("download_only").and_then(|v| v.as_bool()).unwrap_or(false);
    let startup_preflight = input
        .get("startup_preflight")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let install_waiting = input
        .get("install_waiting")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let force_run_latest = input
        .get("force_run_latest")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let current = if download_only {
        flow.inspect_current()
    } else {
        flow.verify_current()
    };
    let current_valid = current.error.is_empty() && !current.payload_id.is_empty();
    let mut installed = current.clone();
    if !current_valid
        && !current.payload_id.is_empty()
        && !current.host_abi_profile.is_empty()
        && !current.compatibility_manifest.is_empty()
    {
        installed.error.clear();
    } else if !current_valid {
        installed = flow.inspect_current();
    }

    if force_run_latest {
        let unsafe_result = flow.call_json(ops_fn::<UnsafeLatestCb>(ops.unsafe_latest), ops.unsafe_ctx, |f| {
            let mut v = result_json(&installed);
            v["valid"] = serde_json::json!(installed.error.is_empty() && !installed.payload_id.is_empty());
            let cs = CString::new(v.to_string()).unwrap_or_default();
            unsafe { f(cs.as_ptr(), ops.unsafe_ctx) }
        });
        let warnings = result.warnings.clone();
        result = RunUpdateResult {
            payload_id: unsafe_result
                .get("payload_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            message: unsafe_result
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            error: unsafe_result
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            warnings,
            ..Default::default()
        };
        return flow.finish(&mut state, &mut result, supported_version_code);
    }

    if !configured.config.automatic && (startup_preflight || download_only) {
        flow.save_phase(&mut state, "disabled");
        if current_valid || download_only {
            result.payload_id = current.payload_id.clone();
            result.message = "automatic Roblox updates are disabled".to_string();
            return flow.finish(&mut state, &mut result, supported_version_code);
        }
        let previous = flow.call_json(ops_fn::<StoreOpCb>(ops.rollback), ops.rollback_ctx, |f| {
            unsafe { f(ops.rollback_ctx) }
        });
        let previous_result = store_result_from(&previous);
        if previous_result.error.is_empty() && !previous_result.payload_id.is_empty() {
            let verified = flow.verify_current();
            if verified.error.is_empty() && !verified.payload_id.is_empty() {
                result.payload_id = verified.payload_id.clone();
                result.changed = true;
                result.message = format!(
                    "automatic Roblox updates are disabled; using the installed Roblox {} this version supports",
                    verified.version_name
                );
                return flow.finish(&mut state, &mut result, supported_version_code);
            }
        }
        result.error =
            "no runnable payload is installed and automatic updates are disabled".to_string();
        return flow.finish(&mut state, &mut result, supported_version_code);
    }

    let mut latest_version: Option<StoredVersion> = None;
    let check_latest = input.get("check_latest").and_then(|v| v.as_bool()).unwrap_or(false)
        && (!startup_preflight || install_waiting);
    if startup_preflight && !check_latest {
        state["metadata_status"] = serde_json::json!("deferred");
    }
    if check_latest {
        flow.progress("Checking Roblox...");
        let latest = flow.call_json(ops_fn::<CheckLatestCb>(ops.check_latest), ops.check_ctx, |f| {
            unsafe { f(ops.check_ctx) }
        });
        state["checked_at"] = serde_json::json!(now_epoch_secs());
        let latest_valid = latest.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
        if latest_valid {
            state["metadata_status"] = serde_json::json!("available");
            let version = StoredVersion {
                name: latest.get("version_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                code: latest.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
            };
            if stored_version(state.get("latest_seen").unwrap_or(&serde_json::Value::Null)).code
                <= version.code
            {
                state["latest_seen"] = serde_json::json!({
                    "version_name": version.name,
                    "version_code": version.code,
                });
            }
            latest_version = Some(version);
        } else {
            state["metadata_status"] = serde_json::json!("unavailable");
            result.warnings.push(format!(
                "update metadata is temporarily unavailable: {}",
                latest.get("error").and_then(|v| v.as_str()).unwrap_or("")
            ));
        }
    }

    let downloaded = stored_version(
        state.get("latest_downloaded").unwrap_or(&serde_json::Value::Null),
    );
    let downloaded_valid = !downloaded.name.is_empty() && downloaded.code > 0;
    if downloaded_valid
        && (latest_version.is_none()
            || downloaded.code > latest_version.as_ref().map(|l| l.code).unwrap_or(0))
        && (!startup_preflight
            || current_valid
            || profiles.iter().any(|p| {
                p.version_name == downloaded.name && p.version_code == downloaded.code
            }))
    {
        let identity = serde_json::json!({
            "version_name": downloaded.name,
            "version_code": downloaded.code,
            "exact_build_id": null,
        });
        let found = flow.call_json(ops_fn::<FindStagedCb>(ops.find_staged), ops.find_ctx, |f| {
            let cs = CString::new(identity.to_string()).unwrap_or_default();
            unsafe { f(cs.as_ptr(), 0, 0, ops.find_ctx) }
        });
        let found_candidate = candidate_from_json(&found);
        if candidate_ok(&found_candidate) {
            latest_version = Some(downloaded.clone());
        }
    }

    if download_only && latest_version.is_none() {
        result.payload_id = current.payload_id.clone();
        result.message = "cannot discover a newer Roblox release".to_string();
        return flow.finish(&mut state, &mut result, supported_version_code);
    }

    let nothing_newer = match &latest_version {
        Some(latest) => current.version_code >= latest.code,
        None => startup_preflight,
    };
    let up_to_date = current_valid && nothing_newer && current.version_code >= preferred.version_code;
    let (runtime_ok, runtime_build_id) = flow.runtime_build_id(&runtime_binary);
    let repair_marker = serde_json::json!({
        "payload_id": current.payload_id,
        "runtime_build_id": runtime_build_id,
    });
    let installed_valid = installed.error.is_empty() && !installed.payload_id.is_empty();
    let repair = up_to_date
        && !download_only
        && runtime_ok
        && installed_valid
        && installed.payload_id == current.payload_id
        && !installed.host_abi_profile.is_empty()
        && state.get("repair_attempted") != Some(&repair_marker)
        && match ops_fn::<NeedsRepairCb>(ops.needs_repair) {
            Some(f) => {
                let cs = CString::new(result_json(&current).to_string()).unwrap_or_default();
                let rc = unsafe { f(cs.as_ptr(), ops.needs_repair_ctx) };
                rc != 0
            }
            None => false,
        };
    if up_to_date && !repair {
        result.payload_id = current.payload_id.clone();
        result.message = format!("Roblox {} is installed", current.version_name);
        if !download_only {
            let mut keep = flow.reference_payload_ids();
            if downloaded_valid {
                if let Some(id) = state
                    .get("latest_downloaded")
                    .and_then(|d| d.get("payload_id"))
                    .and_then(|v| v.as_str())
                {
                    keep.push(id.to_string());
                }
            }
            result.message.push_str(&flow.collect_garbage_suffix(&keep));
        }
        return flow.finish(&mut state, &mut result, supported_version_code);
    }
    if startup_preflight && !install_waiting && current_valid && !repair {
        result.payload_id = current.payload_id.clone();
        result.message = format!(
            "Roblox {} is installed; a newer Roblox waits for Update",
            current.version_name
        );
        return flow.finish(&mut state, &mut result, supported_version_code);
    }

    let plans: Vec<serde_json::Value> = if repair {
        state["repair_attempted"] = repair_marker;
        vec![serde_json::json!({
            "version_name": current.version_name,
            "version_code": current.version_code,
            "exact_build_id": null,
            "exact_supported": false,
            "reuse_installed": true,
            "origin": "repair",
        })]
    } else {
        let plan_input = serde_json::json!({
            "profiles": profiles.iter().map(|p| serde_json::json!({
                "version_name": p.version_name,
                "version_code": p.version_code,
                "elf_build_id": p.elf_build_id,
            })).collect::<Vec<_>>(),
            "preferred": {
                "version_name": preferred.version_name,
                "version_code": preferred.version_code,
                "elf_build_id": preferred.elf_build_id,
            },
            "latest": match &latest_version {
                Some(l) => serde_json::json!({
                    "present": true, "valid": true,
                    "version_name": l.name, "version_code": l.code,
                }),
                None => serde_json::json!({}),
            },
            "current": {"valid": current_valid, "version_code": current.version_code},
            "installed": {
                "valid": installed_valid,
                "version_name": installed.version_name,
                "version_code": installed.version_code,
                "has_host_abi_profile": !installed.host_abi_profile.is_empty(),
                "has_compatibility_manifest": !installed.compatibility_manifest.is_empty(),
            },
        });
        plan_update_candidates(&plan_input)
    };
    if plans.is_empty() {
        if !current_valid {
            result.error = "no Roblox payload is available to install".to_string();
            return flow.finish(&mut state, &mut result, supported_version_code);
        }
        result.payload_id = current.payload_id.clone();
        result.message = format!(
            "installed Roblox {} ({}) remains installed",
            current.version_name, current.version_code
        );
        return flow.finish(&mut state, &mut result, supported_version_code);
    }

    let workspace = match unique_directory(&cache_root.join("downloads/native-updater")) {
        Ok(w) => w,
        Err(e) => {
            result.error = e;
            return flow.finish(&mut state, &mut result, supported_version_code);
        }
    };
    let mut blocked = String::new();
    let mut block = |reason: String| {
        if !blocked.is_empty() {
            blocked.push_str("; ");
        }
        blocked.push_str(&reason);
    };
    let now = now_epoch_secs();
    state = retry_store(&state, &data_root, now);
    let back_off = (startup_preflight || download_only) && current_valid;
    let mut attempt: usize = 0;
    let mut examined = flow.reference_payload_ids();
    let backend_name = input
        .get("canary_backend_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let backend_code = input
        .get("canary_graphics_backend")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    for plan in &plans {
        let description = format!(
            "Roblox {} ({})",
            plan.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
            plan.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0)
        );
        attempt += 1;
        let exact_supported = plan.get("exact_supported").and_then(|v| v.as_bool()).unwrap_or(false);
        let reuse_installed = plan.get("reuse_installed").and_then(|v| v.as_bool()).unwrap_or(false);
        let identity_json = serde_json::json!({
            "version_name": plan.get("version_name").and_then(|v| v.as_str()).unwrap_or(""),
            "version_code": plan.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
            "exact_build_id": plan.get("exact_build_id"),
        });
        let mut candidate: CandidateOutcome;
        let mut rederive_installed = false;
        if reuse_installed {
            candidate = CandidateOutcome {
                staged: installed.clone(),
                version_name: plan.get("version_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                version_code: plan.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
                exact_build_id: plan.get("exact_build_id").and_then(|v| v.as_str()).map(|s| s.to_string()),
                exact_supported,
                profile: installed.host_abi_profile.clone(),
                compatibility: installed.compatibility_manifest.clone(),
                error: String::new(),
            };
            let lacks = if exact_supported {
                false
            } else {
                match ops_fn::<LacksFmodCb>(ops.lacks_fmod) {
                    Some(f) => {
                        let cs = CString::new(installed.compatibility_manifest.as_str()).unwrap_or_default();
                        let rc = unsafe { f(cs.as_ptr(), ops.lacks_fmod_ctx) };
                        rc != 0
                    }
                    None => false,
                }
            };
            if !exact_supported && lacks {
                candidate.profile.clear();
                candidate.compatibility.clear();
                rederive_installed = true;
            }
        } else {
            let found = flow.call_json(ops_fn::<FindStagedCb>(ops.find_staged), ops.find_ctx, |f| {
                let cs = CString::new(identity_json.to_string()).unwrap_or_default();
                unsafe { f(cs.as_ptr(), if exact_supported { 1 } else { 0 }, 1, ops.find_ctx) }
            });
            candidate = candidate_from_json(&found);
            let download_key = format!(
                "download:{}",
                plan.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0)
            );
            if !candidate_ok(&candidate) && back_off && retry_contains(&state, &download_key) {
                block(format!(
                    "{description} was not downloaded again: it failed less than 6 hours ago"
                ));
                continue;
            }
            if !candidate_ok(&candidate) {
                flow.save_phase(&mut state, "downloading");
                let downloaded = flow.call_json(ops_fn::<DownloadCandidateFn>(ops.download_candidate), ops.download_ctx, |f| {
                    let id_cs = CString::new(identity_json.to_string()).unwrap_or_default();
                    let ws = workspace.join(format!("candidate-{attempt}"));
                    let ws_cs = CString::new(ws.as_os_str().as_bytes()).unwrap_or_default();
                    unsafe { f(id_cs.as_ptr(), if exact_supported { 1 } else { 0 }, ws_cs.as_ptr(), ops.download_ctx) }
                });
                candidate = candidate_from_json(&downloaded);
                if candidate_ok(&candidate) {
                    if let Some(retry) = state
                        .get_mut("retry_after")
                        .and_then(|v| v.as_object_mut())
                    {
                        retry.remove(&download_key);
                    }
                } else {
                    retry_insert(&mut state, &download_key, now, &candidate.error.clone());
                }
            }
        }
        if candidate_ok(&candidate) {
            let restaged = flow.call_json(ops_fn::<AddVoiceFn>(ops.add_voice), ops.add_voice_ctx, |f| {
                let staged_cs =
                    CString::new(result_json(&candidate.staged).to_string()).unwrap_or_default();
                let id_cs = CString::new(identity_json.to_string()).unwrap_or_default();
                let ws = workspace.join(format!("restage-{attempt}"));
                let ws_cs = CString::new(ws.as_os_str().as_bytes()).unwrap_or_default();
                unsafe { f(staged_cs.as_ptr(), id_cs.as_ptr(), ws_cs.as_ptr(), ops.add_voice_ctx) }
            });
            let restaged_result = store_result_from(&restaged);
            if restaged_result.error.is_empty() && restaged_result.payload_id.is_empty()
                || !restaged_result.error.is_empty()
            {
                candidate.error = restaged_result.error.clone();
            }
        }
        if !candidate_ok(&candidate) {
            flow.save_phase(&mut state, "blocked");
            block(format!("{description} could not be prepared: {}", candidate.error));
            continue;
        }
        examined.push(candidate.staged.payload_id.clone());
        if stored_version(state.get("latest_downloaded").unwrap_or(&serde_json::Value::Null)).code
            <= candidate.staged.version_code
        {
            state["latest_downloaded"] = serde_json::json!({
                "payload_id": candidate.staged.payload_id,
                "version_name": candidate.staged.version_name,
                "version_code": candidate.staged.version_code,
            });
        }
        let rejection_key = match ops_fn::<RejectionKeyCb>(ops.rejection_key) {
            Some(f) => {
                let staged_cs =
                    CString::new(result_json(&candidate.staged).to_string()).unwrap_or_default();
                let raw = unsafe { f(staged_cs.as_ptr(), backend_code as i32, ops.rejection_key_ctx) };
                if raw.is_null() {
                    String::new()
                } else {
                    let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
                    unsafe {
                        let _ = CString::from_raw(raw);
                    }
                    text
                }
            }
            None => String::new(),
        };
        let rejected = (startup_preflight || download_only)
            && current_valid
            && !rejection_key.is_empty()
            && retry_contains(&state, &rejection_key);
        if download_only && !rejected {
            result.payload_id = current.payload_id.clone();
            result.message = format!(
                "Roblox {} is downloaded; Update on Home installs it",
                candidate.staged.version_name
            );
            flow.save_phase(&mut state, "ready");
            remove_tree_best_effort(&workspace);
            return flow.finish(&mut state, &mut result, supported_version_code);
        }
        let mut note_rejected = |state: &mut serde_json::Value, candidate: &CandidateOutcome| {
            let (runtime_ok, runtime_id) = flow.runtime_build_id(&runtime_binary);
            if !runtime_ok {
                return;
            }
            if let Some(previous) = state.get("latest_rejected") {
                let previous_runtime = previous.get("runtime_build_id");
                if previous.is_object()
                    && previous_runtime == Some(&serde_json::Value::String(runtime_id.clone()))
                    && stored_version(previous).code > candidate.staged.version_code
                {
                    return;
                }
            }
            state["latest_rejected"] = serde_json::json!({
                "payload_id": candidate.staged.payload_id,
                "version_name": candidate.staged.version_name,
                "version_code": candidate.staged.version_code,
                "runtime_build_id": runtime_id,
            });
        };
        if rejected {
            note_rejected(&mut state, &candidate);
            block(format!("{description} cannot run with this Melon"));
            continue;
        }

        flow.save_phase(&mut state, "verifying");
        let mut candidate_error = String::new();
        let mut candidate_rejected = false;
        let mut check_libraries = |reference_dir: &str,
                                   candidate_error: &mut String,
                                   candidate_rejected: &mut bool| {
            let v = flow.call_json(ops_fn::<NewNativeLibsCb>(ops.new_native_libs), ops.new_native_libs_ctx, |f| {
                let ref_cs = CString::new(reference_dir).unwrap_or_default();
                let cand_cs =
                    CString::new(candidate.staged.payload_directory.as_str()).unwrap_or_default();
                unsafe { f(ref_cs.as_ptr(), cand_cs.as_ptr(), ops.new_native_libs_ctx) }
            });
            let listing_error = v.get("error").and_then(|x| x.as_str()).unwrap_or("");
            if !listing_error.is_empty() {
                *candidate_error = listing_error.to_string();
                return;
            }
            let added: Vec<String> = v
                .get("added")
                .and_then(|x| x.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|i| i.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            if added.is_empty() {
                return;
            }
            *candidate_error = "it ships native libraries Melon does not load:".to_string();
            for name in &added {
                candidate_error.push(' ');
                candidate_error.push_str(name);
            }
            *candidate_rejected = true;
        };
        if !candidate.exact_supported {
            let preferred_ref = format!(
                "{}/payloads/{}-{}",
                data_root.display(),
                preferred.version_code,
                preferred.elf_build_id
            );
            check_libraries(&preferred_ref, &mut candidate_error, &mut candidate_rejected);
        }
        if candidate_error.is_empty() && !candidate.exact_supported && candidate.profile.is_empty() {
            let resolve_input = serde_json::json!({
                "installed": if rederive_installed {
                    serde_json::json!({"valid": false})
                } else {
                    serde_json::json!({
                        "valid": installed_valid,
                        "payload_id": installed.payload_id,
                        "payload_directory": installed.payload_directory,
                        "host_abi_profile": installed.host_abi_profile,
                        "compatibility_manifest": installed.compatibility_manifest,
                        "build_id": installed.build_id,
                    })
                },
            });
            let reference = flow.call_json(ops_fn::<ResolveRefCb>(ops.resolve_ref), ops.resolve_ctx, |f| {
                let mut input = resolve_input.clone();
                input["workspace"] = serde_json::json!(workspace.display().to_string());
                let cs = CString::new(input.to_string()).unwrap_or_default();
                unsafe { f(cs.as_ptr(), ops.resolve_ctx) }
            });
            let ref_error = reference.get("error").and_then(|v| v.as_str()).unwrap_or("");
            let ref_ok = ref_error.is_empty()
                && !reference.get("library").and_then(|v| v.as_str()).unwrap_or("").is_empty()
                && !reference.get("profile").and_then(|v| v.as_str()).unwrap_or("").is_empty();
            if !ref_ok {
                candidate_error = ref_error.to_string();
            } else {
                let library = reference.get("library").and_then(|v| v.as_str()).unwrap_or("");
                let reference_dir = Path::new(library)
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                check_libraries(&reference_dir, &mut candidate_error, &mut candidate_rejected);
            }
            if candidate_error.is_empty() && ref_ok {
                flow.progress("Checking latest Roblox compatibility...");
                let manifests: Vec<serde_json::Value> = reference
                    .get("compatibility_manifests")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let derive_options = serde_json::json!({
                    "reference_library": reference.get("library").and_then(|v| v.as_str()).unwrap_or(""),
                    "reference_profile": reference.get("profile").and_then(|v| v.as_str()).unwrap_or(""),
                    "reference_compatibility_manifests": manifests,
                    "runtime_fallback_library": reference.get("runtime_fallback_library").and_then(|v| v.as_str()).unwrap_or(""),
                    "candidate_payload_directory": candidate.staged.payload_directory,
                    "output_directory": workspace.join(format!("derived-{attempt}")).display().to_string(),
                });
                let derived = flow.call_json(ops_fn::<DeriveCb>(ops.derive), ops.derive_ctx, |f| {
                    let cs = CString::new(derive_options.to_string()).unwrap_or_default();
                    unsafe { f(cs.as_ptr(), ops.derive_ctx) }
                });
                let derived_ok = derived.get("error").and_then(|v| v.as_str()).map(|e| e.is_empty()).unwrap_or(false)
                    && !derived.get("profile").and_then(|v| v.as_str()).unwrap_or("").is_empty()
                    && !derived.get("compatibility_manifest").and_then(|v| v.as_str()).unwrap_or("").is_empty();
                if !derived_ok {
                    candidate_error = derived
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    candidate_rejected = true;
                } else {
                    candidate.profile = derived
                        .get("profile")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    candidate.compatibility = derived
                        .get("compatibility_manifest")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                }
            }
        }

        let mut promoted = StoreResult::default();
        let mut test_failed = false;
        let mut test_problem = String::new();
        if candidate_error.is_empty() {
            let promote_input = serde_json::json!({
                "run_canary": input.get("run_canary").and_then(|v| v.as_bool()).unwrap_or(true),
                "exact_supported": candidate.exact_supported,
                "compatibility_manifest": compatibility_manifest,
                "compatibility": candidate.compatibility,
                "profile": candidate.profile,
                "staged": {
                    "payload_id": candidate.staged.payload_id,
                    "payload_directory": candidate.staged.payload_directory,
                    "version_name": candidate.staged.version_name,
                },
                "canary_options": {
                    "runtime_binary": if input.get("runtime_launcher").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                        runtime_binary.as_str()
                    } else {
                        input.get("runtime_launcher").and_then(|v| v.as_str()).unwrap_or("")
                    },
                    "cache_root": cache_root.display().to_string(),
                    "state_root": input.get("state_root").and_then(|v| v.as_str()).unwrap_or(""),
                    "graphics_backend": backend_code,
                },
            });
            // The promote callback performs canaries+promotion itself.
            let promoted_json = flow.call_json(ops_fn::<PromoteCandidateCb>(ops.promote_candidate), ops.promote_ctx, |f| {
                let cs = CString::new(promote_input.to_string()).unwrap_or_default();
                unsafe { f(cs.as_ptr(), ops.promote_ctx) }
            });
            promoted = store_result_from(
                promoted_json.get("promoted").unwrap_or(&serde_json::Value::Null),
            );
            test_failed = promoted_json
                .get("test_failed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            test_problem = promoted_json
                .get("test_problem")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if promoted.error.is_empty() && promoted.payload_id.is_empty()
                || !promoted.error.is_empty()
            {
                candidate_error = promoted.error.clone();
            }
        }
        if candidate_error.is_empty() && promoted.error.is_empty() && !promoted.payload_id.is_empty() {
            let passed = input.get("run_canary").and_then(|v| v.as_bool()).unwrap_or(true)
                && test_problem.is_empty();
            if test_failed {
                note_rejected(&mut state, &candidate);
            } else if passed
                && stored_version(state.get("latest_rejected").unwrap_or(&serde_json::Value::Null)).code
                    <= promoted.version_code
            {
                state.as_object_mut().map(|m| m.remove("latest_rejected"));
            }
            result.changed = !current_valid || current.payload_id != promoted.payload_id;
            result.payload_id = promoted.payload_id.clone();
            let label = format!("Roblox {} ({})", promoted.version_name, promoted.version_code);
            result.message = if candidate.exact_supported {
                format!("installed exact-supported {label}")
            } else if passed {
                format!("{label} passed two {backend_name} graphics canaries and is current")
            } else {
                format!(
                    "installed {label}{}",
                    if input.get("run_canary").and_then(|v| v.as_bool()).unwrap_or(true) {
                        ""
                    } else {
                        " without a test launch"
                    }
                )
            };
            if !test_problem.is_empty() {
                result.message.push_str(&format!("; {test_problem}"));
            }
            if !blocked.is_empty() {
                result.message.push_str(&format!("; {blocked}"));
            }
            result.message.push_str(&flow.collect_garbage_suffix(&examined));
            remove_tree_best_effort(&workspace);
            return flow.finish(&mut state, &mut result, supported_version_code);
        }
        if candidate_rejected {
            if !rejection_key.is_empty() {
                retry_insert(&mut state, &rejection_key, now, &candidate_error.clone());
                if let Some(f) = ops_fn::<SaveStateCb>(ops.save_state) {
                    if let Ok(cs) = CString::new(state.to_string()) {
                        unsafe { f(cs.as_ptr(), ops.save_state_ctx) };
                    }
                }
            }
            note_rejected(&mut state, &candidate);
        }
        block(format!("{description} was rejected: {candidate_error}"));
    }

    remove_tree_best_effort(&workspace);
    if !current_valid {
        result.error = format!("no Roblox payload could be installed; {blocked}");
        return flow.finish(&mut state, &mut result, supported_version_code);
    }
    flow.save_phase(&mut state, "blocked");
    result.payload_id = current.payload_id.clone();
    result.stale = latest_version
        .as_ref()
        .map(|l| current.version_code < l.code)
        .unwrap_or(false);
    result.message = format!(
        "kept Roblox {} ({}); {blocked}",
        current.version_name, current.version_code
    );
    if result.stale {
        if let Some(latest) = &latest_version {
            result.message.push_str(&format!(
                "; Roblox {} is published, so this session can be rejected as outdated",
                latest.name
            ));
        }
    }
    flow.finish(&mut state, &mut result, supported_version_code)
}

#[no_mangle]
pub extern "C" fn melon_uc_run_update(
    input_json: *const c_char,
    ops: *const RunOps,
) -> *mut c_char {
    if input_json.is_null() || ops.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let ops_ref = unsafe { &*ops };
    let result = run_update_flow(&input, ops_ref);
    let doc = serde_json::json!({
        "changed": result.changed,
        "stale": result.stale,
        "outdated": result.outdated,
        "payload_id": result.payload_id,
        "message": result.message,
        "error": result.error,
        "warnings": result.warnings,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ------------------------------------------------ coordinator leftovers --
//
// Port of the remaining logic from update_coordinator.cc: staged
// candidate lookup, native-library diffing, voice-library repair,
// canary rejection keys, and reference payload IDs. Inspection,
// verification, zip listing, hashing, preparation, and staging
// arrive via callbacks (their C++ implementations are Rust-backed).

pub type VerifyPreparedFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;
pub type ListZipFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type HashTextFn =
    unsafe extern "C" fn(*const c_char, usize, *mut std::ffi::c_void) -> *mut c_char;
pub type HashFileFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type RuntimeBuildIdFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;
pub type PrepareFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;

fn plain_callback<F>(f: Option<F>, call: impl FnOnce(F) -> *mut c_char) -> String
where
    F: Copy,
{
    let Some(f) = f else {
        return String::new();
    };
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

fn trace_enabled() -> bool {
    let flag = |name: &str| -> bool {
        std::env::var(name)
            .map(|v| !v.is_empty() && v != "0")
            .unwrap_or(false)
    };
    flag("MELON_UPDATE_TRACE") || flag("MELON_TRACE_ALL") || flag("MELON_FULL_TRACE")
}

/// Without `verify` only the layout and metadata are read. Verification
/// remembers each archive's digest under the cache root, so a candidate
/// the background check already hashed is not hashed again until it
/// changes.
pub fn find_staged_candidate(
    data_root: &Path,
    cache_root: &Path,
    identity: &PlanProfile,
    exact_build_id: Option<&str>,
    exact_supported: bool,
    verify: bool,
    digest_dir_name: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    verify_prepared: Option<VerifyPreparedFn>,
    verify_ctx: *mut std::ffi::c_void,
) -> CandidateOutcome {
    let mut empty = candidate_from_json(&serde_json::Value::Null);
    empty.version_name = identity.version_name.clone();
    empty.version_code = identity.version_code;
    empty.exact_build_id = exact_build_id.map(|s| s.to_string());
    empty.exact_supported = exact_supported;
    let payloads = data_root.join("payloads");
    let entries = match std::fs::read_dir(&payloads) {
        Ok(entries) => entries,
        Err(_) => return empty,
    };
    let mut found: Option<CandidateOutcome> = None;
    for entry in entries {
        let Ok(entry) = entry else {
            return empty;
        };
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => return empty,
        };
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            continue;
        }
        let inspected = inspect_json(inspect, inspect_ctx, &path);
        if !meta_str(&inspected, "error").is_empty()
            || meta_str(&inspected, "payload_id")
                != path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            || meta_str(&inspected, "version_name") != identity.version_name
            || meta_code(&inspected) != identity.version_code
            || !exact_build_id
                .map(|expected| meta_str(&inspected, "build_id") == expected)
                .unwrap_or(true)
        {
            continue;
        }
        if found.is_some() {
            // Provider download remains the unambiguous source of truth
            // if the local store somehow contains two Build IDs for one
            // version.
            return empty;
        }
        let mut staged = StoreResult::default();
        staged.payload_id = meta_str(&inspected, "payload_id");
        staged.payload_directory = path.display().to_string();
        staged.version_name = meta_str(&inspected, "version_name");
        staged.version_code = meta_code(&inspected);
        staged.build_id = meta_str(&inspected, "build_id");
        found = Some(CandidateOutcome {
            staged,
            ..empty.clone()
        });
    }
    let Some(mut result) = found else {
        return empty;
    };
    if verify {
        let digest_dir = if cache_root.as_os_str().is_empty() {
            PathBuf::new()
        } else {
            cache_root.join(digest_dir_name)
        };
        let verified = callback_json(verify_prepared, |f| {
            let path_cs = CString::new(
                result.staged.payload_directory.as_bytes(),
            )
            .unwrap_or_default();
            let dir_cs =
                CString::new(digest_dir.as_os_str().as_bytes()).unwrap_or_default();
            unsafe { f(path_cs.as_ptr(), dir_cs.as_ptr(), verify_ctx) }
        });
        if !meta_str(&verified, "error").is_empty() {
            return empty;
        }
    }
    result
}

fn list_zip_entries(
    f: Option<ListZipFn>,
    ctx: *mut std::ffi::c_void,
    archive: &Path,
) -> Result<Vec<(String, bool)>, String> {
    let doc = callback_json(f, |f| {
        let cs = CString::new(archive.as_os_str().as_bytes()).unwrap_or_default();
        unsafe { f(cs.as_ptr(), ctx) }
    });
    let error = doc
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !error.is_empty() {
        return Err(error);
    }
    Ok(doc
        .get("entries")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .map(|e| {
                    (
                        e.get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        e.get("directory")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                    )
                })
                .collect()
        })
        .unwrap_or_default())
}

pub fn new_native_libraries(
    reference_payload: &Path,
    candidate_payload: &Path,
    guest_abi: &str,
    guest_split_file: &str,
    list: Option<ListZipFn>,
    list_ctx: *mut std::ffi::c_void,
) -> Result<Vec<String>, String> {
    let prefix = format!("lib/{guest_abi}/");
    fn collect(
        payload: &Path,
        guest_split_file: &str,
        prefix: &str,
        names: &mut std::collections::BTreeSet<String>,
        list: Option<ListZipFn>,
        list_ctx: *mut std::ffi::c_void,
    ) -> Result<bool, String> {
        let mut found = false;
        for apk in ["base.apk", guest_split_file] {
            let archive = payload.join("sober_apk").join(apk);
            if !archive.is_file() {
                continue;
            }
            let entries = list_zip_entries(list, list_ctx, &archive)?;
            found = true;
            for (name, directory) in entries {
                if directory || !name.starts_with(prefix) {
                    continue;
                }
                let short = &name[prefix.len()..];
                if !short.contains('/') && short.len() > 3 && short.ends_with(".so") {
                    names.insert(short.to_string());
                }
            }
        }
        Ok(found)
    }
    let mut known: std::collections::BTreeSet<String> = [
        "libroblox.so".to_string(),
        "librobloxwebrtc.so".to_string(),
    ]
    .into_iter()
    .collect();
    let mut shipped: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    // False when the payload has no APKs or one cannot be listed; an
    // empty error here mirrors the C++ unset error slot.
    if !collect(reference_payload, guest_split_file, &prefix, &mut known, list, list_ctx)?
        || !collect(candidate_payload, guest_split_file, &prefix, &mut shipped, list, list_ctx)?
    {
        return Err(String::new());
    }
    Ok(shipped.difference(&known).cloned().collect())
}

pub fn misses_voice_library(
    payload: &Path,
    guest_abi: &str,
    guest_split_file: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    list: Option<ListZipFn>,
    list_ctx: *mut std::ffi::c_void,
) -> bool {
    let inspected = inspect_json(inspect, inspect_ctx, payload);
    if !meta_str(&inspected, "error").is_empty()
        || !meta_str(&inspected, "webrtc_library_sha256").is_empty()
    {
        return false;
    }
    let entry = format!("lib/{guest_abi}/librobloxwebrtc.so");
    let archive = payload.join("sober_apk").join(guest_split_file);
    match list_zip_entries(list, list_ctx, &archive) {
        Ok(entries) => entries.iter().any(|(name, _)| name == &entry),
        Err(_) => false,
    }
}

pub fn needs_repair(
    current: &StoreResult,
    guest_abi: &str,
    guest_split_file: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    list: Option<ListZipFn>,
    list_ctx: *mut std::ffi::c_void,
) -> bool {
    if current.host_abi_profile.is_empty() {
        return false;
    }
    if misses_voice_library(
        Path::new(&current.payload_directory),
        guest_abi,
        guest_split_file,
        inspect,
        inspect_ctx,
        list,
        list_ctx,
    ) {
        return true;
    }
    let manifest_text =
        std::fs::read_to_string(&current.compatibility_manifest).unwrap_or_default();
    lacks_fmod_bridge(&manifest_text)
}

pub fn add_missing_voice_library(
    signing_trust_manifest: &Path,
    staged: &StoreResult,
    identity: &PlanProfile,
    exact_build_id: Option<&str>,
    workspace: &Path,
    guest_abi: &str,
    guest_split_file: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    list: Option<ListZipFn>,
    list_ctx: *mut std::ffi::c_void,
    prepare: Option<PrepareFn>,
    prepare_ctx: *mut std::ffi::c_void,
    stage: Option<StageFn>,
    stage_ctx: *mut std::ffi::c_void,
) -> StoreResult {
    if !misses_voice_library(
        Path::new(&staged.payload_directory),
        guest_abi,
        guest_split_file,
        inspect,
        inspect_ctx,
        list,
        list_ctx,
    ) {
        return staged.clone();
    }
    let started = std::time::Instant::now();
    let apks = Path::new(&staged.payload_directory).join("sober_apk");
    let split = apks.join(guest_split_file);
    let mut result = staged.clone();
    let archives = serde_json::json!([
        apks.join("base.apk").display().to_string(),
        split.display().to_string(),
    ]);
    let identity_json = serde_json::json!({
        "version_name": identity.version_name,
        "version_code": identity.version_code,
        "exact_build_id": exact_build_id,
    });
    let prepared = callback_json(prepare, |f| {
        let archives_cs =
            CString::new(archives.to_string()).unwrap_or_default();
        let identity_cs =
            CString::new(identity_json.to_string()).unwrap_or_default();
        let trust_cs =
            CString::new(signing_trust_manifest.as_os_str().as_bytes())
                .unwrap_or_default();
        let workspace_cs =
            CString::new(workspace.as_os_str().as_bytes()).unwrap_or_default();
        let source_cs = CString::new("restage").unwrap_or_default();
        unsafe {
            f(
                archives_cs.as_ptr(),
                identity_cs.as_ptr(),
                trust_cs.as_ptr(),
                workspace_cs.as_ptr(),
                source_cs.as_ptr(),
                prepare_ctx,
            )
        }
    });
    if trace_enabled() {
        eprint!(
            "  [update] restage-voice-library {} ms\n",
            started.elapsed().as_millis()
        );
    }
    let prepare_error = prepared
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !prepare_error.is_empty() {
        result.error = format!("cannot add librobloxwebrtc.so: {prepare_error}");
        return result;
    }
    let prepared_directory = prepared
        .get("directory")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let restaged_doc = callback_json(stage, |f| {
        let cs = CString::new(prepared_directory.as_bytes()).unwrap_or_default();
        unsafe { f(cs.as_ptr(), stage_ctx) }
    });
    let restaged = store_result_from(&restaged_doc);
    if !restaged.error.is_empty() {
        result.error = format!("cannot add librobloxwebrtc.so: {}", restaged.error);
    } else if restaged.payload_directory != staged.payload_directory {
        result.error = "restaged payload identity changed".to_string();
    }
    result
}

fn backend_name_local(backend: i32) -> &'static str {
    match backend {
        0 => "direct-vulkan",
        1 => "opengl",
        2 => "system",
        3 => "angle-vulkan",
        4 => "angle-swiftshader",
        _ => "direct-vulkan",
    }
}

pub fn rejection_key(
    data_root: &Path,
    compatibility_manifest: &Path,
    runtime_binary: &Path,
    staged: &StoreResult,
    backend: i32,
    runtime_build_id: Option<RuntimeBuildIdFn>,
    runtime_ctx: *mut std::ffi::c_void,
    hash_text: Option<HashTextFn>,
    hash_text_ctx: *mut std::ffi::c_void,
    hash_file: Option<HashFileFn>,
    hash_file_ctx: *mut std::ffi::c_void,
) -> String {
    if staged.error.is_empty() == false
        || staged.payload_id.is_empty()
        || runtime_binary.as_os_str().is_empty()
    {
        return String::new();
    }
    let runtime_doc = callback_json(runtime_build_id, |f| {
        let cs =
            CString::new(runtime_binary.as_os_str().as_bytes()).unwrap_or_default();
        unsafe { f(cs.as_ptr(), runtime_ctx) }
    });
    if !runtime_doc
        .get("ok")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return String::new();
    }
    let runtime_id = runtime_doc
        .get("build_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // The manifest without its activation time, which changes each time
    // another build sharing this data re-activates the same payload.
    let current_path = data_root.join("current.json");
    let active = match std::fs::read_to_string(&current_path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(|v| v.is_object())
    {
        Some(mut manifest) => {
            if let Some(obj) = manifest.as_object_mut() {
                obj.remove("activated_at_epoch");
            }
            plain_callback(hash_text, |f| {
                let cs = CString::new(manifest.to_string()).unwrap_or_default();
                unsafe { f(cs.as_ptr(), 0, hash_text_ctx) }
            })
        }
        None => plain_callback(hash_file, |f| {
            let cs =
                CString::new(current_path.as_os_str().as_bytes()).unwrap_or_default();
            unsafe { f(cs.as_ptr(), hash_file_ctx) }
        }),
    };
    // The catalog carries the derivation references, so its hash covers them.
    let catalog_hash = plain_callback(hash_file, |f| {
        let cs = CString::new(
            compatibility_manifest.as_os_str().as_bytes(),
        )
        .unwrap_or_default();
        unsafe { f(cs.as_ptr(), hash_file_ctx) }
    });
    let fingerprint = format!("{catalog_hash}{active}");
    let short_hash = plain_callback(hash_text, |f| {
        let cs = CString::new(fingerprint.clone()).unwrap_or_default();
        unsafe { f(cs.as_ptr(), 16, hash_text_ctx) }
    });
    format!(
        "rejected:{}-{}-{}-{}",
        staged.payload_id,
        runtime_id,
        short_hash,
        backend_name_local(backend)
    )
}

pub fn reference_payload_ids(
    compatibility_manifest: &Path,
    data_root: &Path,
    profiles: &[PlanProfile],
    guest_abi: &str,
) -> Vec<String> {
    let (references, _ignored_error) =
        load_catalog_references(compatibility_manifest, guest_abi);
    let references_json: Vec<serde_json::Value> = references
        .iter()
        .map(|reference| {
            serde_json::json!({
                "version_name": reference.profile.version_name,
                "version_code": reference.profile.version_code,
                "elf_build_id": reference.profile.elf_build_id,
                "payload_id": reference.payload_id,
                "sidecar": reference.sidecar,
            })
        })
        .collect();
    let payloads = data_root.join("payloads");
    match resolve_reference_index(&references_json, profiles, &payloads) {
        Some(index) => vec![references[index].payload_id.clone()],
        None => Vec::new(),
    }
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

fn cpath_bytes(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).unwrap_or_default()
}

#[no_mangle]
pub extern "C" fn melon_uc_find_staged(
    input_json: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let identity = input
        .get("identity")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let profile = plan_profile(&identity);
    let exact_build_id = identity
        .get("exact_build_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let outcome = find_staged_candidate(
        Path::new(&get_str("data_root")),
        Path::new(&get_str("cache_root")),
        &profile,
        exact_build_id.as_deref(),
        input
            .get("exact_supported")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        input
            .get("verify")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        &get_str("digest_dir"),
        ops_fn(inspect_addr),
        inspect_ctx,
        ops_fn(verify_addr),
        verify_ctx,
    );
    out_string(&outcome.to_json().to_string())
}

#[no_mangle]
pub extern "C" fn melon_uc_new_native_libraries(
    input_json: *const c_char,
    list_addr: usize,
    list_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let doc = match new_native_libraries(
        Path::new(&get_str("reference_payload")),
        Path::new(&get_str("candidate_payload")),
        &get_str("guest_abi"),
        &get_str("guest_split_file"),
        ops_fn(list_addr),
        list_ctx,
    ) {
        Ok(added) => serde_json::json!({"error": "", "added": added}),
        Err(error) => serde_json::json!({"error": error, "added": []}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_uc_needs_repair(
    input_json: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    list_addr: usize,
    list_ctx: *mut std::ffi::c_void,
) -> i32 {
    if input_json.is_null() {
        return 0;
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let current = store_result_from(
        input.get("current").unwrap_or(&serde_json::Value::Null),
    );
    if needs_repair(
        &current,
        &get_str("guest_abi"),
        &get_str("guest_split_file"),
        ops_fn(inspect_addr),
        inspect_ctx,
        ops_fn(list_addr),
        list_ctx,
    ) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn melon_uc_add_missing_voice(
    input_json: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    list_addr: usize,
    list_ctx: *mut std::ffi::c_void,
    prepare_addr: usize,
    prepare_ctx: *mut std::ffi::c_void,
    stage_addr: usize,
    stage_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let staged = store_result_from(
        input.get("staged").unwrap_or(&serde_json::Value::Null),
    );
    let identity_value = input
        .get("identity")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let identity = plan_profile(&identity_value);
    let exact_build_id = identity_value
        .get("exact_build_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let result = add_missing_voice_library(
        Path::new(&get_str("signing_trust_manifest")),
        &staged,
        &identity,
        exact_build_id.as_deref(),
        Path::new(&get_str("workspace")),
        &get_str("guest_abi"),
        &get_str("guest_split_file"),
        ops_fn(inspect_addr),
        inspect_ctx,
        ops_fn(list_addr),
        list_ctx,
        ops_fn(prepare_addr),
        prepare_ctx,
        ops_fn(stage_addr),
        stage_ctx,
    );
    out_string(&result_json(&result).to_string())
}

#[no_mangle]
pub extern "C" fn melon_uc_rejection_key(
    input_json: *const c_char,
    runtime_addr: usize,
    runtime_ctx: *mut std::ffi::c_void,
    hash_text_addr: usize,
    hash_text_ctx: *mut std::ffi::c_void,
    hash_file_addr: usize,
    hash_file_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let staged = store_result_from(
        input.get("staged").unwrap_or(&serde_json::Value::Null),
    );
    let key = rejection_key(
        Path::new(&get_str("data_root")),
        Path::new(&get_str("compatibility_manifest")),
        Path::new(&get_str("runtime_binary")),
        &staged,
        input
            .get("backend")
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32,
        ops_fn(runtime_addr),
        runtime_ctx,
        ops_fn(hash_text_addr),
        hash_text_ctx,
        ops_fn(hash_file_addr),
        hash_file_ctx,
    );
    out_string(&key)
}

#[no_mangle]
pub extern "C" fn melon_uc_reference_payload_ids(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let profiles: Vec<PlanProfile> = input
        .get("profiles")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().map(plan_profile).collect())
        .unwrap_or_default();
    let ids = reference_payload_ids(
        Path::new(&get_str("compatibility_manifest")),
        Path::new(&get_str("data_root")),
        &profiles,
        &get_str("guest_abi"),
    );
    out_string(&serde_json::Value::Array(
        ids.into_iter().map(serde_json::Value::String).collect(),
    ).to_string())
}


// ------------------------------------------------- payload store leftovers --

pub fn acquire_store_lock(root: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(root.join("payloads"))
        .map_err(|_| "cannot create payload store".to_string())?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let file = opts
        .open(root.join(".payload-store.lock"))
        .map_err(|_| "cannot open payload store lock".to_string())?;
    lock_exclusive_within(file.as_raw_fd(), 30_000, "payload store lock")?;
    Ok(file)
}

pub fn verify_installed_payload(
    root: &Path,
    payload_id: &str,
    contents: &str,
    inspect: Option<InspectFn>,
    inspect_ctx: *mut std::ffi::c_void,
    verify: Option<InspectFn>,
    verify_ctx: *mut std::ffi::c_void,
) -> bool {
    let directory = root.join("payloads").join(payload_id);
    let inspected = inspect_json(inspect, inspect_ctx, &directory);
    let populated = populate_inspected(root, payload_id, contents, &inspected);
    if !populated.error.is_empty() {
        return false;
    }
    let verified = inspect_json(verify, verify_ctx, &directory);
    meta_str(&verified, "error").is_empty()
}

pub fn collect_garbage(
    root: &Path,
    keep: &[String],
) -> (Vec<String>, u64, String) {
    // Every start gets here, and recovery hashes the whole installed
    // payload, so that is left to the next publication.
    if let Err(error) = no_pending_recovery(root) {
        return (Vec::new(), 0, error);
    }
    let candidates = match garbage_candidates(root, keep) {
        Ok(c) => c,
        Err(error) => return (Vec::new(), 0, error),
    };
    let mut removed: Vec<String> = Vec::new();
    let mut freed: u64 = 0;
    for payload in &candidates {
        let (ok, size) = remove_payload_tree(payload);
        if ok {
            freed += size;
            removed.push(
                payload
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
            );
        }
    }
    (removed, freed, String::new())
}

pub fn payload_status_json(root: &Path) -> Result<String, String> {
    let current = read_payload_manifest(&root.join("current.json"), true);
    let previous = read_payload_manifest(&root.join("previous_good.json"), true);
    if !current.error.is_empty() {
        return Err(current.error);
    }
    if !previous.error.is_empty() {
        return Err(previous.error);
    }
    let updates = read_state_file(&root.join("update.json"))
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(|v| v.is_object())
        .unwrap_or(serde_json::Value::Null);
    let parse_or_null = |contents: &str| -> serde_json::Value {
        if contents.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(contents).unwrap_or(serde_json::Value::Null)
        }
    };
    let document = serde_json::json!({
        "updates": updates,
        "current": parse_or_null(&current.contents),
        "previous_good": parse_or_null(&previous.contents),
    });
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_default();
    text.push('\n');
    Ok(text)
}

#[no_mangle]
pub extern "C" fn melon_ps_acquire_lock(
    root: *const c_char,
    err_out: *mut *mut c_char,
) -> i32 {
    if root.is_null() {
        return -1;
    }
    let root_path =
        Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    match acquire_store_lock(root_path) {
        Ok(file) => {
            use std::os::unix::io::IntoRawFd;
            file.into_raw_fd()
        }
        Err(error) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(error) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            -1
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_ps_verify_installed(
    input_json: *const c_char,
    inspect_addr: usize,
    inspect_ctx: *mut std::ffi::c_void,
    verify_addr: usize,
    verify_ctx: *mut std::ffi::c_void,
) -> i32 {
    if input_json.is_null() {
        return 0;
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let get_str = |key: &str| {
        input
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    if verify_installed_payload(
        Path::new(&get_str("root")),
        &get_str("payload_id"),
        &get_str("contents"),
        ops_fn(inspect_addr),
        inspect_ctx,
        ops_fn(verify_addr),
        verify_ctx,
    ) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn melon_ps_collect_garbage(
    input_json: *const c_char,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let root = input
        .get("root")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let keep: Vec<String> = input
        .get("keep")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let (removed, freed, error) =
        collect_garbage(Path::new(&root), &keep);
    let doc = serde_json::json!({
        "error": error,
        "removed": removed,
        "freed_bytes": freed,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_ps_status_json(
    input_json: *const c_char,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value = serde_json::from_str(&cstr(input_json))
        .unwrap_or(serde_json::Value::Null);
    let root = input
        .get("root")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let doc = match payload_status_json(Path::new(&root)) {
        Ok(json) => serde_json::json!({"error": "", "json": json}),
        Err(error) => serde_json::json!({"error": error, "json": ""}),
    };
    out_string(&doc.to_string())
}


// ------------------------------------------------- coordinator entry glue --

pub fn acquire_update_lock(root: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(root)
        .map_err(|_| "cannot create updater data root".to_string())?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let file = opts
        .open(root.join(".native-update.lock"))
        .map_err(|_| "cannot open native updater lock".to_string())?;
    lock_exclusive_within(file.as_raw_fd(), 600_000, "Roblox updater lock")?;
    Ok(file)
}

/// The update lock is held, so no live run owns one of these.
pub fn remove_stale_workspaces(parent: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut stale: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(".update-") {
            stale.push(entry.path());
        }
    }
    for entry in stale {
        let is_real_dir = std::fs::symlink_metadata(&entry)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false);
        if is_real_dir {
            let _ = std::fs::remove_dir_all(&entry);
        } else {
            let _ = std::fs::remove_file(&entry);
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_uc_acquire_update_lock(
    root: *const c_char,
    err_out: *mut *mut c_char,
) -> i32 {
    if root.is_null() {
        return -1;
    }
    let root_path =
        Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    match acquire_update_lock(root_path) {
        Ok(file) => {
            use std::os::unix::io::IntoRawFd;
            file.into_raw_fd()
        }
        Err(error) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(error) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            -1
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_uc_remove_stale_workspaces(parent: *const c_char) {
    if parent.is_null() {
        return;
    }
    let parent_path =
        Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(parent) }.to_bytes()));
    remove_stale_workspaces(parent_path);
}

#[no_mangle]
pub extern "C" fn melon_uc_trace_enabled() -> i32 {
    if trace_enabled() {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn melon_uc_trace_report(name: *const c_char, elapsed_ms: i64) {
    if name.is_null() {
        return;
    }
    let name = cstr(name);
    if name.is_empty() {
        return;
    }
    if trace_enabled() {
        eprint!("  [update] {name} {elapsed_ms} ms\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-state-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn write_read_roundtrip_pretty() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested/deep/state.json");
        assert!(write_state_file(&path, r#"{"b":1,"a":"x"}"#));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        assert!(text.contains("\"a\": \"x\""), "pretty dump: {text}");
        assert_eq!(read_state_file(&path).as_deref(), Some(r#"{"a":"x","b":1}"#));
        // No temp residue.
        let entries: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn read_rejects_missing_nonobject_invalid_oversize() {
        let dir = temp_dir("reject");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read_state_file(&dir.join("missing.json")), None);
        let arr = dir.join("arr.json");
        std::fs::write(&arr, "[1,2]").unwrap();
        assert_eq!(read_state_file(&arr), None);
        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{nope").unwrap();
        assert_eq!(read_state_file(&bad), None);
        let big = dir.join("big.json");
        std::fs::write(&big, format!("{{\"k\":\"{}\"}}", "x".repeat(70000))).unwrap();
        assert_eq!(read_state_file(&big), None);
        // Exactly at the limit but valid object parses.
        let ok = dir.join("ok.json");
        std::fs::write(&ok, "{}").unwrap();
        assert_eq!(read_state_file(&ok).as_deref(), Some("{}"));
    }

    #[test]
    fn lock_acquire_and_timeout() {
        let dir = temp_dir("lock");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("held.lock");
        let first = OpenOptions::new().read(true).write(true).create(true).open(&path).unwrap();
        lock_exclusive_within(first.as_raw_fd(), 0, "test lock").unwrap();
        let second = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let err = lock_exclusive_within(second.as_raw_fd(), 300, "test lock").unwrap_err();
        assert_eq!(err, "another Melon held the test lock for 0 s");
        // Bad descriptor reports the strerror form.
        let err = lock_exclusive_within(-1, 0, "test lock").unwrap_err();
        assert_eq!(err, "cannot lock test lock: Bad file descriptor");
    }

    #[test]
    fn write_invalid_document_fails() {
        let dir = temp_dir("invalid");
        let path = dir.join("state.json");
        assert!(!write_state_file(&path, "{not json"));
        assert!(!path.exists());
    }

    fn write_config(dir: &Path, name: &str, text: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn update_config_missing_defaults() {
        let dir = temp_dir("uc-missing");
        let result = load_update_config(&dir.join("nope.yaml"));
        assert!(!result.file_loaded);
        assert!(result.error.is_empty());
        assert!(result.config.automatic);
        assert_eq!(result.config.source, "github");
        assert_eq!(result.config.melon, "auto");
    }

    #[test]
    fn update_config_valid_and_warnings() {
        let dir = temp_dir("uc-valid");
        let path = write_config(&dir, "config.yaml", "version: 1\nupdates:\n  automatic: false\n  source: apk-pure\n  melon: notify\n  testing_latest_only: true\n");
        let result = load_update_config(&path);
        assert!(result.file_loaded);
        assert!(result.error.is_empty(), "error: {}", result.error);
        assert!(!result.config.automatic);
        assert_eq!(result.config.source, "apk-pure");
        assert_eq!(result.config.melon, "notify");
        assert_eq!(result.warnings, vec!["updates.testing_latest_only is no longer supported and is ignored"]);
    }

    #[test]
    fn update_config_errors() {
        let dir = temp_dir("uc-errors");
        let load = |name: &str, text: &str| load_update_config(&write_config(&dir, name, text));
        assert_eq!(load("v2.yaml", "version: 2\nupdates: {}\n").error, "only configuration version 1 is supported");
        assert_eq!(load("root.yaml", "- item\n").error, "configuration root must be a mapping");
        assert_eq!(load("notmap.yaml", "version: 1\nupdates: 5\n").error, "updates must be a mapping");
        assert_eq!(load("badbool.yaml", "version: 1\nupdates:\n  automatic: yes\n").error, "updates.automatic must be true or false");
        assert_eq!(load("badmelon.yaml", "version: 1\nupdates:\n  melon: sometimes\n").error, "updates.melon must be auto, notify or off");
        assert_eq!(load("badsource.yaml", "version: 1\nupdates:\n  source: gitlab\n").error, "updates.source must be auto, github or apk-pure in the native updater");
        assert_eq!(load("unknown.yaml", "version: 1\nupdates:\n  frobnicate: true\n").error, "unknown updates key: frobnicate");
        assert_eq!(load("garbage.yaml", "version: [1,\n").error, "cannot parse update configuration");
        // No updates section: defaults, no error.
        let r = load("noupdates.yaml", "version: 1\nother: 2\n");
        assert!(r.error.is_empty() && r.file_loaded && r.config.automatic);
    }

    #[test]
    fn update_config_oversize_and_symlink() {
        let dir = temp_dir("uc-oversize");
        let big = write_config(&dir, "big.yaml", &"x".repeat(1024 * 1024 + 1));
        assert_eq!(load_update_config(&big).error, "update configuration must be a regular file no larger than 1 MiB");
        let target = write_config(&dir, "real.yaml", "version: 1\n");
        let link = dir.join("link.yaml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let r = load_update_config(&link);
        assert!(r.error.starts_with("cannot open update configuration: "), "error: {}", r.error);
    }

    fn write_json(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    #[test]
    fn offer_not_installed_reports_download() {
        let dir = temp_dir("offer-fresh");
        let checked = OfferVersion::default();
        let pinned = Some(OfferVersion { name: "2.0".into(), code: 200 });
        let offer = read_roblox_update_offer(&dir, "rt1", checked.clone(), pinned, 999);
        assert_eq!(offer.installed_code, 0);
        assert_eq!(offer.download_bytes, 999);
        // Without a pinned profile there is nothing to download.
        let offer = read_roblox_update_offer(&dir, "rt1", checked, None, 999);
        assert_eq!(offer.download_bytes, 0);
    }

    #[test]
    fn offer_newest_and_rejection() {
        let dir = temp_dir("offer-main");
        write_json(&dir, "current.json", r#"{"version_name":"1.0","version_code":100}"#);
        write_json(&dir, "update.json", r#"{"latest_seen":{"version_name":"1.2","version_code":120},"latest_downloaded":{"version_name":"1.1","version_code":110}}"#);
        let offer = read_roblox_update_offer(&dir, "rt1", OfferVersion::default(), None, 0);
        assert_eq!(offer.installed_name, "1.0");
        assert_eq!(offer.newer_name, "1.2");
        assert_eq!(offer.newer_code, 120);
        // Rejected by this runtime at >= newest: offer suppressed.
        write_json(&dir, "update.json", r#"{"latest_seen":{"version_name":"1.2","version_code":120},"latest_rejected":{"version_name":"1.2","version_code":120,"runtime_build_id":"rt1"}}"#);
        let offer = read_roblox_update_offer(&dir, "rt1", OfferVersion::default(), None, 0);
        assert_eq!(offer.newer_code, 0);
        // Same rejection under a different runtime build: still offered.
        let offer = read_roblox_update_offer(&dir, "rt2", OfferVersion::default(), None, 0);
        assert_eq!(offer.newer_code, 120);
        // Checked version wins when newest.
        let offer = read_roblox_update_offer(&dir, "rt2", OfferVersion { name: "1.3".into(), code: 130 }, None, 0);
        assert_eq!(offer.newer_name, "1.3");
        // Nothing newer than installed.
        write_json(&dir, "update.json", r#"{"latest_seen":{"version_name":"1.0","version_code":100}}"#);
        let offer = read_roblox_update_offer(&dir, "rt2", OfferVersion::default(), None, 0);
        assert_eq!(offer.newer_code, 0);
        // Malformed version types read as no version.
        write_json(&dir, "current.json", r#"{"version_name":5,"version_code":100}"#);
        let offer = read_roblox_update_offer(&dir, "rt2", OfferVersion::default(), None, 7);
        assert_eq!(offer.installed_code, 0);
    }

    #[test]
    fn catalog_path_env_and_search() {
        std::env::remove_var("MELON_UPDATE_COMPATIBILITY_PATH");
        std::env::remove_var("MELON_COMPATIBILITY_MANIFEST");
        let dir = temp_dir("catalog");
        // Installed layout: <prefix>/bin/melon-core, metadata under share/.
        let meta = dir.join("share/melon/metadata");
        write_json(&meta, "roblox_compatibility.json", "{}");
        let exe = dir.join("bin/melon-core");
        let fallback = dir.join("fallback.json");
        assert_eq!(roblox_catalog_path(&exe, &fallback), meta.join("roblox_compatibility.json"));
        // Private binary layout: <prefix>/lib64/melon/<binary>.
        let priv_exe = dir.join("lib64/melon/melon-core.bin");
        assert_eq!(roblox_catalog_path(&priv_exe, &fallback), meta.join("roblox_compatibility.json"));
        // Env override wins outright (first non-empty variable).
        std::env::set_var("MELON_UPDATE_COMPATIBILITY_PATH", "/tmp/env-catalog.json");
        assert_eq!(roblox_catalog_path(&exe, &fallback), PathBuf::from("/tmp/env-catalog.json"));
        std::env::remove_var("MELON_UPDATE_COMPATIBILITY_PATH");
        std::env::set_var("MELON_COMPATIBILITY_MANIFEST", "/tmp/env-catalog2.json");
        assert_eq!(roblox_catalog_path(&exe, &fallback), PathBuf::from("/tmp/env-catalog2.json"));
        std::env::remove_var("MELON_COMPATIBILITY_MANIFEST");
        // Empty prefix metadata dir: fallback returned.
        let empty = temp_dir("catalog-empty");
        assert_eq!(roblox_catalog_path(&empty.join("bin/x"), &fallback), fallback);
    }

    fn build_id40() -> String { "a".repeat(40) }

    fn catalog_text(profiles: &str) -> String {
        format!(r#"{{"schema_version":1,"profiles":[{profiles}]}}"#)
    }

    fn supported_profile(name: &str, code: u64) -> String {
        format!(r#"{{"status":"supported","default_allowed":true,"allow_legacy_binary_patches":false,"abi":"x86_64","version_name":"{name}","version_code":{code},"elf_build_id":"{}"}}"#, build_id40())
    }

    #[test]
    fn catalog_read_errors() {
        let dir = temp_dir("cat-read");
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("missing.json");
        assert_eq!(read_compatibility_catalog(&missing).unwrap_err(), format!("compatibility manifest is unavailable: {}", missing.display()));
        assert_eq!(read_compatibility_catalog(&dir).unwrap_err(), "compatibility manifest is not a bounded regular file");
        let bad = dir.join("bad.json");
        std::fs::write(&bad, r#"{"schema_version":2,"profiles":[]}"#).unwrap();
        assert_eq!(read_compatibility_catalog(&bad).unwrap_err(), "compatibility manifest has an unsupported schema");
        std::fs::write(&bad, "not json").unwrap();
        assert_eq!(read_compatibility_catalog(&bad).unwrap_err(), "compatibility manifest has an unsupported schema");
        std::fs::write(&bad, r#"{"schema_version":1}"#).unwrap();
        assert_eq!(read_compatibility_catalog(&bad).unwrap_err(), "compatibility manifest has an unsupported schema");
    }

    #[test]
    fn catalog_load_filters_and_errors() {
        let dir = temp_dir("cat-load");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("catalog.json");
        // One good profile (uppercase build id lowercases), others skipped
        // for status/default/legacy/abi reasons; non-object skipped.
        let big = build_id40().to_uppercase();
        let profiles = format!(
            "{},7,{},{},{},{}",
            supported_profile("r1", 100).replace(&build_id40(), &big),
            r#"{"status":"beta","default_allowed":true,"allow_legacy_binary_patches":false,"abi":"x86_64","version_name":"r2","version_code":200,"elf_build_id":"X"}"#,
            r#"{"status":"supported","default_allowed":false,"allow_legacy_binary_patches":false,"abi":"x86_64","version_name":"r3","version_code":300,"elf_build_id":"X"}"#,
            r#"{"status":"supported","default_allowed":true,"abi":"x86_64","version_name":"r4","version_code":400,"elf_build_id":"X"}"#,
            r#"{"status":"supported","default_allowed":true,"allow_legacy_binary_patches":false,"abi":"arm64-v8a","version_name":"r5","version_code":500,"elf_build_id":"X"}"#
        );
        std::fs::write(&path, catalog_text(&profiles)).unwrap();
        let (loaded, error) = load_compatibility_catalog(&path, "x86_64");
        assert!(error.is_empty(), "error: {error}");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].version_name, "r1");
        assert_eq!(loaded[0].elf_build_id, build_id40());
        // Preferred = highest code, first on ties; find by name/code.
        let (loaded2, _) = load_compatibility_catalog(&path, "x86_64");
        assert_eq!(preferred_supported_profile(&loaded2).unwrap().version_name, "r1");
        assert!(find_supported_profile(&loaded2, "r1", 0).is_some());
        assert!(find_supported_profile(&loaded2, "r1", 999).is_none());
        assert!(preferred_supported_profile(&[]).is_none());
        // Flag type errors.
        std::fs::write(&path, catalog_text(r#"{"status":5}"#)).unwrap();
        let (_, error) = load_compatibility_catalog(&path, "x86_64");
        assert_eq!(error, "compatibility profile flags have invalid types");
        std::fs::write(&path, catalog_text(r#"{"status":"supported","default_allowed":"yes"}"#)).unwrap();
        let (_, error) = load_compatibility_catalog(&path, "x86_64");
        assert_eq!(error, "compatibility profile flags have invalid types");
        // Incomplete supported profile (bad abi type, missing fields).
        std::fs::write(&path, catalog_text(r#"{"status":"supported","default_allowed":true,"allow_legacy_binary_patches":false,"abi":7}"#)).unwrap();
        let (_, error) = load_compatibility_catalog(&path, "x86_64");
        assert_eq!(error, "supported compatibility profile is incomplete");
        std::fs::write(&path, catalog_text(&supported_profile("", 0))).unwrap();
        let (_, error) = load_compatibility_catalog(&path, "x86_64");
        assert_eq!(error, "supported compatibility profile has invalid identity");
        // Nothing supported.
        std::fs::write(&path, catalog_text(r#"{"status":"beta"}"#)).unwrap();
        let (loaded, error) = load_compatibility_catalog(&path, "x86_64");
        assert!(loaded.is_empty());
        assert_eq!(error, "compatibility manifest has no default-supported payload");
    }

    #[test]
    fn catalog_references_sidecar_and_errors() {
        let dir = temp_dir("cat-refs");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("catalog.json");
        let bid = build_id40();
        let profiles = r#"{"abi":"x86_64","version_name":"r1","version_code":100,"elf_build_id":"BID","host_abi_reference":{"deriv":"x"},"host_abi_profile":{"k":1}}"#
            .replace("BID", &bid);
        std::fs::write(&path, catalog_text(&profiles)).unwrap();
        let (refs, error) = load_catalog_references(&path, "x86_64");
        assert!(error.is_empty(), "error: {error}");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].payload_id, format!("100-{bid}"));
        let sidecar: serde_json::Value = serde_json::from_str(&refs[0].sidecar).unwrap();
        assert_eq!(sidecar["payload_path"], format!("payloads/100-{bid}"));
        assert_eq!(sidecar["schema_version"], 1);
        assert_eq!(sidecar["deriv"], "x");
        assert!(refs[0].sidecar.ends_with('\n'));
        // Invalid reference accumulates the named error; wrong abi skipped.
        let profiles = format!(
            r#"{{"abi":"x86_64","version_name":"bad","version_code":7,"elf_build_id":"short","host_abi_reference":{{}},"host_abi_profile":{{}}}},"#,
        );
        let profiles = format!(r#"{profiles}{{"abi":"arm64-v8a","version_name":"skip","version_code":1,"elf_build_id":"{bid}","host_abi_reference":{{}},"host_abi_profile":{{}}}}"#);
        std::fs::write(&path, catalog_text(&profiles)).unwrap();
        let (refs, error) = load_catalog_references(&path, "x86_64");
        assert!(refs.is_empty());
        assert_eq!(error, "invalid host_abi_reference for bad (7)");
    }

    fn set_mtime(path: &Path, secs: i64) {
        #[repr(C)]
        struct Timespec { tv_sec: i64, tv_nsec: i64 }
        extern "C" { fn utimensat(dirfd: i32, pathname: *const u8, times: *const Timespec, flags: i32) -> i32; }
        let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        let times = [Timespec { tv_sec: secs, tv_nsec: 0 }, Timespec { tv_sec: secs, tv_nsec: 0 }];
        let rc = unsafe { utimensat(-100, cpath.as_ptr() as *const u8, times.as_ptr(), 0) };
        assert_eq!(rc, 0, "utimensat failed");
    }

    fn parse_state(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn retry_store_imports_legacy_and_prunes() {
        let dir = temp_dir("retry-basic");
        std::fs::create_dir_all(&dir).unwrap();
        let state = parse_state(r#"{"download_failed":{"25104":1000,"bad":"x","float":1.5},"other":1}"#);
        let out = retry_store(&state, &dir, 1000 + 100);
        assert_eq!(out["other"], 1);
        assert_eq!(out["retry_after"]["download:25104"]["at"], 1000);
        assert_eq!(out["retry_after"]["download:25104"]["reason"], "");
        assert!(out["retry_after"].get("download:bad").is_none());
        assert!(out["retry_after"].get("download:float").is_none());
        // download_failed left in place for the older build.
        assert!(out.get("download_failed").is_some());
        // Boundary: exactly 6h old expires.
        let out = retry_store(&state, &dir, 1000 + 6 * 3600);
        assert!(out["retry_after"].as_object().unwrap().is_empty());
        let out = retry_store(&state, &dir, 1000 + 6 * 3600 - 1);
        assert!(out["retry_after"].get("download:25104").is_some());
    }

    #[test]
    fn retry_store_keeps_newer_existing() {
        let dir = temp_dir("retry-newer");
        std::fs::create_dir_all(&dir).unwrap();
        let state = parse_state(r#"{"retry_after":{"download:1":{"at":5000,"reason":"newer"}},"download_failed":{"1":1000}}"#);
        let out = retry_store(&state, &dir, 5000);
        assert_eq!(out["retry_after"]["download:1"]["reason"], "newer");
        assert_eq!(out["retry_after"]["download:1"]["at"], 5000);
        // Older existing is replaced by a newer import.
        let state = parse_state(r#"{"retry_after":{"download:1":{"at":10,"reason":"old"}},"download_failed":{"1":1000}}"#);
        let out = retry_store(&state, &dir, 1100);
        assert_eq!(out["retry_after"]["download:1"]["at"], 1000);
    }

    #[test]
    fn retry_store_prunes_malformed() {
        let dir = temp_dir("retry-malformed");
        std::fs::create_dir_all(&dir).unwrap();
        let state = parse_state(r#"{"retry_after":{"a":5,"b":{"x":1},"c":{"at":1.5},"d":{"at":9999999999,"reason":"future"}}}"#);
        let out = retry_store(&state, &dir, 1000);
        let retry = out["retry_after"].as_object().unwrap();
        assert_eq!(retry.len(), 1);
        assert!(retry.contains_key("d")); // future at: negative age is live
    }

    #[test]
    fn retry_store_rejection_markers() {
        let dir = temp_dir("retry-rej");
        let rej = dir.join("rejections");
        std::fs::create_dir_all(&rej).unwrap();
        let f = rej.join("buildx.txt");
        std::fs::write(&f, b"canary crashed\nsecond line\n").unwrap();
        set_mtime(&f, 2000);
        // Non-.txt ignored; directory named *.txt ignored; symlink ignored.
        std::fs::write(rej.join("note.md"), b"nope").unwrap();
        std::fs::create_dir_all(rej.join("dir.txt")).unwrap();
        std::os::unix::fs::symlink(&f, rej.join("link.txt")).unwrap();
        let out = retry_store(&parse_state("{}"), &dir, 2100);
        let entry = &out["retry_after"]["rejected:buildx"];
        assert_eq!(entry["at"], 2000);
        assert_eq!(entry["reason"], "canary crashed");
        assert_eq!(out["retry_after"].as_object().unwrap().len(), 1);
        // Expired marker prunes.
        let out = retry_store(&parse_state("{}"), &dir, 2000 + 6 * 3600);
        assert!(out["retry_after"].as_object().unwrap().is_empty());
    }

    #[test]
    fn retry_store_reason_truncation() {
        let dir = temp_dir("retry-trunc");
        let rej = dir.join("rejections");
        std::fs::create_dir_all(&rej).unwrap();
        let f = rej.join("big.txt");
        std::fs::write(&f, "x".repeat(600)).unwrap();
        set_mtime(&f, 5000);
        let out = retry_store(&parse_state("{}"), &dir, 5000);
        assert_eq!(out["retry_after"]["rejected:big"]["reason"].as_str().unwrap().len(), 512);
    }

    #[test]
    fn stored_version_parsing() {
        assert_eq!(
            stored_version(&parse_state(r#"{"version_name":"r","version_code":7}"#)),
            StoredVersion { name: "r".into(), code: 7 }
        );
        assert_eq!(stored_version(&parse_state(r#"{"version_name":"r"}"#)), StoredVersion::default());
        assert_eq!(stored_version(&parse_state(r#"{"version_name":5,"version_code":7}"#)), StoredVersion::default());
        assert_eq!(stored_version(&parse_state(r#"{"version_name":"r","version_code":-1}"#)), StoredVersion::default());
        assert_eq!(stored_version(&parse_state(r#"{"version_name":"r","version_code":1.5}"#)), StoredVersion::default());
        assert_eq!(stored_version(&serde_json::Value::Null), StoredVersion::default());
    }

    fn plan_input() -> serde_json::Value {
        serde_json::json!({
            "profiles": [
                {"version_name":"r1","version_code":100,"elf_build_id":"aaa"},
                {"version_name":"r2","version_code":200,"elf_build_id":"bbb"}
            ],
            "preferred": {"version_name":"r2","version_code":200,"elf_build_id":"bbb"},
            "latest": {"present": true, "valid": true, "version_name": "r3", "version_code": 300},
            "current": {"valid": true, "version_code": 200},
            "installed": {"valid": true, "version_name": "r3", "version_code": 300,
                          "has_host_abi_profile": true, "has_compatibility_manifest": true}
        })
    }

    #[test]
    fn plan_latest_wins_and_reuse() {
        let plans = plan_update_candidates(&plan_input());
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0]["origin"], "provider latest");
        assert_eq!(plans[0]["version_name"], "r3");
        assert_eq!(plans[0]["exact_supported"], false); // r3 not in catalog
        assert_eq!(plans[0]["reuse_installed"], true);
        // No host_abi_profile: reuse off.
        let mut input = plan_input();
        input["installed"]["has_host_abi_profile"] = serde_json::json!(false);
        assert_eq!(plan_update_candidates(&input)[0]["reuse_installed"], false);
        // Exact supported when latest is in the catalog.
        let mut input = plan_input();
        input["latest"]["version_name"] = serde_json::json!("r2");
        input["latest"]["version_code"] = serde_json::json!(200);
        input["current"]["version_code"] = serde_json::json!(100);
        let plans = plan_update_candidates(&input);
        assert_eq!(plans[0]["exact_supported"], true);
        assert_eq!(plans[0]["exact_build_id"], "bbb");
    }

    #[test]
    fn plan_catalog_fallback_and_none() {
        // Latest older than preferred: catalog wins.
        let mut input = plan_input();
        input["current"]["version_code"] = serde_json::json!(100);
        input["latest"]["version_code"] = serde_json::json!(150);
        input["latest"]["version_name"] = serde_json::json!("r15");
        let plans = plan_update_candidates(&input);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0]["origin"], "supported catalog");
        assert_eq!(plans[0]["exact_build_id"], "bbb");
        // Latest equals runnable code: no plans.
        let mut input = plan_input();
        input["latest"]["version_code"] = serde_json::json!(200);
        input["latest"]["version_name"] = serde_json::json!("r2");
        assert!(plan_update_candidates(&input).is_empty());
        // No latest, current ahead of preferred: no plans.
        let mut input = plan_input();
        input["latest"] = serde_json::json!({"present": false});
        input["current"]["version_code"] = serde_json::json!(999);
        assert!(plan_update_candidates(&input).is_empty());
        // Nothing runnable, no latest: catalog plan.
        input["current"] = serde_json::json!({"valid": false, "version_code": 0});
        let plans = plan_update_candidates(&input);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0]["origin"], "supported catalog");
    }

    #[test]
    fn resolve_reference_selection() {
        let dir = temp_dir("resolve-ref");
        let payloads = dir.join("payloads");
        std::fs::create_dir_all(payloads.join("100-aaa")).unwrap();
        let profiles = vec![
            PlanProfile { version_name: "r1".into(), version_code: 100, elf_build_id: "aaa".into() },
            PlanProfile { version_name: "r2".into(), version_code: 200, elf_build_id: "bbb".into() },
        ];
        let references = vec![
            serde_json::json!({"version_code": 200, "elf_build_id": "bbb", "payload_id": "200-bbb"}),
            serde_json::json!({"version_code": 100, "elf_build_id": "aaa", "payload_id": "100-aaa"}),
            serde_json::json!({"version_code": 300, "elf_build_id": "ccc", "payload_id": "300-ccc"}),
        ];
        // Staged older (100-aaa on disk) beats newer unstaged (200-bbb);
        // unsupported 300-ccc skipped.
        assert_eq!(resolve_reference_index(&references, &profiles, &payloads), Some(1));
        // Nothing staged: newest supported wins.
        assert_eq!(resolve_reference_index(&references, &profiles, &dir.join("empty")), Some(0));
        // No supported references.
        assert_eq!(resolve_reference_index(&references[2..], &profiles, &payloads), None);
        // Empty payloads path: nothing counts as staged.
        assert_eq!(resolve_reference_index(&references, &profiles, Path::new("")), Some(0));
    }

    #[test]
    fn locate_runtime_layouts() {
        let dir = temp_dir("locate");
        // Plain bin layout.
        let (launcher, binary) = locate_runtime(&dir.join("bin/melon_updater"));
        assert_eq!(launcher, dir.join("bin/melon"));
        assert_eq!(binary, launcher);
        // Binary beside updater wins when present.
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/melon"), b"x").unwrap();
        let (_, binary) = locate_runtime(&dir.join("bin/melon_updater"));
        assert_eq!(binary, dir.join("bin/melon"));
        // Private lib64 layout prefers <prefix>/bin/melon.
        let priv_dir = dir.join("lib64/melon");
        std::fs::create_dir_all(&priv_dir).unwrap();
        let (launcher, binary) = locate_runtime(&priv_dir.join("melon_updater"));
        assert_eq!(launcher, dir.join("bin/melon"));
        assert_eq!(binary, launcher); // no beside-binary yet
        std::fs::write(priv_dir.join("melon"), b"x").unwrap();
        let (launcher, binary) = locate_runtime(&priv_dir.join("melon_updater"));
        assert_eq!(binary, priv_dir.join("melon"));
        assert_eq!(launcher, dir.join("bin/melon"));
    }

    #[test]
    fn lacks_fmod_cases() {
        assert!(lacks_fmod_bridge(r#"{"profiles":[{"elf_build_id":"x"}]}"#));
        assert!(!lacks_fmod_bridge(r#"{"profiles":[{"fmod_output_device_bridge":{}}]}"#));
        assert!(!lacks_fmod_bridge(r#"{"profiles":[]}"#));
        assert!(!lacks_fmod_bridge(r#"{"profiles":[5]}"#));
        assert!(!lacks_fmod_bridge(r#"{"other":1}"#));
        assert!(!lacks_fmod_bridge("not json"));
    }

    fn pid(code: u64) -> String { format!("{code}-{}", "a".repeat(40)) }

    fn manifest_for(id: &str) -> String {
        format!(r#"{{"schema_version":1,"payload_id":"{id}","payload_path":"payloads/{id}"}}"#)
    }

    #[test]
    fn payload_id_validation() {
        assert!(valid_payload_id(pid(25104).as_bytes()));
        assert!(valid_payload_id(format!("1-{}", "0".repeat(40)).as_bytes()));
        assert!(!valid_payload_id(b"nodash"));
        assert!(!valid_payload_id(format!("-{}", "a".repeat(40)).as_bytes()));
        assert!(!valid_payload_id(format!("1-{}", "a".repeat(39)).as_bytes()));
        assert!(!valid_payload_id(format!("1-{}", "a".repeat(41)).as_bytes()));
        assert!(!valid_payload_id(format!("1-{}", "A".repeat(40)).as_bytes()));
        assert!(!valid_payload_id(format!("x1-{}", "a".repeat(40)).as_bytes()));
        // Second dash lands in the suffix and fails the hex check.
        assert!(!valid_payload_id(format!("1-2-{}", "a".repeat(38)).as_bytes()));
    }

    #[test]
    fn manifest_reading_cases() {
        let dir = temp_dir("manifest");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("current.json");
        // Missing + missing_ok.
        let m = read_payload_manifest(&path, true);
        assert!(m.error.is_empty() && m.payload_id.is_empty() && m.contents.is_empty());
        // Missing without ok.
        let m = read_payload_manifest(&path, false);
        assert_eq!(m.error, format!("cannot open payload-store file: {}", path.display()));
        // Valid.
        let id = pid(25104);
        std::fs::write(&path, manifest_for(&id)).unwrap();
        let m = read_payload_manifest(&path, true);
        assert!(m.error.is_empty(), "{}", m.error);
        assert_eq!(m.payload_id, id);
        // Schema violations.
        std::fs::write(&path, manifest_for(&id).replace("\"schema_version\":1", "\"schema_version\":2")).unwrap();
        assert_eq!(read_payload_manifest(&path, true).error, "active payload manifest is invalid");
        // payload_path mismatch keeps payload_id but errors identity.
        std::fs::write(&path, manifest_for(&id).replace(&format!("payloads/{id}"), "payloads/other")).unwrap();
        let m = read_payload_manifest(&path, true);
        assert_eq!(m.error, "active payload manifest identity is invalid");
        assert_eq!(m.payload_id, id);
        // Directory is not a bounded regular file.
        assert_eq!(read_payload_manifest(&dir, true).error, "payload-store file is not a bounded regular file");
    }

    #[test]
    fn garbage_selection() {
        let dir = temp_dir("garbage");
        let payloads = dir.join("payloads");
        let (a, b, c, d) = (pid(1), pid(2), pid(3), pid(4));
        for id in [&a, &b, &c, &d] {
            std::fs::create_dir_all(payloads.join(id)).unwrap();
        }
        std::fs::create_dir_all(payloads.join(".stage-xyz")).unwrap();
        std::fs::create_dir_all(payloads.join("random-name")).unwrap();
        std::fs::write(payloads.join(pid(5)), b"file not dir").unwrap();
        // Symlink with a valid-id name pointing at a real dir: not collected.
        std::os::unix::fs::symlink(payloads.join(&a), payloads.join(pid(6))).unwrap();
        let quarantine = dir.join("quarantine");
        std::fs::create_dir_all(quarantine.join("q1")).unwrap();
        std::fs::write(quarantine.join("q2"), b"x").unwrap();
        std::fs::write(dir.join("current.json"), manifest_for(&a)).unwrap();
        std::fs::write(dir.join("previous_good.json"), manifest_for(&b)).unwrap();

        let got = garbage_candidates(&dir, &[c.clone()]).unwrap();
        let names: std::collections::HashSet<String> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names.len(), 3);
        assert!(names.contains(&d));
        assert!(names.contains(".stage-xyz"));
        assert!(names.contains("q1"));
        assert!(!names.contains(&a) && !names.contains(&b) && !names.contains(&c));
        // Broken manifest aborts with its error.
        std::fs::write(dir.join("current.json"), "not json").unwrap();
        assert_eq!(garbage_candidates(&dir, &[]).unwrap_err(), "active payload manifest is invalid");
    }

    #[test]
    fn activation_manifest_fields() {
        let m = activation_manifest("25104-abc", "2.750.2046", 25104, "abc", "ff00", 1700000000, None);
        assert_eq!(m["schema_version"], 1);
        assert_eq!(m["payload_id"], "25104-abc");
        assert_eq!(m["payload_path"], "payloads/25104-abc");
        assert_eq!(m["version_code"], 25104);
        assert_eq!(m["activated_at_epoch"], 1700000000);
        assert!(m.get("approval_path").is_none());
        let m = activation_manifest("25104-abc", "2.750.2046", 25104, "abc", "ff00", 1700000000, Some("gen9"));
        assert_eq!(m["approval_path"], "approvals/25104-abc-gen9.json");
        assert_eq!(m["host_abi_profile_path"], "host_abi_profiles/25104-abc-gen9.json");
        assert_eq!(m["compatibility_manifest_path"], "compatibility_profiles/25104-abc-gen9.json");
    }

    #[test]
    fn same_content_comparison() {
        let base = serde_json::json!({
            "library_sha256": "a", "base_apk_sha256": "b", "split_apk_sha256": "c",
            "webrtc_library_sha256": "", "asset_tree_sha256": "d", "asset_file_count": 3
        });
        assert!(same_payload_content(&base, &base.clone()));
        for field in ["library_sha256", "base_apk_sha256", "split_apk_sha256",
                      "webrtc_library_sha256", "asset_tree_sha256"] {
            let mut other = base.clone();
            other[field] = serde_json::json!("different");
            assert!(!same_payload_content(&base, &other), "{field}");
        }
        let mut other = base.clone();
        other["asset_file_count"] = serde_json::json!(4);
        assert!(!same_payload_content(&base, &other));
    }

    #[test]
    fn timestamp_and_exact_find() {
        assert_eq!(timestamp_suffix_at(1700000000, 4242), "1700000000-4242");
        let now = timestamp_suffix_now();
        let mut parts = now.split('-');
        let epoch: i64 = parts.next().unwrap().parse().unwrap();
        assert_eq!(parts.next().unwrap().parse::<u32>().unwrap(), std::process::id());
        let sys_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!((sys_secs - epoch).abs() <= 2);

        let profiles = vec![serde_json::json!({
            "version_code": 25104, "version_name": "2.750.2046", "elf_build_id": "abc"
        })];
        assert!(exact_supported_find(&profiles, 25104, "2.750.2046", "abc"));
        assert!(!exact_supported_find(&profiles, 25104, "2.750.2046", "xyz"));
        assert!(!exact_supported_find(&profiles, 1, "2.750.2046", "abc"));
        assert!(!exact_supported_find(&profiles, 25104, "other", "abc"));
    }

    fn inspect_ok() -> serde_json::Value {
        serde_json::json!({
            "error": "", "payload_id": pid(25104), "version_name": "2.750.2046",
            "version_code": 25104, "build_id": "abc", "library_sha256": "ff00"
        })
    }

    fn manifest_contents(extra: &str) -> String {
        format!(
            r#"{{"schema_version":1,"payload_id":"{}","payload_path":"payloads/{}","version_name":"2.750.2046","version_code":25104,"elf_build_id":"abc"{extra}}}"#,
            pid(25104), pid(25104)
        )
    }

    #[test]
    fn populate_happy_paths() {
        let root = Path::new("/store");
        let r = populate_inspected(root, &pid(25104), &manifest_contents(""), &inspect_ok());
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.payload_directory, format!("/store/payloads/{}", pid(25104)));
        assert_eq!(r.version_name, "2.750.2046");
        assert!(r.host_abi_profile.is_empty());
        // Cached sha matching is accepted.
        let r = populate_inspected(root, &pid(25104), &manifest_contents(r#","payload_sha256":"ff00""#), &inspect_ok());
        assert!(r.error.is_empty(), "{}", r.error);
        // Full approval reference set resolves under root.
        let r = populate_inspected(
            root, &pid(25104),
            &manifest_contents(r#","host_abi_profile_path":"host_abi_profiles/x.json","compatibility_manifest_path":"compatibility_profiles/x.json","approval_path":"approvals/x.json""#),
            &inspect_ok(),
        );
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.host_abi_profile, "/store/host_abi_profiles/x.json");
        assert_eq!(r.approval_receipt, "/store/approvals/x.json");
    }

    #[test]
    fn populate_errors() {
        let root = Path::new("/store");
        // Inspect failure passes through.
        let bad = serde_json::json!({"error": "payload root is not a real directory", "payload_id": pid(25104)});
        let r = populate_inspected(root, &pid(25104), &manifest_contents(""), &bad);
        assert_eq!(r.error, "payload root is not a real directory");
        // Identity mismatch with otherwise-valid inspect.
        let mut other = inspect_ok();
        other["payload_id"] = serde_json::json!(pid(999));
        let r = populate_inspected(root, &pid(25104), &manifest_contents(""), &other);
        assert_eq!(r.error, "current payload identity mismatch");
        // Manifest identity fields disagreeing with inspect.
        let wrong = manifest_contents("").replace("\"version_code\":25104", "\"version_code\":7");
        let r = populate_inspected(root, &pid(25104), &wrong, &inspect_ok());
        assert_eq!(r.error, "active payload manifest is invalid");
        assert_eq!(r.version_code, 25104); // still populated from inspect
        // Cached sha mismatch / non-string.
        let r = populate_inspected(root, &pid(25104), &manifest_contents(r#","payload_sha256":"00ff""#), &inspect_ok());
        assert_eq!(r.error, "active payload manifest hash does not match payload");
        let r = populate_inspected(root, &pid(25104), &manifest_contents(r#","payload_sha256":5"#), &inspect_ok());
        assert_eq!(r.error, "active payload manifest hash does not match payload");
        // Approval reference non-string and incomplete set.
        let r = populate_inspected(root, &pid(25104), &manifest_contents(r#","approval_path":7"#), &inspect_ok());
        assert_eq!(r.error, "active payload approval reference set is invalid");
        let r = populate_inspected(root, &pid(25104), &manifest_contents(r#","host_abi_profile_path":"h.json""#), &inspect_ok());
        assert_eq!(r.error, "active payload approval reference set is incomplete");
    }

    #[test]
    fn persist_sha256_decisions() {
        let contents = manifest_contents("");
        let (error, needs_write, new_contents) = persist_sha256_decision(&contents, "ff00");
        assert!(error.is_empty());
        assert!(needs_write);
        assert!(new_contents.contains("\"payload_sha256\": \"ff00\""), "{new_contents}");
        assert!(new_contents.ends_with('\n'));
        // Already persisted with same value: no write.
        let (error, needs_write, _) = persist_sha256_decision(
            &manifest_contents(r#","payload_sha256":"ff00""#), "ff00");
        assert!(error.is_empty() && !needs_write);
        // Different cached value: hard error.
        let (error, needs_write, _) = persist_sha256_decision(
            &manifest_contents(r#","payload_sha256":"00ff""#), "ff00");
        assert_eq!(error, "active payload manifest hash does not match payload");
        assert!(!needs_write);
        // Non-object / garbage contents.
        let (error, _, _) = persist_sha256_decision("[1,2]", "ff00");
        assert_eq!(error, "active payload manifest is invalid");
        let (error, _, _) = persist_sha256_decision("not json", "ff00");
        assert_eq!(error, "active payload manifest is invalid");
    }

    static FAULT_PHASE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
    unsafe extern "C" fn fault_when_phase(_dest: *const c_char, phase: i32, _ctx: *mut std::ffi::c_void) -> i32 {
        if phase == FAULT_PHASE.load(std::sync::atomic::Ordering::SeqCst) { 1 } else { 0 }
    }

    fn fault_fn() -> Option<FaultFn> { Some(fault_when_phase) }

    #[test]
    fn write_atomic_roundtrip_and_overwrite() {
        let dir = temp_dir("atomic");
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("current.json");
        write_atomic(&dir, &dest, b"hello\n", None, std::ptr::null_mut()).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello\n");
        write_atomic(&dir, &dest, b"second", None, std::ptr::null_mut()).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"second");
        // No temp residue.
        let entries: Vec<String> = std::fs::read_dir(&dir).unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(entries, vec!["current.json".to_string()]);
        // Empty contents still creates the file.
        let dest = dir.join("empty.json");
        write_atomic(&dir, &dest, b"", None, std::ptr::null_mut()).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"");
    }

    #[test]
    fn write_atomic_fault_phases() {
        let dir = temp_dir("atomic-fault");
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("current.json");
        std::fs::write(&dest, b"old").unwrap();
        let cases = [
            (0, "cannot create atomic payload manifest"),
            (1, "cannot write atomic payload manifest"),
            (2, "cannot persist atomic payload manifest"),
            (3, "cannot publish atomic payload manifest"),
        ];
        for (phase, message) in cases {
            FAULT_PHASE.store(phase, std::sync::atomic::Ordering::SeqCst);
            let err = write_atomic(&dir, &dest, b"new", fault_fn(), std::ptr::null_mut()).unwrap_err();
            assert_eq!(err, message, "phase {phase}");
            assert_eq!(std::fs::read(&dest).unwrap(), b"old", "phase {phase} preserved dest");
        }
        FAULT_PHASE.store(-1, std::sync::atomic::Ordering::SeqCst);
        // Missing root: create fails.
        let err = write_atomic(&dir.join("nope"), &dest, b"x", None, std::ptr::null_mut()).unwrap_err();
        assert_eq!(err, "cannot create atomic payload manifest");
    }

    #[test]
    fn recovery_presence_and_removal() {
        let dir = temp_dir("recovery");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(no_pending_recovery(&dir).is_ok());
        // Dangling symlink counts as pending.
        std::os::unix::fs::symlink("/nonexistent-target-xyz", dir.join(PREVIOUS_RECOVERY)).unwrap();
        assert_eq!(
            no_pending_recovery(&dir).unwrap_err(),
            format!("previous_good recovery is pending: {}", dir.join(PREVIOUS_RECOVERY).display())
        );
        let (ok, _) = remove_recovery(&dir.join(PREVIOUS_RECOVERY), false, "");
        assert!(ok);
        assert!(no_pending_recovery(&dir).is_ok());
        // Absent marker also pending.
        std::fs::write(dir.join(ABSENT_RECOVERY), b"absent\n").unwrap();
        assert!(no_pending_recovery(&dir).is_err());
        // Removal failure appends with the published prefix when asked.
        let missing = dir.join("nope.json");
        let (ok, message) = remove_recovery(&missing, true, "prior");
        assert!(!ok);
        assert_eq!(
            message,
            format!("prior; current manifest published; cannot remove previous_good recovery: No such file or directory; recovery retained at {}", missing.display())
        );
        let (ok, message) = remove_recovery(&missing, false, "");
        assert!(!ok);
        assert!(message.starts_with("cannot remove previous_good recovery: "), "{message}");
    }

    #[test]
    fn flush_filesystem_on_real_fd() {
        let dir = temp_dir("flush");
        std::fs::create_dir_all(&dir).unwrap();
        let f = std::fs::File::create(dir.join("x")).unwrap();
        use std::os::unix::io::AsRawFd;
        assert!(flush_filesystem(f.as_raw_fd()));
    }

    #[test]
    fn clone_copy_cases() {
        let dir = temp_dir("clone");
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.bin");
        std::fs::write(&src, b"payload-bytes").unwrap();
        let dst = dir.join("dst.bin");
        assert!(clone_or_copy_file(&src, &dst));
        assert_eq!(std::fs::read(&dst).unwrap(), b"payload-bytes");
        // EXCL: second copy to same destination fails.
        assert!(!clone_or_copy_file(&src, &dst));
        assert!(!clone_or_copy_file(&dir.join("missing"), &dir.join("x.bin")));
        assert!(!clone_or_copy_file(&dir, &dir.join("y.bin")));
        // Empty file.
        let empty = dir.join("empty");
        std::fs::write(&empty, b"").unwrap();
        assert!(clone_or_copy_file(&empty, &dir.join("empty2")));
        assert_eq!(std::fs::metadata(dir.join("empty2")).unwrap().len(), 0);
    }

    #[test]
    fn copy_tree_and_lockdown() {
        let dir = temp_dir("copytree");
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("sub/deep")).unwrap();
        std::fs::write(src.join("a.txt"), b"alpha").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"beta").unwrap();
        let dst = dir.join("dst");
        copy_tree(&src, &dst).unwrap();
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dst.join("sub/b.txt")).unwrap(), b"beta");
        let file_mode = std::fs::metadata(dst.join("a.txt")).unwrap().permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(dst.join("sub")).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o444);
        assert_eq!(dir_mode, 0o555);
        // Existing destination is an error.
        assert_eq!(
            copy_tree(&src, &dst).unwrap_err(),
            "cannot create immutable payload staging directory"
        );
        // Symlink inside source is unsafe.
        let src2 = dir.join("src2");
        std::fs::create_dir_all(&src2).unwrap();
        std::os::unix::fs::symlink(src.join("a.txt"), src2.join("link")).unwrap();
        assert_eq!(
            copy_tree(&src2, &dir.join("dst2")).unwrap_err(),
            "payload tree contains an unsafe entry"
        );
    }

    #[test]
    fn remove_tree_readonly_and_missing() {
        let dir = temp_dir("rmtree");
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"12345").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"678").unwrap();
        let dst = dir.join("dst");
        copy_tree(&src, &dst).unwrap();
        let (ok, freed) = remove_payload_tree(&dst);
        assert!(ok);
        assert_eq!(freed, 8);
        assert!(!dst.exists());
        // Missing path: success with zero freed (remove_all semantics).
        let (ok, freed) = remove_payload_tree(&dir.join("nope"));
        assert!(ok && freed == 0);
    }

    #[test]
    fn quarantine_readonly_payload() {
        let dir = temp_dir("quarantine");
        let payload = dir.join("payloads/1-abc");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("lib.so"), b"x").unwrap();
        std::fs::set_permissions(&payload, std::fs::Permissions::from_mode(0o555)).unwrap();
        quarantine_collision(&dir, &payload, "1-abc").unwrap();
        assert!(!payload.exists());
        let qdir = dir.join("quarantine");
        let moved: Vec<String> = std::fs::read_dir(&qdir).unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(moved.len(), 1);
        assert!(moved[0].starts_with("1-abc-"), "{}", moved[0]);
        let mode = std::fs::metadata(qdir.join(&moved[0])).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o555); // original permissions restored
        // Missing payload: inspect error.
        let err = quarantine_collision(&dir, &dir.join("nope"), "9-z").unwrap_err();
        assert!(err.starts_with("cannot inspect corrupt payload collision: "), "{err}");
    }

    unsafe extern "C" fn verify_always_ok(_r: *const c_char, _id: *const c_char, _c: *const c_char, _ctx: *mut std::ffi::c_void) -> i32 { 1 }
    unsafe extern "C" fn verify_never(_r: *const c_char, _id: *const c_char, _c: *const c_char, _ctx: *mut std::ffi::c_void) -> i32 { 0 }

    struct FaultSpec { dest_contains: &'static str, phase: i32 }
    unsafe extern "C" fn fault_spec(dest: *const c_char, phase: i32, ctx: *mut std::ffi::c_void) -> i32 {
        if dest.is_null() || ctx.is_null() {
            return 0;
        }
        let spec = unsafe { &*(ctx as *const FaultSpec) };
        let text = unsafe { CStr::from_ptr(dest) }.to_string_lossy();
        if phase == spec.phase && text.contains(spec.dest_contains) { 1 } else { 0 }
    }

    fn fault_for(spec: &FaultSpec) -> (Option<FaultFn>, *mut std::ffi::c_void) {
        (Some(fault_spec), spec as *const FaultSpec as *mut std::ffi::c_void)
    }

    fn write_manifests(dir: &Path, current: Option<&str>, previous: Option<&str>) {
        if let Some(c) = current {
            std::fs::write(dir.join("current.json"), c).unwrap();
        }
        if let Some(p) = previous {
            std::fs::write(dir.join("previous_good.json"), p).unwrap();
        }
    }

    #[test]
    fn publish_fresh_and_replace() {
        let dir = temp_dir("publish");
        std::fs::create_dir_all(&dir).unwrap();
        let verify: Option<VerifyInstalledFn> = Some(verify_always_ok);
        // Fresh store: only current.json written.
        let (ok, err) = publish_activation(&dir, &pid(1), b"{\"v\":1}\n", None, std::ptr::null_mut(), verify, std::ptr::null_mut());
        assert!(ok, "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("current.json")).unwrap(), "{\"v\":1}\n");
        assert!(!dir.join("previous_good.json").exists());
        // Replace with a real manifest current: previous_good gets old bytes.
        let old = manifest_for(&pid(1));
        std::fs::write(dir.join("current.json"), &old).unwrap();
        let (ok, err) = publish_activation(&dir, &pid(2), b"{\"v\":2}\n", None, std::ptr::null_mut(), verify, std::ptr::null_mut());
        assert!(ok, "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("previous_good.json")).unwrap(), old);
        assert_eq!(std::fs::read_to_string(dir.join("current.json")).unwrap(), "{\"v\":2}\n");
        assert!(!dir.join(PREVIOUS_RECOVERY).exists() && !dir.join(ABSENT_RECOVERY).exists());
        // Same payload id: direct rewrite, previous_good untouched.
        let prev_before = std::fs::read_to_string(dir.join("previous_good.json")).unwrap();
        std::fs::write(dir.join("current.json"), manifest_for(&pid(2))).unwrap();
        let (ok, err) = publish_activation(&dir, &pid(2), b"{\"v\":3}\n", None, std::ptr::null_mut(), verify, std::ptr::null_mut());
        assert!(ok, "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("previous_good.json")).unwrap(), prev_before);
    }

    #[test]
    fn publish_recovers_pending_absent_marker() {
        let dir = temp_dir("publish-recover");
        std::fs::create_dir_all(&dir).unwrap();
        write_manifests(&dir, Some(&manifest_for(&pid(1))), None);
        std::fs::write(dir.join(ABSENT_RECOVERY), b"absent\n").unwrap();
        let verify: Option<VerifyInstalledFn> = Some(verify_always_ok);
        let (ok, err) = publish_activation(&dir, &pid(2), b"{}\n", None, std::ptr::null_mut(), verify, std::ptr::null_mut());
        assert!(ok, "{err}");
        assert!(!dir.join(ABSENT_RECOVERY).exists());
        assert_eq!(std::fs::read_to_string(dir.join("previous_good.json")).unwrap(), manifest_for(&pid(1)));
    }

    #[test]
    fn recover_restores_snapshot_when_names_current() {
        let dir = temp_dir("recover-snap");
        std::fs::create_dir_all(&dir).unwrap();
        // Crash after previous_good was overwritten with current (both name
        // pid1), snapshot holds the older pid0 manifest.
        write_manifests(&dir, Some(&manifest_for(&pid(1))), Some(&manifest_for(&pid(1))));
        std::fs::write(dir.join(PREVIOUS_RECOVERY), manifest_for(&pid(0))).unwrap();
        let verify: Option<VerifyInstalledFn> = Some(verify_always_ok);
        let (ok, err) = recover_publication(&dir, None, std::ptr::null_mut(), verify, std::ptr::null_mut());
        assert!(ok, "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("previous_good.json")).unwrap(), manifest_for(&pid(0)));
        assert!(!dir.join(PREVIOUS_RECOVERY).exists());
    }

    #[test]
    fn recover_verify_failure_stays_pending() {
        let dir = temp_dir("recover-fail");
        std::fs::create_dir_all(&dir).unwrap();
        write_manifests(&dir, Some(&manifest_for(&pid(1))), None);
        std::fs::write(dir.join(ABSENT_RECOVERY), b"absent\n").unwrap();
        let verify: Option<VerifyInstalledFn> = Some(verify_never);
        let (ok, err) = recover_publication(&dir, None, std::ptr::null_mut(), verify, std::ptr::null_mut());
        assert!(!ok);
        assert!(err.contains("previous_good recovery is pending"), "{err}");
        assert!(dir.join(ABSENT_RECOVERY).exists());
    }

    #[test]
    fn publish_current_write_failure_restores_previous() {
        let dir = temp_dir("publish-fail");
        std::fs::create_dir_all(&dir).unwrap();
        let current = manifest_for(&pid(1));
        let previous = manifest_for(&pid(0));
        write_manifests(&dir, Some(&current), Some(&previous));
        // Fail the rename when publishing current.json (phase 3), but let the
        // restore write to previous_good.json succeed.
        let spec = FaultSpec { dest_contains: "current.json", phase: 3 };
        let (fault, ctx) = fault_for(&spec);
        let verify: Option<VerifyInstalledFn> = Some(verify_always_ok);
        let (ok, err) = publish_activation(&dir, &pid(2), b"{\"v\":2}\n", fault, ctx, verify, std::ptr::null_mut());
        assert!(!ok);
        assert!(err.contains("cannot publish atomic payload manifest"), "{err}");
        // previous_good restored to the pre-publish bytes; recovery cleaned.
        assert_eq!(std::fs::read_to_string(dir.join("previous_good.json")).unwrap(), previous);
        assert_eq!(std::fs::read_to_string(dir.join("current.json")).unwrap(), current);
        assert!(!dir.join(PREVIOUS_RECOVERY).exists());
    }

    use std::collections::BTreeMap as Map;

    struct FakeOps {
        inspect: Map<String, serde_json::Value>,
        verify: Map<String, serde_json::Value>,
        approval_error: String,
    }

    unsafe extern "C" fn fake_inspect(dir: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeOps) };
        let key = unsafe { CStr::from_ptr(dir) }.to_string_lossy().to_string();
        let value = ops.inspect.get(&key).cloned()
            .unwrap_or_else(|| serde_json::json!({"error": "payload root is not a real directory"}));
        CString::new(value.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_verify(dir: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeOps) };
        let key = unsafe { CStr::from_ptr(dir) }.to_string_lossy().to_string();
        let value = ops.verify.get(&key).cloned()
            .unwrap_or_else(|| serde_json::json!({"error": "payload root is not a real directory"}));
        CString::new(value.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_validate(_root: *const c_char, _c: *const c_char, _p: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeOps) };
        let doc = serde_json::json!({"error": ops.approval_error, "profile": "hp", "compatibility_manifest": "cm", "approval_receipt": "ar"});
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    fn inspect_value(id: &str, sha: &str) -> serde_json::Value {
        serde_json::json!({
            "error": "", "payload_id": id, "version_name": "2.750.2046",
            "version_code": 25104, "build_id": "abc", "library_sha256": sha,
            "base_apk_sha256": "b", "split_apk_sha256": "c",
            "webrtc_library_sha256": "", "asset_tree_sha256": "d", "asset_file_count": 0
        })
    }

    fn make_prepared(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("libroblox.so"), b"lib").unwrap();
        dir.to_path_buf()
    }

    fn catalog_file(dir: &Path, supported: bool) -> PathBuf {
        let status = if supported { "supported" } else { "beta" };
        let text = format!(
            r#"{{"schema_version":1,"profiles":[{{"status":"{status}","default_allowed":true,"allow_legacy_binary_patches":false,"abi":"x86_64","version_name":"2.750.2046","version_code":25104,"elf_build_id":"{}"}}]}}"#,
            "a".repeat(40)
        );
        // build_id in inspect values below uses "abc"; align catalog to it by
        // using a 40-char id there instead.
        let path = dir.join("catalog.json");
        std::fs::write(&path, text.replace("\"abc\"", &format!("\"{}\"", "a".repeat(40)))).ok();
        path
    }

    fn inspect40(id: &str, sha: &str) -> serde_json::Value {
        let mut v = inspect_value(id, sha);
        v["build_id"] = serde_json::json!("a".repeat(40));
        v
    }

    #[test]
    fn stage_fresh_and_reuse() {
        let dir = temp_dir("stage");
        let root = dir.join("store");
        std::fs::create_dir_all(root.join("payloads")).unwrap();
        let prepared = make_prepared(&dir.join("prepared"));
        let id = pid(25104);
        let mut ops = FakeOps { inspect: Map::new(), verify: Map::new(), approval_error: String::new() };
        ops.inspect.insert(prepared.display().to_string(), inspect40(&id, "sha1"));
        let staging = root.join("payloads").join(format!(".stage-{id}-{}", std::process::id()));
        ops.verify.insert(staging.display().to_string(), inspect40(&id, "sha1"));
        let ctx = &ops as *const FakeOps as *mut std::ffi::c_void;
        let r = stage_payload(&root, &prepared, Some(fake_inspect), ctx, Some(fake_verify), ctx);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.payload_id, id);
        assert!(root.join("payloads").join(&id).join("libroblox.so").exists());
        // Restage identical: existing verify matches content -> reuse path.
        ops.verify.insert(root.join("payloads").join(&id).display().to_string(), inspect40(&id, "sha1"));
        let r = stage_payload(&root, &prepared, Some(fake_inspect), ctx, Some(fake_verify), ctx);
        assert!(r.error.is_empty(), "{}", r.error);
    }

    #[test]
    fn promote_and_rollback_flow() {
        let dir = temp_dir("promote");
        let root = dir.join("store");
        let payloads = root.join("payloads");
        let id = pid(25104);
        std::fs::create_dir_all(payloads.join(&id)).unwrap();
        std::fs::write(payloads.join(&id).join("libroblox.so"), b"lib").unwrap();
        let catalog = catalog_file(&dir, true);
        let mut ops = FakeOps { inspect: Map::new(), verify: Map::new(), approval_error: String::new() };
        ops.verify.insert(payloads.join(&id).display().to_string(), inspect40(&id, "sha1"));
        let ctx = &ops as *const FakeOps as *mut std::ffi::c_void;
        // Invalid id.
        let r = promote_payload(&root, &catalog, "bogus", "x86_64", Some(fake_verify), ctx, None, std::ptr::null_mut());
        assert_eq!(r.error, "invalid payload ID");
        // Happy promote writes current.json.
        let r = promote_payload(&root, &catalog, &id, "x86_64", Some(fake_verify), ctx, None, std::ptr::null_mut());
        assert!(r.error.is_empty(), "{}", r.error);
        let current: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("current.json")).unwrap()).unwrap();
        assert_eq!(current["payload_id"], id);
        // InspectCurrent reads it back via fake inspect.
        ops.inspect.insert(payloads.join(&id).display().to_string(), inspect40(&id, "sha1"));
        let r = inspect_current(&root, Some(fake_inspect), ctx);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.version_code, 25104);
        // Rollback with previous_good pointing at the same payload.
        std::fs::copy(root.join("current.json"), root.join("previous_good.json")).unwrap();
        std::fs::remove_file(root.join("current.json")).unwrap();
        let r = rollback_payload(&root, &catalog, "x86_64", Some(fake_verify), ctx, Some(fake_validate), ctx);
        assert!(r.error.is_empty(), "{}", r.error);
        assert!(root.join("current.json").exists());
    }

    struct FakeApprovalOps {
        generation: String,
        create_error: String,
        validate_error: String,
        remembered: Map<String, (String, String)>,
    }
    unsafe extern "C" fn fake_create(
        _root: *const c_char, _dir: *const c_char, _profile: *const c_char,
        _compat: *const c_char, _runtime: *const c_char, _l1: *const c_char,
        _l2: *const c_char, _payload: *const c_char, ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeApprovalOps) };
        let doc = serde_json::json!({
            "error": ops.create_error, "generation": ops.generation,
            "profile": "hp", "compatibility_manifest": "cm", "receipt": "ar"
        });
        CString::new(doc.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_remembered(_rec: *const c_char, path: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeApprovalOps) };
        let key = unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string();
        let (digest, error) = ops.remembered.get(&key).cloned().unwrap_or_default();
        let doc = serde_json::json!({"digest": digest, "error": error});
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    fn probation_catalog(dir: &Path, supported: bool) -> PathBuf {
        let status = if supported { "supported" } else { "beta" };
        let text = format!(
            r#"{{"schema_version":1,"profiles":[{{"status":"{status}","default_allowed":true,"allow_legacy_binary_patches":false,"abi":"x86_64","version_name":"2.750.2046","version_code":25104,"elf_build_id":"{}"}}]}}"#,
            "a".repeat(40)
        );
        let path = dir.join("catalog.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn probation_happy_and_guards() {
        let dir = temp_dir("probation");
        let root = dir.join("store");
        let id = pid(25104);
        std::fs::create_dir_all(root.join("payloads").join(&id)).unwrap();
        let catalog = probation_catalog(&dir, false);
        let mut ops = FakeOps { inspect: Map::new(), verify: Map::new(), approval_error: String::new() };
        ops.verify.insert(root.join("payloads").join(&id).display().to_string(), inspect40(&id, "sha1"));
        let mut aops = FakeApprovalOps {
            generation: "gen1".into(), create_error: String::new(),
            validate_error: String::new(), remembered: Map::new(),
        };
        let vctx = &ops as *const FakeOps as *mut std::ffi::c_void;
        let actx = &aops as *const FakeApprovalOps as *mut std::ffi::c_void;
        let r = promote_probation(
            &root, &catalog, "/usr/bin/melon", &id, "prof", "compat",
            ["log1", "log2"], "x86_64", Some(fake_verify), vctx,
            Some(fake_create), actx, Some(fake_validate), vctx,
            None, std::ptr::null_mut(),
        );
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.host_abi_profile, "hp");
        let current: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("current.json")).unwrap()).unwrap();
        assert_eq!(current["approval_path"], format!("approvals/{id}-gen1.json"));
        // Exact-supported payload must refuse probation.
        let catalog = probation_catalog(&dir, true);
        let r = promote_probation(
            &root, &catalog, "/usr/bin/melon", &id, "prof", "compat",
            ["log1", "log2"], "x86_64", Some(fake_verify), vctx,
            Some(fake_create), actx, Some(fake_validate), vctx,
            None, std::ptr::null_mut(),
        );
        assert_eq!(r.error, "exact-supported payload must use regular promotion");
        // Empty generation without error: untouched result, no publish.
        aops.generation = String::new();
        let before = std::fs::read_to_string(root.join("current.json")).unwrap();
        let r = promote_probation(
            &root, &probation_catalog(&dir, false), "/usr/bin/melon", &id, "prof", "compat",
            ["log1", "log2"], "x86_64", Some(fake_verify), vctx,
            Some(fake_create), actx, Some(fake_validate), vctx,
            None, std::ptr::null_mut(),
        );
        assert_eq!(r.error, "");
        assert_eq!(std::fs::read_to_string(root.join("current.json")).unwrap(), before);
        // Missing runtime binary.
        let r = promote_probation(
            &root, &catalog, "", &id, "prof", "compat", ["l1", "l2"], "x86_64",
            Some(fake_verify), vctx, Some(fake_create), actx,
            Some(fake_validate), vctx, None, std::ptr::null_mut(),
        );
        assert_eq!(r.error, "probation promotion requires a valid payload and runtime");
    }

    #[test]
    fn verify_current_exact_and_probation() {
        let dir = temp_dir("verify-current");
        let root = dir.join("store");
        let id = pid(25104);
        std::fs::create_dir_all(root.join("payloads").join(&id)).unwrap();
        let full_manifest = format!(
            r#"{{"schema_version":1,"payload_id":"{id}","payload_path":"payloads/{id}","version_name":"2.750.2046","version_code":25104,"elf_build_id":"{}"}}"#,
            "a".repeat(40)
        );
        std::fs::write(root.join("current.json"), &full_manifest).unwrap();
        let catalog = probation_catalog(&dir, true);
        let mut ops = FakeOps { inspect: Map::new(), verify: Map::new(), approval_error: String::new() };
        ops.inspect.insert(root.join("payloads").join(&id).display().to_string(), inspect40(&id, "sha1"));
        let mut aops = FakeApprovalOps {
            generation: "g".into(), create_error: String::new(),
            validate_error: String::new(), remembered: Map::new(),
        };
        let lib_path = root.join("payloads").join(&id).join("libroblox.so").display().to_string();
        aops.remembered.insert(lib_path.clone(), ("sha1".into(), String::new()));
        let ictx = &ops as *const FakeOps as *mut std::ffi::c_void;
        let actx = &aops as *const FakeApprovalOps as *mut std::ffi::c_void;
        // Exact-supported: persists sha into current.json, no approval fields.
        let r = verify_current(&root, &catalog, "", "x86_64", Some(fake_inspect), ictx,
                               Some(fake_remembered), actx, Some(fake_validate), ictx);
        assert!(r.error.is_empty(), "{}", r.error);
        let current = std::fs::read_to_string(root.join("current.json")).unwrap();
        assert!(current.contains("\"payload_sha256\": \"sha1\""), "{current}");
        // Library mismatch.
        aops.remembered.insert(lib_path.clone(), ("other".into(), String::new()));
        let r = verify_current(&root, &catalog, "", "x86_64", Some(fake_inspect), ictx,
                               Some(fake_remembered), actx, Some(fake_validate), ictx);
        assert_eq!(r.error, "current payload library hash mismatch");
        // Remembered-digest error propagates.
        aops.remembered.insert(lib_path.clone(), (String::new(), "cannot open regular file for hashing: x".into()));
        let r = verify_current(&root, &catalog, "", "x86_64", Some(fake_inspect), ictx,
                               Some(fake_remembered), actx, Some(fake_validate), ictx);
        assert_eq!(r.error, "cannot open regular file for hashing: x");
        // Non-exact: approval validation fills the reference fields.
        aops.remembered.insert(lib_path.clone(), ("sha1".into(), String::new()));
        let catalog = probation_catalog(&dir, false);
        let r = verify_current(&root, &catalog, "", "x86_64", Some(fake_inspect), ictx,
                               Some(fake_remembered), actx, Some(fake_validate), ictx);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.host_abi_profile, "hp");
        assert_eq!(r.approval_receipt, "ar");
        // Validation failure propagates.
        ops.approval_error = "approval revoked".into();
        let r = verify_current(&root, &catalog, "", "x86_64", Some(fake_inspect), ictx,
                               Some(fake_remembered), actx, Some(fake_validate), ictx);
        assert_eq!(r.error, "approval revoked");
    }

    struct FakeDownloadOps {
        download_error: String,
        prepared_dir: String,
        stage_json: serde_json::Value,
        progress: Vec<String>,
        calls: Vec<String>,
    }
    unsafe extern "C" fn fake_download(
        name: *const c_char,
        code: u64,
        dir: *const c_char,
        ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeDownloadOps) };
        let name_s = unsafe { CStr::from_ptr(name) }.to_string_lossy().to_string();
        let dir_s = unsafe { CStr::from_ptr(dir) }.to_string_lossy().to_string();
        ops.calls.push(format!("download:{name_s}:{code}:{dir_s}"));
        // Simulate the provider writing into the download directory.
        let _ = std::fs::create_dir_all(&dir_s);
        let _ = std::fs::write(format!("{dir_s}/candidate-1.apk"), b"apk");
        let doc = serde_json::json!({
            "error": ops.download_error, "source": "fake",
            "prepared_directory": ops.prepared_dir,
        });
        CString::new(doc.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_stage(dir: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeDownloadOps) };
        let dir_s = unsafe { CStr::from_ptr(dir) }.to_string_lossy().to_string();
        let _ = dir_s;
        CString::new(ops.stage_json.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_progress(msg: *const c_char, ctx: *mut std::ffi::c_void) {
        let ops = unsafe { &mut *(ctx as *mut FakeDownloadOps) };
        ops.progress.push(unsafe { CStr::from_ptr(msg) }.to_string_lossy().to_string());
    }

    #[test]
    fn download_candidate_flow() {
        let dir = temp_dir("dlcand");
        let cache = dir.join("cache");
        let archives = cache.join("downloads/native-updater/archives");
        std::fs::create_dir_all(archives.join("x86_64-111")).unwrap();
        std::fs::create_dir_all(archives.join("x86_64-222")).unwrap();
        std::fs::write(archives.join("x86_64-111/stale.apk"), b"x").unwrap();
        let prepared = make_prepared(&dir.join("prepared"));
        let id = pid(222);
        let mut ops = FakeDownloadOps {
            download_error: String::new(),
            prepared_dir: prepared.display().to_string(),
            stage_json: serde_json::json!({
                "payload_id": id, "payload_directory": "/store/payloads/x",
                "version_name": "r", "version_code": 222, "build_id": "b", "error": ""
            }),
            progress: Vec::new(),
            calls: Vec::new(),
        };
        let ctx = &mut ops as *mut FakeDownloadOps as *mut std::ffi::c_void;
        let r = download_candidate(
            &cache, "x86_64", "r", 222, Some("b".into()), true,
            Some(fake_download), ctx, Some(fake_stage), ctx,
            Some(fake_progress), ctx,
        );
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.staged.payload_id, id);
        assert_eq!(ops.progress, vec!["Downloading Roblox...".to_string()]);
        // Stale other-version download dir removed; ours cleaned after stage.
        assert!(!archives.join("x86_64-111").exists());
        assert!(!archives.join("x86_64-222").exists());
        // Download failure propagates and keeps stale cleanup done.
        std::fs::create_dir_all(archives.join("x86_64-333")).unwrap();
        ops.download_error = "network down".into();
        let r = download_candidate(
            &cache, "x86_64", "r", 333, None, false,
            Some(fake_download), ctx, Some(fake_stage), ctx,
            Some(fake_progress), ctx,
        );
        assert_eq!(r.error, "network down");
        assert!(r.staged.payload_id.is_empty());
    }

    struct FakeResolveOps {
        sidecar_ok: bool,
        sidecar_build: String,
        written: Vec<(String, String)>,
        downloaded: Option<serde_json::Value>,
    }
    unsafe extern "C" fn fake_sidecar_identity(_p: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeResolveOps) };
        let doc = serde_json::json!({"ok": ops.sidecar_ok, "elf_build_id": ops.sidecar_build});
        CString::new(doc.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_write_state(path: *const c_char, text: *const c_char, ctx: *mut std::ffi::c_void) -> i32 {
        let ops = unsafe { &mut *(ctx as *mut FakeResolveOps) };
        ops.written.push((
            unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string(),
            unsafe { CStr::from_ptr(text) }.to_string_lossy().to_string(),
        ));
        1
    }
    unsafe extern "C" fn fake_download_candidate(id_json: *const c_char, _exact: i32, _ws: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeResolveOps) };
        let _ = id_json;
        match &ops.downloaded {
            Some(v) => CString::new(v.to_string()).unwrap().into_raw(),
            None => std::ptr::null_mut(),
        }
    }

    #[test]
    fn resolve_reference_installed_shortcut() {
        let dir = temp_dir("resolve-inst");
        let root = dir.join("store");
        let payloads = root.join("payloads");
        let installed_dir = payloads.join(pid(100));
        std::fs::create_dir_all(&installed_dir).unwrap();
        std::fs::write(installed_dir.join("libroblox.so"), b"lib").unwrap();
        let profile_path = dir.join("host.json");
        std::fs::write(&profile_path, "{}").unwrap();
        let installed = serde_json::json!({
            "valid": true, "payload_id": pid(100), "build_id": "b100",
            "payload_directory": installed_dir.display().to_string(),
            "host_abi_profile": profile_path.display().to_string(),
            "compatibility_manifest": ""
        });
        let profiles = vec![PlanProfile { version_name: "r".into(), version_code: 100, elf_build_id: "b100".into() }];
        let references = vec![serde_json::json!({
            "version_name": "r", "version_code": 100, "elf_build_id": "b100",
            "payload_id": pid(100), "sidecar": "{}"
        })];
        let mut ops = FakeResolveOps { sidecar_ok: true, sidecar_build: "b100".into(), written: Vec::new(), downloaded: None };
        let ctx = &mut ops as *mut FakeResolveOps as *mut std::ffi::c_void;
        let r = resolve_reference(
            "/compat/catalog.json", &root, &dir.join("ws"), &installed, &references, &profiles, "",
            None, std::ptr::null_mut(), Some(fake_sidecar_identity), ctx,
            Some(fake_write_state), ctx, Some(fake_download_candidate), ctx,
        );
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.library, installed_dir.join("libroblox.so").display().to_string());
        assert_eq!(r.profile, profile_path.display().to_string());
        assert!(r.compatibility_manifests.is_empty());
    }

    #[test]
    fn resolve_reference_catalog_paths() {
        let dir = temp_dir("resolve-cat");
        let root = dir.join("store");
        let payloads = root.join("payloads");
        let ref_id = pid(200);
        std::fs::create_dir_all(payloads.join(&ref_id)).unwrap();
        let profiles = vec![PlanProfile { version_name: "r2".into(), version_code: 200, elf_build_id: "b200".into() }];
        let references = vec![serde_json::json!({
            "version_name": "r2", "version_code": 200, "elf_build_id": "b200",
            "payload_id": ref_id, "sidecar": "{\"k\":1}"
        })];
        let installed = serde_json::json!({"valid": false});
        // Staged reference inspect ok: sidecar written, library resolved.
        let mut ops = FakeResolveOps { sidecar_ok: false, sidecar_build: String::new(), written: Vec::new(), downloaded: None };
        let mut fops = FakeOps { inspect: Map::new(), verify: Map::new(), approval_error: String::new() };
        fops.inspect.insert(payloads.join(&ref_id).display().to_string(), inspect40(&ref_id, "sha"));
        let rctx = &mut ops as *mut FakeResolveOps as *mut std::ffi::c_void;
        let ictx = &fops as *const FakeOps as *mut std::ffi::c_void;
        let r = resolve_reference(
            "/compat/catalog.json", &root, &dir.join("ws"), &installed, &references, &profiles, "",
            Some(fake_inspect), ictx, Some(fake_sidecar_identity), rctx,
            Some(fake_write_state), rctx, Some(fake_download_candidate), rctx,
        );
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.library, payloads.join(&ref_id).join("libroblox.so").display().to_string());
        assert_eq!(ops.written.len(), 1);
        assert!(ops.written[0].0.ends_with(&format!("reference-{ref_id}.json")));
        assert_eq!(r.compatibility_manifests, vec!["/compat/catalog.json".to_string()]);
        // No staged reference: downloads it.
        fops.inspect.remove(&payloads.join(&ref_id).display().to_string());
        ops.downloaded = Some(serde_json::json!({
            "error": "", "staged": {"payload_directory": "/store/payloads/dl", "payload_id": ref_id, "error": ""}
        }));
        let r = resolve_reference(
            "/compat/catalog.json", &root, &dir.join("ws"), &installed, &references, &profiles, "",
            Some(fake_inspect), ictx, Some(fake_sidecar_identity), rctx,
            Some(fake_write_state), rctx, Some(fake_download_candidate), rctx,
        );
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.library, "/store/payloads/dl/libroblox.so");
        // No reference at all: error with catalog detail appended.
        let r = resolve_reference(
            "/compat/catalog.json", &root, &dir.join("ws"), &installed, &[], &profiles, "manifest broken",
            Some(fake_inspect), ictx, Some(fake_sidecar_identity), rctx,
            Some(fake_write_state), rctx, Some(fake_download_candidate), rctx,
        );
        assert_eq!(r.error, "no catalog HostAbi reference matches a supported Roblox profile: manifest broken");
    }

    struct FakePromoteOps {
        canary_results: Vec<serde_json::Value>,
        canary_calls: usize,
        promote_calls: Vec<String>,
    }
    unsafe extern "C" fn fake_canary(_opts: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakePromoteOps) };
        let idx = ops.canary_calls.min(ops.canary_results.len().saturating_sub(1));
        ops.canary_calls += 1;
        let v = ops.canary_results.get(idx).cloned().unwrap_or(serde_json::json!({"error": "no result"}));
        CString::new(v.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_promote(
        id: *const c_char, exact: i32, profile: *const c_char, compat: *const c_char,
        log1: *const c_char, log2: *const c_char, ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakePromoteOps) };
        let g = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string();
        ops.promote_calls.push(format!("{}|{}|{}|{}|{}", g(id), exact, g(profile), g(compat), g(log1)));
        let _ = log2;
        let doc = serde_json::json!({"payload_id": g(id), "error": ""});
        let _ = g(log2);
        CString::new(doc.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_progress2(msg: *const c_char, ctx: *mut std::ffi::c_void) {
        let ops = unsafe { &mut *(ctx as *mut FakePromoteOps) };
        ops.promote_calls.push(format!("P:{}", unsafe { CStr::from_ptr(msg) }.to_string_lossy()));
    }

    fn promote_input(exact: bool) -> serde_json::Value {
        serde_json::json!({
            "run_canary": true, "exact_supported": exact,
            "compatibility_manifest": "/compat/main.json",
            "compatibility": "/compat/candidate.json",
            "profile": "/host/profile.json",
            "staged": {"payload_id": pid(7), "payload_directory": "/store/payloads/x", "version_name": "2.7"},
            "canary_options": {"runtime_binary": "/bin/melon", "cache_root": "/cache", "state_root": "/state", "graphics_backend": 0}
        })
    }

    #[test]
    fn promote_candidate_canary_rules() {
        // Exact: one canary run.
        let mut ops = FakePromoteOps {
            canary_results: vec![serde_json::json!({"error": "", "log_path": "/logs/a.txt", "spawn_error": 0, "exit_code": 0, "teardown_crash": false})],
            canary_calls: 0, promote_calls: Vec::new(),
        };
        let ctx = &mut ops as *mut FakePromoteOps as *mut std::ffi::c_void;
        let r = promote_candidate(&promote_input(true), Some(fake_canary), ctx, Some(fake_promote), ctx, Some(fake_progress2), ctx);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(ops.canary_calls, 1);
        assert!(ops.promote_calls.iter().any(|c| c.contains("|1|")));
        // Non-exact: two runs; second spawn EAGAIN is not a failure.
        let mut ops = FakePromoteOps {
            canary_results: vec![
                serde_json::json!({"error": "", "log_path": "/logs/a.txt", "spawn_error": 0, "exit_code": 0, "teardown_crash": false}),
                serde_json::json!({"error": "spawn busy", "log_path": "", "spawn_error": 11, "exit_code": -1, "teardown_crash": false}),
            ],
            canary_calls: 0, promote_calls: Vec::new(),
        };
        let ctx = &mut ops as *mut FakePromoteOps as *mut std::ffi::c_void;
        let r = promote_candidate(&promote_input(false), Some(fake_canary), ctx, Some(fake_promote), ctx, Some(fake_progress2), ctx);
        assert!(r.error.is_empty(), "{}", r.error);
        assert!(!r.test_failed);
        assert_eq!(r.test_problem, "could not be tested: spawn busy");
        assert_eq!(ops.canary_calls, 2);
        // Hard failure on first run stops and still promotes (by design).
        let mut ops = FakePromoteOps {
            canary_results: vec![serde_json::json!({"error": "crashed", "log_path": "/logs/x.txt", "spawn_error": 0, "exit_code": 1, "teardown_crash": false})],
            canary_calls: 0, promote_calls: Vec::new(),
        };
        let ctx = &mut ops as *mut FakePromoteOps as *mut std::ffi::c_void;
        let r = promote_candidate(&promote_input(false), Some(fake_canary), ctx, Some(fake_promote), ctx, Some(fake_progress2), ctx);
        assert!(r.test_failed);
        assert_eq!(r.test_problem, "failed its test launch: crashed; log: /logs/x.txt");
        assert_eq!(ops.canary_calls, 1);
        assert!(r.error.is_empty(), "promotion still happens: {}", r.error);
    }

    struct FakeUnsafeOps {
        latest: serde_json::Value,
        staged_candidate: serde_json::Value,
        download_candidate: serde_json::Value,
        voice_result: serde_json::Value,
        reference: serde_json::Value,
        derived: serde_json::Value,
        launch_result: serde_json::Value,
        calls: Vec<String>,
        launch_options: Vec<serde_json::Value>,
    }
    unsafe extern "C" fn fake_check(ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push("check".into());
        CString::new(ops.latest.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_find(id_json: *const c_char, _exact: i32, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push(format!("find:{}", unsafe { CStr::from_ptr(id_json) }.to_string_lossy()));
        CString::new(ops.staged_candidate.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_download_cand(id_json: *const c_char, exact: i32, _ws: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push(format!("download:{exact}:{}", unsafe { CStr::from_ptr(id_json) }.to_string_lossy()));
        CString::new(ops.download_candidate.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_add_voice(_s: *const c_char, _i: *const c_char, _w: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push("voice".into());
        CString::new(ops.voice_result.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_resolve_ref(_ws: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push("resolve".into());
        CString::new(ops.reference.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_derive(opts: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push(format!("derive:{}", unsafe { CStr::from_ptr(opts) }.to_string_lossy()));
        CString::new(ops.derived.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_launch(opts: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        let text = unsafe { CStr::from_ptr(opts) }.to_string_lossy().to_string();
        ops.launch_options.push(serde_json::from_str(&text).unwrap_or(serde_json::Value::Null));
        ops.calls.push("launch".into());
        CString::new(ops.launch_result.to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fake_progress3(msg: *const c_char, ctx: *mut std::ffi::c_void) {
        let ops = unsafe { &mut *(ctx as *mut FakeUnsafeOps) };
        ops.calls.push(format!("P:{}", unsafe { CStr::from_ptr(msg) }.to_string_lossy()));
    }

    fn unsafe_input(cache: &Path, exact: bool) -> serde_json::Value {
        let _ = exact;
        serde_json::json!({
            "startup_preflight": false, "check_latest": true,
            "cache_root": cache.display().to_string(),
            "runtime_binary": "/bin/melon", "runtime_launcher": "",
            "compatibility_manifest": "/compat/main.json",
            "profiles": [{"version_name": "2.7", "version_code": 7, "elf_build_id": "b7"}]
        })
    }

    fn staged_candidate(exact: bool) -> serde_json::Value {
        serde_json::json!({
            "error": "", "exact_supported": exact, "profile": "", "compatibility": "",
            "identity": {"version_name": "2.7", "version_code": 7, "exact_build_id": "b7"},
            "staged": {"payload_id": pid(7), "payload_directory": "/store/payloads/x",
                       "version_name": "2.7", "version_code": 7, "build_id": "b7", "error": ""}
        })
    }

    fn run_unsafe(ops: &mut FakeUnsafeOps, input: &serde_json::Value) -> UnsafeLatestOutcome {
        let ctx = ops as *mut FakeUnsafeOps as *mut std::ffi::c_void;
        run_unsafe_latest(
            input,
            Some(fake_check), ctx,
            Some(fake_find), ctx,
            Some(fake_download_cand), ctx,
            Some(fake_add_voice), ctx,
            Some(fake_resolve_ref), ctx,
            Some(fake_derive), ctx,
            Some(fake_launch), ctx,
            Some(fake_progress3), ctx,
        )
    }

    fn base_ops() -> FakeUnsafeOps {
        FakeUnsafeOps {
            latest: serde_json::json!({"valid": true, "error": "", "version_name": "2.7", "version_code": 7}),
            staged_candidate: staged_candidate(true),
            download_candidate: staged_candidate(true),
            voice_result: serde_json::json!({"payload_id": pid(7), "payload_directory": "/store/payloads/x", "error": ""}),
            reference: serde_json::json!({"error": "", "library": "/ref/lib.so", "profile": "/ref/profile.json", "compatibility_manifests": ["/compat/main.json"], "runtime_fallback_library": ""}),
            derived: serde_json::json!({"error": "", "profile": "/derived/profile.json", "compatibility_manifest": "/derived/compat.json"}),
            launch_result: serde_json::json!({"error": "", "exit_code": 0}),
            calls: Vec::new(),
            launch_options: Vec::new(),
        }
    }

    #[test]
    fn unsafe_latest_exact_happy() {
        let dir = temp_dir("unsafe-exact");
        std::fs::create_dir_all(&dir).unwrap();
        let mut ops = base_ops();
        let input = unsafe_input(&dir, true);
        let r = run_unsafe(&mut ops, &input);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.payload_id, pid(7));
        assert!(r.message.contains("exited successfully"), "{}", r.message);
        assert!(ops.calls.iter().any(|c| c == "check"));
        assert!(ops.calls.iter().any(|c| c.starts_with("find:")));
        assert!(!ops.calls.iter().any(|c| c.starts_with("resolve")));
        // Workspace cleaned up.
        let cache_root = dir.join("downloads/native-updater");
        let leftovers = std::fs::read_dir(&cache_root).map(|rd| rd.count()).unwrap_or(0);
        assert_eq!(leftovers, 0);
        // Launch used the exact compatibility manifest.
        assert_eq!(ops.launch_options[0]["compatibility_manifest"], "/compat/main.json");
    }

    #[test]
    fn unsafe_latest_guards_and_download() {
        let dir = temp_dir("unsafe-guards");
        std::fs::create_dir_all(&dir).unwrap();
        // Preflight guard fires before any callback.
        let mut ops = base_ops();
        let mut input = unsafe_input(&dir, true);
        input["startup_preflight"] = serde_json::json!(true);
        let r = run_unsafe(&mut ops, &input);
        assert_eq!(r.error, "unsafe latest launch requires an explicit latest-version check");
        assert!(ops.calls.is_empty());
        // Latest check failure wraps the provider error.
        let mut ops = base_ops();
        ops.latest = serde_json::json!({"valid": false, "error": "boom", "version_name": "", "version_code": 0});
        let r = run_unsafe(&mut ops, &unsafe_input(&dir, true));
        assert_eq!(r.error, "cannot check latest Roblox for unsafe launch: boom");
        // No staged candidate: downloads.
        let mut ops = base_ops();
        ops.staged_candidate = serde_json::json!({"error": "", "staged": {"payload_id": "", "error": ""}});
        let r = run_unsafe(&mut ops, &unsafe_input(&dir, true));
        assert!(r.error.is_empty(), "{}", r.error);
        assert!(ops.calls.iter().any(|c| c.starts_with("download:1:")));
    }

    #[test]
    fn unsafe_latest_nonexact_derives() {
        let dir = temp_dir("unsafe-nonexact");
        std::fs::create_dir_all(&dir).unwrap();
        let mut ops = base_ops();
        ops.staged_candidate = staged_candidate(false);
        ops.download_candidate = staged_candidate(false);
        ops.latest = serde_json::json!({"valid": true, "error": "", "version_name": "2.8", "version_code": 8});
        let mut input = unsafe_input(&dir, false);
        input["profiles"] = serde_json::json!([{"version_name": "2.7", "version_code": 7, "elf_build_id": "b7"}]);
        let r = run_unsafe(&mut ops, &input);
        assert!(r.error.is_empty(), "{}", r.error);
        assert!(ops.calls.iter().any(|c| c.starts_with("derive:")));
        assert_eq!(ops.launch_options[0]["compatibility_manifest"], "/derived/compat.json");
        assert_eq!(ops.launch_options[0]["host_abi_profile"], "/derived/profile.json");
        // Derive failure wraps.
        let mut ops = base_ops();
        ops.staged_candidate = staged_candidate(false);
        ops.latest = serde_json::json!({"valid": true, "error": "", "version_name": "2.8", "version_code": 8});
        ops.derived = serde_json::json!({"error": "no anchors", "profile": "", "compatibility_manifest": ""});
        let r = run_unsafe(&mut ops, &input);
        assert_eq!(r.error, "cannot derive latest Roblox HostAbi profile: no anchors");
        // Launch failure wraps with version name.
        let mut ops = base_ops();
        ops.launch_result = serde_json::json!({"error": "crashed on start", "exit_code": 1});
        let r = run_unsafe(&mut ops, &unsafe_input(&dir, true));
        assert_eq!(r.error, "unsafe latest Roblox 2.7 did not complete: crashed on start");
        assert_eq!(r.payload_id, pid(7));
    }

    #[test]
    fn unique_directory_behaviour() {
        let dir = temp_dir("unique-dir");
        let parent = dir.join("cache/downloads");
        let created = unique_directory(&parent).unwrap();
        assert!(created.is_dir());
        assert!(created.file_name().unwrap().to_string_lossy().starts_with(".update-"));
        // Parent that cannot be created (a file in the way) errors.
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        assert_eq!(
            unique_directory(&blocker.join("sub")).unwrap_err(),
            "cannot create native updater cache"
        );
    }

    struct FakeRun {
        latest: serde_json::Value,
        inspect: serde_json::Value,
        verify: serde_json::Value,
        rollback_result: serde_json::Value,
        find: serde_json::Value,
        download: serde_json::Value,
        voice: serde_json::Value,
        reference: serde_json::Value,
        derived: serde_json::Value,
        promote: serde_json::Value,
        newlibs: serde_json::Value,
        rejection_key: String,
        runtime_id: serde_json::Value,
        needs_repair: bool,
        lacks_fmod: bool,
        garbage: serde_json::Value,
        refids: serde_json::Value,
        unsafe_latest: serde_json::Value,
        saved: Vec<serde_json::Value>,
        calls: Vec<String>,
    }
    fn fake_json(ctx: *mut std::ffi::c_void, pick: impl Fn(&FakeRun) -> serde_json::Value) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeRun) };
        CString::new(pick(ops).to_string()).unwrap().into_raw()
    }
    unsafe extern "C" fn fr_check(ctx: *mut std::ffi::c_void) -> *mut c_char {
        unsafe { &mut *(ctx as *mut FakeRun) }.calls.push("check".into());
        fake_json(ctx, |o| o.latest.clone())
    }
    unsafe extern "C" fn fr_inspect(ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.inspect.clone())
    }
    unsafe extern "C" fn fr_verify(ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.verify.clone())
    }
    unsafe extern "C" fn fr_rollback(ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.rollback_result.clone())
    }
    unsafe extern "C" fn fr_find(id: *const c_char, _e: i32, _v: i32, ctx: *mut std::ffi::c_void) -> *mut c_char {
        unsafe { &mut *(ctx as *mut FakeRun) }.calls.push(format!("find:{}", unsafe { CStr::from_ptr(id) }.to_string_lossy()));
        fake_json(ctx, |o| o.find.clone())
    }
    unsafe extern "C" fn fr_download(id: *const c_char, _e: i32, _ws: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        unsafe { &mut *(ctx as *mut FakeRun) }.calls.push(format!("download:{}", unsafe { CStr::from_ptr(id) }.to_string_lossy()));
        fake_json(ctx, |o| o.download.clone())
    }
    unsafe extern "C" fn fr_voice(_s: *const c_char, _i: *const c_char, _w: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.voice.clone())
    }
    unsafe extern "C" fn fr_resolve(_ws: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        unsafe { &mut *(ctx as *mut FakeRun) }.calls.push("resolve".into());
        fake_json(ctx, |o| o.reference.clone())
    }
    unsafe extern "C" fn fr_derive(_o: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        unsafe { &mut *(ctx as *mut FakeRun) }.calls.push("derive".into());
        fake_json(ctx, |o| o.derived.clone())
    }
    unsafe extern "C" fn fr_promote(input: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        unsafe { &mut *(ctx as *mut FakeRun) }.calls.push(format!("promote:{}", unsafe { CStr::from_ptr(input) }.to_string_lossy()));
        fake_json(ctx, |o| o.promote.clone())
    }
    unsafe extern "C" fn fr_newlibs(_r: *const c_char, _c: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.newlibs.clone())
    }
    unsafe extern "C" fn fr_rejection(_s: *const c_char, _b: i32, ctx: *mut std::ffi::c_void) -> *mut c_char {
        let ops = unsafe { &*(ctx as *const FakeRun) };
        CString::new(ops.rejection_key.as_str()).unwrap().into_raw()
    }
    unsafe extern "C" fn fr_runtime_id(_p: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.runtime_id.clone())
    }
    unsafe extern "C" fn fr_needs_repair(_j: *const c_char, ctx: *mut std::ffi::c_void) -> i32 {
        if unsafe { &*(ctx as *const FakeRun) }.needs_repair { 1 } else { 0 }
    }
    unsafe extern "C" fn fr_lacks(_p: *const c_char, ctx: *mut std::ffi::c_void) -> i32 {
        if unsafe { &*(ctx as *const FakeRun) }.lacks_fmod { 1 } else { 0 }
    }
    unsafe extern "C" fn fr_garbage(_k: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.garbage.clone())
    }
    unsafe extern "C" fn fr_refids(ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.refids.clone())
    }
    unsafe extern "C" fn fr_save(state: *const c_char, ctx: *mut std::ffi::c_void) {
        let ops = unsafe { &mut *(ctx as *mut FakeRun) };
        ops.saved.push(serde_json::from_str(unsafe { CStr::from_ptr(state) }.to_string_lossy().as_ref()).unwrap_or(serde_json::Value::Null));
    }
    unsafe extern "C" fn fr_unsafe(_installed: *const c_char, ctx: *mut std::ffi::c_void) -> *mut c_char {
        fake_json(ctx, |o| o.unsafe_latest.clone())
    }
    unsafe extern "C" fn fr_progress(msg: *const c_char, ctx: *mut std::ffi::c_void) {
        let ops = unsafe { &mut *(ctx as *mut FakeRun) };
        ops.calls.push(format!("P:{}", unsafe { CStr::from_ptr(msg) }.to_string_lossy()));
    }

    fn run_ops_for(fake: &mut FakeRun) -> RunOps {
        let ctx = fake as *mut FakeRun as *mut std::ffi::c_void;
        RunOps {
            check_latest: fr_check as usize, check_ctx: ctx,
            inspect_current: fr_inspect as usize, inspect_ctx: ctx,
            verify_current: fr_verify as usize, verify_ctx: ctx,
            rollback: fr_rollback as usize, rollback_ctx: ctx,
            find_staged: fr_find as usize, find_ctx: ctx,
            download_candidate: fr_download as usize, download_ctx: ctx,
            add_voice: fr_voice as usize, add_voice_ctx: ctx,
            resolve_ref: fr_resolve as usize, resolve_ctx: ctx,
            derive: fr_derive as usize, derive_ctx: ctx,
            promote_candidate: fr_promote as usize, promote_ctx: ctx,
            new_native_libs: fr_newlibs as usize, new_native_libs_ctx: ctx,
            rejection_key: fr_rejection as usize, rejection_key_ctx: ctx,
            runtime_id: fr_runtime_id as usize, runtime_id_ctx: ctx,
            needs_repair: fr_needs_repair as usize, needs_repair_ctx: ctx,
            lacks_fmod: fr_lacks as usize, lacks_fmod_ctx: ctx,
            garbage: fr_garbage as usize, garbage_ctx: ctx,
            reference_ids: fr_refids as usize, reference_ids_ctx: ctx,
            save_state: fr_save as usize, save_state_ctx: ctx,
            unsafe_latest: fr_unsafe as usize, unsafe_ctx: ctx,
            progress: fr_progress as usize, progress_ctx: ctx,
        }
    }

    fn store_json(id: &str, name: &str, code: u64, build: &str) -> serde_json::Value {
        serde_json::json!({
            "payload_id": id, "payload_directory": format!("/store/payloads/{id}"),
            "version_name": name, "version_code": code, "build_id": build,
            "host_abi_profile": "", "compatibility_manifest": "", "approval_receipt": "",
            "error": ""
        })
    }

    fn run_setup(dir: &Path, automatic: bool) -> (PathBuf, PathBuf) {
        std::fs::create_dir_all(dir).unwrap();
        let config = dir.join("config.yaml");
        std::fs::write(&config, format!(
            "version: 1\nupdates:\n  automatic: {automatic}\n  source: github\n"
        )).unwrap();
        let catalog = dir.join("catalog.json");
        std::fs::write(&catalog, format!(
            r#"{{"schema_version":1,"profiles":[{{"status":"supported","default_allowed":true,"allow_legacy_binary_patches":false,"abi":"x86_64","version_name":"2.7","version_code":7,"elf_build_id":"{}"}}]}}"#,
            "a".repeat(40)
        )).unwrap();
        (config, catalog)
    }

    fn run_input(dir: &Path, config: &Path, catalog: &Path, overrides: serde_json::Value) -> serde_json::Value {
        let mut v = serde_json::json!({
            "data_root": dir.join("data").display().to_string(),
            "cache_root": dir.join("cache").display().to_string(),
            "state_root": dir.join("state").display().to_string(),
            "config_file": config.display().to_string(),
            "compatibility_manifest": catalog.display().to_string(),
            "runtime_binary": "/bin/melon",
            "runtime_launcher": "",
            "guest_abi": "x86_64",
            "startup_preflight": false,
            "install_waiting": false,
            "check_latest": true,
            "run_canary": true,
            "download_only": false,
            "force_run_latest": false,
            "canary_graphics_backend": 0,
            "canary_backend_name": "direct-vulkan",
            "state": {}
        });
        if let Some(obj) = overrides.as_object() {
            for (k, val) in obj {
                v[k] = val.clone();
            }
        }
        v
    }

    fn base_run_fake() -> FakeRun {
        let current = store_json(&pid(7), "2.7", 7, &"a".repeat(40));
        FakeRun {
            latest: serde_json::json!({"valid": true, "error": "", "version_name": "2.7", "version_code": 7}),
            inspect: current.clone(),
            verify: current.clone(),
            rollback_result: serde_json::Value::Null,
            find: serde_json::json!({"error": "", "exact_supported": true, "profile": "", "compatibility": "", "identity": {"version_name": "2.7", "version_code": 7, "exact_build_id": "a"}, "staged": current.clone()}),
            download: serde_json::json!({"error": "", "exact_supported": true, "profile": "", "compatibility": "", "identity": {"version_name": "2.7", "version_code": 7, "exact_build_id": "a"}, "staged": current.clone()}),
            voice: current.clone(),
            reference: serde_json::json!({"error": "", "library": "/ref/lib.so", "profile": "/ref/p.json", "compatibility_manifests": [], "runtime_fallback_library": ""}),
            derived: serde_json::json!({"error": "", "profile": "/d/p.json", "compatibility_manifest": "/d/c.json"}),
            promote: serde_json::json!({"error": "", "test_failed": false, "test_problem": "", "promoted": current.clone()}),
            newlibs: serde_json::json!({"error": "", "added": []}),
            rejection_key: "rejected:x".into(),
            runtime_id: serde_json::json!({"ok": true, "build_id": "rt1"}),
            needs_repair: false,
            lacks_fmod: false,
            garbage: serde_json::json!({"error": "", "removed_count": 0, "freed_bytes": 0}),
            refids: serde_json::json!([]),
            unsafe_latest: serde_json::json!({"error": "", "payload_id": pid(7), "message": "ok"}),
            saved: Vec::new(),
            calls: Vec::new(),
        }
    }

    #[test]
    fn run_update_disabled_and_up_to_date() {
        let dir = temp_dir("run-disabled");
        let (config, catalog) = run_setup(&dir, false);
        let mut fake = base_run_fake();
        let ops = run_ops_for(&mut fake);
        let input = run_input(&dir, &config, &catalog, serde_json::json!({"startup_preflight": true}));
        let r = run_update_flow(&input, &ops);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.message, "automatic Roblox updates are disabled");
        assert!(fake.saved.iter().any(|s| s["phase"] == "disabled"), "{:?}", fake.saved);

        // Up to date: latest == current == preferred.
        let dir = temp_dir("run-uptodate");
        let (config, catalog) = run_setup(&dir, true);
        let mut fake = base_run_fake();
        fake.garbage = serde_json::json!({"error": "", "removed_count": 2, "freed_bytes": 3 * 1024 * 1024});
        let ops = run_ops_for(&mut fake);
        let r = run_update_flow(&run_input(&dir, &config, &catalog, serde_json::json!({})), &ops);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.message, "Roblox 2.7 is installed; freed 3 MiB from 2 superseded payloads");
        assert!(!fake.calls.iter().any(|c| c.starts_with("download:")));
    }

    #[test]
    fn run_update_promotes_newer() {
        let dir = temp_dir("run-promote");
        let (config, catalog) = run_setup(&dir, true);
        let mut fake = base_run_fake();
        fake.latest = serde_json::json!({"valid": true, "error": "", "version_name": "2.8", "version_code": 8});
        fake.verify = store_json(&pid(7), "2.7", 7, &"a".repeat(40));
        fake.download = serde_json::json!({
            "error": "", "exact_supported": false, "profile": "", "compatibility": "",
            "identity": {"version_name": "2.8", "version_code": 8, "exact_build_id": null},
            "staged": store_json(&pid(8), "2.8", 8, "b")
        });
        fake.find = serde_json::json!({"error": "", "staged": {"payload_id": "", "error": ""}});
        fake.promote = serde_json::json!({
            "error": "", "test_failed": false, "test_problem": "",
            "promoted": store_json(&pid(8), "2.8", 8, "b")
        });
        let ops = run_ops_for(&mut fake);
        let r = run_update_flow(&run_input(&dir, &config, &catalog, serde_json::json!({})), &ops);
        assert!(r.error.is_empty(), "{}", r.error);
        assert!(r.changed);
        assert!(r.message.contains("passed two direct-vulkan graphics canaries"), "{}", r.message);
        assert!(fake.saved.iter().any(|s| s["phase"] == "downloading"));
        assert!(fake.saved.iter().any(|s| s["latest_downloaded"]["payload_id"] == pid(8)));
        assert!(fake.calls.iter().any(|c| c.starts_with("promote:")));
    }

    #[test]
    fn run_update_rejected_by_newlibs_and_backoff() {
        let dir = temp_dir("run-rejected");
        let (config, catalog) = run_setup(&dir, true);
        let mut fake = base_run_fake();
        fake.latest = serde_json::json!({"valid": true, "error": "", "version_name": "2.8", "version_code": 8});
        fake.find = serde_json::json!({"error": "", "staged": {"payload_id": "", "error": ""}});
        fake.download = serde_json::json!({
            "error": "", "exact_supported": false, "profile": "", "compatibility": "",
            "identity": {"version_name": "2.8", "version_code": 8, "exact_build_id": null},
            "staged": store_json(&pid(8), "2.8", 8, "b")
        });
        fake.newlibs = serde_json::json!({"error": "", "added": ["libfoo.so"]});
        let ops = run_ops_for(&mut fake);
        let r = run_update_flow(&run_input(&dir, &config, &catalog, serde_json::json!({})), &ops);
        assert!(r.error.is_empty(), "kept current: {}", r.error);
        assert!(r.message.contains("kept Roblox 2.7 (7)"), "{}", r.message);
        assert!(r.message.contains("was rejected: it ships native libraries Melon does not load: libfoo.so"), "{}", r.message);
        assert!(r.stale);
        // rejection recorded into retry_after + latest_rejected in saved state.
        let last = fake.saved.last().unwrap();
        assert!(last["retry_after"].get("rejected:x").is_some(), "{last}");
        assert_eq!(last["latest_rejected"]["payload_id"], pid(8));
    }

    #[test]
    fn run_update_force_unsafe_latest() {
        let dir = temp_dir("run-force");
        let (config, catalog) = run_setup(&dir, true);
        let mut fake = base_run_fake();
        fake.unsafe_latest = serde_json::json!({"error": "", "payload_id": pid(9), "message": "unsafe ok"});
        let ops = run_ops_for(&mut fake);
        let input = run_input(&dir, &config, &catalog, serde_json::json!({"force_run_latest": true}));
        let r = run_update_flow(&input, &ops);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.message, "unsafe ok");
        assert_eq!(r.payload_id, pid(9));
    }
}

#[cfg(test)]
mod coordinator_leftover_tests {
    use super::*;
    use std::collections::BTreeMap as StdMap;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("melon-uc-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn out_json(value: &serde_json::Value) -> *mut c_char {
        CString::new(value.to_string()).unwrap_or_default().into_raw()
    }

    struct InspectFake {
        by_path: StdMap<String, serde_json::Value>,
    }

    unsafe extern "C" fn fake_inspect(
        path: *const c_char,
        ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let fake = &*(ctx as *const InspectFake);
        let key = cstr(path);
        let doc = fake
            .by_path
            .get(&key)
            .cloned()
            .unwrap_or_else(|| serde_json::json!({"error": "missing"}));
        out_json(&doc)
    }

    unsafe extern "C" fn fake_verify_ok(
        _path: *const c_char,
        _dir: *const c_char,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        out_json(&serde_json::json!({"error": ""}))
    }

    unsafe extern "C" fn fake_verify_bad(
        _path: *const c_char,
        _dir: *const c_char,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        out_json(&serde_json::json!({"error": "hash mismatch"}))
    }

    fn candidate_identity() -> PlanProfile {
        PlanProfile {
            version_name: "2.7".to_string(),
            version_code: 7,
            elf_build_id: "ab".repeat(20),
        }
    }

    fn inspect_doc(payload_id: &str) -> serde_json::Value {
        serde_json::json!({
            "error": "",
            "payload_id": payload_id,
            "version_name": "2.7",
            "version_code": 7,
            "build_id": "ab".repeat(20),
            "webrtc_library_sha256": "",
        })
    }

    #[test]
    fn find_staged_matches_and_guards() {
        let root = test_dir("staged");
        let payloads = root.join("payloads");
        std::fs::create_dir_all(payloads.join("7-abother")).unwrap();
        std::fs::create_dir_all(payloads.join("7-abc")).unwrap();
        // A symlink to a payload dir must be skipped.
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            payloads.join("7-abc"),
            payloads.join("7-link"),
        )
        .unwrap();
        let mut fake = InspectFake {
            by_path: StdMap::new(),
        };
        fake.by_path.insert(
            payloads.join("7-abc").display().to_string(),
            inspect_doc("7-abc"),
        );
        fake.by_path.insert(
            payloads.join("7-link").display().to_string(),
            inspect_doc("7-abc"),
        );
        fake.by_path.insert(
            payloads.join("7-abother").display().to_string(),
            serde_json::json!({"error": "bad layout"}),
        );
        let identity = candidate_identity();
        let found = find_staged_candidate(
            &root,
            &root.join("cache"),
            &identity,
            Some(&"ab".repeat(20)),
            true,
            false,
            "file-digests",
            Some(fake_inspect),
            &fake as *const _ as *mut std::ffi::c_void,
            None,
            std::ptr::null_mut(),
        );
        assert_eq!(found.staged.payload_id, "7-abc");
        assert!(found.exact_supported);
        // Verification failure discards the candidate.
        let rejected = find_staged_candidate(
            &root,
            &root.join("cache"),
            &identity,
            None,
            false,
            true,
            "file-digests",
            Some(fake_inspect),
            &fake as *const _ as *mut std::ffi::c_void,
            Some(fake_verify_bad),
            std::ptr::null_mut(),
        );
        assert!(rejected.staged.payload_id.is_empty());
        let accepted = find_staged_candidate(
            &root,
            &root.join("cache"),
            &identity,
            None,
            false,
            true,
            "file-digests",
            Some(fake_inspect),
            &fake as *const _ as *mut std::ffi::c_void,
            Some(fake_verify_ok),
            std::ptr::null_mut(),
        );
        assert_eq!(accepted.staged.payload_id, "7-abc");
    }

    struct ListFake {
        by_archive: StdMap<String, Vec<(String, bool)>>,
    }

    unsafe extern "C" fn fake_list(
        path: *const c_char,
        ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let fake = &*(ctx as *const ListFake);
        let key = cstr(path);
        let entries: Vec<serde_json::Value> = fake
            .by_archive
            .get(&key)
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|(name, directory)| {
                serde_json::json!({"name": name, "directory": directory})
            })
            .collect();
        out_json(&serde_json::json!({"error": "", "entries": entries}))
    }

    fn payload_with_apk(root: &Path, name: &str) -> PathBuf {
        let payload = root.join(name);
        std::fs::create_dir_all(payload.join("sober_apk")).unwrap();
        std::fs::write(payload.join("sober_apk/base.apk"), b"apk").unwrap();
        payload
    }

    #[test]
    fn new_native_libraries_diff() {
        let root = test_dir("libs");
        let reference = payload_with_apk(&root, "ref");
        let candidate = payload_with_apk(&root, "cand");
        let mut fake = ListFake {
            by_archive: StdMap::new(),
        };
        fake.by_archive.insert(
            reference.join("sober_apk/base.apk").display().to_string(),
            vec![
                ("lib/x86_64/libroblox.so".to_string(), false),
                ("lib/x86_64/libfoo.so".to_string(), false),
                ("lib/x86_64/sub".to_string(), true),
            ],
        );
        fake.by_archive.insert(
            candidate.join("sober_apk/base.apk").display().to_string(),
            vec![
                ("lib/x86_64/libroblox.so".to_string(), false),
                ("lib/x86_64/libfoo.so".to_string(), false),
                ("lib/x86_64/libbar.so".to_string(), false),
                ("lib/x86_64/sub/libno.so".to_string(), false),
                ("lib/arm64-v8a/libignored.so".to_string(), false),
            ],
        );
        let added = new_native_libraries(
            &reference,
            &candidate,
            "x86_64",
            "split_config.x86_64.apk",
            Some(fake_list),
            &fake as *const _ as *mut std::ffi::c_void,
        )
        .unwrap();
        assert_eq!(added, vec!["libbar.so".to_string()]);
        // No APKs at all in candidate -> empty result with unset error.
        let bare = root.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        let result = new_native_libraries(
            &reference,
            &bare,
            "x86_64",
            "split_config.x86_64.apk",
            Some(fake_list),
            &fake as *const _ as *mut std::ffi::c_void,
        );
        assert_eq!(result.unwrap_err(), "");
    }

    struct PrepareFake {
        stage_directory: String,
        prepare_error: String,
    }

    unsafe extern "C" fn fake_prepare(
        _archives: *const c_char,
        _identity: *const c_char,
        _trust: *const c_char,
        _workspace: *const c_char,
        _source: *const c_char,
        ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let fake = &*(ctx as *const PrepareFake);
        out_json(&serde_json::json!({
            "error": fake.prepare_error,
            "directory": fake.stage_directory,
        }))
    }

    unsafe extern "C" fn fake_stage(
        prepared: *const c_char,
        ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let fake = &*(ctx as *const PrepareFake);
        let _ = prepared;
        out_json(&result_json(&StoreResult {
            payload_id: "7-abc".to_string(),
            payload_directory: fake.stage_directory.clone(),
            ..Default::default()
        }))
    }

    #[test]
    fn add_missing_voice_flow() {
        let root = test_dir("voice");
        let payload = payload_with_apk(&root, "7-abc");
        std::fs::write(
            payload.join("sober_apk/split_config.x86_64.apk"),
            b"split",
        )
        .unwrap();
        let staged = StoreResult {
            payload_id: "7-abc".to_string(),
            payload_directory: payload.display().to_string(),
            version_name: "2.7".to_string(),
            version_code: 7,
            build_id: "ab".repeat(20),
            ..Default::default()
        };
        let mut inspect_fake = InspectFake {
            by_path: StdMap::new(),
        };
        inspect_fake.by_path.insert(
            payload.display().to_string(),
            inspect_doc("7-abc"),
        );
        let mut list_fake = ListFake {
            by_archive: StdMap::new(),
        };
        list_fake.by_archive.insert(
            payload
                .join("sober_apk/split_config.x86_64.apk")
                .display()
                .to_string(),
            vec![("lib/x86_64/librobloxwebrtc.so".to_string(), false)],
        );
        let identity = candidate_identity();
        // Stage reports the same directory: restage succeeds silently.
        let prepare_fake = PrepareFake {
            stage_directory: payload.display().to_string(),
            prepare_error: String::new(),
        };
        let result = add_missing_voice_library(
            &root.join("trust.json"),
            &staged,
            &identity,
            Some(&"ab".repeat(20)),
            &root.join("ws"),
            "x86_64",
            "split_config.x86_64.apk",
            Some(fake_inspect),
            &inspect_fake as *const _ as *mut std::ffi::c_void,
            Some(fake_list),
            &list_fake as *const _ as *mut std::ffi::c_void,
            Some(fake_prepare),
            &prepare_fake as *const _ as *mut std::ffi::c_void,
            Some(fake_stage),
            &prepare_fake as *const _ as *mut std::ffi::c_void,
        );
        assert!(result.error.is_empty(), "{}", result.error);
        assert_eq!(result.payload_id, "7-abc");
        // Stage landing elsewhere is an identity change.
        let prepare_fake2 = PrepareFake {
            stage_directory: root.join("elsewhere").display().to_string(),
            prepare_error: String::new(),
        };
        let result = add_missing_voice_library(
            &root.join("trust.json"),
            &staged,
            &identity,
            None,
            &root.join("ws"),
            "x86_64",
            "split_config.x86_64.apk",
            Some(fake_inspect),
            &inspect_fake as *const _ as *mut std::ffi::c_void,
            Some(fake_list),
            &list_fake as *const _ as *mut std::ffi::c_void,
            Some(fake_prepare),
            &prepare_fake2 as *const _ as *mut std::ffi::c_void,
            Some(fake_stage),
            &prepare_fake2 as *const _ as *mut std::ffi::c_void,
        );
        assert_eq!(result.error, "restaged payload identity changed");
    }

    unsafe extern "C" fn fake_runtime_id(
        _path: *const c_char,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        out_json(&serde_json::json!({"ok": true, "build_id": "runtime42"}))
    }

    unsafe extern "C" fn fake_hash_text(
        text: *const c_char,
        maximum: usize,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let input = cstr(text);
        let digest: String = input
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join("");
        let trimmed = if maximum == 0 {
            digest
        } else {
            digest[..maximum.min(digest.len())].to_string()
        };
        CString::new(trimmed).unwrap_or_default().into_raw()
    }

    unsafe extern "C" fn fake_hash_file(
        path: *const c_char,
        _ctx: *mut std::ffi::c_void,
    ) -> *mut c_char {
        let key = cstr(path);
        let value = if key.ends_with("current.json") {
            "activehash"
        } else {
            "cataloghash"
        };
        CString::new(value).unwrap_or_default().into_raw()
    }

    #[test]
    fn rejection_key_format() {
        let root = test_dir("reject");
        std::fs::write(
            root.join("current.json"),
            "{\"payload_id\":\"x\",\"activated_at_epoch\":123}",
        )
        .unwrap();
        let staged = StoreResult {
            payload_id: "7-abc".to_string(),
            ..Default::default()
        };
        let key = rejection_key(
            &root,
            &root.join("compat.json"),
            &root.join("melon-core"),
            &staged,
            0,
            Some(fake_runtime_id),
            std::ptr::null_mut(),
            Some(fake_hash_text),
            std::ptr::null_mut(),
            Some(fake_hash_file),
            std::ptr::null_mut(),
        );
        assert!(key.starts_with("rejected:7-abc-runtime42-"), "{key}");
        assert!(key.ends_with("-direct-vulkan"), "{key}");
        let middle = &key["rejected:7-abc-runtime42-".len()..];
        assert_eq!(middle.trim_end_matches("-direct-vulkan").len(), 16);
        // Empty staged identity yields no key.
        let empty = rejection_key(
            &root,
            &root.join("compat.json"),
            &root.join("melon-core"),
            &StoreResult::default(),
            0,
            Some(fake_runtime_id),
            std::ptr::null_mut(),
            Some(fake_hash_text),
            std::ptr::null_mut(),
            Some(fake_hash_file),
            std::ptr::null_mut(),
        );
        assert!(empty.is_empty());
    }

    #[test]
    fn reference_ids_from_manifest() {
        let root = test_dir("refids");
        let build = "cd".repeat(20);
        std::fs::write(
            root.join("compat.json"),
            serde_json::json!({
                "schema_version": 1,
                "profiles": [{
                    "version_name": "2.7",
                    "version_code": 7,
                    "elf_build_id": build,
                    "abi": "x86_64",
                    "host_abi_reference": {"signature_version": 1},
                    "host_abi_profile": {"elf_build_id": build},
                }],
            })
            .to_string(),
        )
        .unwrap();
        let profiles = vec![PlanProfile {
            version_name: "2.7".to_string(),
            version_code: 7,
            elf_build_id: build.clone(),
        }];
        let ids = reference_payload_ids(
            &root.join("compat.json"),
            &root,
            &profiles,
            "x86_64",
        );
        assert_eq!(ids, vec![format!("7-{build}")]);
        assert!(reference_payload_ids(
            &root.join("compat.json"),
            &root,
            &[],
            "x86_64",
        )
        .is_empty());
    }
}

#[cfg(test)]
mod payload_store_leftover_tests {
    use super::*;


    fn ps_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("melon-ps-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn acquire_lock_creates_and_locks() {
        let root = PathBuf::from(format!(
            "/tmp/melon-ps-lock-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let _file = acquire_store_lock(&root).unwrap();
        assert!(root.join("payloads").is_dir());
        assert!(root.join(".payload-store.lock").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_garbage_removes_unreferenced() {
        let root = ps_test_dir("garbage");
        let payloads = root.join("payloads");
        std::fs::create_dir_all(payloads.join("25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")).unwrap();
        std::fs::write(payloads.join("25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/file"), b"keep").unwrap();
        std::fs::create_dir_all(payloads.join("25104-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")).unwrap();
        std::fs::write(payloads.join("25104-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb/file"), b"drop-data").unwrap();
        std::fs::write(
            root.join("current.json"),
            "{\"schema_version\":1,\"payload_id\":\"25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"payload_path\":\"payloads/25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
        )
        .unwrap();
        let (removed, freed, error) = collect_garbage(&root, &[]);
        assert!(error.is_empty(), "{error}");
        assert_eq!(removed, vec!["25104-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string()]);
        assert!(freed >= 9);
        assert!(payloads.join("25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/file").exists());
        assert!(!payloads.join("25104-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").exists());
    }

    #[test]
    fn status_json_shapes() {
        let root = ps_test_dir("status");
        let text = payload_status_json(&root).unwrap();
        assert!(text.contains("\"current\": null"), "{text}");
        assert!(text.ends_with('\n'));
        std::fs::write(
            root.join("current.json"),
            "{\"schema_version\":1,\"payload_id\":\"25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"payload_path\":\"payloads/25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"activated_at_epoch\":5}",
        )
        .unwrap();
        std::fs::write(root.join("update.json"), "{\"phase\":\"current\"}").unwrap();
        let text = payload_status_json(&root).unwrap();
        assert!(text.contains("\"payload_id\": \"25104-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""), "{text}");
        assert!(text.contains("\"phase\": \"current\""), "{text}");
    }
}

#[cfg(test)]
mod coordinator_entry_tests {
    use super::*;

    #[test]
    fn update_lock_and_stale_workspaces() {
        let root = PathBuf::from(format!(
            "/tmp/melon-uc-lock-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let _file = acquire_update_lock(&root).unwrap();
        assert!(root.join(".native-update.lock").is_file());
        // Stale workspace cleanup removes only .update-* entries.
        let parent = root.join("ws");
        std::fs::create_dir_all(parent.join(".update-abc")).unwrap();
        std::fs::create_dir_all(parent.join("keep")).unwrap();
        std::fs::write(parent.join(".update-file"), b"x").unwrap();
        remove_stale_workspaces(&parent);
        assert!(!parent.join(".update-abc").exists());
        assert!(!parent.join(".update-file").exists());
        assert!(parent.join("keep").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
