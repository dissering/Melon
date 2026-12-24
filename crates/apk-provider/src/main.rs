// Copyright 2026 Melon Project Authors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0

//! Download an architecture-specific APK from APKPure.
//!
//! Rust port of `scripts/apk_providers/direct_apkpure.py`, preserving its
//! CLI, stdout/stderr messages and exit codes.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use reqwest::header::{HeaderMap, HeaderValue, LOCATION};
use reqwest::{StatusCode, Url};

const API_URL: &str = "https://api.pureapk.com/m/v3/cms/app_version";
const API_X_CV: &str = "3172501";
const API_X_SV: &str = "29";
const API_X_GP: &str = "1";
const USER_AGENT: &str = "Melon-direct-apkpure/1";

const ALLOWED_ARCHITECTURES: [&str; 5] = ["arm64-v8a", "armeabi", "armeabi-v7a", "x86", "x86_64"];
/// APKPure's architecture-filtered index occasionally omits an older XAPK even
/// though that archive contains the requested split. Exact-version discovery
/// may therefore use the broad index; the staging validator still rejects an
/// archive that does not actually contain x86_64.
const DISCOVERY_ARCHITECTURES: &str = "arm64-v8a,armeabi-v7a,armeabi,x86,x86_64";

const MAX_METADATA_BYTES: u64 = 4 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;
const CONNECT_TIMEOUT_SECONDS: u64 = 10;
const READ_TIMEOUT_SECONDS: u64 = 60;
const MAX_REDIRECTS: usize = 5;
const MAX_EXACT_VERSION_CANDIDATES: usize = 4;
const MAX_RETRIES: usize = 2;

/// A provider error, reported as `direct APKPure provider: {message}` with
/// exit code 1 (mirroring `ProviderError` in the Python original).
type ProviderResult<T> = Result<T, String>;

// ---------------------------------------------------------------------------
// Pure helpers: validation patterns (Python `re` fullmatch equivalents)
// ---------------------------------------------------------------------------

fn is_valid_package(package: &str) -> bool {
    !package.is_empty()
        && package
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

fn is_valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-')
        })
}

fn is_allowed_architecture(architecture: &str) -> bool {
    ALLOWED_ARCHITECTURES.contains(&architecture)
}

/// Bytes in Python's lookbehind class `[0-9A-Za-z.+_-]`.
fn is_version_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'_' | b'-')
}

/// Bytes in a version segment `[0-9A-Za-z+_-]`.
fn is_version_segment_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'_' | b'-')
}

/// Bytes in the download-URL class `[-A-Za-z0-9@:%._+~#=?&/()]`.
fn is_download_url_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'@' | b':' | b'%' | b'.' | b'_' | b'+' | b'~' | b'#' | b'=' | b'?' | b'&'
                | b'/' | b'(' | b')'
        )
}

// ---------------------------------------------------------------------------
// Pure helpers: hosts and URLs
// ---------------------------------------------------------------------------

fn normalize_host(hostname: &str) -> String {
    hostname.trim_end_matches('.').to_ascii_lowercase()
}

fn is_allowed_download_host(hostname: &str) -> bool {
    let hostname = normalize_host(hostname);
    hostname == "pureapk.com"
        || hostname == "apkpure.com"
        || hostname == "winudf.com"
        || hostname.ends_with(".pureapk.com")
        || hostname.ends_with(".apkpure.com")
        || hostname.ends_with(".winudf.com")
}

fn is_allowed_metadata_host(hostname: &str) -> bool {
    normalize_host(hostname) == "api.pureapk.com"
}

/// Split a URL the way `urllib.parse.urlsplit` does for the fields the
/// Python provider inspects: (lowercased scheme, lowercased hostname).
fn url_scheme_and_host(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority_end = rest
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return None;
    }
    // Strip any userinfo, then any port (bracketed IPv6 hosts won't be on
    // the allowlist either way).
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    if host.is_empty() {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), host.to_ascii_lowercase()))
}

fn metadata_url(package: &str) -> Url {
    let mut url = Url::parse(API_URL).expect("API_URL is a valid URL");
    url.query_pairs_mut().append_pair("hl", "en-US");
    url.query_pairs_mut().append_pair("package_name", package);
    url
}

fn validate_trusted_url(url: &Url, metadata_request: bool) -> ProviderResult<()> {
    let allowed_host = if metadata_request {
        url.host_str().is_some_and(is_allowed_metadata_host)
    } else {
        url.host_str().is_some_and(is_allowed_download_host)
    };
    let port_ok = matches!(url.port(), None | Some(443));
    if url.scheme() != "https"
        || !allowed_host
        || !url.username().is_empty()
        || url.password().is_some()
        || !port_ok
    {
        let kind = if metadata_request {
            "metadata"
        } else {
            "download"
        };
        return Err(format!(
            "APKPure redirected {kind} to an untrusted host"
        ));
    }
    Ok(())
}

fn parse_content_length_value(value: &str, limit: u64) -> ProviderResult<()> {
    let trimmed = value.trim();
    match trimmed.parse::<i64>() {
        Ok(length) => {
            if length < 0 || length as u64 > limit {
                Err(format!("download exceeds {limit} bytes"))
            } else {
                Ok(())
            }
        }
        Err(_) => {
            // Python ints are unbounded: a syntactically valid integer that
            // overflows i64 is still either negative or above any limit.
            let unsigned = trimmed
                .strip_prefix('+')
                .or_else(|| trimmed.strip_prefix('-'))
                .unwrap_or(trimmed);
            if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
                Err(format!("download exceeds {limit} bytes"))
            } else {
                Err("server returned an invalid Content-Length".to_string())
            }
        }
    }
}

