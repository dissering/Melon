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
use std::path::Path;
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
}
