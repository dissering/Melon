//! GameMode client session management.
//! Rust port of src/runtime/game_mode.cc. The C++ class/API in
//! include/runtime/game_mode.h is unchanged; the .cc is a thin wrapper
//! around an opaque Rust session (the C++ fields mirror Rust state).
//!
//! GameMode pins the calling process to the host's fastest cores when it
//! sees a wide core-speed spread. Roblox spreads its own work over a
//! worker pool, so that pin concentrates load instead of helping, and the
//! daemon re-applies it every few seconds. Under `auto`, a request that
//! narrows the affinity is therefore released again (ending the request
//! is what releases the pin); `on` keeps the pinned session.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_long, c_void};

pub const POLICY_AUTO: i32 = 0;
pub const POLICY_ON: i32 = 1;
pub const POLICY_OFF: i32 = 2;

pub const STATE_DISABLED: i32 = 0;
pub const STATE_UNAVAILABLE: i32 = 1;
pub const STATE_REQUEST_FAILED: i32 = 2;
pub const STATE_DECLINED_CORE_PINNING: i32 = 3;
pub const STATE_ALREADY_ACTIVE: i32 = 4;
pub const STATE_ACTIVE: i32 = 5;
pub const STATE_STOPPED: i32 = 6;
pub const STATE_STOP_FAILED: i32 = 7;

const CPU_SET_BYTES: usize = 128; // CPU_SETSIZE bits on Linux/glibc
const RTLD_NOW: i32 = 2;
const RTLD_LOCAL: i32 = 0;
// glibc's Lmid_t is `long int`; passing an i32 -1 would be zero-extended to
// 0x00000000FFFFFFFF and rejected as an invalid namespace.
const LM_ID_NEWLM: c_long = -1;

#[cfg(all(unix, target_env = "gnu"))]
extern "C" {
    fn dlmopen(nsid: c_long, filename: *const c_char, flag: i32) -> *mut c_void;
}
extern "C" {
    fn dlopen(filename: *const c_char, flag: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *mut c_char;
    fn sched_getaffinity(pid: i32, size: usize, mask: *mut u8) -> c_int;
    fn sched_setaffinity(pid: i32, size: usize, mask: *const u8) -> c_int;
}

pub type RequestFn = unsafe extern "C" fn() -> c_int;
pub type QueryFn = unsafe extern "C" fn() -> c_int;
pub type ErrorFn = unsafe extern "C" fn() -> *const c_char;
pub type GetAffinityFn = unsafe extern "C" fn(*mut u8) -> c_int;
pub type SetAffinityFn = unsafe extern "C" fn(*const u8) -> c_int;

#[derive(Clone, Copy, Default)]
pub struct ClientApi {
    pub request_start: Option<RequestFn>,
    pub request_end: Option<RequestFn>,
    pub query_status: Option<QueryFn>,
    pub error_string: Option<ErrorFn>,
}

#[derive(Clone, Copy, Default)]
pub struct AffinityApi {
    pub get: Option<GetAffinityFn>,
    pub set: Option<SetAffinityFn>,
}

pub fn parse_game_mode_policy(value: &str) -> Option<i32> {
    match value {
        "auto" => Some(POLICY_AUTO),
        "on" | "1" | "true" => Some(POLICY_ON),
        "off" | "0" | "false" => Some(POLICY_OFF),
        _ => None,
    }
}

pub fn game_mode_policy_name(policy: i32) -> &'static str {
    match policy {
        POLICY_AUTO => "auto",
        POLICY_ON => "on",
        POLICY_OFF => "off",
        _ => "invalid",
    }
}

fn cpu_count(mask: &[u8; CPU_SET_BYTES]) -> u32 {
    mask.iter().map(|b| b.count_ones()).sum()
}

pub fn cpu_affinity_narrowed(before: &[u8; CPU_SET_BYTES], after: &[u8; CPU_SET_BYTES]) -> bool {
    if cpu_count(after) >= cpu_count(before) {
        return false;
    }
    // A smaller set that escapes `before` is a move, not a narrowing.
    (0..CPU_SET_BYTES).all(|i| after[i] & !before[i] == 0)
}

