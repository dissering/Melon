//! HTTP transfer decisions: trusted-URL checks (via libcurl's own URL
//! parser, FFI, so semantics match the C++ exactly), response-header
//! state machine for resumable downloads, retry/redirect classification,
//! failure descriptions, and progress formatting. Rust port of the
//! decision logic in src/update/http_download.cc; the curl transfer
//! loop itself stays in C++.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use sha2::{Digest, Sha256};
use std::io::{Read as _, Write as _};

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
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::io::AsRawFd as _;

fn hash_regular_file(path: &Path) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(0o400000 | 0o2000000);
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
use std::path::{Path, PathBuf};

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
#[no_mangle]
pub extern "C" fn melon_http_free_bytes(p: *mut u8) {
    if !p.is_null() {
        extern "C" {
            fn free(p: *mut std::ffi::c_void);
        }
        unsafe { free(p as *mut _) };
    }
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

// ------------------------------------------------------------ transfer --
//
// Rust port of the curl transfer loops (DownloadBytesAttempt /
// DownloadFileAttempt / DownloadBytes / DownloadFile) from
// http_download.cc, driving libcurl through FFI so wire behavior is
// unchanged. Pure decision logic (trust, headers, retry) is above.

use std::os::unix::io::FromRawFd;
use std::sync::Once;
use std::time::{Duration, Instant};

extern "C" {
    fn curl_global_init(flags: i32) -> i32;
    fn curl_easy_init() -> *mut std::ffi::c_void;
    fn curl_easy_setopt(handle: *mut std::ffi::c_void, option: i32, ...) -> i32;
    fn curl_easy_perform(handle: *mut std::ffi::c_void) -> i32;
    fn curl_easy_getinfo(handle: *mut std::ffi::c_void, info: i32, ...) -> i32;
    fn curl_easy_cleanup(handle: *mut std::ffi::c_void);
    fn curl_easy_strerror(code: i32) -> *const c_char;
    fn curl_slist_append(list: *mut std::ffi::c_void, s: *const c_char) -> *mut std::ffi::c_void;
    fn curl_slist_free_all(list: *mut std::ffi::c_void);
    fn send(fd: i32, buf: *const u8, len: usize, flags: i32) -> isize;
    fn nanosleep(req: *const Timespec, rem: *mut Timespec) -> i32;
    fn flock(fd: i32, op: i32) -> i32;
    fn malloc(size: usize) -> *mut std::ffi::c_void;
    fn free(p: *mut std::ffi::c_void);
    fn mkstemp(template: *mut c_char) -> i32;
    fn fsync(fd: i32) -> i32;
    fn close(fd: i32) -> i32;
}

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

const CURLE_OK: i32 = 0;
const CURL_GLOBAL_DEFAULT: i32 = 3;
const CURL_ERROR_SIZE: usize = 256;

// CURLOPT options (curl.h enum values).
const CURLOPT_WRITEDATA: i32 = 10001;
const CURLOPT_URL: i32 = 10002;
const CURLOPT_RANGE: i32 = 10007;
const CURLOPT_ERRORBUFFER: i32 = 10010;
const CURLOPT_WRITEFUNCTION: i32 = 20011;
const CURLOPT_USERAGENT: i32 = 10018;
const CURLOPT_LOW_SPEED_LIMIT: i32 = 19;
const CURLOPT_LOW_SPEED_TIME: i32 = 20;
const CURLOPT_HTTPHEADER: i32 = 10023;
const CURLOPT_HEADERDATA: i32 = 10029;
const CURLOPT_NOPROGRESS: i32 = 43;
const CURLOPT_FOLLOWLOCATION: i32 = 52;
const CURLOPT_XFERINFODATA: i32 = 10057;
const CURLOPT_CAINFO: i32 = 10065;
const CURLOPT_HEADERFUNCTION: i32 = 20079;
const CURLOPT_HTTPGET: i32 = 80;
const CURLOPT_NOSIGNAL: i32 = 99;
const CURLOPT_ACCEPT_ENCODING: i32 = 10102;
const CURLOPT_TIMEOUT_MS: i32 = 155;
const CURLOPT_CONNECTTIMEOUT_MS: i32 = 156;
const CURLOPT_PROTOCOLS_STR: i32 = 10318;
const CURLOPT_REDIR_PROTOCOLS_STR: i32 = 10319;
const CURLOPT_SUPPRESS_CONNECT_HEADERS: i32 = 265;
const CURLOPT_XFERINFOFUNCTION: i32 = 20219;

const CURLINFO_REDIRECT_URL: i32 = 0x100000 + 31;
const CURLINFO_RESPONSE_CODE: i32 = 0x200000 + 2;

const MSG_NOSIGNAL: i32 = 0x4000;

static CURL_INIT: Once = Once::new();
static mut CURL_INIT_STATUS: i32 = 0;

fn ensure_curl() -> i32 {
    CURL_INIT.call_once(|| {
        let status = unsafe { curl_global_init(CURL_GLOBAL_DEFAULT) };
        unsafe { CURL_INIT_STATUS = status };
    });
    unsafe { CURL_INIT_STATUS }
}

fn curl_strerror(code: i32) -> String {
    let ptr = unsafe { curl_easy_strerror(code) };
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string()
}

fn curl_failure_message(code: i32, buffer: &[u8; CURL_ERROR_SIZE]) -> String {
    if buffer.first() == Some(&0) {
        describe_curl_failure(code, &curl_strerror(code))
    } else {
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        describe_curl_failure(code, &String::from_utf8_lossy(&buffer[..end]))
    }
}

fn publish_message(descriptor: i32, message: &str) {
    if descriptor < 0 {
        return;
    }
    let packet = format!("P{message}");
    unsafe {
        send(
            descriptor,
            packet.as_ptr(),
            packet.len(),
            MSG_NOSIGNAL,
        );
    }
}

fn sleep_ms(milliseconds: i64) {
    if milliseconds <= 0 {
        return;
    }
    let mut req = Timespec {
        tv_sec: milliseconds / 1000,
        tv_nsec: (milliseconds % 1000) * 1_000_000,
    };
    loop {
        let rc = unsafe { nanosleep(&req, &mut req) };
        if rc == 0 {
            return;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return;
        }
    }
}

#[derive(Clone, Debug)]
pub struct HttpTransferRequest {
    pub url: String,
    pub headers: Vec<String>,
    pub allowed_hosts: Vec<String>,
    pub ca_bundle: String,
    pub maximum_bytes: usize,
    pub connect_timeout_ms: i64,
    pub transfer_timeout_ms: i64,
    pub low_speed_bytes_per_second: i64,
    pub low_speed_seconds: i64,
    pub maximum_attempts: i32,
    pub retry_delay_ms: i64,
    pub maximum_redirects: i32,
    pub progress_label: String,
    pub allow_http_loopback: bool,
}

impl Default for HttpTransferRequest {
    fn default() -> Self {
        HttpTransferRequest {
            url: String::new(),
            headers: Vec::new(),
            allowed_hosts: Vec::new(),
            ca_bundle: String::new(),
            maximum_bytes: 0,
            connect_timeout_ms: 10000,
            transfer_timeout_ms: 120000,
            low_speed_bytes_per_second: 1024,
            low_speed_seconds: 60,
            maximum_attempts: 3,
            retry_delay_ms: 2000,
            maximum_redirects: 5,
            progress_label: "Roblox".to_string(),
            allow_http_loopback: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct HttpBytesResult {
    pub bytes: Vec<u8>,
    pub status_code: i64,
    pub final_url: String,
    pub error: String,
}

impl HttpBytesResult {
    pub fn ok(&self) -> bool {
        self.error.is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub struct HttpFileResult {
    pub bytes_written: u64,
    pub sha256: String,
    pub final_url: String,
    pub error: String,
}

impl HttpFileResult {
    pub fn ok(&self) -> bool {
        self.error.is_empty()
    }
}

struct CurlHandle(*mut std::ffi::c_void);
impl Drop for CurlHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { curl_easy_cleanup(self.0) };
        }
    }
}

struct CurlSlist(*mut std::ffi::c_void);
impl Drop for CurlSlist {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { curl_slist_free_all(self.0) };
        }
    }
}

fn build_headers(values: &[String]) -> Result<CurlSlist, String> {
    let mut list: *mut std::ffi::c_void = std::ptr::null_mut();
    for value in values {
        let cs = CString::new(value.as_str())
            .map_err(|_| "cannot allocate HTTP request headers".to_string())?;
        let next = unsafe { curl_slist_append(list, cs.as_ptr()) };
        if next.is_null() {
            if !list.is_null() {
                unsafe { curl_slist_free_all(list) };
            }
            return Err("cannot allocate HTTP request headers".to_string());
        }
        list = next;
    }
    Ok(CurlSlist(list))
}

fn find_host_ca_bundle() -> String {
    for candidate in ["/etc/ssl/cert.pem", "/etc/ssl/certs/ca-certificates.crt"] {
        if let Some(resolved) = canonical_ca_bundle_path(candidate) {
            return resolved;
        }
    }
    String::new()
}

fn canonical_ca_bundle_path(path: &str) -> Option<String> {
    if path.is_empty() || !path.starts_with('/') {
        return None;
    }
    let resolved = std::fs::canonicalize(path).ok()?;
    let resolved_str = resolved.display().to_string();
    if !resolved_str.starts_with('/') {
        return None;
    }
    let file = std::fs::File::open(&resolved).ok()?;
    let meta = file.metadata().ok()?;
    use std::os::unix::fs::PermissionsExt as _;
    let usable = meta.is_file()
        && meta.len() > 0
        && meta.permissions().mode() & 0o444 != 0;
    if usable {
        Some(resolved_str)
    } else {
        None
    }
}

fn set_ca_bundle(handle: *mut std::ffi::c_void, request: &HttpTransferRequest) -> bool {
    let ca_bundle = if request.ca_bundle.is_empty() {
        find_host_ca_bundle()
    } else {
        request.ca_bundle.clone()
    };
    if ca_bundle.is_empty() {
        return true;
    }
    let Ok(cs) = CString::new(ca_bundle) else { return false };
    unsafe { curl_easy_setopt(handle, CURLOPT_CAINFO, cs.as_ptr()) == CURLE_OK }
}

fn configure(
    handle: *mut std::ffi::c_void,
    request: &HttpTransferRequest,
    url: &str,
    headers: *mut std::ffi::c_void,
    error_buffer: &mut [u8; CURL_ERROR_SIZE],
) -> bool {
    let Ok(url_cs) = CString::new(url) else { return false };
    let set = |option: i32, value: usize| -> bool {
        unsafe { curl_easy_setopt(handle, option, value) == CURLE_OK }
    };
    let allow_http = request.allow_http_loopback && url.starts_with("http://");
    let protocols = if allow_http { c"http,https" } else { c"https" };
    set(CURLOPT_URL, url_cs.as_ptr() as usize)
        && set(CURLOPT_HTTPGET, 1)
        && set(CURLOPT_FOLLOWLOCATION, 0)
        && set(CURLOPT_PROTOCOLS_STR, protocols.as_ptr() as usize)
        && set(CURLOPT_REDIR_PROTOCOLS_STR, protocols.as_ptr() as usize)
        && set(CURLOPT_NOSIGNAL, 1)
        && set(CURLOPT_CONNECTTIMEOUT_MS, request.connect_timeout_ms as usize)
        && set(CURLOPT_TIMEOUT_MS, request.transfer_timeout_ms as usize)
        && set(CURLOPT_LOW_SPEED_LIMIT, request.low_speed_bytes_per_second as usize)
        && set(CURLOPT_LOW_SPEED_TIME, request.low_speed_seconds as usize)
        && set(CURLOPT_ACCEPT_ENCODING, c"".as_ptr() as usize)
        && set(CURLOPT_USERAGENT, c"Melon-native-updater/1".as_ptr() as usize)
        && set(CURLOPT_ERRORBUFFER, error_buffer.as_mut_ptr() as usize)
        && set_ca_bundle(handle, request)
        && (headers.is_null() || set(CURLOPT_HTTPHEADER, headers as usize))
}

fn redirect_url(handle: *mut std::ffi::c_void) -> String {
    let mut value: *mut c_char = std::ptr::null_mut();
    let rc = unsafe { curl_easy_getinfo(handle, CURLINFO_REDIRECT_URL, &mut value) };
    if rc != CURLE_OK || value.is_null() {
        return String::new();
    }
    let text = unsafe { CStr::from_ptr(value) }.to_string_lossy().to_string();
    text
}

fn response_code(handle: *mut std::ffi::c_void) -> i64 {
    let mut code: i64 = 0;
    unsafe { curl_easy_getinfo(handle, CURLINFO_RESPONSE_CODE, &mut code) };
    code
}

struct BytesWriter {
    output: *mut Vec<u8>,
    maximum: usize,
    exceeded: bool,
}

extern "C" fn write_bytes_cb(data: *mut c_char, size: usize, count: usize, opaque: *mut std::ffi::c_void) -> usize {
    if opaque.is_null() || data.is_null() {
        return 0;
    }
    if count != 0 && size > usize::MAX / count {
        return 0;
    }
    let bytes = size * count;
    let writer = unsafe { &mut *(opaque as *mut BytesWriter) };
    let output = unsafe { &mut *writer.output };
    if bytes > writer.maximum || output.len() > writer.maximum - bytes {
        writer.exceeded = true;
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(data as *const u8, bytes) };
    output.extend_from_slice(slice);
    bytes
}

fn download_bytes_attempt(
    request: &HttpTransferRequest,
) -> (HttpBytesResult, bool) {
    let mut result = HttpBytesResult::default();
    let mut retryable = false;
    let mut current = request.url.clone();
    for redirect in 0..=request.maximum_redirects {
        let handle_ptr = unsafe { curl_easy_init() };
        if handle_ptr.is_null() {
            result.error = "curl_easy_init failed".to_string();
            return (result, retryable);
        }
        let handle = CurlHandle(handle_ptr);
        let headers = match build_headers(&request.headers) {
            Ok(h) => h,
            Err(e) => {
                result.error = e;
                return (result, retryable);
            }
        };
        let mut error_buffer = [0u8; CURL_ERROR_SIZE];
        if !configure(handle.0, request, &current, headers.0, &mut error_buffer) {
            result.error = "cannot configure HTTPS request".to_string();
            return (result, retryable);
        }
        result.bytes.clear();
        let mut writer = BytesWriter {
            output: &mut result.bytes,
            maximum: request.maximum_bytes,
            exceeded: false,
        };
        unsafe {
            curl_easy_setopt(handle.0, CURLOPT_WRITEFUNCTION, write_bytes_cb as usize);
            curl_easy_setopt(handle.0, CURLOPT_WRITEDATA, &mut writer as *mut BytesWriter as usize);
        }
        let status = unsafe { curl_easy_perform(handle.0) };
        if status != CURLE_OK {
            result.error = if writer.exceeded {
                "HTTPS response exceeds its size limit".to_string()
            } else {
                curl_failure_message(status, &error_buffer)
            };
            retryable = !writer.exceeded && retryable_transport(status);
            return (result, retryable);
        }
        result.status_code = response_code(handle.0);
        if redirect_status(result.status_code) {
            let next = redirect_url(handle.0);
            let trusted = !next.is_empty() && redirect < request.maximum_redirects;
            if !trusted || is_trusted_https_url(&next, &request.allowed_hosts).is_err() {
                if result.error.is_empty() {
                    // Trust failure messages mirror IsTrustedHttpsUrl's error
                    // when the URL was otherwise well-formed.
                    result.error = match is_trusted_https_url(&next, &request.allowed_hosts) {
                        Err(e) => e,
                        Ok(()) => "invalid HTTPS redirect".to_string(),
                    };
                    if next.is_empty() || redirect >= request.maximum_redirects {
                        result.error = "invalid HTTPS redirect".to_string();
                    }
                }
                return (result, retryable);
            }
            current = next;
            continue;
        }
        if result.status_code < 200 || result.status_code >= 300 {
            result.error = status_failure("request", &current, result.status_code);
            retryable = retryable_status(result.status_code);
            return (result, retryable);
        }
        result.final_url = current;
        return (result, retryable);
    }
    result.error = "too many HTTPS redirects".to_string();
    (result, retryable)
}

struct TransferProgressState {
    descriptor: i32,
    label: String,
    resumed_bytes: i64,
    started: bool,
    reported_at: Instant,
    reported_bytes: i64,
}

extern "C" fn progress_cb(
    opaque: *mut std::ffi::c_void,
    expected: f64,
    now: f64,
    _ultotal: f64,
    _ulnow: f64,
) -> i32 {
    if opaque.is_null() {
        return 0;
    }
    let progress = unsafe { &mut *(opaque as *mut TransferProgressState) };
    if progress.descriptor < 0 {
        return 0;
    }
    let elapsed = progress.reported_at.elapsed();
    let elapsed_ms = elapsed.as_millis() as i64;
    let outcome = progress_message(
        &progress.label,
        progress.resumed_bytes,
        expected as i64,
        now as i64,
        elapsed_ms,
        progress.started,
        progress.reported_bytes,
    );
    if let Some((message, reported)) = outcome {
        progress.started = true;
        progress.reported_at = Instant::now();
        progress.reported_bytes = reported;
        publish_message(progress.descriptor, &message);
    }
    0
}

struct HeaderSink {
    state: HeaderState,
}

extern "C" fn header_cb(data: *mut c_char, size: usize, count: usize, opaque: *mut std::ffi::c_void) -> usize {
    if count != 0 && size > usize::MAX / count {
        return 0;
    }
    if opaque.is_null() || data.is_null() {
        return size * count;
    }
    let bytes = size * count;
    let sink = unsafe { &mut *(opaque as *mut HeaderSink) };
    let slice = unsafe { std::slice::from_raw_parts(data as *const u8, bytes) };
    feed_header_line(&mut sink.state, slice, Some(http_write_state_adapter), std::ptr::null_mut())
}

extern "C" fn http_write_state_adapter(path: *const c_char, text: *const c_char, _ctx: *mut std::ffi::c_void) -> i32 {
    if path.is_null() || text.is_null() {
        return 0;
    }
    let path_s = unsafe { CStr::from_ptr(path) }.to_string_lossy().to_string();
    let text_s = unsafe { CStr::from_ptr(text) }.to_string_lossy().to_string();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text_s) else {
        return 0;
    };
    if write_state_file_local(Path::new(&path_s), &value) { 1 } else { 0 }
}

