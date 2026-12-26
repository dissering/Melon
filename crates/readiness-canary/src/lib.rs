//! Graphics readiness canary: launch the runtime against a candidate
//! payload in an isolated root, watch readiness markers in its log,
//! and classify the outcome (passed / failed / teardown crash).
//! Rust port of src/update/readiness_canary.cc. Spawning uses
//! std::process::Command by default (posix_spawnfile actions replaced
//! by stdout/stderr redirection to the log file) or a caller-supplied
//! spawn callback with posix_spawn semantics.

use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const BACKEND_DIRECT_VULKAN: i32 = 0;
pub const BACKEND_OPENGL_ES: i32 = 1;
pub const BACKEND_SYSTEM_EGL: i32 = 2;
pub const BACKEND_ANGLE_VULKAN: i32 = 3;
pub const BACKEND_ANGLE_SWIFT_SHADER: i32 = 4;

pub fn backend_name(backend: i32) -> &'static str {
    match backend {
        BACKEND_DIRECT_VULKAN => "direct-vulkan",
        BACKEND_OPENGL_ES => "opengl",
        BACKEND_SYSTEM_EGL => "system",
        BACKEND_ANGLE_VULKAN => "angle-vulkan",
        BACKEND_ANGLE_SWIFT_SHADER => "angle-swiftshader",
        _ => "direct-vulkan",
    }
}

pub fn parse_backend(name: &str) -> Option<i32> {
    match name {
        "" | "vulkan" | "native-vulkan" | "direct-vulkan" | "lavapipe"
        | "vulkan-lavapipe" | "software-vulkan" => Some(BACKEND_DIRECT_VULKAN),
        "gles" | "opengl" | "zink" | "opengl-zink" => Some(BACKEND_OPENGL_ES),
        "auto" | "system" => Some(BACKEND_SYSTEM_EGL),
        "angle-vulkan" => Some(BACKEND_ANGLE_VULKAN),
        "angle-swiftshader" => Some(BACKEND_ANGLE_SWIFT_SHADER),
        _ => None,
    }
}

fn has_positive_number_after(log: &str, marker: &str) -> bool {
    let mut position = 0;
    while let Some(found) = log[position..].find(marker) {
        position += found + marker.len();
        let mut value: u64 = 0;
        let mut digit = false;
        while position < log.len() && log.as_bytes()[position].is_ascii_digit() {
            digit = true;
            value = value
                .wrapping_mul(10)
                .wrapping_add((log.as_bytes()[position] - b'0') as u64);
            position += 1;
        }
        if digit && value > 0 {
            return true;
        }
    }
    false
}

fn validate_audio(log: &str, require_clean_shutdown: bool) -> Result<(), String> {
    if log.contains("[melon][audio] fmod_java init_failed")
        || log.contains("[melon][audio] fmod_java write_failed")
        || log.contains("[melon][audio] fmod_java close_failed")
    {
        return Err("graphics canary observed an FMOD audio failure".to_string());
    }
    let opensl = has_positive_number_after(
        log,
        "[melon][audio] OpenSL playback activity: submitted_buffers=",
    );
    let fmod = has_positive_number_after(
        log,
        "[melon][audio] fmod_java first_submission submitted_buffers=",
    );
    if opensl
        && (!has_positive_number_after(
            log,
            "[melon][audio] OpenSL playback evidence: consumed_buffers=",
        ) || (require_clean_shutdown
            && (!log.contains("[melon][audio] OpenSL player shutdown: submitted=")
                || !log.contains("clean=true"))))
    {
        return Err(
            "graphics canary submitted OpenSL audio without clean consumption".to_string(),
        );
    }
    if fmod
        && (!has_positive_number_after(log, "consumed_buffers=")
            || (require_clean_shutdown
                && (!log.contains("[melon][audio] fmod_java shutdown submitted_buffers=")
                    || !log.contains("pending_buffers=0"))))
    {
        return Err(
            "graphics canary submitted FMOD audio without clean consumption".to_string(),
        );
    }
    Ok(())
}