fn checked_content_length(headers: &HeaderMap, limit: u64) -> ProviderResult<()> {
    let Some(value) = headers.get(reqwest::header::CONTENT_LENGTH) else {
        return Ok(());
    };
    let value = value
        .to_str()
        .map_err(|_| "server returned an invalid Content-Length".to_string())?;
    parse_content_length_value(value, limit)
}

fn raise_for_status(status: StatusCode, url: &Url) -> ProviderResult<()> {
    let code = status.as_u16();
    let kind = if (400..500).contains(&code) {
        "Client"
    } else if (500..600).contains(&code) {
        "Server"
    } else {
        return Ok(());
    };
    let reason = status.canonical_reason().unwrap_or("");
    Err(format!("{code} {kind} Error: {reason} for url: {url}"))
}

fn is_retryable_status(code: u16) -> bool {
    matches!(code, 429 | 500 | 502 | 503 | 504)
}

fn is_redirect_status(code: u16) -> bool {
    matches!(code, 301 | 302 | 303 | 307 | 308)
}

fn retry_delay(retry_index: usize) -> Duration {
    // urllib3 Retry(backoff_factor=0.5): 0.5s, then 1s.
    Duration::from_secs_f64(0.5 * (1u64 << retry_index) as f64)
}

fn destination_filename(
    package: &str,
    version_component: &str,
    architecture: &str,
    candidate_count: usize,
    candidate_index: usize,
    extension: &str,
) -> String {
    let candidate_component = if candidate_count > 1 {
        format!("@candidate-{candidate_index:02}")
    } else {
        String::new()
    };
    format!("{package}@{version_component}@{architecture}{candidate_component}{extension}")
}

fn is_zip_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes,
        [b'P', b'K', 0x03, 0x04] | [b'P', b'K', 0x05, 0x06] | [b'P', b'K', 0x07, 0x08]
    )
}

fn json_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            c if (c as u32) < 0x20 => escaped.push_str(&format!("\\u{:04x}", c as u32)),
            c => escaped.push(c),
        }
    }
    escaped
}

fn format_latest_json(version_name: &str, version_code: u64) -> String {
    format!(
        "{{\"latest_version_code\":{},\"latest_version_name\":\"{}\"}}",
        version_code,
        json_escape(version_name)
    )
}

// ---------------------------------------------------------------------------
// Pure helpers: APKPure metadata parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct VersionMarker {
    start: usize,
    /// Index of the trailing ':'.
    colon: usize,
    version: String,
}

/// Equivalent to `VERSION_MARKER_PATTERN.finditer`:
/// `(?<![0-9A-Za-z.+_-])([0-9]+(?:\.[0-9A-Za-z+_-]+)+):`
fn find_version_markers(metadata: &[u8]) -> Vec<VersionMarker> {
    let mut markers = Vec::new();
    let mut index = 0;
    while index < metadata.len() {
        if !metadata[index].is_ascii_digit()
            || (index > 0 && is_version_character(metadata[index - 1]))
        {
            index += 1;
            continue;
        }
        let start = index;
        let mut end = index;
        while end < metadata.len() && metadata[end].is_ascii_digit() {
            end += 1;
        }
        let mut groups = 0;
        while end < metadata.len()
            && metadata[end] == b'.'
            && end + 1 < metadata.len()
            && is_version_segment_character(metadata[end + 1])
        {
            end += 1;
            while end < metadata.len() && is_version_segment_character(metadata[end]) {
                end += 1;
            }
            groups += 1;
        }
        if groups > 0 && end < metadata.len() && metadata[end] == b':' {
            markers.push(VersionMarker {
                start,
                colon: end,
                // Marker bytes are ASCII by construction.
                version: String::from_utf8_lossy(&metadata[start..end]).into_owned(),
            });
            index = end + 1;
        } else {
            index = start + 1;
        }
    }
    markers
}