unsafe extern "C" fn get_thread_affinity(mask: *mut u8) -> c_int {
    unsafe { sched_getaffinity(0, CPU_SET_BYTES, mask) }
}

// sched_setaffinity binds one thread, and GameMode pins every thread it
// finds, so restoring the mask means walking the task list. Threads that
// exit mid-walk (ESRCH) are skipped, not treated as failures.
unsafe extern "C" fn set_affinity_of_every_thread(mask: *const u8) -> c_int {
    let single = || unsafe { sched_setaffinity(0, CPU_SET_BYTES, mask) };
    let tasks = match std::fs::read_dir("/proc/self/task") {
        Ok(tasks) => tasks,
        Err(_) => return single(),
    };
    let mut result = 0;
    for entry in tasks {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                result = -1;
                break;
            }
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let tid_str = name.trim();
        let Ok(tid) = tid_str.parse::<i64>() else {
            continue;
        };
        if tid <= 0 {
            continue;
        }
        let rc = unsafe { sched_setaffinity(tid as i32, CPU_SET_BYTES, mask) };
        if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(3) {
            result = -1;
        }
    }
    result
}

pub fn host_affinity_api() -> AffinityApi {
    AffinityApi {
        get: Some(get_thread_affinity),
        set: Some(set_affinity_of_every_thread),
    }
}

// -------------------------------------------------------------- session --

pub struct Session {
    api: ClientApi,
    library_handle: *mut c_void,
    state: i32,
    owns_request: bool,
    detail: String,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            api: ClientApi::default(),
            library_handle: std::ptr::null_mut(),
            state: STATE_DISABLED,
            owns_request: false,
            detail: String::new(),
        }
    }
}

fn client_error(api: &ClientApi, fallback: &str) -> String {
    if let Some(error_fn) = api.error_string {
        let error = unsafe { error_fn() };
        if !error.is_null() {
            let text = unsafe { CStr::from_ptr(error) };
            if !text.to_bytes().is_empty() {
                return text.to_string_lossy().to_string();
            }
        }
    }
    fallback.to_string()
}

fn open_client_library(name: &str) -> *mut c_void {
    let Ok(cname) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    // Melon exports Bionic-lookalike symbols; a normal dlopen() could let
    // host libraries (libdbus) bind to them instead of glibc and corrupt
    // the GameMode portal exchange. A fresh link-map namespace keeps the
    // host client on the host ABI (glibc only; dlopen elsewhere).
    #[cfg(all(unix, target_env = "gnu"))]
    {
        unsafe { dlmopen(LM_ID_NEWLM, cname.as_ptr(), RTLD_NOW | RTLD_LOCAL) }
    }
    #[cfg(not(all(unix, target_env = "gnu")))]
    {
        unsafe { dlopen(cname.as_ptr(), RTLD_NOW | RTLD_LOCAL) }
    }
}

fn dlerror_string() -> Option<String> {
    let error = unsafe { dlerror() };
    if error.is_null() {
        None
    } else {
        Some(unsafe { CStr::from_ptr(error) }.to_string_lossy().to_string())
    }
}

fn resolve_function<T>(library: *mut c_void, name: &str) -> Result<T, String>
where
    T: Copy,
{
    let Ok(cname) = CString::new(name) else {
        return Err(format!("missing symbol {name}"));
    };
    unsafe { dlerror() }; // clear
    let address = unsafe { dlsym(library, cname.as_ptr()) };
    match dlerror_string() {
        Some(error) => Err(error),
        None if address.is_null() => Err(format!("missing symbol {name}")),
        None => Ok(unsafe { std::mem::transmute_copy(&address) }),
    }
}

fn close_library(session: &mut Session) {
    if !session.library_handle.is_null() {
        unsafe { dlclose(session.library_handle) };
        session.library_handle = std::ptr::null_mut();
    }
}

