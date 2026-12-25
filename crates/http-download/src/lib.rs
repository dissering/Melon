//! HTTP transfer decisions: trusted-URL checks (via libcurl's own URL
//! parser, FFI, so semantics match the C++ exactly), response-header
//! state machine for resumable downloads, retry/redirect classification,
//! failure descriptions, and progress formatting. Rust port of the
//! decision logic in src/update/http_download.cc; the curl transfer
//! loop itself stays in C++.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::path::PathBuf;

// libcurl URL API (urlapi.h): part indices.
const CURLUPART_URL: i32 = 0;
const CURLUPART_SCHEME: i32 = 1;
const CURLUPART_USER: i32 = 2;
const CURLUPART_HOST: i32 = 5;
const CURLUPART_PORT: i32 = 6;
const CURLUE_OK: i32 = 0;

extern "C" {
    fn curl_url() -> *mut c_void;
    fn curl_url_set(url: *mut c_void, part: i32, value: *const c_char, flags: u32) -> i32;
    fn curl_url_get(url: *mut c_void, part: i32, out: *mut *mut c_char, flags: u32) -> i32;
    fn curl_url_cleanup(url: *mut c_void);
    fn curl_free(p: *mut c_char);
}

// CURLE_* codes used by the decision logic.
pub const CURLE_COULDNT_RESOLVE_PROXY: i32 = 5;
pub const CURLE_COULDNT_RESOLVE_HOST: i32 = 6;
pub const CURLE_COULDNT_CONNECT: i32 = 7;
pub const CURLE_PARTIAL_FILE: i32 = 18;
pub const CURLE_OPERATION_TIMEDOUT: i32 = 28;
pub const CURLE_SSL_CONNECT_ERROR: i32 = 35;
pub const CURLE_GOT_NOTHING: i32 = 52;
pub const CURLE_SEND_ERROR: i32 = 55;
pub const CURLE_RECV_ERROR: i32 = 56;
pub const CURLE_PEER_FAILED_VERIFICATION: i32 = 60;

fn lower_ascii(value: &[u8]) -> Vec<u8> {
    value.iter().map(|b| b.to_ascii_lowercase()).collect()
}

fn host_matches(host: &[u8], allowed: &[u8]) -> bool {
    if host == allowed {
        return true;
    }
    host.len() > allowed.len()
        && host[host.len() - allowed.len() - 1] == b'.'
        && &host[host.len() - allowed.len()..] == allowed
}

/// Returns Ok(()) when trusted, Err(message) with the C++ error strings.
pub fn is_trusted_https_url(url: &str, allowed_hosts: &[String]) -> Result<(), String> {
    let curl_url_ptr: *mut c_void = unsafe { curl_url() };
    if curl_url_ptr.is_null() {
        return Err("URL is malformed".to_string());
    }
    let guard = CurlUrlGuard(curl_url_ptr);
    let Ok(curl_string) = CString::new(url) else {
        return Err("URL is malformed".to_string());
    };
    let rc = unsafe { curl_url_set(guard.0, CURLUPART_URL, curl_string.as_ptr(), 0) };
    if rc != CURLUE_OK {
        return Err("URL is malformed".to_string());
    }
    let get_part = |part: i32| -> Option<String> {
        let mut out: *mut c_char = std::ptr::null_mut();
        let rc = unsafe { curl_url_get(guard.0, part, &mut out, 0) };
        if rc != CURLUE_OK || out.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(out) }.to_string_lossy().to_string();
        unsafe { curl_free(out) };
        Some(text)
    };
    let scheme = get_part(CURLUPART_SCHEME);
    let host = get_part(CURLUPART_HOST);
    let port = get_part(CURLUPART_PORT);
    let user = get_part(CURLUPART_USER);
    let credential_free_fail = || "URL must be credential-free HTTPS on port 443".to_string();
    let (Some(scheme), Some(host)) = (scheme, host) else {
        return Err(credential_free_fail());
    };
    if lower_ascii(scheme.as_bytes()) != b"https" {
        return Err(credential_free_fail());
    }
    if let Some(port) = &port {
        if port != "443" {
            return Err(credential_free_fail());
        }
    }
    if let Some(user) = &user {
        if !user.is_empty() {
            return Err(credential_free_fail());
        }
    }
    let mut normalized = lower_ascii(host.as_bytes());
    while normalized.last() == Some(&b'.') {
        normalized.pop();
    }
    for allowed in allowed_hosts {
        if host_matches(&normalized, &lower_ascii(allowed.as_bytes())) {
            return Ok(());
        }
    }
    Err("URL host is not trusted".to_string())
}