fn has_version_record(metadata: &[u8], version: &str) -> bool {
    let mut needle = version.as_bytes().to_vec();
    needle.push(b':');
    if needle.is_empty() || needle.len() > metadata.len() {
        return false;
    }
    (0..=metadata.len() - needle.len()).any(|start| {
        metadata[start..start + needle.len()] == needle[..]
            && (start == 0 || !is_version_character(metadata[start - 1]))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DownloadMatch {
    url_start: usize,
    url_end: usize,
    is_xapk: bool,
}

/// Equivalent to searching
/// `DOWNLOAD_PATTERN = rb"(X?APKJ)..(https?://[-A-Za-z0-9@:%._+~#=?&/()]+)"`
/// within `metadata[range]`. `.` does not match `\n`.
fn find_download_match(metadata: &[u8], range_start: usize, range_end: usize) -> Option<DownloadMatch> {
    let range_end = range_end.min(metadata.len());
    let mut index = range_start;
    while index < range_end {
        let (marker_len, is_xapk) = if metadata[index..range_end].starts_with(b"XAPKJ") {
            (5, true)
        } else if metadata[index..range_end].starts_with(b"APKJ") {
            (4, false)
        } else {
            index += 1;
            continue;
        };
        let url_start = index + marker_len + 2;
        if url_start > range_end
            || metadata[index + marker_len] == b'\n'
            || metadata[index + marker_len + 1] == b'\n'
        {
            index += 1;
            continue;
        }
        let scheme_len = if metadata[url_start..range_end].starts_with(b"https://") {
            8
        } else if metadata[url_start..range_end].starts_with(b"http://") {
            7
        } else {
            index += 1;
            continue;
        };
        let host_start = url_start + scheme_len;
        let mut url_end = host_start;
        while url_end < range_end && is_download_url_character(metadata[url_end]) {
            url_end += 1;
        }
        if url_end == host_start {
            index += 1;
            continue;
        }
        return Some(DownloadMatch {
            url_start,
            url_end,
            is_xapk,
        });
    }
    None
}

fn validated_download(metadata: &[u8], found: &DownloadMatch) -> ProviderResult<(String, String)> {
    let download_url = std::str::from_utf8(&metadata[found.url_start..found.url_end])
        .map_err(|_| "APKPure returned a malformed download URL".to_string())?;
    let trusted = url_scheme_and_host(download_url).is_some_and(|(scheme, host)| {
        scheme == "https" && is_allowed_download_host(&host)
    });
    if !trusted {
        return Err("APKPure returned an untrusted download URL".to_string());
    }
    let extension = if found.is_xapk { ".xapk" } else { ".apk" };
    Ok((download_url.to_string(), extension.to_string()))
}

fn find_exact_downloads(metadata: &[u8], version: &str) -> ProviderResult<Vec<(String, String)>> {
    let markers = find_version_markers(metadata);
    let matching: Vec<usize> = markers
        .iter()
        .enumerate()
        .filter(|(_, marker)| marker.version == version)
        .map(|(index, _)| index)
        .collect();
    if matching.is_empty() {
        return Err(format!(
            "APKPure does not offer requested version {version}"
        ));
    }

    let mut candidates: Vec<(String, String)> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    for index in matching {
        let marker = &markers[index];
        let record_end = markers
            .get(index + 1)
            .map(|next| next.start)
            .unwrap_or(metadata.len());
        let Some(found) = find_download_match(metadata, marker.colon + 1, record_end) else {
            continue;
        };
        let candidate = validated_download(metadata, &found)?;
        if seen_urls.insert(candidate.0.clone()) {
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        return Err(format!(
            "APKPure metadata contains no download URL for version {version}"
        ));
    }
    if candidates.len() > MAX_EXACT_VERSION_CANDIDATES {
        return Err("APKPure returned too many exact-version candidates".to_string());
    }
    Ok(candidates)
}

fn find_download(metadata: &[u8]) -> ProviderResult<(String, String)> {
    let Some(found) = find_download_match(metadata, 0, metadata.len()) else {
        return Err("APKPure metadata contains no matching download URL".to_string());
    };
    validated_download(metadata, &found)
}

/// Equivalent to searching
/// `rb"\x2a(?P<code_length>[\x01-\x7f])(?P<code>[0-9]+)\x32(?P<name_length>[\x01-\x7f])$"`
/// in `prefix`, including regex backtracking: the digit run is tried longest
/// first (note `\x32` is `'2'`, itself a digit).
fn find_version_code_in_prefix(prefix: &[u8]) -> Option<(u8, std::ops::Range<usize>, u8)> {
    for start in 0..prefix.len() {
        if prefix[start] != 0x2a || start + 1 >= prefix.len() {
            continue;
        }
        let code_length = prefix[start + 1];
        if !(0x01..=0x7f).contains(&code_length) {
            continue;
        }
        let digit_start = start + 2;
        let mut digit_end = digit_start;
        while digit_end < prefix.len() && prefix[digit_end].is_ascii_digit() {
            digit_end += 1;
        }
        for run_end in (digit_start + 1..=digit_end).rev() {
            if run_end >= prefix.len() || prefix[run_end] != 0x32 || run_end + 1 >= prefix.len() {
                continue;
            }
            let name_length = prefix[run_end + 1];
            if !(0x01..=0x7f).contains(&name_length) {
                continue;
            }
            let after = run_end + 2;
            // `$` matches at the end, or just before a trailing newline.
            if after == prefix.len()
                || (after + 1 == prefix.len() && prefix[prefix.len() - 1] == b'\n')
            {
                return Some((code_length, digit_start..run_end, name_length));
            }
        }
    }
    None
}

fn latest_version_identity(metadata: &[u8]) -> ProviderResult<(String, u64)> {
    let markers = find_version_markers(metadata);
    let Some(marker) = markers.first() else {
        return Err("APKPure metadata contains no version identity".to_string());
    };
    let prefix_start = marker.start.saturating_sub(128);
    let prefix = &metadata[prefix_start..marker.start];
    let Some((code_length, code_range, name_length)) = find_version_code_in_prefix(prefix)
    else {
        return Err("APKPure metadata contains no version code".to_string());
    };
    let version_bytes = &metadata[marker.start..marker.colon];
    if code_length as usize != code_range.len() {
        return Err("APKPure metadata contains a malformed version code".to_string());
    }
    if name_length as usize != version_bytes.len() {
        return Err("APKPure metadata contains a malformed version name".to_string());
    }
    let version_name = std::str::from_utf8(version_bytes)
        .map_err(|_| "APKPure metadata contains a malformed version identity".to_string())?
        .to_string();
    let code_bytes = &prefix[code_range];
    let version_code: u64 = std::str::from_utf8(code_bytes)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| "APKPure metadata contains a malformed version identity".to_string())?;
    if version_code == 0 {
        return Err("APKPure metadata contains an invalid version code".to_string());
    }
    Ok((version_name, version_code))
}

// ---------------------------------------------------------------------------
// HTTP plumbing (manual redirects + retries, mirroring the Python session)
// ---------------------------------------------------------------------------

fn build_client() -> ProviderResult<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECONDS))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|error| error.to_string())
}