fn validate_present_evidence(backend: i32, log: &str) -> Result<(), String> {
    for marker in [
        "[compat] legacy binary patches: disabled",
        "[compat] signal-recovery handler disabled",
        "[compat] native allocator retained; host allocator bridges disabled",
    ] {
        if !log.contains(marker) {
            return Err(format!("graphics readiness marker is missing: {marker}"));
        }
    }
    if backend == BACKEND_DIRECT_VULKAN {
        if !log.contains("[window] first Roblox Vulkan frame presented") {
            return Err(
                "Vulkan readiness marker is missing: [window] first Roblox Vulkan frame presented"
                    .to_string(),
            );
        }
        if !has_positive_number_after(log, "[window] vkQueuePresentKHR #") {
            return Err(
                "Vulkan readiness marker is missing: real queue present".to_string(),
            );
        }
    } else {
        for marker in [
            "[window] EGL context and surface initialized via SDL3",
            "[window] OpenGL ES context version=3.",
            "[window] first Roblox frame presented",
        ] {
            if !log.contains(marker) {
                return Err(format!("OpenGL readiness marker is missing: {marker}"));
            }
        }
        if !has_positive_number_after(log, "[window] SwapBuffers #") {
            return Err("OpenGL readiness marker is missing: real EGL swap".to_string());
        }
    }
    if log.contains("[FATAL]")
        || log.contains("Segmentation fault")
        || log.contains("core dumped")
    {
        return Err("graphics readiness log contains a fatal process failure".to_string());
    }
    const MISSING_LIBRARY: &str = "dlopen failed: library \"";
    if let Some(at) = log.find(MISSING_LIBRARY) {
        let name = at + MISSING_LIBRARY.len();
        let end = log[name..].find('"').map(|p| name + p).unwrap_or(log.len());
        return Err(format!("Roblox could not load {}", &log[name..end]));
    }
    Ok(())
}

pub fn validate_readiness_log(backend: i32, log: &str) -> Result<(), String> {
    validate_present_evidence(backend, log)?;
    const STOPPED: &str = "[main] Roblox lifecycle shutdown: Stopped";
    if !log.contains(STOPPED) {
        return Err(format!("graphics readiness marker is missing: {STOPPED}"));
    }
    if backend == BACKEND_DIRECT_VULKAN
        && !log.contains("[vulkan] SDL WSI adapter shut down")
    {
        return Err(
            "Vulkan readiness marker is missing: [vulkan] SDL WSI adapter shut down"
                .to_string(),
        );
    }
    validate_audio(log, true)
}

pub fn validate_teardown_crash_log(backend: i32, log: &str) -> Result<(), String> {
    validate_present_evidence(backend, log)?;
    for marker in [
        "[window] automatic exit requested",
        "[main] window closed, shutting down",
    ] {
        if !log.contains(marker) {
            return Err(format!("graphics readiness marker is missing: {marker}"));
        }
    }
    validate_audio(log, false)
}

fn fatal_reason(log: &str) -> String {
    const PREFIX: &str = "[FATAL] ";
    let Some(start) = log.find(PREFIX) else {
        return String::new();
    };
    let begin = start + PREFIX.len();
    let end = log[begin..].find('\n').map(|p| begin + p).unwrap_or(log.len());
    log[begin..end].to_string()
}

const VULKAN_OVERRIDES: &str = r#"{"FStringGraphicsVulkanShaderMTDenyPattern":"4318:.*"}"#;
const INHERITED_VARS: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_TYPE",
    "SDL_VIDEO_DRIVER",
    "SDL_VIDEODRIVER",
    "MELON_FORCE_WAYLAND",
    "MELON_FORCE_X11",
    "MELON_ANGLE_FORCE_X11",
    "MELON_PREFER_WAYLAND",
    "DBUS_SESSION_BUS_ADDRESS",
    "PULSE_SERVER",
    "PIPEWIRE_REMOTE",
    "XAUTHORITY",
    "LANG",
    "LANGUAGE",
    "TZ",
    "USER",
    "LOGNAME",
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "vk_require_etc2",
    "MESA_LOADER_DRIVER_OVERRIDE",
    "LIBGL_ALWAYS_SOFTWARE",
    "LIBGL_DRIVERS_PATH",
    "GALLIUM_DRIVER",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "DRI_PRIME",
    "__NV_PRIME_RENDER_OFFLOAD",
    "__VK_LAYER_NV_optimus",
    "__GLX_VENDOR_LIBRARY_NAME",
    "LD_LIBRARY_PATH",
    "MELON_RUNTIME_LIBRARY_DIR",
    "MELON_EGL_LIBRARY",
    "MELON_GLES_LIBRARY",
    "MELON_ANGLE_LIB_DIR",
    "GDK_PIXBUF_MODULE_FILE",
    "XDG_DATA_DIRS",
    "GSETTINGS_SCHEMA_DIR",
    "GIO_EXTRA_MODULES",
    "GTK_PATH",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "NO_PROXY",
];

pub type SpawnFn =
    unsafe extern "C" fn(*const c_char, *mut std::ffi::c_void) -> *mut c_char;