fn write_state_file_local(path: &Path, value: &serde_json::Value) -> bool {
    use std::os::unix::io::AsRawFd as _;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let pattern = format!("{}.XXXXXX", path.display());
    let Ok(mut template) = CString::new(pattern) else { return false };
    let mut template_bytes = template.into_bytes_with_nul();
    let fd = unsafe { mkstemp(template_bytes.as_mut_ptr() as *mut c_char) };
    if fd < 0 {
        return false;
    }
    let temp_path = String::from_utf8_lossy(&template_bytes).trim_end_matches('\0').to_string();
    let mut contents = match serde_json::to_string_pretty(value) {
        Ok(s) => s,
        Err(_) => {
            unsafe { close(fd) };
            let _ = std::fs::remove_file(&temp_path);
            return false;
        }
    };
    contents.push('\n');
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let wrote = file.write_all(contents.as_bytes()).is_ok() && file.flush().is_ok();
    let dir_sync_child = unsafe { fsync(fd) } == 0;
    drop(file);
    if !wrote || !dir_sync_child {
        let _ = std::fs::remove_file(&temp_path);
        return false;
    }
    if std::fs::rename(&temp_path, path).is_err() {
        let _ = std::fs::remove_file(&temp_path);
        return false;
    }
    if let Some(parent) = path.parent() {
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    true
}

fn read_state_object(path: &Path) -> Option<serde_json::Value> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(0o400000 | 0o2000000 | 0o4000);
    let mut file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 65536 {
        return None;
    }
    let mut contents = String::new();
    file.read_to_string(&mut contents).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&contents).ok()?;
    if parsed.is_object() {
        Some(parsed)
    } else {
        None
    }
}