struct CurlUrlGuard(*mut c_void);
impl Drop for CurlUrlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { curl_url_cleanup(self.0) };
        }
    }
}

pub fn url_host(url: &str) -> String {
    let curl_url_ptr: *mut c_void = unsafe { curl_url() };
    if curl_url_ptr.is_null() {
        return String::new();
    }
    let guard = CurlUrlGuard(curl_url_ptr);
    let Ok(curl_string) = CString::new(url) else {
        return String::new();
    };
    if unsafe { curl_url_set(guard.0, CURLUPART_URL, curl_string.as_ptr(), 0) } != CURLUE_OK {
        return String::new();
    }
    let mut out: *mut c_char = std::ptr::null_mut();
    let rc = unsafe { curl_url_get(guard.0, CURLUPART_HOST, &mut out, 0) };
    if rc != CURLUE_OK || out.is_null() {
        return String::new();
    }
    let text = unsafe { CStr::from_ptr(out) }.to_string_lossy().to_string();
    unsafe { curl_free(out) };
    String::from_utf8_lossy(&lower_ascii(text.as_bytes())).to_string()
}

pub fn status_failure(action: &str, url: &str, status_code: i64) -> String {
    let host = url_host(url);
    if host.is_empty() {
        format!("HTTPS {action} returned status {status_code}")
    } else {
        format!("{host} {action} returned status {status_code}")
    }
}

pub fn retryable_transport(code: i32) -> bool {
    matches!(
        code,
        CURLE_COULDNT_CONNECT
            | CURLE_COULDNT_RESOLVE_HOST
            | CURLE_COULDNT_RESOLVE_PROXY
            | CURLE_OPERATION_TIMEDOUT
            | CURLE_PARTIAL_FILE
            | CURLE_RECV_ERROR
            | CURLE_SEND_ERROR
            | CURLE_GOT_NOTHING
            | CURLE_SSL_CONNECT_ERROR
    )
}

pub fn retryable_status(status: i64) -> bool {
    status == 408 || status == 425 || status == 429 || status >= 500
}

pub fn redirect_status(status: i64) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

pub fn describe_curl_failure(code: i32, message: &str) -> String {
    let mut failure = message.to_string();
    if code == CURLE_COULDNT_RESOLVE_HOST {
        failure.push_str("; your DNS could not find this server, see \"The update says it could not resolve a host\" in the FAQ");
    } else if code == CURLE_SSL_CONNECT_ERROR && message.contains("wrong version number") {
        failure.push_str("; the server that answered is not HTTPS, which usually means your DNS sent this host to the wrong server, see \"The update says it could not resolve a host\" in the FAQ");
    } else if code == CURLE_COULDNT_CONNECT
        || (code == CURLE_OPERATION_TIMEDOUT && !message.contains("too slow"))
        || code == CURLE_RECV_ERROR
        || code == CURLE_GOT_NOTHING
        || (code == CURLE_PEER_FAILED_VERIFICATION
            && (message.contains("subject name") || message.contains("self")))
        || (code == CURLE_SSL_CONNECT_ERROR
            && (message.contains("reset") || message.contains("unexpected eof")))
    {
        failure.push_str("; your internet provider or network may be blocking the Roblox APK download, see \"The update cannot reach the download server\" in the FAQ");
    }
    failure
}

const MEBIBYTE: i64 = 1024 * 1024;

pub fn rate_format(bytes: i64, elapsed_ms: i64) -> String {
    if elapsed_ms <= 0 {
        return String::new();
    }
    let per_second = bytes * 1000 / elapsed_ms;
    if per_second < MEBIBYTE {
        return format!(" at {} KiB/s", per_second / 1024);
    }
    let tenths = per_second * 10 / MEBIBYTE;
    format!(" at {}.{} MiB/s", tenths / 10, tenths % 10)
}

