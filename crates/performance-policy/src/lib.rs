//! Performance policy parsing and client-settings overrides.
//! Port of src/runtime/performance_policy.cc with identical semantics.
//! Built-in best performance is forced (multithreaded rendering on,
//! physics throughput, GameMode auto, no memory cap); parsed values are
//! validated but no longer honoured, matching the C++ behaviour through
//! the file/env layers. JSON output keys are sorted (serde_json maps),
//! where the C++ used ordered_json insertion order; content is equivalent.

use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PhysicsMode {
    Auto = 0,
    Latency = 1,
    Throughput = 2,
}

impl PhysicsMode {
    fn from_discriminant(v: i32) -> PhysicsMode {
        match v {
            1 => PhysicsMode::Latency,
            2 => PhysicsMode::Throughput,
            _ => PhysicsMode::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GameMode {
    Auto = 0,
    On = 1,
    Off = 2,
}

impl GameMode {
    fn from_discriminant(v: i32) -> GameMode {
        match v {
            1 => GameMode::On,
            2 => GameMode::Off,
            _ => GameMode::Auto,
        }
    }
    fn parse(value: &str) -> Option<GameMode> {
        match value {
            "auto" => Some(GameMode::Auto),
            "on" | "1" | "true" => Some(GameMode::On),
            "off" | "0" | "false" => Some(GameMode::Off),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy {
    pub multithreaded_rendering: bool,
    pub physical_core_count: i32,
    pub memory_limit_mb: u64,
    pub memory_limit_valid: bool,
    pub game_mode: GameMode,
    pub game_mode_valid: bool,
    pub physics_mode: PhysicsMode,
    pub physics_valid: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            multithreaded_rendering: false,
            physical_core_count: 0,
            memory_limit_mb: 0,
            memory_limit_valid: true,
            game_mode: GameMode::Auto,
            game_mode_valid: true,
            physics_mode: PhysicsMode::Auto,
            physics_valid: true,
        }
    }
}

impl Policy {
    pub fn memory_limit_enabled(&self) -> bool {
        self.memory_limit_valid && self.memory_limit_mb != 0
    }
    pub fn memory_limit_bytes(&self) -> u64 {
        self.memory_limit_mb * 1024 * 1024
    }
}

pub fn parse_physics_mode(value: &str) -> Option<PhysicsMode> {
    match value {
        "" | "auto" => Some(PhysicsMode::Auto),
        "latency" => Some(PhysicsMode::Latency),
        "throughput" => Some(PhysicsMode::Throughput),
        _ => None,
    }
}

pub fn physics_mode_name(mode: PhysicsMode) -> &'static str {
    match mode {
        PhysicsMode::Auto => "auto",
        PhysicsMode::Latency => "latency",
        PhysicsMode::Throughput => "throughput",
    }
}

pub fn calculate_throughput_worker_count(available: i32) -> i32 {
    available.max(1)
}

pub fn parse_policy(
    multithreaded_rendering: &str,
    memory_limit_mb: &str,
    game_mode: &str,
    physics_worker_mode: &str,
) -> Policy {
    let mut policy = Policy::default();
    policy.multithreaded_rendering = matches!(multithreaded_rendering, "1" | "true" | "on");
    match parse_physics_mode(physics_worker_mode) {
        Some(m) => {
            policy.physics_mode = m;
            policy.physics_valid = true;
        }
        None => {
            policy.physics_valid = false;
        }
    }
    // Memory limit validity is computed from the parsed text (full-string
    // unsigned parse bounded like the C++ from_chars check).
    let parsed_memory: Option<u64> = {
        let t = memory_limit_mb;
        if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
            t.parse::<u64>().ok()
        } else {
            None
        }
    };
    policy.memory_limit_valid = match parsed_memory {
        Some(v) => v <= u64::MAX / (1024 * 1024),
        None => false,
    };
    // Empty text fails the C++ from_chars check (invalid), as in the
    // original: memory_limit_valid stays false for empty input.
    match GameMode::parse(game_mode) {
        Some(m) => {
            policy.game_mode = m;
            policy.game_mode_valid = true;
        }
        None => {
            policy.game_mode_valid = false;
        }
    }
    // Built-in best performance (forced, as in the C++ since the
    // Performance page was removed).
    policy.multithreaded_rendering = true;
    policy.physics_mode = PhysicsMode::Throughput;
    policy.physics_valid = true;
    policy.memory_limit_mb = 0;
    policy.game_mode = GameMode::Auto;
    if policy.multithreaded_rendering || policy.physics_mode == PhysicsMode::Throughput {
        policy.physical_core_count = detect_available_physical_core_count();
    }
    policy
}

fn logical_fallback(allowed_count: usize) -> i32 {
    if allowed_count > 0 {
        return allowed_count as i32;
    }
    std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(1).max(1)
}

extern "C" {
    fn sched_getaffinity(pid: i32, size: usize, set: *mut u8) -> i32;
}

pub fn detect_available_physical_core_count() -> i32 {
    // 1024 bits = CPU_SETSIZE on Linux glibc.
    let mut set = vec![0u8; 128];
    let rc = unsafe { sched_getaffinity(0, set.len(), set.as_mut_ptr()) };
    if rc != 0 {
        return logical_fallback(0);
    }
    let allowed: Vec<usize> = (0..1024usize).filter(|cpu| set[cpu / 8] & (1 << (cpu % 8)) != 0).collect();
    let mut physical: BTreeSet<(i32, i32)> = BTreeSet::new();
    for cpu in allowed.iter().copied() {
        let read_topology = |name: &str| -> Option<i32> {
            let text = std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{cpu}/topology/{name}")).ok()?;
            text.split_whitespace().next()?.parse::<i32>().ok()
        };
        let (Some(package), Some(core)) = (
            read_topology("physical_package_id"),
            read_topology("core_id"),
        ) else {
            return logical_fallback(allowed.len());
        };
        physical.insert((package, core));
    }
    if physical.is_empty() {
        logical_fallback(allowed.len())
    } else {
        physical.len() as i32
    }
}

// ------------------------------------------------------------ merges --

fn parse_object(base_json: &str, what: &str) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(if base_json.is_empty() { "{}" } else { base_json })
            .unwrap_or(serde_json::Value::Null);
    match parsed {
        serde_json::Value::Object(map) => Ok(map),
        _ => Err(format!("{what} must be a JSON object")),
    }
}

fn set_compatible(
    object: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    value: &str,
    kept: &mut Vec<String>,
) {
    if let Some(existing) = object.get(name) {
        if existing.as_str() != Some(value) {
            kept.push(name.to_string());
        }
        return;
    }
    object.insert(name.to_string(), serde_json::Value::String(value.to_string()));
}

const DESKTOP_SETTINGS: &[(&str, &str)] = &[
    ("FFlagFRMUseConstantFrameTimeTarget", "False"),
    ("FFlagFRMUseSteppedFrameTimeTarget", "True"),
    ("DFIntFRMConstantFrameTimeTargetMs", "0"),
    ("DFIntParallelNarrowPhaseSerialCutoff", "50"),
    ("DFIntTextureCompositorActiveJobs", "8"),
    ("FIntRenderTextureOrphanBudgetMB", "64"),
    ("FIntRenderTextureOrphanMinBudgetMB", "64"),
    ("FIntRenderTextureProcessingBudgetMilliseconds", "4"),
    ("DFIntMeshNLoDs", "5"),
    ("FIntTerrainArraySliceSize", "512"),
    ("FIntOcclusionWorkerThreadCount", "-1"),
];

pub fn merge_performance(policy: &Policy, base_json: &str) -> Result<(String, Vec<String>), String> {
    let mut overrides = parse_object(base_json, "client-settings overrides")?;
    if !policy.physics_valid {
        return Err("physics worker mode is invalid".to_string());
    }
    let mut kept: Vec<String> = Vec::new();
    for (n, v) in DESKTOP_SETTINGS {
        set_compatible(&mut overrides, n, v, &mut kept);
    }
    if !policy.multithreaded_rendering && policy.physics_mode == PhysicsMode::Auto {
        return Ok((serde_json::Value::Object(overrides).to_string(), kept));
    }
    let throughput = policy.physics_mode == PhysicsMode::Throughput;
    if policy.physics_mode == PhysicsMode::Latency {
        set_compatible(&mut overrides, "DFIntSimMidPhaseContactPipelineBatchSize", "128", &mut kept);
    }
    let mut render_worker_count = 0i32;
    if throughput || (policy.multithreaded_rendering && policy.physics_mode != PhysicsMode::Latency) {
        let available = if policy.physical_core_count > 0 {
            policy.physical_core_count
        } else {
            detect_available_physical_core_count()
        };
        render_worker_count = available.max(1);
    }
    if throughput {
        render_worker_count = calculate_throughput_worker_count(render_worker_count);
        let async_minimum = render_worker_count.min(3).to_string();
        let workers = render_worker_count.to_string();
        for (n, v) in [
            ("FIntTaskSchedulerThreadMin", "0"),
            ("FIntTaskSchedulerAsyncTasksMinimumThreadCount", async_minimum.as_str()),
            ("FIntTaskSchedulerAutoThreadLimit", workers.as_str()),
            ("DFIntSimMidPhaseContactPipelineBatchSize", "128"),
        ] {
            set_compatible(&mut overrides, n, v, &mut kept);
        }
    } else if policy.multithreaded_rendering && policy.physics_mode != PhysicsMode::Latency {
        let workers = render_worker_count.to_string();
        for (n, v) in [
            ("FIntTaskSchedulerThreadMin", workers.as_str()),
            ("FIntTaskSchedulerAsyncTasksMinimumThreadCount", workers.as_str()),
        ] {
            set_compatible(&mut overrides, n, v, &mut kept);
        }
    }
    if (policy.multithreaded_rendering || throughput) && policy.physics_mode != PhysicsMode::Latency {
        let workers = render_worker_count.to_string();
        set_compatible(&mut overrides, "FIntSmoothClusterTaskQueueMaxParallelTasks", &workers, &mut kept);
    }
    Ok((serde_json::Value::Object(overrides).to_string(), kept))
}

pub fn merge_audio_device_menu(base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "audio device menu overrides")?;
    overrides.insert("FFlagDebugUseWebRtcAudioDevices".into(), serde_json::Value::String("False".into()));
    overrides.insert("FFlagRemoteAudioDeviceSync".into(), serde_json::Value::String("False".into()));
    Ok(serde_json::Value::Object(overrides).to_string())
}