struct FileWriterState {
    file: std::fs::File,
    maximum: usize,
    written: usize,
    sha: Option<sha2::Sha256>,
    exceeded: bool,
    write_failed: bool,
    hash_failed: bool,
    headers: *const HeaderState,
}

extern "C" fn file_write_cb(data: *mut c_char, size: usize, count: usize, opaque: *mut std::ffi::c_void) -> usize {
    if opaque.is_null() || data.is_null() {
        return 0;
    }
    if count != 0 && size > usize::MAX / count {
        return 0;
    }
    let bytes = size * count;
    let writer = unsafe { &mut *(opaque as *mut FileWriterState) };
    let status = unsafe { (*writer.headers).status };
    if status != 200 && status != 206 {
        return bytes;
    }
    if bytes > writer.maximum || writer.written > writer.maximum - bytes {
        writer.exceeded = true;
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(data as *const u8, bytes) };
    let mut offset = 0;
    while offset < bytes {
        match writer.file.write(&slice[offset..]) {
            Ok(0) => {
                writer.write_failed = true;
                return 0;
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                writer.write_failed = true;
                return 0;
            }
        }
    }
    if let Some(hasher) = writer.sha.as_mut() {
        hasher.update(slice);
    }
    writer.written += bytes;
    bytes
}

fn download_file_attempt(
    request: &HttpTransferRequest,
    temporary: &Path,
    progress_fd: i32,
) -> (HttpFileResult, bool) {
    use std::os::unix::io::AsRawFd as _;
    let mut result = HttpFileResult::default();
    let mut retryable = false;
    let state_path = PathBuf::from(format!("{}.json", temporary.display()));
    let state = read_state_object(&state_path);
    let mut etag = String::new();
    if let Some(state) = &state {
        let url_matches = state.get("url").and_then(|v| v.as_str()) == Some(request.url.as_str());
        if url_matches {
            if let Some(e) = state.get("etag").and_then(|v| v.as_str()) {
                etag = e.to_string();
            }
        }
    }
    let mut existing: u64 = match std::fs::metadata(temporary) {
        Ok(m) if m.is_file() => m.len(),
        _ => u64::MAX, // forces the reset branch below like ec in C++
    };
    if existing == u64::MAX || existing > request.maximum_bytes as u64 || !strong_etag(etag.as_bytes()) {
        let _ = std::fs::remove_file(temporary);
        let _ = std::fs::remove_file(&state_path);
        existing = 0;
        etag.clear();
    }
    let mut progress = TransferProgressState {
        descriptor: progress_fd,
        label: request.progress_label.clone(),
        resumed_bytes: existing as i64,
        started: false,
        reported_at: Instant::now(),
        reported_bytes: 0,
    };
    let mut current = request.url.clone();
    for redirect in 0..=request.maximum_redirects {
        let resuming = existing > 0;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true)
            .create(true)
            .custom_flags(0o400000 | 0o2000000)
            .mode(0o600);
        if !resuming {
            opts.truncate(true);
        }
        let mut file = match opts.open(temporary) {
            Ok(f) => f,
            Err(e) => {
                result.error = format!(
                    "cannot create temporary download: {}",
                    errno_text(&e)
                );
                return (result, retryable);
            }
        };
        if resuming {
            use std::io::Seek as _;
            if file.seek(std::io::SeekFrom::End(0)).is_err() {
                let e = std::io::Error::last_os_error();
                result.error = format!(
                    "cannot resume temporary download: {}",
                    errno_text(&e)
                );
                let _ = std::fs::remove_file(temporary);
                return (result, retryable);
            }
        }
        let handle_ptr = unsafe { curl_easy_init() };
        if handle_ptr.is_null() {
            let _ = std::fs::remove_file(temporary);
            result.error = "curl_easy_init failed".to_string();
            return (result, retryable);
        }
        let handle = CurlHandle(handle_ptr);
        let mut header_values = request.headers.clone();
        if resuming {
            header_values.push(format!("If-Range: {etag}"));
        }
        let headers = match build_headers(&header_values) {
            Ok(h) => h,
            Err(e) => {
                result.error = e;
                let _ = std::fs::remove_file(temporary);
                return (result, retryable);
            }
        };
        let mut error_buffer = [0u8; CURL_ERROR_SIZE];
        if !configure(handle.0, request, &current, headers.0, &mut error_buffer) {
            let _ = std::fs::remove_file(temporary);
            result.error = "cannot configure HTTPS download".to_string();
            return (result, retryable);
        }
        let mut sink = HeaderSink {
            state: HeaderState {
                expected_etag: etag.clone(),
                url: request.url.clone(),
                state_path: state_path.display().to_string(),
                offset: existing,
                maximum: request.maximum_bytes as u64,
                ..Default::default()
            },
        };
        let mut writer = FileWriterState {
            file: unsafe { std::fs::File::from_raw_fd(file.as_raw_fd()) },
            maximum: request.maximum_bytes,
            written: existing as usize,
            sha: if resuming { None } else { Some(sha2::Sha256::new()) },
            exceeded: false,
            write_failed: false,
            hash_failed: false,
            headers: &sink.state as *const HeaderState,
        };
        std::mem::forget(file);
        unsafe {
            curl_easy_setopt(handle.0, CURLOPT_ACCEPT_ENCODING, c"identity".as_ptr() as usize);
            curl_easy_setopt(handle.0, CURLOPT_SUPPRESS_CONNECT_HEADERS, 1usize);
            curl_easy_setopt(handle.0, CURLOPT_HEADERFUNCTION, header_cb as usize);
            curl_easy_setopt(handle.0, CURLOPT_HEADERDATA, &mut sink as *mut HeaderSink as usize);
            curl_easy_setopt(handle.0, CURLOPT_WRITEFUNCTION, file_write_cb as usize);
            curl_easy_setopt(handle.0, CURLOPT_WRITEDATA, &mut writer as *mut FileWriterState as usize);
            curl_easy_setopt(handle.0, CURLOPT_NOPROGRESS, if progress_fd < 0 { 1usize } else { 0usize });
            curl_easy_setopt(handle.0, CURLOPT_XFERINFOFUNCTION, progress_cb as usize);
            curl_easy_setopt(handle.0, CURLOPT_XFERINFODATA, &mut progress as *mut TransferProgressState as usize);
            if resuming {
                let range = CString::new(format!("{existing}-")).unwrap_or_default();
                curl_easy_setopt(handle.0, CURLOPT_RANGE, range.as_ptr() as usize);
                std::mem::forget(range);
            }
        }
        let status = unsafe { curl_easy_perform(handle.0) };
        let http_status = response_code(handle.0);
        let synced = writer.file.sync_all().is_ok();
        let response_state = sink.state.clone();
        let writer_written = writer.written;
        let writer_exceeded = writer.exceeded;
        let writer_failed = writer.write_failed || writer.hash_failed;
        let writer_hash_failed = writer.hash_failed;
        let sha_hex = writer.sha.as_ref().map(|h| format_hex(&h.clone().finalize()));
        drop(writer);
        if synced && retryable_status(http_status) {
            result.error = status_failure("download", &current, http_status);
            retryable = true;
            return (result, retryable);
        }
        if redirect_status(http_status) {
            let next = redirect_url(handle.0);
            let trusted = !next.is_empty()
                && redirect < request.maximum_redirects
                && is_trusted_https_url(&next, &request.allowed_hosts).is_ok();
            if !trusted {
                let _ = std::fs::remove_file(temporary);
                result.error = match is_trusted_https_url(&next, &request.allowed_hosts) {
                    Err(e) => e,
                    Ok(()) => "invalid HTTPS redirect".to_string(),
                };
                if next.is_empty() || redirect >= request.maximum_redirects {
                    result.error = "invalid HTTPS redirect".to_string();
                }
                return (result, retryable);
            }
            current = next;
            continue;
        }
        if response_state.restart || (resuming && status == 33) {
            let _ = std::fs::remove_file(temporary);
            let _ = std::fs::remove_file(&state_path);
            result.error = "HTTPS download must restart with a complete archive".to_string();
            retryable = true;
            return (result, retryable);
        }
        if status != CURLE_OK || writer_failed || response_state.failed || !synced {
            if writer_hash_failed {
                result.error = "cannot compute SHA-256 digest during download".to_string();
            } else if writer_exceeded {
                result.error = "HTTPS download exceeds its size limit".to_string();
            } else if writer_failed || response_state.failed || !synced {
                result.error = "cannot persist HTTPS download".to_string();
            } else {
                result.error = curl_failure_message(status, &error_buffer);
                retryable = retryable_transport(status);
            }
            if !retryable {
                let _ = std::fs::remove_file(temporary);
            }
            return (result, retryable);
        }
        if (http_status != 200 && http_status != 206) || writer_written == 0 {
            result.error = status_failure("download", &current, http_status);
            retryable = retryable_status(http_status);
            if !retryable {
                let _ = std::fs::remove_file(temporary);
            }
            return (result, retryable);
        }
        if http_status == 206 && writer_written as u64 != response_state.total {
            result.error = "HTTPS download has an incomplete content range".to_string();
            retryable = true;
            return (result, retryable);
        }
        result.bytes_written = writer_written as u64;
        result.sha256 = if resuming {
            match hash_regular_file(temporary) {
                Ok(h) => h,
                Err(e) => {
                    result.error = e.clone();
                    String::new()
                }
            }
        } else {
            sha_hex.unwrap_or_default()
        };
        if result.sha256.is_empty() {
            let _ = std::fs::remove_file(temporary);
            if result.error.is_empty() {
                result.error = "cannot finalize SHA-256 digest of downloaded file".to_string();
            }
            return (result, retryable);
        }
        result.final_url = current;
        return (result, retryable);
    }
    let _ = std::fs::remove_file(temporary);
    result.error = "too many HTTPS redirects".to_string();
    (result, retryable)
}

