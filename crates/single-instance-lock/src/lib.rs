//! Flock-based single-instance lock primitive (Rust port of the acquire
//! path of src/runtime/single_instance_lock.cc).
//!
//! Semantics mirrored exactly from the C++ implementation:
//! open O_RDWR|O_CREAT|O_CLOEXEC|O_NOFOLLOW 0600, require a regular file
//! owned by the current uid, fchmod 0600, flock(LOCK_EX|LOCK_NB) with
//! EINTR retry; EWOULDBLOCK/EAGAIN means already running. Error strings
//! use the C++ format "<operation> <path>: <strerror>".

use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::Path;

const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;
const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn fchmod(fd: i32, mode: u32) -> i32;
    fn ftruncate(fd: i32, length: i64) -> i32;
    fn pwrite(fd: i32, buf: *const u8, count: usize, offset: i64) -> isize;
    fn getuid() -> u32;
}

#[derive(Debug, PartialEq)]
pub enum AcquireError {
    AlreadyRunning,
    Error(String),
}

fn errno_text(e: &io::Error) -> String {
    // io::Error Display appends " (os error N)"; the C++ used strerror().
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn op_error(operation: &str, path: &Path, e: &io::Error) -> String {
    format!("{operation} {}: {}", path.display(), errno_text(e))
}

pub fn try_acquire(path: &Path) -> Result<i32, AcquireError> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    #[cfg(unix)]
    opts.mode(0o600);
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) => return Err(AcquireError::Error(op_error("cannot open instance lock", path, &e))),
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => return Err(AcquireError::Error(op_error("cannot inspect instance lock", path, &e))),
    };
    use std::os::unix::fs::MetadataExt;
    if !meta.file_type().is_file() || meta.uid() != unsafe { getuid() } {
        return Err(AcquireError::Error(format!(
            "instance lock must be a regular file owned by the current user: {}",
            path.display()
        )));
    }
    let fd = file.as_raw_fd();
    let rc = unsafe { fchmod(fd, 0o600) };
    if rc != 0 {
        let e = io::Error::last_os_error();
        return Err(AcquireError::Error(op_error("cannot secure instance lock", path, &e)));
    }
    loop {
        let rc = unsafe { flock(fd, LOCK_EX | LOCK_NB) };
        if rc == 0 {
            break;
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(4) {
            continue; // EINTR
        }
        if let Some(code) = e.raw_os_error() {
            if code == 11 || code == 35 {
                // EWOULDBLOCK / EAGAIN
                return Err(AcquireError::AlreadyRunning);
            }
        }
        return Err(AcquireError::Error(op_error("cannot acquire instance lock", path, &e)));
    }
    // Leak the File so the fd stays open for the caller (C++ owns closing
    // via descriptor_ / destructor close()).
    std::mem::forget(file);
    Ok(fd)
}

pub fn write_state(fd: i32, state: &[u8]) -> io::Result<()> {
    let rc = unsafe { ftruncate(fd, 0) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if state.is_empty() {
        return Ok(());
    }
    let written = unsafe { pwrite(fd, state.as_ptr(), state.len(), 0) };
    if written < 0 || written as usize != state.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn read_state(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    text.split_whitespace().next().unwrap_or("").to_string()
}

pub fn release(fd: i32) {
    if fd >= 0 {
        let mut f = unsafe { File::from_raw_fd(fd) };
        let _ = f.flush();
        drop(f);
    }
}

// ------------------------------------------------------------- C ABI ----

#[no_mangle]
pub extern "C" fn melon_lock_try_acquire(path: *const std::os::raw::c_char, err_out: *mut *mut std::os::raw::c_char) -> i32 {
    if path.is_null() {
        return -2;
    }
    let cpath = unsafe { CStr::from_ptr(path) };
    let p = Path::new(std::ffi::OsStr::from_bytes(cpath.to_bytes()));
    match try_acquire(p) {
        Ok(fd) => fd,
        Err(AcquireError::AlreadyRunning) => -1,
        Err(AcquireError::Error(msg)) => {
            if !err_out.is_null() {
                if let Ok(cs) = CString::new(msg) {
                    unsafe { *err_out = cs.into_raw() };
                }
            }
            -2
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_lock_write_state(fd: i32, state: *const u8, len: usize) -> i32 {
    let slice = if state.is_null() || len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(state, len) }
    };
    match write_state(fd, slice) {
        Ok(()) => 0,
        Err(e) => e.raw_os_error().unwrap_or(1),
    }
}

#[no_mangle]
pub extern "C" fn melon_lock_read_state(path: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    if path.is_null() {
        return CString::new("").unwrap().into_raw();
    }
    let cpath = unsafe { CStr::from_ptr(path) };
    let p = Path::new(std::ffi::OsStr::from_bytes(cpath.to_bytes()));
    CString::new(read_state(p)).unwrap_or_else(|_| CString::new("").unwrap()).into_raw()
}

#[no_mangle]
pub extern "C" fn melon_lock_free_string(p: *mut std::os::raw::c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_lock(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-lock-test-{}-{name}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir.join("instance.lock")
    }

    #[test]
    fn acquire_blocks_second_and_release_frees() {
        let path = temp_lock("acquire");
        let _ = fs::remove_file(&path);
        let fd = try_acquire(&path).expect("first acquire");
        assert!(fd >= 0);
        match try_acquire(&path) {
            Err(AcquireError::AlreadyRunning) => {}
            other => panic!("second acquire should block, got {other:?}"),
        }
        release(fd);
        let fd2 = try_acquire(&path).expect("re-acquire after release");
        release(fd2);
    }

    #[test]
    fn state_roundtrip() {
        let path = temp_lock("state");
        let _ = fs::remove_file(&path);
        let fd = try_acquire(&path).expect("acquire");
        write_state(fd, b"shown").unwrap();
        release(fd);
        assert_eq!(read_state(&path), "shown");
        write_state(0, b"").unwrap_err();
    }

    #[test]
    fn missing_parent_is_error() {
        let path = Path::new("/nonexistent-dir-xyz/instance.lock");
        match try_acquire(path) {
            Err(AcquireError::Error(msg)) => {
                assert!(msg.starts_with("cannot open instance lock "), "msg: {msg}");
            }
            other => panic!("expected open error, got {other:?}"),
        }
    }
}