#[derive(Clone, Debug)]
pub struct CanaryOptions {
    pub runtime_binary: PathBuf,
    pub payload_directory: PathBuf,
    pub compatibility_manifest: PathBuf,
    pub host_abi_profile: PathBuf,
    pub cache_root: PathBuf,
    pub state_root: PathBuf,
    pub graphics_backend: i32,
    pub timeout_seconds: i32,
    pub spawn: Option<SpawnFn>,
    pub spawn_ctx: *mut std::ffi::c_void,
}

#[derive(Clone, Debug, Default)]
pub struct CanaryResult {
    pub log_path: String,
    pub exit_code: i32,
    pub spawn_error: i32,
    pub teardown_crash: bool,
    pub error: String,
}

impl CanaryResult {
    pub fn ok(&self) -> bool {
        self.error.is_empty()
            && !self.log_path.is_empty()
            && (self.exit_code == 0 || self.teardown_crash)
    }
}

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

extern "C" {
    fn access(path: *const c_char, mode: i32) -> i32;
    fn mkdtemp(template: *mut c_char) -> *mut c_char;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

const X_OK: i32 = 1;
const WNOHANG: i32 = 1;
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;
const SIGSEGV: i32 = 11;

fn is_executable_regular(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        _ => return false,
    }
    let cs = match CString::new(path.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let rc = unsafe { access(cs.as_ptr(), X_OK) };
    rc == 0
}

fn is_regular_real(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn unique_directory(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent)
        .map_err(|_| "cannot create canary parent directory".to_string())?;
    let mut pattern = parent
        .join(format!("{prefix}-XXXXXX"))
        .as_os_str()
        .as_bytes()
        .to_vec();
    pattern.push(0);
    let created = unsafe { mkdtemp(pattern.as_mut_ptr() as *mut c_char) };
    if created.is_null() {
        return Err("cannot create isolated canary directory".to_string());
    }
    Ok(PathBuf::from(
        unsafe { CStr::from_ptr(created) }.to_string_lossy().to_string(),
    ))
}

fn read_log(path: &Path) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(0o400000 | 0o2000000);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err("canary readiness log is unavailable".to_string()),
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= 64 * 1024 * 1024 => {}
        _ => return Err("canary readiness log is invalid or excessive".to_string()),
    }
    let mut contents = Vec::new();
    loop {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => contents.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("cannot read canary readiness log".to_string()),
        }
    }
    Ok(String::from_utf8_lossy(&contents).to_string())
}

fn steady_nanos() -> i64 {
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as i64
}

fn build_environment(options: &CanaryOptions, isolated: &Path) -> Vec<(String, String)> {
    let mut environment: Vec<(String, String)> = Vec::new();
    for name in INHERITED_VARS {
        if let Some(value) = std::env::var_os(name) {
            let value = value.to_string_lossy().to_string();
            if !value.contains('\0') {
                environment.push((name.to_string(), value));
            }
        }
    }
    let add = |environment: &mut Vec<(String, String)>, name: &str, value: &Path| {
        environment.push((name.to_string(), value.display().to_string()));
    };
    add(&mut environment, "HOME", &isolated.join("home"));
    add(&mut environment, "XDG_DATA_HOME", &isolated.join("data"));
    add(&mut environment, "XDG_CACHE_HOME", &isolated.join("cache"));
    add(&mut environment, "XDG_STATE_HOME", &isolated.join("state"));
    add(&mut environment, "XDG_CONFIG_HOME", &isolated.join("config"));
    add(&mut environment, "MELON_DATA_ROOT", &isolated.join("data"));
    add(&mut environment, "MELON_CACHE_ROOT", &isolated.join("cache"));
    add(&mut environment, "MELON_STATE_ROOT", &isolated.join("state"));
    add(&mut environment, "MELON_CONFIG_ROOT", &isolated.join("config"));
    add(
        &mut environment,
        "ROBLOX_LIB_PATH",
        &options.payload_directory.join("libroblox.so"),
    );
    add(
        &mut environment,
        "MELON_ASSET_ROOT",
        &options.payload_directory.join("assets"),
    );
    add(
        &mut environment,
        "MELON_ASSET_PATH",
        &options.payload_directory.join("assets/content"),
    );
    add(
        &mut environment,
        "MELON_COMPATIBILITY_MANIFEST",
        &options.compatibility_manifest,
    );
    let probation = !options.host_abi_profile.as_os_str().is_empty();
    if probation {
        add(
            &mut environment,
            "MELON_HOST_ABI_PROFILE_FILE",
            &options.host_abi_profile,
        );
        environment.push(("MELON_HOST_ABI_CANARY".into(), "1".into()));
        environment.push(("MELON_ALLOW_CANDIDATE_HOST_ABI".into(), "1".into()));
    }
    for (name, value) in [
        ("PATH", "/usr/bin:/bin"),
        ("MELON_SKIP_UPDATE_CHECK", "1"),
        ("MELON_ISOLATED_CANARY", "1"),
        ("MELON_ALLOW_NO_COOKIE_LUA_APP", "1"),
        ("MELON_SKIP_FIRST_LAUNCH_LOGIN", "1"),
        ("MELON_VALIDATE_ROBLOX_COOKIE", "0"),
        ("MELON_IGNORE_WINDOW_CLOSE", "1"),
        ("MELON_DISABLE_SUPPORT_BUNDLE", "1"),
        ("MELON_SKIP_LIBROBLOX_CTORS", "0"),
        ("MELON_ENGINE_TRACE", "1"),
        ("MELON_WINDOW_TRACE", "1"),
        ("MELON_EGL_TRACE", "1"),
        ("MELON_REQUIRE_REAL_GRAPHICS", "1"),
        ("MELON_AUTO_EXIT_AFTER_PRESENT_MS", "5000"),
        ("MELON_STARTUP_THREAD_TIMEOUT_MS", "120000"),
    ] {
        environment.push((name.to_string(), value.to_string()));
    }
    if options.graphics_backend == BACKEND_DIRECT_VULKAN {
        environment.push(("MELON_GRAPHICS_BACKEND".into(), "direct-vulkan".into()));
        environment.push(("MELON_PRELOAD_VULKAN_SHIM".into(), "1".into()));
        environment.push((
            "MELON_CLIENT_SETTINGS_OVERRIDES_JSON".into(),
            VULKAN_OVERRIDES.to_string(),
        ));
    } else {
        environment.push((
            "MELON_GRAPHICS_BACKEND".into(),
            backend_name(options.graphics_backend).to_string(),
        ));
        environment.push(("MELON_PRELOAD_VULKAN_SHIM".into(), "0".into()));
        environment.push(("MELON_SOFTWARE_WINDOW_FALLBACK".into(), "0".into()));
        environment.push((
            "MELON_CLIENT_SETTINGS_OVERRIDES_JSON".into(),
            "{}".into(),
        ));
        if options.graphics_backend == BACKEND_OPENGL_ES {
            environment.push(("MELON_DISABLE_AUTO_ANGLE_FALLBACK".into(), "1".into()));
        }
    }
    environment
}

