//! HttpClient, texture-memory, and crash-report client-settings merges.
//! Rust port of src/runtime/{http_client_policy,texture_memory_policy,
//! crash_report_policy}.cc with identical semantics and error strings.
//! The C++ headers/API are unchanged; the .cc files are thin FFI wrappers.
//! JSON output keys are sorted (serde_json maps), matching nlohmann's
//! default object ordering; content is equivalent.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

const MEBIBYTE: u64 = 1024 * 1024;
const MINIMUM_HOST_MEMORY_BYTES: u64 = 2048 * MEBIBYTE;
const MINIMUM_BUDGET_BYTES: u64 = 256 * MEBIBYTE;
const MAXIMUM_BUDGET_BYTES: u64 = 1536 * MEBIBYTE;
const VIDEO_MEMORY_OVERRIDE: &str = "FIntRenderForceVideoMemorySize";

// Android HttpClient compatibility mode: keep endpoint-specific retries,
// disable the generic LuaApp retry source and the RuntimeMutexRv backend
// (busy retry loop + lock traffic across the Bionic bridge).
const HTTP_CLIENT_SETTINGS: &[(&str, &str)] = &[
    ("FFlagUseRuntimeMutexRvHttpClient", "False"),
    ("DFFlagHttpClientSkipRetryForStreamingRequests", "True"),
    ("FFlagLuaAppDefaultHttpRetry", "False")
];