fn send_with_retries(client: &Client, url: &Url, headers: &HeaderMap) -> Result<Response, String> {
    for attempt in 0..=MAX_RETRIES {
        // reqwest's blocking timeout bounds both the wait for response
        // headers and each individual body read, matching Python's
        // (connect=10s, read=60s) request timeouts.
        match client
            .get(url.clone())
            .headers(headers.clone())
            .timeout(Duration::from_secs(READ_TIMEOUT_SECONDS))
            .send()
        {
            Ok(response) => {
                if is_retryable_status(response.status().as_u16()) && attempt < MAX_RETRIES {
                    std::thread::sleep(retry_delay(attempt));
                    continue;
                }
                return Ok(response);
            }
            Err(error) => {
                if attempt < MAX_RETRIES {
                    std::thread::sleep(retry_delay(attempt));
                    continue;
                }
                return Err(error.to_string());
            }
        }
    }
    unreachable!("retry loop always returns")
}

fn wrap_transport_error(metadata_request: bool, error: String) -> String {
    if metadata_request {
        format!("APKPure metadata request failed: {error}")
    } else {
        format!("APKPure download failed: {error}")
    }
}

fn get_with_trusted_redirects(
    client: &Client,
    initial_url: Url,
    metadata_request: bool,
    headers: HeaderMap,
) -> ProviderResult<Response> {
    let mut current_url = initial_url;
    for redirect_count in 0..=MAX_REDIRECTS {
        validate_trusted_url(&current_url, metadata_request)?;
        let response = send_with_retries(client, &current_url, &headers)
            .map_err(|error| wrap_transport_error(metadata_request, error))?;
        if !is_redirect_status(response.status().as_u16()) {
            return Ok(response);
        }
        let location = response
            .headers()
            .get(LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        drop(response);
        let Some(location) = location.filter(|location| !location.is_empty()) else {
            return Err("APKPure returned a redirect without Location".to_string());
        };
        if redirect_count == MAX_REDIRECTS {
            return Err("APKPure returned too many redirects".to_string());
        }
        current_url = current_url
            .join(&location)
            .map_err(|_| "APKPure returned a malformed redirect URL".to_string())?;
    }
    Err("APKPure returned too many redirects".to_string())
}

fn fetch_metadata(client: &Client, package: &str, architecture: &str) -> ProviderResult<Vec<u8>> {
    let mut headers = HeaderMap::new();
    headers.insert("x-cv", HeaderValue::from_static(API_X_CV));
    headers.insert("x-sv", HeaderValue::from_static(API_X_SV));
    headers.insert("x-gp", HeaderValue::from_static(API_X_GP));
    headers.insert(
        "x-abis",
        HeaderValue::from_str(architecture)
            .map_err(|error| format!("APKPure metadata request failed: {error}"))?,
    );
    let mut response =
        get_with_trusted_redirects(client, metadata_url(package), true, headers)?;
    raise_for_status(response.status(), response.url())
        .map_err(|error| format!("APKPure metadata request failed: {error}"))?;
    checked_content_length(response.headers(), MAX_METADATA_BYTES)?;
    let mut body: Vec<u8> = Vec::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| format!("APKPure metadata request failed: {error}"))?;
        if read == 0 {
            break;
        }
        if body.len() as u64 + read as u64 > MAX_METADATA_BYTES {
            return Err(format!(
                "APKPure metadata exceeds {MAX_METADATA_BYTES} bytes"
            ));
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Ok(body)
}

fn download_to_temporary(
    client: &Client,
    download_url: &str,
    temporary: &Path,
    destination: &Path,
) -> ProviderResult<()> {
    let url = Url::parse(download_url)
        .map_err(|_| "APKPure returned a malformed redirect URL".to_string())?;
    let mut response = get_with_trusted_redirects(client, url, false, HeaderMap::new())?;
    raise_for_status(response.status(), response.url())
        .map_err(|error| format!("APKPure download failed: {error}"))?;
    checked_content_length(response.headers(), MAX_DOWNLOAD_BYTES)?;

    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)
        .map_err(|error| error.to_string())?;
    let mut written: u64 = 0;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| format!("APKPure download failed: {error}"))?;
        if read == 0 {
            break;
        }
        written += read as u64;
        if written > MAX_DOWNLOAD_BYTES {
            return Err(format!("download exceeds {MAX_DOWNLOAD_BYTES} bytes"));
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| error.to_string())?;
    }
    output.flush().map_err(|error| error.to_string())?;
    output.sync_all().map_err(|error| error.to_string())?;
    drop(output);

    if written == 0 {
        return Err("APKPure returned an empty download".to_string());
    }
    let mut magic = [0u8; 4];
    let is_zip = File::open(temporary)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok()
        && is_zip_magic(&magic);
    if !is_zip {
        return Err("download is not an APK/XAPK ZIP archive".to_string());
    }
    std::fs::rename(temporary, destination).map_err(|error| error.to_string())
}