fn wait_status_word(status: i32) -> (bool, i32, bool, i32) {
    // (exited, exit_code, signaled, signal)
    let signal_part = status & 0x7f;
    if signal_part == 0 {
        (true, (status >> 8) & 0xff, false, 0)
    } else if signal_part != 0x7f {
        (false, 0, true, signal_part)
    } else {
        (false, 0, false, 0)
    }
}

pub fn run_readiness_canary(options: &CanaryOptions) -> CanaryResult {
    let mut result = CanaryResult {
        exit_code: -1,
        ..Default::default()
    };
    if !(1..=600).contains(&options.timeout_seconds) {
        result.error = "canary timeout must be between 1 and 600 seconds".to_string();
        return result;
    }
    if !is_executable_regular(&options.runtime_binary) {
        result.error = "canary runtime is not an executable regular file".to_string();
        return result;
    }
    let isolated = match unique_directory(&options.cache_root, ".native-update-canary") {
        Ok(p) => p,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    for child in ["home", "data", "cache", "state", "config"] {
        if std::fs::create_dir_all(isolated.join(child)).is_err() {
            result.error = "cannot create isolated canary roots".to_string();
            let _ = remove_tree_best_effort(&isolated);
            return result;
        }
    }
    let log_directory = options.state_root.join("logs/update-canary");
    let _ = std::fs::create_dir_all(&log_directory);
    result.log_path = log_directory
        .join(format!(
            "{}-{}-{}.log",
            backend_name(options.graphics_backend),
            std::process::id(),
            steady_nanos()
        ))
        .display()
        .to_string();
    let log_path = PathBuf::from(&result.log_path);
    let mut log_opts = std::fs::OpenOptions::new();
    log_opts
        .write(true)
        .create_new(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let log_file = match log_opts.open(&log_path) {
        Ok(f) => f,
        Err(_) => {
            result.error = "cannot create canary readiness log".to_string();
            let _ = remove_tree_best_effort(&isolated);
            return result;
        }
    };
    let environment = build_environment(options, &isolated);
    let probation = !options.host_abi_profile.as_os_str().is_empty();
    let mut args: Vec<String> = vec!["--windowed".to_string()];
    if probation {
        args.push("--allow-unverified-build".to_string());
    }

    let (child_pid, spawn_error): (i32, i32) = match options.spawn {
        Some(f) => {
            use std::os::unix::io::AsRawFd as _;
            let env_json: Vec<serde_json::Value> = environment
                .iter()
                .map(|(k, v)| serde_json::json!([k, v]))
                .collect();
            let input = serde_json::json!({
                "binary": options.runtime_binary.display().to_string(),
                "args": args,
                "env": env_json,
                "log_fd": log_file.as_raw_fd(),
            });
            let cs = CString::new(input.to_string()).unwrap_or_default();
            let raw = unsafe { f(cs.as_ptr(), options.spawn_ctx) };
            let parsed: serde_json::Value = if raw.is_null() {
                serde_json::Value::Null
            } else {
                let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
                unsafe {
                    let _ = CString::from_raw(raw);
                }
                serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
            };
            (
                parsed.get("pid").and_then(|v| v.as_i64()).unwrap_or(-1) as i32,
                parsed.get("spawn_error").and_then(|v| v.as_i64()).unwrap_or(1) as i32,
            )
        }
        None => {
            use std::os::unix::io::AsRawFd as _;
            let _ = log_file.as_raw_fd();
            let mut command = Command::new(&options.runtime_binary);
            command.args(&args).env_clear();
            for (k, v) in &environment {
                command.env(k, v);
            }
            match log_file.try_clone() {
                Ok(stdout_clone) => {
                    command.stdout(stdout_clone);
                    match log_file.try_clone() {
                        Ok(stderr_clone) => {
                            command.stderr(stderr_clone);
                        }
                        Err(_) => {
                            command.stderr(std::process::Stdio::inherit());
                        }
                    }
                }
                Err(_) => {}
            }
            match command.spawn() {
                Ok(child) => {
                    let pid = child.id() as i32;
                    std::mem::forget(child);
                    (pid, 0)
                }
                Err(e) => (-1, e.raw_os_error().unwrap_or(1)),
            }
        }
    };
    drop(log_file);
    result.spawn_error = spawn_error;
    if spawn_error != 0 {
        result.error = format!(
            "cannot start graphics canary: {}",
            errno_text(&std::io::Error::from_raw_os_error(spawn_error))
        );
        let _ = remove_tree_best_effort(&isolated);
        return result;
    }

    let deadline = Instant::now() + Duration::from_secs(options.timeout_seconds as u64);
    let mut status_word: i32 = 0;
    loop {
        let waited = unsafe { waitpid(child_pid, &mut status_word, WNOHANG) };
        if waited == child_pid {
            break;
        }
        if waited < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            result.error = "cannot wait for graphics canary".to_string();
            break;
        }
        if Instant::now() >= deadline {
            unsafe { kill(child_pid, SIGTERM) };
            let kill_deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < kill_deadline
                && unsafe { waitpid(child_pid, &mut status_word, WNOHANG) } == 0
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            if unsafe { waitpid(child_pid, &mut status_word, WNOHANG) } == 0 {
                unsafe { kill(child_pid, SIGKILL) };
                let _ = unsafe { waitpid(child_pid, &mut status_word, 0) };
            }
            result.error = "graphics canary timed out".to_string();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = remove_tree_best_effort(&isolated);
    if !result.error.is_empty() {
        return result;
    }
    let (exited, code, signaled, signal) = wait_status_word(status_word);
    result.exit_code = if exited {
        code
    } else {
        128 + if signaled { signal } else { 0 }
    };
    let log = match read_log(&log_path) {
        Ok(contents) => contents,
        Err(e) => {
            result.error = e;
            String::new()
        }
    };
    let log_error = result.error.clone();
    let driver_teardown_crash = (signaled && signal == SIGSEGV) || (exited && code == 128);
    if result.exit_code != 0 {
        result.error = format!("graphics canary exited with status {}", result.exit_code);
        if driver_teardown_crash && log_error.is_empty() {
            match validate_teardown_crash_log(options.graphics_backend, &log) {
                Ok(()) => {
                    eprint!(
                        "  [update] graphics canary exited with status {} during teardown after proving readiness\n",
                        result.exit_code
                    );
                    result.error.clear();
                    result.teardown_crash = true;
                    return result;
                }
                Err(e) => {
                    result.error.push_str(&format!("; {e}"));
                }
            }
        } else if driver_teardown_crash && !log_error.is_empty() {
            result.error.push_str(&format!("; {log_error}"));
        } else if let Some(fatal) = {
            let f = fatal_reason(&log);
            if f.is_empty() { None } else { Some(f) }
        } {
            result.error.push_str(&format!("; {fatal}"));
        }
        return result;
    }
    if !log_error.is_empty() {
        result.error = log_error;
        return result;
    }
    if let Err(e) = validate_readiness_log(options.graphics_backend, &log) {
        result.error = e;
    }
    result
}

fn remove_tree_best_effort(path: &Path) {
    // remove_all semantics via the shared helper in update-state is not
    // available here; do a plain recursive removal ignoring errors.
    fn rec(p: &Path) {
        if let Ok(meta) = std::fs::symlink_metadata(p) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let _ = std::fs::set_permissions(
                    p,
                    std::fs::Permissions::from_mode(meta.permissions().mode() | 0o200),
                );
                if let Ok(entries) = std::fs::read_dir(p) {
                    for entry in entries.flatten() {
                        rec(&entry.path());
                    }
                }
                let _ = std::fs::remove_dir(p);
            } else {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    rec(path);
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
pub extern "C" fn melon_rc_name(backend: i32) -> *const c_char {
    match backend_name(backend) {
        "direct-vulkan" => b"direct-vulkan\0".as_ptr() as *const c_char,
        "opengl" => b"opengl\0".as_ptr() as *const c_char,
        "system" => b"system\0".as_ptr() as *const c_char,
        "angle-vulkan" => b"angle-vulkan\0".as_ptr() as *const c_char,
        _ => b"angle-swiftshader\0".as_ptr() as *const c_char,
    }
}

#[no_mangle]
pub extern "C" fn melon_rc_parse_backend(name: *const c_char, out: *mut i32) -> i32 {
    if out.is_null() {
        return 0;
    }
    match parse_backend(&cstr(name)) {
        Some(b) => {
            unsafe { *out = b };
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn melon_rc_validate_log(backend: i32, log: *const u8, log_len: usize, teardown: i32) -> *mut c_char {
    let bytes = if log.is_null() || log_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(log, log_len) }
    };
    let text = String::from_utf8_lossy(bytes).to_string();
    let result = if teardown != 0 {
        validate_teardown_crash_log(backend, &text)
    } else {
        validate_readiness_log(backend, &text)
    };
    out_string(result.err().as_deref().unwrap_or(""))
}

#[no_mangle]
pub extern "C" fn melon_rc_run(input_json: *const c_char, spawn_addr: usize, spawn_ctx: *mut std::ffi::c_void) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let get_path = |k: &str| PathBuf::from(input.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    let spawn: Option<SpawnFn> = if spawn_addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&spawn_addr) })
    };
    let options = CanaryOptions {
        runtime_binary: get_path("runtime_binary"),
        payload_directory: get_path("payload_directory"),
        compatibility_manifest: get_path("compatibility_manifest"),
        host_abi_profile: get_path("host_abi_profile"),
        cache_root: get_path("cache_root"),
        state_root: get_path("state_root"),
        graphics_backend: input
            .get("graphics_backend")
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32,
        timeout_seconds: input
            .get("timeout_seconds")
            .and_then(|v| v.as_i64())
            .unwrap_or(150) as i32,
        spawn,
        spawn_ctx,
    };
    let r = run_readiness_canary(&options);
    let doc = serde_json::json!({
        "error": r.error,
        "log_path": r.log_path,
        "exit_code": r.exit_code,
        "spawn_error": r.spawn_error,
        "teardown_crash": r.teardown_crash,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_rc_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-rc-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_executable(path: &Path, script: &str) {
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    const GOOD_VULKAN_LOG: &str = "\
[compat] legacy binary patches: disabled\n\
[compat] signal-recovery handler disabled\n\
[compat] native allocator retained; host allocator bridges disabled\n\
[window] first Roblox Vulkan frame presented\n\
[window] vkQueuePresentKHR #42\n\
[main] Roblox lifecycle shutdown: Stopped\n\
[vulkan] SDL WSI adapter shut down\n";

    const GOOD_TEARDOWN_LOG: &str = "\
[compat] legacy binary patches: disabled\n\
[compat] signal-recovery handler disabled\n\
[compat] native allocator retained; host allocator bridges disabled\n\
[window] first Roblox Vulkan frame presented\n\
[window] vkQueuePresentKHR #3\n\
[window] automatic exit requested\n\
[main] window closed, shutting down\n";

    #[test]
    fn backend_parse_and_name() {
        assert_eq!(parse_backend(""), Some(0));
        assert_eq!(parse_backend("vulkan"), Some(0));
        assert_eq!(parse_backend("native-vulkan"), Some(0));
        assert_eq!(parse_backend("direct-vulkan"), Some(0));
        assert_eq!(parse_backend("gles"), Some(1));
        assert_eq!(parse_backend("opengl"), Some(1));
        assert_eq!(parse_backend("auto"), Some(2));
        assert_eq!(parse_backend("system"), Some(2));
        assert_eq!(parse_backend("angle-vulkan"), Some(3));
        assert_eq!(parse_backend("angle-swiftshader"), Some(4));
        assert_eq!(parse_backend("zink"), Some(1));
        assert_eq!(parse_backend("opengl-zink"), Some(1));
        assert_eq!(parse_backend("lavapipe"), Some(0));
        assert_eq!(parse_backend("vulkan-lavapipe"), Some(0));
        assert_eq!(parse_backend("software-vulkan"), Some(0));
        assert_eq!(parse_backend("metal"), None);
        assert_eq!(backend_name(0), "direct-vulkan");
        assert_eq!(backend_name(1), "opengl");
        assert_eq!(backend_name(2), "system");
        assert_eq!(backend_name(99), "direct-vulkan");
    }

    #[test]
    fn readiness_log_rules() {
        assert!(validate_readiness_log(0, GOOD_VULKAN_LOG).is_ok());
        // Missing stopped marker.
        let no_stop = GOOD_VULKAN_LOG.replace("[main] Roblox lifecycle shutdown: Stopped\n", "");
        assert_eq!(
            validate_readiness_log(0, &no_stop).unwrap_err(),
            "graphics readiness marker is missing: [main] Roblox lifecycle shutdown: Stopped"
        );
        // Missing queue evidence.
        let no_queue = GOOD_VULKAN_LOG.replace("[window] vkQueuePresentKHR #42\n", "[window] vkQueuePresentKHR #0\n");
        assert_eq!(
            validate_readiness_log(0, &no_queue).unwrap_err(),
            "Vulkan readiness marker is missing: real queue present"
        );
        // Fatal marker present.
        let fatal = format!("{GOOD_VULKAN_LOG}[FATAL] boom\n");
        assert_eq!(
            validate_readiness_log(0, &fatal).unwrap_err(),
            "graphics readiness log contains a fatal process failure"
        );
        // Dropped library named.
        let dlopen_fail = format!("{GOOD_VULKAN_LOG}dlopen failed: library \"libfoo.so\" missing\n");
        assert_eq!(
            validate_readiness_log(0, &dlopen_fail).unwrap_err(),
            "Roblox could not load libfoo.so"
        );
        // Teardown variant passes without stopped/shutdown markers.
        assert!(validate_teardown_crash_log(0, GOOD_TEARDOWN_LOG).is_ok());
        // EGL backend requires its own markers.
        let egl_log = "\
[compat] legacy binary patches: disabled\n\
[compat] signal-recovery handler disabled\n\
[compat] native allocator retained; host allocator bridges disabled\n\
[window] EGL context and surface initialized via SDL3\n\
[window] OpenGL ES context version=3.2\n\
[window] first Roblox frame presented\n\
[window] SwapBuffers #9\n\
[main] Roblox lifecycle shutdown: Stopped\n";
        assert!(validate_readiness_log(1, egl_log).is_ok(), "{:?}", validate_readiness_log(1, egl_log));
        assert!(validate_readiness_log(0, egl_log).is_err());
    }

    #[test]
    fn audio_evidence_rules() {
        let base = format!("{GOOD_VULKAN_LOG}[melon][audio] OpenSL playback activity: submitted_buffers=10\n");
        // Submitted but never consumed -> error (readiness requires clean).
        assert_eq!(
            validate_readiness_log(0, &base).unwrap_err(),
            "graphics canary submitted OpenSL audio without clean consumption"
        );
        let consumed = format!("{base}[melon][audio] OpenSL playback evidence: consumed_buffers=10\n[melon][audio] OpenSL player shutdown: submitted=10 clean=true\n");
        assert!(validate_readiness_log(0, &consumed).is_ok());
        let fmod_fail = format!("{GOOD_VULKAN_LOG}[melon][audio] fmod_java init_failed\n");
        assert_eq!(
            validate_readiness_log(0, &fmod_fail).unwrap_err(),
            "graphics canary observed an FMOD audio failure"
        );
    }

    struct CanaryFixture {
        dir: PathBuf,
        payload: PathBuf,
        compat: PathBuf,
    }

    fn fixture(name: &str, script: &str) -> (CanaryFixture, CanaryOptions) {
        let dir = temp_root(name);
        let payload = dir.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        let compat = dir.join("compat.json");
        std::fs::write(&compat, b"{}").unwrap();
        let runtime = dir.join("fake-runtime");
        write_executable(&runtime, script);
        let fixture = CanaryFixture { dir: dir.clone(), payload: payload.clone(), compat: compat.clone() };
        let options = CanaryOptions {
            runtime_binary: runtime,
            payload_directory: payload,
            compatibility_manifest: compat,
            host_abi_profile: PathBuf::new(),
            cache_root: dir.join("cache"),
            state_root: dir.join("state"),
            graphics_backend: 0,
            timeout_seconds: 10,
            spawn: None,
            spawn_ctx: std::ptr::null_mut(),
        };
        (fixture, options)
    }

    fn good_script() -> String {
        format!("#!/bin/sh\ncat <<'LOG'\n{}LOG\nexit 0\n", GOOD_VULKAN_LOG)
    }

    #[test]
    fn run_canary_success_and_env() {
        let (f, mut options) = fixture("run-ok", &good_script());
        let result = run_readiness_canary(&options);
        assert!(result.error.is_empty(), "{}", result.error);
        assert!(result.ok(), "{result:?}");
        assert!(Path::new(&result.log_path).exists());
        // Isolated roots cleaned up.
        let cache_entries = std::fs::read_dir(f.dir.join("cache")).map(|rd| rd.count()).unwrap_or(0);
        assert_eq!(cache_entries, 0);
        options.timeout_seconds = 0;
        assert_eq!(
            run_readiness_canary(&options).error,
            "canary timeout must be between 1 and 600 seconds"
        );
        options.timeout_seconds = 10;
        options.runtime_binary = f.dir.join("missing-runtime");
        assert_eq!(
            run_readiness_canary(&options).error,
            "canary runtime is not an executable regular file"
        );
    }

    #[test]
    fn run_canary_exit_paths() {
        // Nonzero exit with a fatalline in the log appends the reason.
        let script = format!("#!/bin/sh\nprintf '[FATAL] exploded badly\\n'\nexit 7\n");
        let (_f, options) = fixture("run-exit7", &script);
        let result = run_readiness_canary(&options);
        assert_eq!(result.exit_code, 7);
        assert_eq!(result.error, "graphics canary exited with status 7; exploded badly");
        assert!(!result.teardown_crash);
        // SIGSEGV after teardown markers still passes as teardown crash.
        let script = format!("#!/bin/sh\ncat <<'LOG'\n{}LOG\nkill -SEGV $$\n", GOOD_TEARDOWN_LOG);
        let (_f, options) = fixture("run-segv", &script);
        let result = run_readiness_canary(&options);
        assert!(result.teardown_crash, "{result:?}");
        assert!(result.error.is_empty(), "{}", result.error);
        assert!(result.ok());
    }

    #[test]
    fn run_canary_timeout() {
        let (_f, mut options) = fixture("run-timeout", "#!/bin/sh\nsleep 5\n");
        options.timeout_seconds = 1;
        let started = std::time::Instant::now();
        let result = run_readiness_canary(&options);
        assert_eq!(result.error, "graphics canary timed out");
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    }

    unsafe extern "C" fn fake_spawn_fail(_input: *const c_char, _ctx: *mut std::ffi::c_void) -> *mut c_char {
        let doc = serde_json::json!({"spawn_error": 13, "pid": -1});
        CString::new(doc.to_string()).unwrap().into_raw()
    }

    #[test]
    fn run_canary_spawn_failure() {
        let (_f, mut options) = fixture("run-spawnfail", "#!/bin/sh\nexit 0\n");
        options.spawn = Some(fake_spawn_fail);
        let result = run_readiness_canary(&options);
        assert_eq!(result.spawn_error, 13);
        assert_eq!(result.error, "cannot start graphics canary: Permission denied");
    }

    #[test]
    fn environment_build_isolation() {
        let (_f, mut options) = fixture("envbuild", "#!/bin/sh\nexit 0\n");
        options.host_abi_profile = PathBuf::from("/tmp/some-profile.json");
        let isolated = Path::new("/isolated-root");
        let env = build_environment(&options, isolated);
        let get = |name: &str| {
            env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
        };
        assert_eq!(get("HOME").as_deref(), Some("/isolated-root/home"));
        assert_eq!(get("MELON_HOST_ABI_PROFILE_FILE").as_deref(), Some("/tmp/some-profile.json"));
        assert_eq!(get("MELON_HOST_ABI_CANARY").as_deref(), Some("1"));
        assert_eq!(get("PATH").as_deref(), Some("/usr/bin:/bin"));
        assert_eq!(get("MELON_GRAPHICS_BACKEND").as_deref(), Some("direct-vulkan"));
        assert!(get("MELON_CLIENT_SETTINGS_OVERRIDES_JSON").unwrap().contains("4318"));
        // Vulkan overrides must not leak into the EGL branch.
        options.graphics_backend = 1;
        options.host_abi_profile = PathBuf::new();
        let env = build_environment(&options, isolated);
        let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        assert_eq!(get("MELON_GRAPHICS_BACKEND").as_deref(), Some("opengl"));
        assert_eq!(get("MELON_DISABLE_AUTO_ANGLE_FALLBACK").as_deref(), Some("1"));
        assert_eq!(get("MELON_HOST_ABI_CANARY"), None);
    }
}