pub fn merge_vr(enabled: bool, base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "VR client-settings input")?;
    if enabled {
        for (k, v) in [
            ("FFlagDebugEnableVREmulator", "True"),
            ("FFlagSlowDownRendering", "False"),
            ("FFlagDebugDisableDRS", "True"),
            ("FFlagFixVRAvatarPlacement", "True"),
            ("FFlagVRHaptics", "True"),
        ] {
            overrides.insert(k.into(), serde_json::Value::String(v.into()));
        }
    }
    Ok(serde_json::Value::Object(overrides).to_string())
}

pub fn merge_audio_capture(base_json: &str) -> Result<String, String> {
    let mut overrides = parse_object(base_json, "audio capture client-settings input")?;
    overrides.insert(
        "DFFlagVoiceChatSkipPermissionCheckForTests".into(),
        serde_json::Value::String("False".into()),
    );
    Ok(serde_json::Value::Object(overrides).to_string())
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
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

#[no_mangle]
pub extern "C" fn melon_perf_parse_physics(value: *const c_char, out_mode: *mut i32) -> i32 {
    match parse_physics_mode(&cstr(value)) {
        Some(m) => {
            if !out_mode.is_null() {
                unsafe { *out_mode = m as i32 };
            }
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_physics_name(mode: i32) -> *const c_char {
    match PhysicsMode::from_discriminant(mode) {
        PhysicsMode::Latency => b"latency\0".as_ptr() as *const c_char,
        PhysicsMode::Throughput => b"throughput\0".as_ptr() as *const c_char,
        PhysicsMode::Auto => b"auto\0".as_ptr() as *const c_char,
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_throughput_count(available: i32) -> i32 {
    calculate_throughput_worker_count(available)
}

#[no_mangle]
pub extern "C" fn melon_perf_parse(
    multithreaded: *const c_char,
    memory_mb: *const c_char,
    game_mode: *const c_char,
    physics: *const c_char,
    out_mt: *mut i32,
    out_cores: *mut i32,
    out_mem_mb: *mut u64,
    out_mem_valid: *mut i32,
    out_gamemode: *mut i32,
    out_gamemode_valid: *mut i32,
    out_physics: *mut i32,
    out_physics_valid: *mut i32,
) {
    let p = parse_policy(&cstr(multithreaded), &cstr(memory_mb), &cstr(game_mode), &cstr(physics));
    unsafe {
        if !out_mt.is_null() { *out_mt = p.multithreaded_rendering as i32; }
        if !out_cores.is_null() { *out_cores = p.physical_core_count; }
        if !out_mem_mb.is_null() { *out_mem_mb = p.memory_limit_mb; }
        if !out_mem_valid.is_null() { *out_mem_valid = p.memory_limit_valid as i32; }
        if !out_gamemode.is_null() { *out_gamemode = p.game_mode as i32; }
        if !out_gamemode_valid.is_null() { *out_gamemode_valid = p.game_mode_valid as i32; }
        if !out_physics.is_null() { *out_physics = p.physics_mode as i32; }
        if !out_physics_valid.is_null() { *out_physics_valid = p.physics_valid as i32; }
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_detect_cores() -> i32 {
    detect_available_physical_core_count()
}

fn policy_from(mt: i32, cores: i32, mem: u64, mem_valid: i32, gm: i32, gm_valid: i32, phys: i32, phys_valid: i32) -> Policy {
    Policy {
        multithreaded_rendering: mt != 0,
        physical_core_count: cores,
        memory_limit_mb: mem,
        memory_limit_valid: mem_valid != 0,
        game_mode: GameMode::from_discriminant(gm),
        game_mode_valid: gm_valid != 0,
        physics_mode: PhysicsMode::from_discriminant(phys),
        physics_valid: phys_valid != 0,
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_merge_performance(
    mt: i32, cores: i32, mem: u64, mem_valid: i32, gm: i32, gm_valid: i32, phys: i32, phys_valid: i32,
    base_json: *const c_char,
    out_json: *mut *mut c_char,
    err_out: *mut *mut c_char,
    kept_out: *mut *mut c_char,
) -> i32 {
    let policy = policy_from(mt, cores, mem, mem_valid, gm, gm_valid, phys, phys_valid);
    match merge_performance(&policy, &cstr(base_json)) {
        Ok((merged, kept)) => {
            out_string(out_json, &merged);
            out_string(kept_out, &kept.join("\n"));
            1
        }
        Err(e) => {
            set_err(err_out, &e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_merge_audio_menu(base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    match merge_audio_device_menu(&cstr(base_json)) {
        Ok(m) => { out_string(out_json, &m); 1 }
        Err(e) => { set_err(err_out, &e); 0 }
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_merge_vr(enabled: i32, base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    match merge_vr(enabled != 0, &cstr(base_json)) {
        Ok(m) => { out_string(out_json, &m); 1 }
        Err(e) => { set_err(err_out, &e); 0 }
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_merge_audio_capture(_mic: i32, base_json: *const c_char, out_json: *mut *mut c_char, err_out: *mut *mut c_char) -> i32 {
    match merge_audio_capture(&cstr(base_json)) {
        Ok(m) => { out_string(out_json, &m); 1 }
        Err(e) => { set_err(err_out, &e); 0 }
    }
}

#[no_mangle]
pub extern "C" fn melon_perf_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_forces_best_with_validation() {
        let p = parse_policy("0", "2048", "off", "latency");
        assert!(p.multithreaded_rendering);
        assert_eq!(p.physics_mode, PhysicsMode::Throughput);
        assert!(p.physics_valid);
        assert_eq!(p.memory_limit_mb, 0);
        assert!(p.memory_limit_valid);
        assert_eq!(p.game_mode, GameMode::Auto);
        assert!(p.game_mode_valid);
        assert!(p.physical_core_count >= 1);
        // Malformed memory text keeps the invalid flag (callers may error).
        let bad = parse_policy("0", "abc", "auto", "auto");
        assert!(!bad.memory_limit_valid);
        let bad_gm = parse_policy("0", "0", "bogus", "auto");
        assert!(!bad_gm.game_mode_valid);
    }

    #[test]
    fn physics_parse_and_name() {
        assert_eq!(parse_physics_mode(""), Some(PhysicsMode::Auto));
        assert_eq!(parse_physics_mode("latency"), Some(PhysicsMode::Latency));
        assert_eq!(parse_physics_mode("throughput"), Some(PhysicsMode::Throughput));
        assert_eq!(parse_physics_mode("turbo"), None);
        assert_eq!(physics_mode_name(PhysicsMode::Latency), "latency");
        assert_eq!(calculate_throughput_worker_count(0), 1);
        assert_eq!(calculate_throughput_worker_count(8), 8);
    }

    #[test]
    fn detect_cores_positive() {
        assert!(detect_available_physical_core_count() >= 1);
    }

    #[test]
    fn merge_throughput_and_kept() {
        let mut policy = parse_policy("1", "0", "auto", "throughput");
        policy.physical_core_count = 8;
        let (merged, kept) = merge_performance(&policy, "{\"FIntTaskSchedulerAutoThreadLimit\":\"99\"}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["FFlagFRMUseSteppedFrameTimeTarget"], "True");
        assert_eq!(v["FIntTaskSchedulerAutoThreadLimit"], "99"); // caller wins
        assert!(kept.contains(&"FIntTaskSchedulerAutoThreadLimit".to_string()));
        assert_eq!(v["FIntTaskSchedulerAsyncTasksMinimumThreadCount"], "3");
        assert_eq!(v["FIntSmoothClusterTaskQueueMaxParallelTasks"], "8");
        // Invalid physics mode is an error.
        let mut bad = policy;
        bad.physics_valid = false;
        assert_eq!(merge_performance(&bad, "{}").unwrap_err(), "physics worker mode is invalid");
        // Non-object base rejected.
        assert!(merge_performance(&policy, "[1]").is_err());
    }

    #[test]
    fn merge_audio_and_vr() {
        let merged = merge_audio_device_menu("{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["FFlagRemoteAudioDeviceSync"], "False");
        let merged = merge_vr(true, "{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["FFlagDebugEnableVREmulator"], "True");
        let merged = merge_vr(false, "{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert!(v.get("FFlagDebugEnableVREmulator").is_none());
        let merged = merge_audio_capture("{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["DFFlagVoiceChatSkipPermissionCheckForTests"], "False");
    }
}