// Crash reporting stays fail-closed for both native FastVariables and the
// Java-side Backtrace settings, so an APK update cannot turn the pseudo-JVM
// off-switch into an upload path. The "FFlagenable..." spelling below is
// the original upstream key and is preserved verbatim.
const CRASH_REPORT_SETTINGS: &[(&str, &str)] = &[
    ("DFFlagUseCrashpad", "False"),
    ("FFlagUseCrashpad", "False"),
    ("UseCrashpad", "False"),
    ("UseAppCrashpadReporterAndroid", "False"),
    ("FFlagUseAppCrashpadReporterForAndroidHangMonitor", "False"),
    ("FFlagUseCrashpadDirectlyForAndroidHangMonitor", "False"),
    ("EnableAppHangMonitor", "False"),
    ("CrashpadUploadToBacktraceUrl", ""),
    ("CrashpadUploadToBacktraceAndroidPlayerToken", ""),
    ("CrashpadUploadToBacktraceAndroidPlayerToken_PlaceFilter", ""),
    ("DFStringCrashpadUploadToBacktraceAndroidPlayerToken", ""),
    ("DFStringCrashpadUploadToBacktraceAndroidPlayerToken_PlaceFilter", ""),
    ("CrashpadUploadAttachmentKiloByteLimit", "0"),
    ("DFIntCrashUploadAttachmentKiloByteLimit", "0"),
    ("DFIntCrashReportingHundredthsPercentage", "0"),
    ("CrashUploadToBacktraceBaseUrl", ""),
    ("DFStringCrashUploadToBacktraceBaseUrl", ""),
    ("CrashUploadToBacktracePercentage", "0"),
    ("DFIntCrashUploadToBacktracePercentage", "0"),
    ("DFIntCrashUploadToBacktracePercentage_DataCenterFilter", ""),
    ("DFIntCrashUploadToBacktracePercentage_PlaceFilter", ""),
    ("CrashUploadToBacktraceRolloutMinimumEnabled", "False"),
    ("DFFlagCrashUploadToBacktraceRolloutMinimumEnabled", "False"),
    ("CrashUploadToBacktraceRolloutMinimumPercentage", "0"),
    ("DFIntCrashUploadToBacktraceRolloutMinimumPercentage", "0"),
    ("ErrorUploadToBacktraceBaseUrl", ""),
    ("DFStringErrorUploadToBacktraceBaseUrl", ""),
    ("ErrorUploadToBacktraceLuaAppToken", ""),
    ("DFStringErrorUploadToBacktraceLuaAppToken", ""),
    ("JavaCrashUploadToBacktracePercentage", "0"),
    ("JavaCrashUploadToBacktraceUrl", ""),
    ("JavaCrashUploadToBacktraceToken", ""),
    ("JavaANRUploadToBacktracePercentage", "0"),
    ("DFFlagReportCrashReasonWithTelemetry", "False"),
    ("DFFlagUseCrashReportLogGroup", "False"),
    ("DFFlagEnableCrashHandlerSessionDurationAndroid", "False"),
    ("DFFlagCrashMetricStorageEnableBufferConstantReporting", "False"),
    ("DFIntCrashMetricStorageHundredthPercentageSent", "0"),
    ("DFIntSessionReportCrashErrorEventIngestThrottleHundredthsPercent", "0"),
    ("DFIntSessionReportCrashErrorPointsThrottleHundredthsPercent", "0"),
    ("FIntCoreScriptBacktraceErrorReportPercentage", "0"),
    ("FIntLuaAppBacktraceErrorReportPercentage", "0"),
    ("FStringCoreScriptBacktraceErrorUploadToken", ""),
    ("FFlagBacktraceReporterSourceCodeFieldAndEndpoint2", "False"),
    ("FFlagUserAgentInBacktraceReports", "False"),
    ("FFlagEnableBacktraceRobloxChannel2", "False"),
    ("FStringBacktraceLogTags", ""),
    ("BacktraceLogSize", "0"),
    ("DFIntBacktraceMetricKitUploadHundrethsPercent", "0"),
    ("FFlagEnableBacktraceMetricKitReporter2", "False"),
    ("FFlagEnableBacktraceMetricKitReporter3", "False"),
    ("FFlagenableBacktraceMetricKitReporterMinidump", "False"),
    ("FFlagEnablePLCrashReporterApi", "False"),
    ("DFFlagInferredCrashReportToBacktrace", "False"),
    ("DFFlagInferredCrashReportToBacktrace2", "False"),
    ("InferredCrashReportToBacktrace", "False"),
    ("InferredCrashReportToBacktraceRegister", "False"),
    ("DFFlagInferredCrashReportToBacktraceRegister", "False"),
    ("InferredCrashReportSynchronous", "False"),
    ("DFFlagInferredCrashReportSynchronous", "False"),
    ("FFlagInferredCrashReportSynchronous", "False"),
    ("InferredCrashReportToBacktraceHundredthPercent", "0"),
    ("DFIntInferredCrashReportToBacktraceHundredthPercent", "0"),
    ("InferredCrashReportToBacktraceThrottleHundredthsPercentage", "0"),
    ("DFIntInferredCrashReportToBacktraceThrottleHundredthsPercentage", "0"),
    ("InferredCrashReportBacktraceToken", ""),
    ("DFStringInferredCrashReportBacktraceToken", ""),
    ("InferredCrashReportBacktraceTokenSync", ""),
    ("DFStringInferredCrashReportBacktraceTokenSync", ""),
    ("DFFlagObtainAndroidInferredCrashExitLog", "False"),
    ("DFFlagStoreUniqueIdInferredCrashSystem", "False"),
    ("FFlagLuaAppInferredCrashReportOnStateChange", "False"),
    ("FFlagVideoSessionTrackingOnInferredCrash", "False"),
    ("SkipReportingIsolatedProcessAsInferredCrash", "True"),
    ("FFlagEnableIsolatedAdsBacktrace", "False"),
    ("FFlagEnableIsolatedAdsBacktraceAnrDetection", "False"),
    ("FIntIsolatedAdsBacktraceCrashUploadPercent", "0"),
    ("FIntIsolatedAdsBacktraceAnrUploadPercent", "0")
];

const FAST_VARIABLE_PREFIXES: &[&str] = &["DFFlag", "DFInt", "DFString", "FFlag", "FInt", "FString"];

fn is_fast_variable(name: &str) -> bool {
    FAST_VARIABLE_PREFIXES.iter().any(|p| name.starts_with(p))
}