fn download_file(client: &Client, download_url: &str, destination: &Path) -> ProviderResult<()> {
    let file_name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = destination.with_file_name(format!(".{file_name}.part"));
    match download_to_temporary(client, download_url, &temporary, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// Provider operations
// ---------------------------------------------------------------------------

fn validate_package_and_architecture(package: &str, architecture: &str) -> ProviderResult<()> {
    if !is_valid_package(package) {
        return Err("invalid package name".to_string());
    }
    if !is_allowed_architecture(architecture) {
        return Err(format!("unsupported Android architecture: {architecture}"));
    }
    Ok(())
}

fn check_latest(package: &str, architecture: &str) -> ProviderResult<(String, u64)> {
    validate_package_and_architecture(package, architecture)?;
    let client = build_client()?;
    let metadata = fetch_metadata(&client, package, architecture)?;
    latest_version_identity(&metadata)
}

fn download(
    package: &str,
    version: Option<&str>,
    architecture: &str,
    output_directory: &Path,
) -> ProviderResult<PathBuf> {
    if !is_valid_package(package) {
        return Err("invalid package name".to_string());
    }
    if let Some(version) = version {
        if !is_valid_version(version) {
            return Err("invalid version".to_string());
        }
    }
    if !is_allowed_architecture(architecture) {
        return Err(format!("unsupported Android architecture: {architecture}"));
    }

    // `Path("")` is `.` in Python.
    let output_directory: &Path = if output_directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        output_directory
    };
    std::fs::create_dir_all(output_directory).map_err(|error| error.to_string())?;
    if std::fs::read_dir(output_directory)
        .map_err(|error| error.to_string())?
        .next()
        .is_some()
    {
        return Err(format!(
            "output directory must be empty: {}",
            output_directory.display()
        ));
    }

    let client = build_client()?;
    let mut metadata = fetch_metadata(&client, package, architecture)?;
    if let Some(version) = version {
        if !has_version_record(&metadata, version) && architecture != DISCOVERY_ARCHITECTURES {
            metadata = fetch_metadata(&client, package, DISCOVERY_ARCHITECTURES)?;
        }
    }
    let candidates = match version {
        Some(version) => find_exact_downloads(&metadata, version)?,
        None => vec![find_download(&metadata)?],
    };
    let version_component = version.unwrap_or("latest");
    let mut destinations: Vec<PathBuf> = Vec::new();
    for (index, (download_url, extension)) in candidates.iter().enumerate() {
        let destination = output_directory.join(destination_filename(
            package,
            version_component,
            architecture,
            candidates.len(),
            index + 1,
            extension,
        ));
        match download_file(&client, download_url, &destination) {
            Ok(()) => destinations.push(destination),
            Err(error) => {
                for destination in &destinations {
                    let _ = std::fs::remove_file(destination);
                }
                return Err(error);
            }
        }
    }
    Ok(destinations[0].clone())
}

// ---------------------------------------------------------------------------
// CLI (argparse-compatible, including long-option abbreviations)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Args {
    package: String,
    version: Option<String>,
    arch: String,
    output: Option<PathBuf>,
    check: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliExit {
    code: i32,
    message: String,
    to_stderr: bool,
}

fn usage_line(prog: &str) -> String {
    let indent = " ".repeat(prog.len() + 8);
    format!(
        "usage: {prog} [-h] --package PACKAGE [--version VERSION]\n{indent}[--arch {{{}}}]\n{indent}[--output OUTPUT] [--check]",
        ALLOWED_ARCHITECTURES.join(",")
    )
}

fn help_text(prog: &str) -> String {
    format!(
        "{}\n\nDownload an APK directly from APKPure\n\noptions:\n  -h, --help            show this help message and exit\n  --package PACKAGE\n  --version VERSION\n  --arch {{{}}}\n  --output OUTPUT\n  --check               print latest version metadata as JSON without\n                        downloading\n",
        usage_line(prog),
        ALLOWED_ARCHITECTURES.join(",")
    )
}

fn cli_error(prog: &str, message: &str) -> CliExit {
    CliExit {
        code: 2,
        message: format!("{}\n{prog}: error: {message}\n", usage_line(prog)),
        to_stderr: true,
    }
}

/// Long options accepted here. `--source` is not part of the Python CLI: the
/// shell wrapper consumed it before invoking Python. Accepting (and ignoring)
/// it lets this binary stand in for the wrapper as a drop-in replacement.
const LONG_OPTIONS: [&str; 7] = [
    "package", "version", "arch", "output", "check", "source", "help",
];

fn resolve_long_option(name: &str) -> Option<&'static str> {
    if let Some(option) = LONG_OPTIONS.iter().find(|option| **option == name) {
        return Some(option);
    }
    if name.is_empty() {
        return None;
    }
    let mut matches = LONG_OPTIONS.iter().filter(|option| option.starts_with(name));
    let first = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(first)
    }
}

