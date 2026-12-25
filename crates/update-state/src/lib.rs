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
}