fn parse_object(base_json: &str, label: &str) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(if base_json.is_empty() { "{}" } else { base_json })
            .unwrap_or(serde_json::Value::Null);
    match parsed {
        serde_json::Value::Object(map) => Ok(map),
        _ => Err(format!("{label} must be a JSON object")),
    }
}

fn force_settings(map: &mut serde_json::Map<String, serde_json::Value>, settings: &[(&str, &str)]) {
    for (name, value) in settings {
        map.insert(name.to_string(), serde_json::Value::String(value.to_string()));
    }
}

pub fn merge_http_client_settings(base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "client-settings overrides")?;
    force_settings(&mut overrides, HTTP_CLIENT_SETTINGS);
    Ok(serde_json::Value::Object(overrides).to_string())
}

pub fn detect_host_memory_bytes() -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("MemTotal:") {
            continue;
        }
        let Some(kibibytes) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
            return 0;
        };
        if kibibytes > u64::MAX / 1024 {
            return 0;
        }
        return kibibytes * 1024;
    }
    0
}

pub fn calculate_texture_memory_budget_bytes(host_memory_bytes: u64) -> u64 {
    if host_memory_bytes < MINIMUM_HOST_MEMORY_BYTES {
        return 0;
    }
    (host_memory_bytes / 8).clamp(MINIMUM_BUDGET_BYTES, MAXIMUM_BUDGET_BYTES)
}

pub fn merge_texture_memory_settings(budget_bytes: u64, base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "texture memory client-settings input")?;
    if budget_bytes != 0 && !overrides.contains_key(VIDEO_MEMORY_OVERRIDE) {
        // The override is a Roblox FInt: it cannot exceed INT32_MAX.
        let clamped = budget_bytes.min(i32::MAX as u64);
        overrides.insert(
            VIDEO_MEMORY_OVERRIDE.to_string(),
            serde_json::Value::String(clamped.to_string()),
        );
    }
    Ok(serde_json::Value::Object(overrides).to_string())
}

pub fn merge_crash_report_settings(base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "client-settings overrides")?;
    force_settings(&mut overrides, CRASH_REPORT_SETTINGS);
    Ok(serde_json::Value::Object(overrides).to_string())
}

pub fn merge_crash_report_fast_flags(base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "fast-flags overrides")?;
    let fast: Vec<(&str, &str)> = CRASH_REPORT_SETTINGS
        .iter()
        .copied()
        .filter(|(name, _)| is_fast_variable(name))
        .collect();
    force_settings(&mut overrides, &fast);
    Ok(serde_json::Value::Object(overrides).to_string())
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn set_err(err_out: *mut *mut c_char, msg: &str) {
    if !err_out.is_null() {
        if let Ok(cs) = CString::new(msg) {
            unsafe { *err_out = cs.into_raw() };
        }
    }
}

fn out_string(out: *mut *mut c_char, text: &str) {
    if !out.is_null() {
        let cs = CString::new(text).unwrap_or_default();
        unsafe { *out = cs.into_raw() };
    }
}

fn merge_into(result: Result<String, String>, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    match result {
        Ok(m) => { out_string(out_json, &m); 1 }
        Err(e) => { set_err(err_out, &e); 0 }
    }
}

#[no_mangle]
pub extern "C" fn melon_cs_merge_http(base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    merge_into(merge_http_client_settings(&cstr(base_json)), out_json, err_out)
}

#[no_mangle]
pub extern "C" fn melon_cs_detect_host_memory() -> u64 {
    detect_host_memory_bytes()
}

#[no_mangle]
pub extern "C" fn melon_cs_texture_budget(host_bytes: u64) -> u64 {
    calculate_texture_memory_budget_bytes(host_bytes)
}

#[no_mangle]
pub extern "C" fn melon_cs_merge_texture(budget_bytes: u64, base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    merge_into(merge_texture_memory_settings(budget_bytes, &cstr(base_json)), out_json, err_out)
}

#[no_mangle]
pub extern "C" fn melon_cs_merge_crash(base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    merge_into(merge_crash_report_settings(&cstr(base_json)), out_json, err_out)
}