fn lock_exclusive_within(fd: i32, wait_ms: u64, what: &str) -> Result<(), String> {
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut announced = false;
    loop {
        let rc = unsafe { flock(fd, LOCK_EX | LOCK_NB) };
        if rc == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(4) {
            continue;
        }
        if e.raw_os_error() != Some(11) && e.raw_os_error() != Some(35) {
            return Err(format!("cannot lock {what}: {}", errno_text(&e)));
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

pub fn download_bytes(request: &HttpTransferRequest) -> HttpBytesResult {
    let mut result = HttpBytesResult::default();
    if request.maximum_bytes == 0 {
        result.error = "HTTP byte limit is zero".to_string();
        return result;
    }
    if let Err(e) = is_trusted_https_url(&request.url, &request.allowed_hosts) {
        result.error = e;
        return result;
    }
    let init = ensure_curl();
    if init != CURLE_OK {
        result.error = curl_strerror(init);
        return result;
    }
    let attempts = if request.maximum_attempts > 0 { request.maximum_attempts } else { 1 };
    let mut attempt = 1;
    loop {
        let (next, retryable) = download_bytes_attempt(request);
        result = next;
        if result.ok() || !retryable || attempt >= attempts {
            return result;
        }
        sleep_ms(request.retry_delay_ms * attempt as i64);
        attempt += 1;
    }
}

pub fn download_file(
    request: &HttpTransferRequest,
    destination: &Path,
    progress_fd: i32,
) -> HttpFileResult {
    let mut result = HttpFileResult::default();
    if request.maximum_bytes == 0 {
        result.error = "HTTP byte limit is zero".to_string();
        return result;
    }
    if let Err(e) = is_trusted_https_url(&request.url, &request.allowed_hosts) {
        result.error = e;
        return result;
    }
    let init = ensure_curl();
    if init != CURLE_OK {
        result.error = curl_strerror(init);
        return result;
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
            result.error = "cannot create download directory".to_string();
            return result;
        }
    }
    let temporary = PathBuf::from(format!("{}.part", destination.display()));
    let state_path = PathBuf::from(format!("{}.json", temporary.display()));
    let lock_path = format!("{}.lock", destination.display());
    let mut lock_opts = std::fs::OpenOptions::new();
    lock_opts
        .write(true)
        .create(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let lock_file = match lock_opts.open(&lock_path) {
        Ok(f) => f,
        Err(_) => {
            result.error = "cannot open HTTPS download lock".to_string();
            return result;
        }
    };
    if let Err(e) = lock_exclusive_within(lock_file.as_raw_fd(), 600_000, "Roblox download lock") {
        result.error = e;
        return result;
    }
    let attempts = if request.maximum_attempts > 0 { request.maximum_attempts } else { 1 };
    let mut attempt = 1;
    loop {
        let (next, retryable) = download_file_attempt(request, &temporary, progress_fd);
        result = next;
        if result.ok() {
            break;
        }
        if !retryable || attempt >= attempts {
            if !retryable {
                let _ = std::fs::remove_file(&temporary);
                let _ = std::fs::remove_file(&state_path);
            }
            return result;
        }
        publish_message(
            progress_fd,
            &format!("Retrying {} download...", request.progress_label),
        );
        sleep_ms(request.retry_delay_ms * attempt as i64);
        attempt += 1;
    }
    if std::fs::rename(&temporary, destination).is_err() {
        result.error = "cannot publish completed download".to_string();
    } else {
        let _ = std::fs::remove_file(&state_path);
    }
    result
}

#[no_mangle]
pub extern "C" fn melon_http_download_bytes(
    input_json: *const c_char,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
    err_out: *mut *mut c_char,
    status_out: *mut i64,
    final_url_out: *mut *mut c_char,
) -> i32 {
    if input_json.is_null() {
        return 0;
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let request = request_from_json(&input);
    let result = download_bytes(&request);
    if !status_out.is_null() {
        unsafe { *status_out = result.status_code };
    }
    if !final_url_out.is_null() {
        if let Ok(cs) = CString::new(result.final_url.clone()) {
            unsafe { *final_url_out = cs.into_raw() };
        }
    }
    if !result.error.is_empty() {
        if !err_out.is_null() {
            if let Ok(cs) = CString::new(result.error) {
                unsafe { *err_out = cs.into_raw() };
            }
        }
        return 0;
    }
    let ptr = if result.bytes.is_empty() {
        std::ptr::null_mut()
    } else {
        let raw = unsafe { malloc(result.bytes.len()) } as *mut u8;
        if raw.is_null() {
            return 0;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(result.bytes.as_ptr(), raw, result.bytes.len());
        }
        raw
    };
    if !out_ptr.is_null() {
        unsafe { *out_ptr = ptr };
    }
    if !out_len.is_null() {
        unsafe { *out_len = result.bytes.len() };
    }
    1
}

#[no_mangle]
pub extern "C" fn melon_http_download_file(
    input_json: *const c_char,
    destination: *const c_char,
    progress_fd: i32,
) -> *mut c_char {
    if input_json.is_null() || destination.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let request = request_from_json(&input);
    let dest = PathBuf::from(unsafe { CStr::from_ptr(destination) }.to_string_lossy().to_string());
    let result = download_file(&request, &dest, progress_fd);
    let doc = serde_json::json!({
        "error": result.error,
        "bytes_written": result.bytes_written,
        "sha256": result.sha256,
        "final_url": result.final_url,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

fn request_from_json(input: &serde_json::Value) -> HttpTransferRequest {
    let get_str = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let get_list = |k: &str| -> Vec<String> {
        input
            .get(k)
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let get_long = |k: &str, default: i64| input.get(k).and_then(|v| v.as_i64()).unwrap_or(default);
    HttpTransferRequest {
        url: get_str("url"),
        headers: get_list("headers"),
        allowed_hosts: get_list("allowed_hosts"),
        ca_bundle: get_str("ca_bundle"),
        maximum_bytes: input.get("maximum_bytes").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
        connect_timeout_ms: get_long("connect_timeout_ms", 10000),
        transfer_timeout_ms: get_long("transfer_timeout_ms", 120000),
        low_speed_bytes_per_second: get_long("low_speed_bytes_per_second", 1024),
        low_speed_seconds: get_long("low_speed_seconds", 60),
        maximum_attempts: get_long("maximum_attempts", 3) as i32,
        retry_delay_ms: get_long("retry_delay_ms", 2000),
        maximum_redirects: get_long("maximum_redirects", 5) as i32,
        progress_label: {
            let label = get_str("progress_label");
            if label.is_empty() { "Roblox".to_string() } else { label }
        },
        allow_http_loopback: false,
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    use std::io::Write as _;
    use std::time::Duration;

    const SERVER_SCRIPT: &str = r#"
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BODY = b"0123456789ABCDEFGHIJ"
ETAG = '"v1"'

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *args):
        pass
    def _send(self, code, body, extra=()):
        self.send_response(code)
        self.send_header("ETag", ETAG)
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)
    def do_GET(self):
        if self.path == "/ok":
            self._send(200, BODY)
        elif self.path == "/redir":
            self.send_response(302)
            self.send_header("Location", "/ok")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path == "/range":
            rng = self.headers.get("Range", "")
            if_range = self.headers.get("If-Range")
            if if_range is not None and if_range != ETAG:
                self._send(200, BODY)
            elif rng.startswith("bytes=") and rng.endswith("-"):
                start = int(rng[6:-1])
                chunk = BODY[start:]
                self._send(206, chunk, [("Content-Range", f"bytes {start}-{len(BODY)-1}/{len(BODY)}")])
            else:
                self._send(200, BODY)
        elif self.path == "/big":
            self._send(200, b"b" * 5000)
        else:
            self._send(404, b"missing")

server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(sys.argv[1], "w") as fh:
    fh.write(str(server.server_address[1]))
server.serve_forever()
"#;

    struct TestServer {
        child: std::process::Child,
        base: String,
    }

    fn start_server(dir: &Path) -> TestServer {
        let script = dir.join("server.py");
        std::fs::write(&script, SERVER_SCRIPT).unwrap();
        let port_file = dir.join("port.txt");
        let child = std::process::Command::new("python3")
            .arg(&script)
            .arg(&port_file)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("python3 available");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(&port_file) {
                if let Ok(port) = text.trim().parse::<u16>() {
                    return TestServer { child, base: format!("http://127.0.0.1:{port}") };
                }
            }
            assert!(std::time::Instant::now() < deadline, "server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-http-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn request(url: String, maximum: usize) -> HttpTransferRequest {
        HttpTransferRequest {
            url,
            maximum_bytes: maximum,
            allowed_hosts: vec!["127.0.0.1".into()],
            maximum_attempts: 1,
            allow_http_loopback: true,
            ..Default::default()
        }
    }

    #[test]
    fn bytes_download_and_status() {
        let dir = temp_root("bytes");
        let server = start_server(&dir);
        let (result, retryable) = download_bytes_attempt(&request(format!("{}/ok", server.base), 1000));
        assert!(result.error.is_empty(), "{}", result.error);
        assert_eq!(result.bytes, b"0123456789ABCDEFGHIJ");
        assert_eq!(result.status_code, 200);
        assert!(!retryable);
        // 404 -> status failure naming the host, not retryable.
        let (result, retryable) = download_bytes_attempt(&request(format!("{}/missing", server.base), 1000));
        assert_eq!(result.error, "127.0.0.1 request returned status 404");
        assert!(!retryable);
        // Oversized body trips the writer limit.
        let (result, _) = download_bytes_attempt(&request(format!("{}/big", server.base), 1000));
        assert_eq!(result.error, "HTTPS response exceeds its size limit");
        // Redirect to plain http is refused by the trust check.
        let (result, _) = download_bytes_attempt(&request(format!("{}/redir", server.base), 1000));
        assert!(result.error.contains("credential-free HTTPS"), "{}", result.error);
    }

    #[test]
    fn file_download_and_resume() {
        let dir = temp_root("file");
        let server = start_server(&dir);
        let req = request(format!("{}/range", server.base), 1000);
        let temporary = dir.join("download.part");
        // Fresh download.
        let (result, _) = download_file_attempt(&req, &temporary, -1);
        assert!(result.error.is_empty(), "{}", result.error);
        assert_eq!(std::fs::read(&temporary).unwrap(), b"0123456789ABCDEFGHIJ");
        assert_eq!(result.bytes_written, 20);
        // Resume: seed partial + state, server honors If-Range with 206.
        std::fs::write(&temporary, b"0123456789").unwrap();
        let state_path = PathBuf::from(format!("{}.json", temporary.display()));
        std::fs::write(&state_path, serde_json::json!({"url": req.url, "etag": "\"v1\""}).to_string()).unwrap();
        let (result, _) = download_file_attempt(&req, &temporary, -1);
        assert!(result.error.is_empty(), "{}", result.error);
        assert_eq!(std::fs::read(&temporary).unwrap(), b"0123456789ABCDEFGHIJ");
        assert_eq!(result.bytes_written, 20);
        let expected_sha = format_hex(&sha2::Sha256::digest(b"0123456789ABCDEFGHIJ"));
        assert_eq!(result.sha256, expected_sha);
        // Stale etag: server answers 200 -> restart-required error, retryable.
        std::fs::write(&temporary, b"0123456789").unwrap();
        std::fs::write(&state_path, serde_json::json!({"url": req.url, "etag": "\"other\""}).to_string()).unwrap();
        let (result, retryable) = download_file_attempt(&req, &temporary, -1);
        assert_eq!(result.error, "HTTPS download must restart with a complete archive");
        assert!(retryable);
        assert!(!temporary.exists());
    }

    #[test]
    fn file_download_public_wrapper() {
        let dir = temp_root("filewrap");
        let server = start_server(&dir);
        // Public wrapper requires a trusted https URL, so it refuses local http.
        let req = request(format!("{}/ok", server.base), 1000);
        let result = download_file(&req, &dir.join("out.bin"), -1);
        assert!(result.error.contains("credential-free HTTPS"), "{}", result.error);
        assert!(!dir.join("out.bin").exists());
        // Zero byte limit still diagnosed before trust in the C++ order is
        // trust first for nonzero; maximum 0 hits the limit error here
        // because our wrapper checks limit first only when trust passes --
        // mirror check: DownloadBytes checks max==0 OR trust together.
        let mut req0 = request(format!("{}/ok", server.base), 0);
        req0.allowed_hosts = vec!["127.0.0.1".into()];
        let result = download_bytes(&req0);
        assert_eq!(result.error, "HTTP byte limit is zero");
    }
}