pub fn start_bound(
    policy: i32,
    api: ClientApi,
    affinity: AffinityApi,
    library_handle: *mut c_void,
) -> Session {
    let mut session = Session::default();
    if policy == POLICY_OFF {
        return session;
    }
    session.api = api;
    session.library_handle = library_handle;
    if api.request_start.is_none() || api.request_end.is_none() {
        session.state = STATE_UNAVAILABLE;
        session.detail = "libgamemode client entry points are unavailable".to_string();
        return session;
    }
    if let Some(query) = api.query_status {
        if unsafe { query() } == 2 {
            session.state = STATE_ALREADY_ACTIVE;
            return session;
        }
    }
    let mut before = [0u8; CPU_SET_BYTES];
    let affinity_readable = policy != POLICY_ON
        && affinity.get.is_some()
        && affinity.set.is_some()
        && unsafe { (affinity.get.unwrap())(before.as_mut_ptr()) } == 0;
    if unsafe { (api.request_start.unwrap())() } != 0 {
        session.state = STATE_REQUEST_FAILED;
        session.detail = client_error(&api, "GameMode request was rejected");
        return session;
    }
    session.state = STATE_ACTIVE;
    session.owns_request = true;
    // The daemon pins before the request returns, and re-pins afterwards.
    // Ending the request is what releases the pin.
    let mut after = [0u8; CPU_SET_BYTES];
    if affinity_readable
        && unsafe { (affinity.get.unwrap())(after.as_mut_ptr()) } == 0
        && cpu_affinity_narrowed(&before, &after)
    {
        session.state = STATE_DECLINED_CORE_PINNING;
        session.detail = "GameMode pinned the process to a subset of its CPUs".to_string();
        // A failed release leaves the daemon holding the request: keep
        // owning it so Stop() retries instead of reporting it released.
        if unsafe { (api.request_end.unwrap())() } == 0 {
            session.owns_request = false;
        }
        let _ = unsafe { (affinity.set.unwrap())(before.as_ptr()) };
    }
    session
}

pub fn start(policy: i32) -> Session {
    if policy == POLICY_OFF {
        return start_bound(policy, ClientApi::default(), AffinityApi::default(), std::ptr::null_mut());
    }
    let mut library = open_client_library("libgamemode.so.0");
    if library.is_null() {
        library = open_client_library("libgamemode.so");
    }
    if library.is_null() {
        let mut session = Session::default();
        session.state = STATE_UNAVAILABLE;
        session.detail = dlerror_string().unwrap_or_else(|| "libgamemode is unavailable".to_string());
        return session;
    }
    let mut api = ClientApi::default();
    let resolved = (|| -> Result<(), String> {
        api.request_start = Some(resolve_function(library, "real_gamemode_request_start")?);
        api.request_end = Some(resolve_function(library, "real_gamemode_request_end")?);
        api.error_string = Some(resolve_function(library, "real_gamemode_error_string")?);
        Ok(())
    })();
    if let Err(error) = resolved {
        unsafe { dlclose(library) };
        let mut session = Session::default();
        session.state = STATE_UNAVAILABLE;
        session.detail = error;
        return session;
    }
    if let Ok(query) = resolve_function::<QueryFn>(library, "real_gamemode_query_status") {
        api.query_status = Some(query);
    }
    let mut session = start_bound(policy, api, host_affinity_api(), library);
    if !session.owns_request {
        close_library(&mut session);
    }
    session
}

/// Stop the session. Returns Err(detail) when the release request failed
/// (mirrors the C++ Status::Error(kPlatformError, detail)).
pub fn stop(session: &mut Session) -> Result<(), String> {
    if !session.owns_request {
        close_library(session);
        return Ok(());
    }
    session.owns_request = false;
    let result = match session.api.request_end {
        Some(end) => unsafe { end() },
        None => -1,
    };
    if result == 0 {
        session.state = STATE_STOPPED;
        session.detail.clear();
        close_library(session);
        return Ok(());
    }
    session.state = STATE_STOP_FAILED;
    session.detail = client_error(&session.api, "GameMode release request failed");
    let detail = session.detail.clone();
    close_library(session);
    Err(detail)
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = stop(self);
    }
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn box_session(session: Session) -> *mut Session {
    Box::into_raw(Box::new(session))
}

fn as_session<'a>(p: *mut Session) -> Option<&'a mut Session> {
    if p.is_null() { None } else { Some(unsafe { &mut *p }) }
}