fn parse_arguments(argv: &[String]) -> Result<Args, CliExit> {
    let prog = argv
        .first()
        .map(|arg0| {
            Path::new(arg0)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| arg0.clone())
        })
        .unwrap_or_else(|| "direct_apkpure".to_string());
    let tokens: Vec<&String> = argv.iter().skip(1).collect();

    let mut package: Option<String> = None;
    let mut version: Option<String> = None;
    let mut arch: Option<String> = None;
    let mut output: Option<PathBuf> = None;
    let mut check = false;
    let mut unrecognized: Vec<String> = Vec::new();
    let mut after_terminator = false;

    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if after_terminator {
            unrecognized.push(token.clone());
            continue;
        }
        if token == "--" {
            after_terminator = true;
            continue;
        }
        if token.starts_with("-h") && !token.starts_with("--") && token.len() > 1 {
            return Err(CliExit {
                code: 0,
                message: help_text(&prog),
                to_stderr: false,
            });
        }
        if let Some(body) = token.strip_prefix("--") {
            let (name, inline_value) = match body.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (body, None),
            };
            let Some(option) = resolve_long_option(name) else {
                unrecognized.push(token.clone());
                continue;
            };
            match option {
                "help" => {
                    if let Some(value) = inline_value {
                        return Err(cli_error(
                            &prog,
                            &format!("argument --help: ignored explicit argument '{value}'"),
                        ));
                    }
                    return Err(CliExit {
                        code: 0,
                        message: help_text(&prog),
                        to_stderr: false,
                    });
                }
                "check" => {
                    if let Some(value) = inline_value {
                        return Err(cli_error(
                            &prog,
                            &format!("argument --check: ignored explicit argument '{value}'"),
                        ));
                    }
                    check = true;
                }
                _ => {
                    let value = if let Some(value) = inline_value {
                        value
                    } else {
                        match tokens.get(index) {
                            Some(next) if !(next.starts_with('-') && next.len() > 1) => {
                                let value = (*next).clone();
                                index += 1;
                                value
                            }
                            _ => {
                                return Err(cli_error(
                                    &prog,
                                    &format!("argument --{option}: expected one argument"),
                                ));
                            }
                        }
                    };
                    match option {
                        "package" => package = Some(value),
                        "version" => version = Some(value),
                        "arch" => {
                            if !is_allowed_architecture(&value) {
                                let choices = ALLOWED_ARCHITECTURES
                                    .iter()
                                    .map(|arch| format!("'{arch}'"))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                return Err(cli_error(
                                    &prog,
                                    &format!(
                                        "argument --arch: invalid choice: '{value}' (choose from {choices})"
                                    ),
                                ));
                            }
                            arch = Some(value);
                        }
                        "output" => output = Some(PathBuf::from(value)),
                        // `--source` (see LONG_OPTIONS): accepted and ignored.
                        "source" => {}
                        _ => unreachable!(),
                    }
                }
            }
            continue;
        }
        // Short options (other than -h), a bare "-", and positionals are all
        // unrecognized by this parser, as in the Python original.
        unrecognized.push(token.clone());
    }

    let Some(package) = package else {
        return Err(cli_error(
            &prog,
            "the following arguments are required: --package",
        ));
    };
    if !unrecognized.is_empty() {
        return Err(cli_error(
            &prog,
            &format!("unrecognized arguments: {}", unrecognized.join(" ")),
        ));
    }
    if check && output.is_some() {
        return Err(cli_error(
            &prog,
            "--check and --output are mutually exclusive",
        ));
    }
    if !check && output.is_none() {
        return Err(cli_error(
            &prog,
            "--output is required unless --check is used",
        ));
    }

    Ok(Args {
        package,
        version,
        arch: arch.unwrap_or_else(|| "x86_64".to_string()),
        output,
        check,
    })
}

fn run(arguments: &Args) -> ProviderResult<()> {
    if arguments.check {
        if arguments.version.is_some() {
            return Err("--version cannot be used with --check".to_string());
        }
        let (version_name, version_code) = check_latest(&arguments.package, &arguments.arch)?;
        println!("{}", format_latest_json(&version_name, version_code));
    } else {
        let output = arguments
            .output
            .as_deref()
            .expect("parser requires --output unless --check");
        download(
            &arguments.package,
            arguments.version.as_deref(),
            &arguments.arch,
            output,
        )?;
    }
    Ok(())
}