/// Progress message decision. Returns Some((message, reported_bytes))
/// when a report should be published now.
pub fn progress_message(
    label: &str,
    resumed_bytes: i64,
    expected: i64,
    now: i64,
    elapsed_ms: i64,
    started: bool,
    reported_bytes: i64,
) -> Option<(String, i64)> {
    if started && elapsed_ms < 1000 {
        return None;
    }
    let received = resumed_bytes + now;
    let total = if expected > 0 {
        resumed_bytes + expected
    } else {
        0
    };
    let mut message = format!("Downloading {label}... {} MiB", received / MEBIBYTE);
    if total > 0 {
        message.push_str(&format!(
            " / {} MiB ({}%)",
            total / MEBIBYTE,
            received * 100 / total
        ));
    }
    if started && received > reported_bytes {
        message.push_str(&rate_format(received - reported_bytes, elapsed_ms));
    }
    Some((message, received))
}

// --------------------------------------------------------- header state --

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderState {
    pub status: i64,
    pub etag: String,
    pub encoding: String,
    pub range: String,
    pub expected_etag: String,
    pub url: String,
    pub state_path: String,
    pub offset: u64,
    pub maximum: u64,
    pub total: u64,
    pub restart: bool,
    pub failed: bool,
    pub complete: bool,
}

impl HeaderState {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": self.status, "etag": self.etag, "encoding": self.encoding,
            "range": self.range, "expected_etag": self.expected_etag,
            "url": self.url, "state_path": self.state_path,
            "offset": self.offset, "maximum": self.maximum, "total": self.total,
            "restart": self.restart, "failed": self.failed, "complete": self.complete,
        })
    }
    pub fn from_json(v: &serde_json::Value) -> HeaderState {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        HeaderState {
            status: v.get("status").and_then(|x| x.as_i64()).unwrap_or(0),
            etag: s("etag"),
            encoding: s("encoding"),
            range: s("range"),
            expected_etag: s("expected_etag"),
            url: s("url"),
            state_path: s("state_path"),
            offset: v.get("offset").and_then(|x| x.as_u64()).unwrap_or(0),
            maximum: v.get("maximum").and_then(|x| x.as_u64()).unwrap_or(0),
            total: v.get("total").and_then(|x| x.as_u64()).unwrap_or(0),
            restart: v.get("restart").and_then(|x| x.as_bool()).unwrap_or(false),
            failed: v.get("failed").and_then(|x| x.as_bool()).unwrap_or(false),
            complete: v.get("complete").and_then(|x| x.as_bool()).unwrap_or(false),
        }
    }
}

pub type WriteStateFn =
    unsafe extern "C" fn(*const c_char, *const c_char, *mut std::ffi::c_void) -> i32;

pub fn strong_etag(value: &[u8]) -> bool {
    value.len() >= 2
        && value.first() == Some(&b'"')
        && value.last() == Some(&b'"')
        && value.iter().all(|b| *b >= 0x21 && *b != 0x7f)
}