fn fn_from_usize<T>(addr: usize) -> Option<T>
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
pub extern "C" fn melon_gm_parse_policy(value: *const c_char, out: *mut i32) -> i32 {
    match parse_game_mode_policy(&cstr(value)) {
        Some(policy) => {
            if !out.is_null() {
                unsafe { *out = policy };
            }
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn melon_gm_policy_name(policy: i32) -> *const c_char {
    match game_mode_policy_name(policy) {
        "auto" => b"auto\0".as_ptr() as *const c_char,
        "on" => b"on\0".as_ptr() as *const c_char,
        "off" => b"off\0".as_ptr() as *const c_char,
        _ => b"invalid\0".as_ptr() as *const c_char,
    }
}

#[no_mangle]
pub extern "C" fn melon_gm_affinity_narrowed(before: *const u8, after: *const u8) -> i32 {
    if before.is_null() || after.is_null() {
        return 0;
    }
    let before = unsafe { std::slice::from_raw_parts(before, CPU_SET_BYTES) };
    let after = unsafe { std::slice::from_raw_parts(after, CPU_SET_BYTES) };
    let mut b = [0u8; CPU_SET_BYTES];
    let mut a = [0u8; CPU_SET_BYTES];
    b.copy_from_slice(before);
    a.copy_from_slice(after);
    bool_int(cpu_affinity_narrowed(&b, &a))
}

#[no_mangle]
pub extern "C" fn melon_gm_host_affinity_get() -> usize {
    host_affinity_api().get.map(|f| f as usize).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn melon_gm_host_affinity_set() -> usize {
    host_affinity_api().set.map(|f| f as usize).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn melon_gm_start(policy: i32) -> *mut Session {
    box_session(start(policy))
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_gm_start_bound(
    policy: i32,
    request_start: usize,
    request_end: usize,
    query_status: usize,
    error_string: usize,
    affinity_get: usize,
    affinity_set: usize,
    library_handle: *mut c_void,
) -> *mut Session {
    let api = ClientApi {
        request_start: fn_from_usize(request_start),
        request_end: fn_from_usize(request_end),
        query_status: fn_from_usize(query_status),
        error_string: fn_from_usize(error_string),
    };
    let affinity = AffinityApi {
        get: fn_from_usize(affinity_get),
        set: fn_from_usize(affinity_set),
    };
    box_session(start_bound(policy, api, affinity, library_handle))
}

#[no_mangle]
pub extern "C" fn melon_gm_state(session: *mut Session) -> i32 {
    as_session(session).map(|s| s.state).unwrap_or(STATE_STOPPED)
}

#[no_mangle]
pub extern "C" fn melon_gm_owns(session: *mut Session) -> i32 {
    bool_int(as_session(session).map(|s| s.owns_request).unwrap_or(false))
}

#[no_mangle]
pub extern "C" fn melon_gm_detail(session: *mut Session) -> *mut c_char {
    let text = as_session(session).map(|s| s.detail.clone()).unwrap_or_default();
    CString::new(text).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_gm_stop(session: *mut Session) -> *mut c_char {
    match as_session(session) {
        Some(s) => match stop(s) {
            Ok(()) => std::ptr::null_mut(),
            Err(detail) => CString::new(detail).unwrap_or_default().into_raw(),
        },
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_gm_free(session: *mut Session) {
    if !session.is_null() {
        unsafe { drop(Box::from_raw(session)) };
    }
}

#[no_mangle]
pub extern "C" fn melon_gm_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

fn bool_int(b: bool) -> i32 { if b { 1 } else { 0 } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    static START_CALLS: AtomicI32 = AtomicI32::new(0);
    static END_CALLS: AtomicI32 = AtomicI32::new(0);
    static QUERY_CALLS: AtomicI32 = AtomicI32::new(0);
    static START_RC: AtomicI32 = AtomicI32::new(0);
    static END_RC: AtomicI32 = AtomicI32::new(0);
    static QUERY_RC: AtomicI32 = AtomicI32::new(0);
    static GET_CALLS: AtomicI32 = AtomicI32::new(0);
    static SET_CALLS: AtomicI32 = AtomicI32::new(0);
    static BEFORE_MASK: AtomicUsize = AtomicUsize::new(0);
    static AFTER_MASK: AtomicUsize = AtomicUsize::new(0);
    static SET_MASK: AtomicUsize = AtomicUsize::new(0);

    fn reset() {
        for a in [&START_CALLS, &END_CALLS, &QUERY_CALLS, &GET_CALLS, &SET_CALLS] {
            a.store(0, Ordering::SeqCst);
        }
        START_RC.store(0, Ordering::SeqCst);
        END_RC.store(0, Ordering::SeqCst);
        QUERY_RC.store(0, Ordering::SeqCst);
        BEFORE_MASK.store(0b1111, Ordering::SeqCst);
        AFTER_MASK.store(0b0011, Ordering::SeqCst);
        SET_MASK.store(0, Ordering::SeqCst);
    }

    unsafe extern "C" fn fake_start() -> c_int { START_CALLS.fetch_add(1, Ordering::SeqCst); START_RC.load(Ordering::SeqCst) }
    unsafe extern "C" fn fake_end() -> c_int { END_CALLS.fetch_add(1, Ordering::SeqCst); END_RC.load(Ordering::SeqCst) }
    unsafe extern "C" fn fake_query() -> c_int { QUERY_CALLS.fetch_add(1, Ordering::SeqCst); QUERY_RC.load(Ordering::SeqCst) }
    unsafe extern "C" fn fake_error() -> *const c_char { b"boom\0".as_ptr() as *const c_char }
    unsafe extern "C" fn fake_error_empty() -> *const c_char { b"\0".as_ptr() as *const c_char }
    unsafe extern "C" fn fake_get(mask: *mut u8) -> c_int {
        let n = GET_CALLS.fetch_add(1, Ordering::SeqCst);
        let bits = if n == 0 { BEFORE_MASK.load(Ordering::SeqCst) } else { AFTER_MASK.load(Ordering::SeqCst) };
        unsafe { *mask = bits as u8 };
        0
    }
    unsafe extern "C" fn fake_set(mask: *const u8) -> c_int {
        SET_CALLS.fetch_add(1, Ordering::SeqCst);
        SET_MASK.store(unsafe { *mask } as usize, Ordering::SeqCst);
        0
    }

    fn api() -> ClientApi {
        ClientApi {
            request_start: Some(fake_start),
            request_end: Some(fake_end),
            query_status: Some(fake_query),
            error_string: Some(fake_error),
        }
    }
    fn affinity() -> AffinityApi {
        AffinityApi { get: Some(fake_get), set: Some(fake_set) }
    }

    #[test]
    fn parse_and_name() {
        assert_eq!(parse_game_mode_policy("auto"), Some(0));
        assert_eq!(parse_game_mode_policy("on"), Some(1));
        assert_eq!(parse_game_mode_policy("1"), Some(1));
        assert_eq!(parse_game_mode_policy("true"), Some(1));
        assert_eq!(parse_game_mode_policy("off"), Some(2));
        assert_eq!(parse_game_mode_policy("0"), Some(2));
        assert_eq!(parse_game_mode_policy("false"), Some(2));
        assert_eq!(parse_game_mode_policy(""), None);
        assert_eq!(parse_game_mode_policy("AUTO"), None);
        assert_eq!(game_mode_policy_name(0), "auto");
        assert_eq!(game_mode_policy_name(2), "off");
        assert_eq!(game_mode_policy_name(99), "invalid");
    }

    #[test]
    fn narrowed_logic() {
        let mut before = [0u8; 128];
        before[0] = 0b1111;
        let subset = { let mut m = [0u8; 128]; m[0] = 0b0011; m };
        let moved = { let mut m = [0u8; 128]; m[0] = 0b10001; m };
        let wider = { let mut m = [0u8; 128]; m[0] = 0b11111; m };
        let empty = [0u8; 128];
        assert!(cpu_affinity_narrowed(&before, &subset));
        assert!(!cpu_affinity_narrowed(&before, &moved));
        assert!(!cpu_affinity_narrowed(&before, &wider));
        assert!(!cpu_affinity_narrowed(&before, &before));
        assert!(cpu_affinity_narrowed(&before, &empty));
    }

    #[test]
    fn off_is_disabled_no_calls() {
        reset();
        let s = start_bound(POLICY_OFF, api(), affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_DISABLED);
        assert_eq!(START_CALLS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn missing_entry_points_unavailable() {
        reset();
        let mut a = api();
        a.request_end = None;
        let s = start_bound(POLICY_AUTO, a, affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_UNAVAILABLE);
        assert_eq!(s.detail, "libgamemode client entry points are unavailable");
    }

    #[test]
    fn already_active_skips_request() {
        reset();
        QUERY_RC.store(2, Ordering::SeqCst);
        let s = start_bound(POLICY_AUTO, api(), affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_ALREADY_ACTIVE);
        assert_eq!(START_CALLS.load(Ordering::SeqCst), 0);
        assert!(!s.owns_request);
    }

    #[test]
    fn request_failure_uses_client_error() {
        reset();
        START_RC.store(-1, Ordering::SeqCst);
        let s = start_bound(POLICY_AUTO, api(), affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_REQUEST_FAILED);
        assert_eq!(s.detail, "boom");
        // Empty error string falls back.
        let mut a = api();
        a.error_string = Some(fake_error_empty);
        let s = start_bound(POLICY_AUTO, a, affinity(), std::ptr::null_mut());
        assert_eq!(s.detail, "GameMode request was rejected");
    }

    #[test]
    fn auto_declines_pinning_and_restores() {
        reset();
        let mut s = start_bound(POLICY_AUTO, api(), affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_DECLINED_CORE_PINNING);
        assert_eq!(s.detail, "GameMode pinned the process to a subset of its CPUs");
        assert!(!s.owns_request);
        assert_eq!(END_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(SET_MASK.load(Ordering::SeqCst), 0b1111);
        assert!(stop(&mut s).is_ok());
    }

    #[test]
    fn declined_pinning_failed_release_keeps_ownership_then_stop_retries() {
        reset();
        END_RC.store(1, Ordering::SeqCst); // first end (in start_bound) fails
        let mut s = start_bound(POLICY_AUTO, api(), affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_DECLINED_CORE_PINNING);
        assert!(s.owns_request);
        END_RC.store(0, Ordering::SeqCst);
        assert!(stop(&mut s).is_ok());
        assert_eq!(s.state, STATE_STOPPED);
        assert!(!s.owns_request);
    }

    #[test]
    fn on_policy_never_reads_affinity() {
        reset();
        let mut s = start_bound(POLICY_ON, api(), affinity(), std::ptr::null_mut());
        assert_eq!(s.state, STATE_ACTIVE);
        assert!(s.owns_request);
        assert_eq!(GET_CALLS.load(Ordering::SeqCst), 0);
        assert!(stop(&mut s).is_ok());
        assert_eq!(s.state, STATE_STOPPED);
        assert!(END_CALLS.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn stop_failure_reports_detail() {
        reset();
        let mut s = start_bound(POLICY_ON, api(), affinity(), std::ptr::null_mut());
        END_RC.store(-1, Ordering::SeqCst);
        let err = stop(&mut s).unwrap_err();
        assert_eq!(err, "boom");
        assert_eq!(s.state, STATE_STOP_FAILED);
        assert!(!s.owns_request);
    }

    #[cfg(all(unix, target_env = "gnu"))]
    #[test]
    fn open_client_library_uses_long_lmid() {
        // glibc's Lmid_t is `long int`; a wrong Lmid_t width made dlmopen
        // fail with "invalid target namespace in dlmopen()" and leave
        // glibc's loader lock held, deadlocking every later dlopen and
        // thread-local initialization. libm.so.6 is always present on glibc.
        let handle = open_client_library("libm.so.6");
        assert!(!handle.is_null());
        unsafe { dlclose(handle) };
    }

    #[test]
    fn host_affinity_roundtrip() {
        let api = host_affinity_api();
        let mut mask = [0u8; 128];
        let get = api.get.unwrap();
        assert_eq!(unsafe { get(mask.as_mut_ptr()) }, 0);
        assert!(cpu_count(&mask) >= 1);
        let set = api.set.unwrap();
        assert_eq!(unsafe { set(mask.as_ptr()) }, 0);
    }
}