fn main() {
    let argv: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let arguments = match parse_arguments(&argv) {
        Ok(arguments) => arguments,
        Err(exit) => {
            if exit.to_stderr {
                eprint!("{}", exit.message);
            } else {
                print!("{}", exit.message);
            }
            std::process::exit(exit.code);
        }
    };
    if let Err(error) = run(&arguments) {
        eprintln!("direct APKPure provider: {error}");
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        let mut full = vec!["direct_apkpure".to_string()];
        full.extend(parts.iter().map(|part| part.to_string()));
        full
    }

    /// Protobuf-ish prefix ending right before a version marker, as APKPure
    /// emits it: `* <code-len> <code digits> 2 <name-len> <version>:`
    fn metadata_with_latest() -> Vec<u8> {
        let mut metadata = Vec::new();
        metadata.extend_from_slice(b"\x2a\x05");
        metadata.extend_from_slice(b"24086");
        metadata.extend_from_slice(b"\x32\x0a");
        metadata.extend_from_slice(b"2.749.1427:");
        metadata.extend_from_slice(b"junk APKJabhttps://data.winudf.com/base.apk");
        metadata
    }

    #[test]
    fn metadata_url_matches_python_params() {
        assert_eq!(
            metadata_url("com.roblox.client").as_str(),
            "https://api.pureapk.com/m/v3/cms/app_version?hl=en-US&package_name=com.roblox.client"
        );
    }

    #[test]
    fn host_allowlists() {
        assert!(is_allowed_download_host("pureapk.com"));
        assert!(is_allowed_download_host("API.PureAPK.com."));
        assert!(is_allowed_download_host("dl.apkpure.com"));
        assert!(is_allowed_download_host("data.winudf.com"));
        assert!(!is_allowed_download_host("evilpureapk.com"));
        assert!(!is_allowed_download_host("pureapk.com.evil.example"));
        assert!(!is_allowed_download_host(""));
        assert!(is_allowed_metadata_host("api.pureapk.com"));
        assert!(!is_allowed_metadata_host("pureapk.com"));
        assert!(!is_allowed_metadata_host("dl.pureapk.com"));
    }

    #[test]
    fn trusted_url_validation() {
        let ok = Url::parse("https://api.pureapk.com:443/m/v3/cms/app_version").unwrap();
        assert!(validate_trusted_url(&ok, true).is_ok());
        // api.pureapk.com is also a *.pureapk.com download host.
        assert!(validate_trusted_url(&ok, false).is_ok());
        let dl = Url::parse("https://dl.pureapk.com/x").unwrap();
        assert!(validate_trusted_url(&dl, true).is_err());
        let bad_port = Url::parse("https://api.pureapk.com:8443/x").unwrap();
        assert_eq!(
            validate_trusted_url(&bad_port, true).unwrap_err(),
            "APKPure redirected metadata to an untrusted host"
        );
        let http = Url::parse("http://api.pureapk.com/x").unwrap();
        assert!(validate_trusted_url(&http, true).is_err());
        let userinfo = Url::parse("https://user@api.pureapk.com/x").unwrap();
        assert!(validate_trusted_url(&userinfo, true).is_err());
    }

    #[test]
    fn package_and_version_patterns() {
        assert!(is_valid_package("com.roblox.client"));
        assert!(is_valid_package("a.B_1"));
        assert!(!is_valid_package(""));
        assert!(!is_valid_package("com roblox"));
        assert!(!is_valid_package("com/roblox"));
        assert!(is_valid_version("2.749.1427"));
        assert!(is_valid_version("1.0-rc_1+build"));
        assert!(!is_valid_version(""));
        assert!(!is_valid_version("1.0 rc"));
        assert!(!is_valid_version("1.0/1"));
    }

    #[test]
    fn content_length_parsing() {
        assert!(parse_content_length_value("123", 1000).is_ok());
        assert!(parse_content_length_value(" 1000 ", 1000).is_ok());
        assert_eq!(
            parse_content_length_value("1001", 1000).unwrap_err(),
            "download exceeds 1000 bytes"
        );
        assert_eq!(
            parse_content_length_value("-1", 1000).unwrap_err(),
            "download exceeds 1000 bytes"
        );
        assert_eq!(
            parse_content_length_value("99999999999999999999999", 1000).unwrap_err(),
            "download exceeds 1000 bytes"
        );
        assert_eq!(
            parse_content_length_value("abc", 1000).unwrap_err(),
            "server returned an invalid Content-Length"
        );
    }

    #[test]
    fn status_and_retry_classification() {
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(503));
        assert!(!is_retryable_status(404));
        assert!(is_redirect_status(301));
        assert!(is_redirect_status(308));
        assert!(!is_redirect_status(304));
        let url = Url::parse("https://api.pureapk.com/x").unwrap();
        assert_eq!(
            raise_for_status(StatusCode::NOT_FOUND, &url).unwrap_err(),
            "404 Client Error: Not Found for url: https://api.pureapk.com/x"
        );
        assert!(raise_for_status(StatusCode::OK, &url).is_ok());
        assert!(raise_for_status(StatusCode::NOT_MODIFIED, &url).is_ok());
    }

    #[test]
    fn version_markers_and_records() {
        let metadata = b"xx 2.749.1427: tail 12.3: x9.9: 1.0";
        let markers = find_version_markers(metadata);
        let versions: Vec<&str> = markers.iter().map(|m| m.version.as_str()).collect();
        // `9.9` is preceded by `x`; `1.0` has no colon.
        assert_eq!(versions, ["2.749.1427", "12.3"]);
        assert!(has_version_record(metadata, "12.3"));
        assert!(!has_version_record(metadata, "2.3"));
        assert!(!has_version_record(b"x12.3:", "12.3"));
        assert!(has_version_record(b"\"12.3:", "12.3"));
    }

    #[test]
    fn latest_version_identity_parsing() {
        assert_eq!(
            latest_version_identity(&metadata_with_latest()).unwrap(),
            ("2.749.1427".to_string(), 24086)
        );
        assert_eq!(
            latest_version_identity(b"no marker").unwrap_err(),
            "APKPure metadata contains no version identity"
        );
        // Marker without the protobuf-style code prefix.
        assert_eq!(
            latest_version_identity(b"2.749.1427:").unwrap_err(),
            "APKPure metadata contains no version code"
        );
    }

    #[test]
    fn latest_identity_rejects_zero_code() {
        let mut metadata = Vec::new();
        metadata.extend_from_slice(b"\x2a\x010");
        metadata.extend_from_slice(b"\x32\x03");
        metadata.extend_from_slice(b"1.2:");
        assert_eq!(
            latest_version_identity(&metadata).unwrap_err(),
            "APKPure metadata contains an invalid version code"
        );
    }

    #[test]
    fn download_pattern_and_validation() {
        let xapk = b"pre XAPKJzzhttps://dl.pureapk.com/game.xapk?token=1 post";
        let found = find_download_match(xapk, 0, xapk.len()).unwrap();
        assert_eq!(
            validated_download(xapk, &found).unwrap(),
            (
                "https://dl.pureapk.com/game.xapk?token=1".to_string(),
                ".xapk".to_string()
            )
        );
        // Two separator bytes may not contain a newline (`.` in the regex).
        let newline = b"APKJ\n\nhttps://dl.pureapk.com/x.apk";
        assert!(find_download_match(newline, 0, newline.len()).is_none());
        // Plain http is matched by the pattern but rejected as untrusted.
        let http = b"APKJabhttp://dl.pureapk.com/x.apk";
        let found = find_download_match(http, 0, http.len()).unwrap();
        assert_eq!(
            validated_download(http, &found).unwrap_err(),
            "APKPure returned an untrusted download URL"
        );
        let evil = b"APKJabhttps://pureapk.com.evil.example/x.apk";
        let found = find_download_match(evil, 0, evil.len()).unwrap();
        assert!(validated_download(evil, &found).is_err());
    }

    #[test]
    fn exact_version_downloads() {
        let metadata = metadata_with_latest();
        assert_eq!(
            find_exact_downloads(&metadata, "2.749.1427").unwrap(),
            vec![(
                "https://data.winudf.com/base.apk".to_string(),
                ".apk".to_string()
            )]
        );
        assert_eq!(
            find_exact_downloads(&metadata, "9.9.9").unwrap_err(),
            "APKPure does not offer requested version 9.9.9"
        );
        assert_eq!(
            find_download(&metadata).unwrap().0,
            "https://data.winudf.com/base.apk"
        );
        let bare = b"2.749.1427:nothing here";
        assert_eq!(
            find_exact_downloads(bare, "2.749.1427").unwrap_err(),
            "APKPure metadata contains no download URL for version 2.749.1427"
        );
    }

    #[test]
    fn destination_and_json_formatting() {
        assert_eq!(
            destination_filename("com.roblox.client", "latest", "x86_64", 1, 1, ".apk"),
            "com.roblox.client@latest@x86_64.apk"
        );
        assert_eq!(
            destination_filename("com.roblox.client", "2.749.1427", "x86_64", 2, 2, ".xapk"),
            "com.roblox.client@2.749.1427@x86_64@candidate-02.xapk"
        );
        assert_eq!(
            format_latest_json("2.749.1427", 24086),
            "{\"latest_version_code\":24086,\"latest_version_name\":\"2.749.1427\"}"
        );
        assert!(is_zip_magic(b"PK\x03\x04"));
        assert!(!is_zip_magic(b"PK\x03"));
        assert!(!is_zip_magic(b"MZ\x03\x04"));
    }

    #[test]
    fn argument_parsing_download_and_check() {
        let args = parse_arguments(&argv(&[
            "--package",
            "com.roblox.client",
            "--output",
            "/tmp/out",
        ]))
        .unwrap();
        assert_eq!(args.arch, "x86_64");
        assert_eq!(args.output, Some(PathBuf::from("/tmp/out")));
        assert!(!args.check);

        let args = parse_arguments(&argv(&["--pack=com.roblox.client", "--che"])).unwrap();
        assert!(args.check);
        assert_eq!(args.package, "com.roblox.client");

        // The shell wrapper's `--source` is accepted and ignored.
        assert!(parse_arguments(&argv(&[
            "--package",
            "com.roblox.client",
            "--source",
            "direct",
            "--check",
        ]))
        .is_ok());
    }

    #[test]
    fn argument_parsing_errors() {
        // Missing required package beats unrecognized arguments (argparse).
        let exit = parse_arguments(&argv(&["--unknown"])).unwrap_err();
        assert_eq!(exit.code, 2);
        assert!(exit.message.contains("the following arguments are required: --package"));

        let exit = parse_arguments(&argv(&["--package", "x", "--unknown"])).unwrap_err();
        assert!(exit.message.contains("unrecognized arguments: --unknown"));

        let exit = parse_arguments(&argv(&["--package", "x", "--arch", "bad", "--check"]))
            .unwrap_err();
        assert!(exit.message.contains("invalid choice: 'bad'"));

        let exit = parse_arguments(&argv(&["--package"])).unwrap_err();
        assert!(exit.message.contains("argument --package: expected one argument"));

        let exit = parse_arguments(&argv(&["--package", "--check"])).unwrap_err();
        assert!(exit.message.contains("argument --package: expected one argument"));

        let exit = parse_arguments(&argv(&[
            "--package",
            "x",
            "--check=true",
        ]))
        .unwrap_err();
        assert!(exit.message.contains("ignored explicit argument 'true'"));

        let exit = parse_arguments(&argv(&[
            "--package",
            "x",
            "--check",
            "--output",
            "/tmp/out",
        ]))
        .unwrap_err();
        assert!(exit
            .message
            .contains("--check and --output are mutually exclusive"));

        let exit = parse_arguments(&argv(&["--package", "x"])).unwrap_err();
        assert!(exit
            .message
            .contains("--output is required unless --check is used"));
    }

    #[test]
    fn check_with_version_is_provider_error_not_parse_error() {
        let args = parse_arguments(&argv(&[
            "--package",
            "com.roblox.client",
            "--version",
            "2.749.1427",
            "--check",
        ]))
        .unwrap();
        assert_eq!(
            run(&args).unwrap_err(),
            "--version cannot be used with --check"
        );
    }

    #[test]
    fn help_exits_zero() {
        let exit = parse_arguments(&argv(&["--help"])).unwrap_err();
        assert_eq!(exit.code, 0);
        assert!(!exit.to_stderr);
        assert!(exit.message.contains("Download an APK directly from APKPure"));
        assert!(exit.message.contains("--check"));
    }
}