fn parse_from_chars_u64_prefix(text: &[u8]) -> Option<(u64, usize)> {
    let mut i = 0;
    while i < text.len() && text[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    std::str::from_utf8(&text[..i]).unwrap_or("").parse::<u64>().ok().map(|v| (v, i))
}

fn read_range(state: &mut HeaderState) -> bool {
    let range = state.range.clone();
    let bytes = range.as_bytes();
    if bytes.len() < 6 || &bytes[..6] != b"bytes " {
        return false;
    }
    let mut rest = &bytes[6..];
    let mut values = [0u64; 3];
    for index in 0..3 {
        let Some((value, consumed)) = parse_from_chars_u64_prefix(rest) else {
            return false;
        };
        values[index] = value;
        rest = &rest[consumed..];
        if index < 2 {
            let sep = if index == 0 { b'-' } else { b'/' };
            if rest.first() != Some(&sep) {
                return false;
            }
            rest = &rest[1..];
        }
    }
    state.total = values[2];
    rest.is_empty()
        && values[0] == state.offset
        && values[1] >= values[0]
        && values[1] < values[2]
        && values[1] == values[2] - 1
        && values[2] <= state.maximum
}

/// Feed one header line; returns bytes consumed (0 aborts the transfer,
/// as in the C++ callback). `write_state(path, json)` persists the
/// resume state and reports success.
pub fn feed_header_line(
    state: &mut HeaderState,
    line: &[u8],
    write_state: Option<WriteStateFn>,
    write_ctx: *mut std::ffi::c_void,
) -> usize {
    let text = String::from_utf8_lossy(line).to_string();
    if text.starts_with("HTTP/") {
        state.complete = false;
        state.etag.clear();
        state.encoding.clear();
        state.range.clear();
        state.status = 0;
        if let Some(space) = text.find(' ') {
            let rest = &text.as_bytes()[space + 1..];
            let mut i = 0;
            let neg = rest.first() == Some(&b'-');
            if neg {
                i = 1;
            }
            let start = i;
            while i < rest.len() && rest[i].is_ascii_digit() {
                i += 1;
            }
            if i > start {
                if let Ok(v) = std::str::from_utf8(&rest[..i]).unwrap_or("").parse::<i64>() {
                    state.status = v;
                }
            }
        }
        return line.len();
    }
    if text == "\r\n" || text == "\n" {
        state.complete = true;
        if state.offset > 0 && (state.status == 200 || state.status == 416) {
            state.restart = true;
            return 0;
        }
        if state.status != 200 && state.status != 206 {
            return line.len();
        }
        let encoding_bad = !state.encoding.is_empty() && state.encoding != "identity";
        let range_bad = state.status == 206
            && (!read_range(state)
                || (!state.expected_etag.is_empty()
                    && !state.etag.is_empty()
                    && state.expected_etag != state.etag));
        if encoding_bad || range_bad {
            state.restart = true;
            return 0;
        }
        if state.offset == 0 && strong_etag(state.etag.as_bytes()) {
            let wrote = match write_state {
                Some(f) => {
                    let path_cs = CString::new(state.state_path.as_str()).unwrap_or_default();
                    let json = serde_json::json!({"url": state.url, "etag": state.etag});
                    let text_cs = CString::new(json.to_string()).unwrap_or_default();
                    let rc = unsafe { f(path_cs.as_ptr(), text_cs.as_ptr(), write_ctx) };
                    rc != 0
                }
                None => false,
            };
            if !wrote {
                state.failed = true;
                return 0;
            }
        }
        return line.len();
    }
    if !state.complete {
        if let Some(colon) = text.find(':') {
            let key = String::from_utf8_lossy(&lower_ascii(text[..colon].as_bytes())).to_string();
            let mut value = &text[colon + 1..];
            while value.starts_with(' ') || value.starts_with('\t') {
                value = &value[1..];
            }
            let mut end = value.len();
            while end > 0 && matches!(value.as_bytes()[end - 1], b'\r' | b'\n' | b' ') {
                end -= 1;
            }
            let value = &value[..end];
            match key.as_str() {
                "etag" => state.etag = value.to_string(),
                "content-encoding" => {
                    state.encoding =
                        String::from_utf8_lossy(&lower_ascii(value.as_bytes())).to_string()
                }
                "content-range" => state.range = value.to_string(),
                _ => {}
            }
        }
    }
    line.len()
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_http_is_trusted(
    url: *const c_char,
    hosts_json: *const c_char,
    err_out: *mut *mut c_char,
) -> i32 {
    if url.is_null() {
        return 0;
    }
    let hosts: Vec<String> = serde_json::from_str::<Vec<String>>(&cstr(hosts_json))
        .unwrap_or_default();
    match is_trusted_https_url(&cstr(url), &hosts) {
        Ok(()) => 1,
        Err(message) => {
            if !err_out.is_null() {
                unsafe { *err_out = out_string(&message) };
            }
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_http_url_host(url: *const c_char) -> *mut c_char {
    out_string(&url_host(&cstr(url)))
}

#[no_mangle]
pub extern "C" fn melon_http_status_failure(
    action: *const c_char,
    url: *const c_char,
    status_code: i64,
) -> *mut c_char {
    out_string(&status_failure(&cstr(action), &cstr(url), status_code))
}

#[no_mangle]
pub extern "C" fn melon_http_retryable_transport(code: i32) -> i32 {
    if retryable_transport(code) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_http_retryable_status(status: i64) -> i32 {
    if retryable_status(status) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_http_redirect_status(status: i64) -> i32 {
    if redirect_status(status) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_http_describe_failure(code: i32, message: *const c_char) -> *mut c_char {
    out_string(&describe_curl_failure(code, &cstr(message)))
}

#[no_mangle]
pub extern "C" fn melon_http_rate(bytes: i64, elapsed_ms: i64) -> *mut c_char {
    out_string(&rate_format(bytes, elapsed_ms))
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn melon_http_progress_message(
    label: *const c_char,
    resumed_bytes: i64,
    expected: i64,
    now: i64,
    elapsed_ms: i64,
    started: i32,
    reported_bytes: i64,
) -> *mut c_char {
    match progress_message(
        &cstr(label),
        resumed_bytes,
        expected,
        now,
        elapsed_ms,
        started != 0,
        reported_bytes,
    ) {
        Some((message, reported)) => {
            let doc = serde_json::json!({"report": true, "message": message, "reported_bytes": reported});
            out_string(&doc.to_string())
        }
        None => out_string("{\"report\":false}"),
    }
}

#[no_mangle]
pub extern "C" fn melon_http_header_line(
    state_json: *const c_char,
    line: *const u8,
    line_len: usize,
    write_state_addr: usize,
    write_state_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if state_json.is_null() {
        return std::ptr::null_mut();
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&cstr(state_json)).unwrap_or(serde_json::Value::Null);
    let mut state = HeaderState::from_json(&parsed);
    let bytes = if line.is_null() || line_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(line, line_len) }
    };
    let write_state: Option<WriteStateFn> = if write_state_addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&write_state_addr) })
    };
    let consumed = feed_header_line(&mut state, bytes, write_state, write_state_ctx);
    let doc = serde_json::json!({"state": state.to_json(), "consumed": consumed});
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_http_strong_etag(value: *const c_char) -> i32 {
    if value.is_null() {
        return 0;
    }
    let bytes = unsafe { CStr::from_ptr(value) }.to_bytes();
    if strong_etag(bytes) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_http_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static WRITTEN: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    unsafe extern "C" fn fake_write_state(path: *const c_char, text: *const c_char, _ctx: *mut std::ffi::c_void) -> i32 {
        WRITTEN.lock().unwrap().push((
            unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string(),
            unsafe { CStr::from_ptr(text) }.to_string_lossy().to_string(),
        ));
        1
    }

    fn fresh_state(offset: u64, maximum: u64) -> HeaderState {
        HeaderState {
            expected_etag: "\"v1\"".into(),
            url: "https://github.com/x/y.apk".into(),
            state_path: "/tmp/state.json".into(),
            offset,
            maximum,
            ..Default::default()
        }
    }

    #[test]
    fn trust_matrix() {
        let hosts = vec![
            "github.com".to_string(),
            "api.github.com".to_string(),
            "objects.githubusercontent.com".to_string(),
        ];
        for url in [
            "https://github.com/x/y",
            "https://api.github.com/repos/a/b",
            "https://objects.githubusercontent.com/x",
            "HTTPS://GitHub.COM/x",
            "https://github.com:443/x",
            "https://github.com./x",
        ] {
            assert!(is_trusted_https_url(url, &hosts).is_ok(), "{url}: {:?}", is_trusted_https_url(url, &hosts));
        }
        assert_eq!(
            is_trusted_https_url("http://github.com/x", &hosts).unwrap_err(),
            "URL must be credential-free HTTPS on port 443"
        );
        assert_eq!(
            is_trusted_https_url("https://github.com:8443/x", &hosts).unwrap_err(),
            "URL must be credential-free HTTPS on port 443"
        );
        assert_eq!(
            is_trusted_https_url("https://user:pass@github.com/x", &hosts).unwrap_err(),
            "URL must be credential-free HTTPS on port 443"
        );
        assert_eq!(
            is_trusted_https_url("https://evil.example.com/x", &hosts).unwrap_err(),
            "URL host is not trusted"
        );
        assert_eq!(
            is_trusted_https_url("github.com/x", &hosts).unwrap_err(),
            "URL is malformed"
        );
        assert_eq!(
            is_trusted_https_url("https://notgithub.com/x", &hosts).unwrap_err(),
            "URL host is not trusted"
        );
        assert_eq!(url_host("https://GitHub.COM:443/x"), "github.com");
        assert_eq!(
            status_failure("request", "https://API.GitHub.com/x", 503),
            "api.github.com request returned status 503"
        );
    }

    #[test]
    fn header_machine_206_resume() {
        WRITTEN.lock().unwrap().clear();
        let mut st = fresh_state(100, 1000);
        assert_eq!(feed_header_line(&mut st, b"HTTP/2 206\r\n", Some(fake_write_state), std::ptr::null_mut()), 12);
        assert_eq!(st.status, 206);
        feed_header_line(&mut st, b"ETag: \"v1\"\r\n", Some(fake_write_state), std::ptr::null_mut());
        assert_eq!(st.etag, "\"v1\"");
        feed_header_line(&mut st, b"Content-Range: bytes 100-999/1000\r\n", Some(fake_write_state), std::ptr::null_mut());
        assert_eq!(feed_header_line(&mut st, b"\r\n", Some(fake_write_state), std::ptr::null_mut()), 2);
        assert!(st.complete && !st.restart && !st.failed);
        assert_eq!(st.total, 1000);
        // Etag mismatch on resume restarts.
        let mut st = fresh_state(100, 1000);
        feed_header_line(&mut st, b"HTTP/1.1 206 OK\r\n", None, std::ptr::null_mut());
        feed_header_line(&mut st, b"ETag: \"other\"\r\n", None, std::ptr::null_mut());
        feed_header_line(&mut st, b"Content-Range: bytes 100-999/1000\r\n", None, std::ptr::null_mut());
        assert_eq!(feed_header_line(&mut st, b"\r\n", None, std::ptr::null_mut()), 0);
        assert!(st.restart);
    }

    #[test]
    fn header_machine_restarts_and_state_write() {
        // 200 with a resume offset restarts.
        let mut st = fresh_state(50, 1000);
        feed_header_line(&mut st, b"HTTP/1.1 200 OK\r\n", None, std::ptr::null_mut());
        assert_eq!(feed_header_line(&mut st, b"\n", None, std::ptr::null_mut()), 0);
        assert!(st.restart);
        // Gzip encoding restarts at offset 0.
        let mut st = fresh_state(0, 1000);
        feed_header_line(&mut st, b"HTTP/1.1 200 OK\r\n", None, std::ptr::null_mut());
        feed_header_line(&mut st, b"Content-Encoding: gzip\r\n", None, std::ptr::null_mut());
        assert_eq!(feed_header_line(&mut st, b"\r\n", None, std::ptr::null_mut()), 0);
        assert!(st.restart);
        // 404 completes without restart.
        let mut st = fresh_state(0, 1000);
        feed_header_line(&mut st, b"HTTP/1.1 404 Not Found\r\n", None, std::ptr::null_mut());
        assert_eq!(feed_header_line(&mut st, b"\r\n", None, std::ptr::null_mut()), 2);
        assert!(st.complete && !st.restart);
        // Strong etag at offset 0 persists resume state.
        WRITTEN.lock().unwrap().clear();
        let mut st = fresh_state(0, 1000);
        feed_header_line(&mut st, b"HTTP/1.1 200 OK\r\n", Some(fake_write_state), std::ptr::null_mut());
        feed_header_line(&mut st, b"ETag: \"strong\"\r\n", Some(fake_write_state), std::ptr::null_mut());
        assert_eq!(feed_header_line(&mut st, b"\r\n", Some(fake_write_state), std::ptr::null_mut()), 2);
        assert!(!st.failed);
        let written = WRITTEN.lock().unwrap().clone();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, "/tmp/state.json");
        assert!(written[0].1.contains("strong"));
        // Weak etag does not persist.
        let mut st = fresh_state(0, 1000);
        WRITTEN.lock().unwrap().clear();
        feed_header_line(&mut st, b"HTTP/1.1 200 OK\r\n", Some(fake_write_state), std::ptr::null_mut());
        feed_header_line(&mut st, b"ETag: W/\"weak\"\r\n", Some(fake_write_state), std::ptr::null_mut());
        feed_header_line(&mut st, b"\r\n", Some(fake_write_state), std::ptr::null_mut());
        assert!(WRITTEN.lock().unwrap().is_empty());
    }

    #[test]
    fn read_range_edges() {
        fn range_ok(range: &str, offset: u64, maximum: u64) -> bool {
            let mut st = fresh_state(offset, maximum);
            st.range = range.to_string();
            read_range(&mut st)
        }
        assert!(range_ok("bytes 0-99/100", 0, 1000));
        assert!(range_ok("bytes 100-999/1000", 100, 1000));
        assert!(!range_ok("bytes 100-999/1000", 0, 1000)); // offset mismatch
        assert!(!range_ok("bytes 0-99/*", 0, 1000));
        assert!(!range_ok("bytes 0-99/1000", 0, 1000)); // end != total-1
        assert!(!range_ok("bytes 0-99/100", 0, 50)); // total > maximum
        assert!(!range_ok("items 0-99/100", 0, 1000));
        assert!(!range_ok("bytes 0-99", 0, 1000));
        assert!(!range_ok("bytes -99/100", 0, 1000));
    }

    #[test]
    fn rate_and_progress_formats() {
        assert_eq!(rate_format(1024 * 1024, 0), "");
        assert_eq!(rate_format(512 * 1024, 1000), " at 512 KiB/s");
        assert_eq!(rate_format(1536 * 1024, 1000), " at 1.5 MiB/s");
        assert_eq!(rate_format(1024 * 1024, 1000), " at 1.0 MiB/s");
        // First report always fires; throttled inside the same second.
        let (msg, reported) = progress_message("Roblox", 0, 10 * 1024 * 1024, 2 * 1024 * 1024, 0, false, 0).unwrap();
        assert_eq!(msg, "Downloading Roblox... 2 MiB / 10 MiB (20%)");
        assert_eq!(reported, 2 * 1024 * 1024);
        assert!(progress_message("Roblox", 0, 0, 1024, 500, true, 0).is_none());
        let (msg, _) = progress_message("Roblox", 1024 * 1024, 0, 1024 * 1024, 2000, true, 1024 * 1024).unwrap();
        assert_eq!(msg, "Downloading Roblox... 2 MiB at 512 KiB/s");
        // Unknown total omits the fraction.
        let (msg, _) = progress_message("Roblox", 0, 0, 5 * 1024 * 1024, 0, false, 0).unwrap();
        assert_eq!(msg, "Downloading Roblox... 5 MiB");
    }

    #[test]
    fn retry_and_describe_tables() {
        for code in [7, 6, 5, 28, 18, 56, 55, 52, 35] {
            assert!(retryable_transport(code), "{code}");
        }
        for code in [3, 60, 47] {
            assert!(!retryable_transport(code), "{code}");
        }
        assert!(retryable_status(408) && retryable_status(500) && retryable_status(503));
        assert!(!retryable_status(404) && !retryable_status(200));
        assert!(redirect_status(301) && redirect_status(308) && !redirect_status(300));
        assert!(describe_curl_failure(6, "Could not resolve host").contains("your DNS could not find"));
        assert!(describe_curl_failure(35, "wrong version number").contains("is not HTTPS"));
        assert!(describe_curl_failure(7, "Failed to connect").contains("may be blocking"));
        assert!(!describe_curl_failure(28, "Operation too slow").contains("may be blocking"));
        assert!(describe_curl_failure(28, "Timeout").contains("may be blocking"));
        assert!(describe_curl_failure(60, "self-signed certificate").contains("may be blocking"));
        assert!(!describe_curl_failure(60, "certificate expired").contains("may be blocking"));
        assert!(describe_curl_failure(35, "Connection reset").contains("may be blocking"));
        assert_eq!(describe_curl_failure(47, "plain"), "plain");
    }
}