#[no_mangle]
pub extern "C" fn melon_cs_merge_crash_fast(base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    merge_into(merge_crash_report_fast_flags(&cstr(base_json)), out_json, err_out)
}

#[no_mangle]
pub extern "C" fn melon_cs_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(json: &str) -> serde_json::Value {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn http_forces_three_and_preserves_rest() {
        let merged = merge_http_client_settings(r#"{"FFlagLuaAppDefaultHttpRetry":"True","Other":"x"}"#).unwrap();
        let v = value(&merged);
        assert_eq!(v["FFlagLuaAppDefaultHttpRetry"], "False");
        assert_eq!(v["FFlagUseRuntimeMutexRvHttpClient"], "False");
        assert_eq!(v["DFFlagHttpClientSkipRetryForStreamingRequests"], "True");
        assert_eq!(v["Other"], "x");
        assert_eq!(merge_http_client_settings("[1]").unwrap_err(), "client-settings overrides must be a JSON object");
        // Empty base behaves like {}.
        let merged = merge_http_client_settings("").unwrap();
        assert_eq!(value(&merged).as_object().unwrap().len(), 3);
    }

    #[test]
    fn texture_budget_clamps() {
        assert_eq!(calculate_texture_memory_budget_bytes(0), 0);
        assert_eq!(calculate_texture_memory_budget_bytes(1024 * MEBIBYTE), 0);
        assert_eq!(calculate_texture_memory_budget_bytes(2048 * MEBIBYTE), 256 * MEBIBYTE);
        assert_eq!(calculate_texture_memory_budget_bytes(8 * 1024 * MEBIBYTE), 1024 * MEBIBYTE);
        assert_eq!(calculate_texture_memory_budget_bytes(64 * 1024 * MEBIBYTE), 1536 * MEBIBYTE);
    }

    #[test]
    fn texture_detect_and_merge() {
        // /proc/meminfo exists on Linux hosts/containers.
        assert!(detect_host_memory_bytes() > 0);
        // Zero budget: nothing inserted.
        let merged = merge_texture_memory_settings(0, "{}").unwrap();
        assert!(value(&merged).get(VIDEO_MEMORY_OVERRIDE).is_none());
        // Explicit override wins and is preserved.
        let merged = merge_texture_memory_settings(500 * MEBIBYTE, r#"{"FIntRenderForceVideoMemorySize":"42"}"#).unwrap();
        assert_eq!(value(&merged)[VIDEO_MEMORY_OVERRIDE], "42");
        // Inserted, clamped to INT32_MAX.
        let merged = merge_texture_memory_settings(u64::MAX, "{}").unwrap();
        assert_eq!(value(&merged)[VIDEO_MEMORY_OVERRIDE], i32::MAX.to_string());
        assert_eq!(
            merge_texture_memory_settings(1, "[]").unwrap_err(),
            "texture memory client-settings input must be a JSON object"
        );
    }

    #[test]
    fn crash_client_settings_fail_closed() {
        let merged = merge_crash_report_settings(r#"{"UseCrashpad":"True","Other":"x"}"#).unwrap();
        let v = value(&merged);
        assert_eq!(v["UseCrashpad"], "False");
        assert_eq!(v["DFFlagUseCrashpad"], "False");
        assert_eq!(v["CrashpadUploadToBacktraceUrl"], "");
        assert_eq!(v["SkipReportingIsolatedProcessAsInferredCrash"], "True");
        assert_eq!(v["Other"], "x");
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), CRASH_REPORT_SETTINGS.len() + 1);
    }

    #[test]
    fn crash_fast_flags_subset_only() {
        let merged = merge_crash_report_fast_flags("{}").unwrap();
        let v = value(&merged);
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 52);
        assert_eq!(v["DFFlagUseCrashpad"], "False");
        assert!(v.get("UseCrashpad").is_none(), "non-FastVariable must be excluded");
        assert!(v.get("CrashpadUploadToBacktraceUrl").is_none());
        assert_eq!(
            merge_crash_report_fast_flags("1").unwrap_err(),
            "fast-flags overrides must be a JSON object"
        );
    }
}
