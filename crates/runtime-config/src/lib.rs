//! RuntimeConfig construction from the process environment.
//! Rust port of src/runtime/runtime_config.cc: FromEnvironment plus the
//! proxy/deadzone/graphics-backend helpers. The C++ RuntimeConfig class
//! and header are unchanged; the .cc assigns fields from the JSON this
//! crate returns. Environment access goes through a callback so the
//! variable list lives in exactly one place (here).

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};

pub type GetFn = unsafe extern "C" fn(*const c_char, *mut c_void) -> *mut c_char;
pub type FreeFn = unsafe extern "C" fn(*mut c_char, *mut c_void);

pub struct Env<'a> {
    pub get: GetFn,
    pub free: FreeFn,
    pub ctx: *mut c_void,
    pub _marker: std::marker::PhantomData<&'a ()>,
}

impl Env<'_> {
    pub fn get(&self, name: &str) -> Option<String> {
        let Ok(cs) = CString::new(name) else { return None };
        let raw = unsafe { (self.get)(cs.as_ptr(), self.ctx) };
        if raw.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
        unsafe { (self.free)(raw, self.ctx) };
        Some(text)
    }
    pub fn get_or(&self, name: &str, default: &str) -> String {
        self.get(name).unwrap_or_else(|| default.to_string())
    }
}

// ------------------------------------------------------------ helpers --

fn legacy_enabled(env: &Env, name: &str) -> bool {
    matches!(env.get(name), Some(v) if !v.is_empty() && v != "0")
}

fn read_boolean(value: Option<&str>, default: bool, valid: &mut bool) -> bool {
    let Some(v) = value else { return default };
    match v {
        "1" | "true" | "on" => true,
        "0" | "false" | "off" => false,
        _ => {
            *valid = false;
            default
        }
    }
}

fn input_enabled(value: Option<&str>) -> Option<bool> {
    value.map(|v| v == "on" || v == "1" || v == "true")
}

/// std::strtol prefix parse (base 10): skips leading whitespace, takes
/// an optional sign and digit run, ignores trailing junk. Returns the
/// saturated long value and whether any digit was consumed.
fn strtol_prefix(value: &str) -> (i64, bool) {
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let neg = i < bytes.len() && bytes[i] == b'-';
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start = i;
    let mut result: i64 = 0;
    let mut overflow = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        let digit = (bytes[i] - b'0') as i64;
        match result.checked_mul(10).and_then(|r| r.checked_add(digit)) {
            Some(v) => result = v,
            None => overflow = true,
        }
        i += 1;
    }
    if i == start {
        return (0, false);
    }
    if overflow {
        return (if neg { i64::MIN } else { i64::MAX }, true);
    }
    (if neg { -result } else { result }, true)
}

fn read_positive_int(value: Option<&str>, default: i32) -> i32 {
    let Some(v) = value else { return default };
    if v.is_empty() {
        return default;
    }
    let (parsed, any) = strtol_prefix(v);
    if !any || parsed == i64::MAX || parsed == i64::MIN || parsed <= 0 || parsed > i32::MAX as i64 {
        // ERANGE saturation also lands here (strtol returns LONG_MAX).
        return default;
    }
    parsed as i32
}

/// std::from_chars for i32: optional '-', digits, full consumption.
fn parse_from_chars_i32(value: &str) -> Option<i32> {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0;
    let neg = bytes[0] == b'-';
    if neg {
        i = 1;
        if bytes.len() == 1 {
            return None;
        }
    }
    if !bytes[i..].iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<i32>().ok()
}

pub fn parse_controller_deadzone(value: &str) -> Option<i32> {
    match parse_from_chars_i32(value) {
        Some(p) if (0..=50).contains(&p) => Some(p),
        _ => None,
    }
}

fn parse_server_history_limit(value: &str) -> Option<i32> {
    match parse_from_chars_i32(value) {
        Some(p) if (0..=100).contains(&p) => Some(p),
        _ => None,
    }
}

pub fn graphics_backend_code(value: &str) -> i32 {
    match value {
        "" | "auto" => 0, // kAuto
        "system" | "gles" | "opengl" => 1, // kSystem
        "vulkan" | "native-vulkan" | "direct-vulkan" => 2, // kVulkan
        "angle-vulkan" => 3,
        "angle-swiftshader" => 4,
        _ => 5, // kUnknown
    }
}

fn valid_device_value(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.bytes().all(|b| b >= 0x20 && b != 0x7f)
}

fn canonical_device(name: &str) -> &str {
    match name {
        "pc" => "pc-windows-11",
        "mobile" => "mobile-pixel-7",
        "console" | "console-xbox-series-x" => "console-ps5",
        other => other,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceProfile {
    pub name: String,
    pub cache_key: String,
    pub device_class: i32, // 0 pc, 1 mobile, 2 console
    pub platform_name: String,
    pub display_name: String,
    pub manufacturer: String,
    pub model: String,
    pub brand: String,
    pub device_code: String,
    pub device_sku: String,
    pub soc_model: String,
    pub roblox_http_user_agent: String,
    pub touch_enabled: bool,
    pub mouse_enabled: bool,
    pub keyboard_enabled: bool,
    pub pc_hardware: bool,
}

fn device_profiles() -> [DeviceProfile; 3] {
    let p = |name: &str, class: i32, platform: &str, display: &str, manufacturer: &str,
             model: &str, brand: &str, code: &str, sku: &str, soc: &str, ua: &str,
             touch: bool, mouse: bool, keyboard: bool, pc_hw: bool| DeviceProfile {
        name: name.into(),
        cache_key: name.into(),
        device_class: class,
        platform_name: platform.into(),
        display_name: display.into(),
        manufacturer: manufacturer.into(),
        model: model.into(),
        brand: brand.into(),
        device_code: code.into(),
        device_sku: sku.into(),
        soc_model: soc.into(),
        roblox_http_user_agent: ua.into(),
        touch_enabled: touch,
        mouse_enabled: mouse,
        keyboard_enabled: keyboard,
        pc_hardware: pc_hw,
    };
    [
        p("pc-windows-11", 0, "Windows", "Windows 11 PC", "Microsoft", "Windows 11 PC",
          "Microsoft", "windows11", "windows-11-x86_64", "x86_64", "Roblox/WinInet",
          false, true, true, true),
        p("mobile-pixel-7", 1, "Android", "Google Pixel 7", "Google", "Pixel 7",
          "google", "panther", "panther", "Google Tensor G2", "",
          true, false, false, false),
        p("console-ps5", 2, "PlayStation", "PlayStation 5", "Sony Interactive Entertainment",
          "PlayStation 5", "PlayStation", "prospero", "ps5", "AMD custom Zen 2 / RDNA 2",
          "Roblox/XboxOne", false, true, true, false),
    ]
}

fn find_device_profile(name: &str) -> Option<DeviceProfile> {
    let canonical = canonical_device(name);
    device_profiles().into_iter().find(|p| p.name == canonical)
}

fn custom_cache_key(profile: &DeviceProfile) -> String {
    // FNV-1a variant from BuildCustomDeviceProfileCacheKey.
    let mut hash: u64 = 14695981039346656037;
    let mut consume = |hash: &mut u64, value: &str| {
        for byte in value.bytes() {
            *hash ^= byte as u64;
            *hash = hash.wrapping_mul(1099511628211);
        }
        *hash ^= 0xff;
        *hash = hash.wrapping_mul(1099511628211);
    };
    consume(&mut hash, &profile.name);
    consume(&mut hash, &profile.platform_name);
    consume(&mut hash, &profile.display_name);
    consume(&mut hash, &profile.manufacturer);
    consume(&mut hash, &profile.model);
    consume(&mut hash, &profile.brand);
    consume(&mut hash, &profile.device_code);
    consume(&mut hash, &profile.device_sku);
    consume(&mut hash, &profile.soc_model);
    format!("{hash:016x}")
}

// --------------------------------------------------------------- proxy --

#[derive(Clone, Debug, PartialEq)]
pub struct NetworkProxy {
    pub scheme: String,
    pub host: String,
    pub port: i32,
    pub username: String,
    pub password: String,
}

pub fn parse_network_proxy(
    host: &str,
    port: &str,
    scheme: &str,
    username: &str,
    password: &str,
) -> Option<NetworkProxy> {
    let normalized = match scheme {
        "http" | "https" => "http",
        "socks" | "socks5" | "socks5h" => "socks5h",
        _ => return None,
    };
    if (username.is_empty() && !password.is_empty())
        || username.contains('\0')
        || password.contains('\0')
        || (normalized == "socks5h" && (username.len() > 255 || password.len() > 255))
    {
        return None;
    }
    if host.is_empty()
        || port.is_empty()
        || host.contains("://")
        || host.bytes().any(|b| {
            b <= 0x20 || b == 0x7f || matches!(b, b'/' | b'\\' | b'@' | b'[' | b']' | b'?' | b'#')
        })
    {
        return None;
    }
    let parsed_port = parse_from_chars_i32(port)?;
    if parsed_port <= 0 || parsed_port > 65535 {
        return None;
    }
    Some(NetworkProxy {
        scheme: normalized.into(),
        host: host.into(),
        port: parsed_port,
        username: username.into(),
        password: password.into(),
    })
}

fn encode_proxy_credential(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0xf) as usize] as char);
        }
    }
    out
}

pub fn build_network_proxy_url(proxy: &NetworkProxy, include_credentials: bool) -> String {
    let ipv6 = proxy.host.contains(':');
    let credentials = if include_credentials && !proxy.username.is_empty() {
        format!(
            "{}:{}@",
            encode_proxy_credential(&proxy.username),
            encode_proxy_credential(&proxy.password)
        )
    } else {
        String::new()
    };
    format!(
        "{}://{}{}{}{}:{}",
        proxy.scheme,
        credentials,
        if ipv6 { "[" } else { "" },
        proxy.host,
        if ipv6 { "]" } else { "" },
        proxy.port
    )
}


// ------------------------------------------- local policy parse helpers --
// Replicated from crates/performance-policy and crates/frame-rate-policy
// (see Cargo.toml note on staticlib symbol collisions). Semantics are
// identical to those crates' parse_policy / parse_frame_rate.

fn detect_physical_core_count() -> i32 {
    extern "C" {
        fn sched_getaffinity(pid: i32, size: usize, set: *mut u8) -> i32;
    }
    fn logical_fallback(allowed: usize) -> i32 {
        if allowed > 0 {
            return allowed as i32;
        }
        std::thread::available_parallelism()
            .map(|n| n.get() as i32)
            .unwrap_or(1)
            .max(1)
    }
    let mut set = vec![0u8; 128];
    let rc = unsafe { sched_getaffinity(0, set.len(), set.as_mut_ptr()) };
    if rc != 0 {
        return logical_fallback(0);
    }
    let allowed: Vec<usize> = (0..1024usize)
        .filter(|cpu| set[cpu / 8] & (1 << (cpu % 8)) != 0)
        .collect();
    let mut physical = std::collections::BTreeSet::new();
    for cpu in allowed.iter().copied() {
        let read_topology = |name: &str| -> Option<i32> {
            let text = std::fs::read_to_string(format!(
                "/sys/devices/system/cpu/cpu{cpu}/topology/{name}"
            ))
            .ok()?;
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

struct PerfParse {
    physical_core_count: i32,
    memory_limit_valid: bool,
    game_mode_valid: bool,
}

fn perf_parse(memory_limit_mb: &str, game_mode: &str) -> PerfParse {
    // Mirrors performance-policy::parse_policy with forced-best values:
    // multithreaded rendering and physics throughput always on, memory
    // cap always 0, GameMode always auto; validity flags still computed
    // from the supplied text.
    let memory_limit_valid = {
        let parsed = if !memory_limit_mb.is_empty()
            && memory_limit_mb.bytes().all(|b| b.is_ascii_digit())
        {
            memory_limit_mb.parse::<u64>().ok()
        } else {
            None
        };
        matches!(parsed, Some(v) if v <= u64::MAX / (1024 * 1024))
    };
    let game_mode_valid = matches!(
        game_mode,
        "auto" | "on" | "1" | "true" | "off" | "0" | "false"
    );
    PerfParse {
        physical_core_count: detect_physical_core_count(),
        memory_limit_valid,
        game_mode_valid,
    }
}

/// Mirrors frame-rate-policy::parse_frame_rate. Returns (mode, fixed_fps)
/// with modes 0 unmanaged, 1 display, 2 fixed, 3 unlimited, 4 invalid.
fn frame_rate_parse(value: &str) -> (i32, i32) {
    if value.is_empty() || value == "-1" {
        return (0, 0);
    }
    if value == "display" {
        return (1, 0);
    }
    if value == "unlimited" {
        return (3, 0);
    }
    match parse_from_chars_i32(value) {
        Some(fps) if fps > 0 => (2, fps),
        _ => (4, 0),
    }
}

// ---------------------------------------------------------- FromEnvironment --

const VR_OPTION_VARIABLES: &[&str] = &[
    "MELON_VR_RUNTIME",
    "MELON_VR_SRGB",
    "MELON_VR_RENDER_SCALE",
    "MELON_VR_DESKTOP_MIRROR",
    "MELON_VR_KEYBOARD",
    "MELON_VR_WORLD_SCALE",
    "MELON_VR_HAND_POSE_SOURCE",
    "MELON_VR_HAND_PITCH_OFFSET",
    "XR_RUNTIME_JSON",
];

const UNSAFE_OVERRIDES: &[&str] = &[
    "MELON_APP_BRIDGE_APP_START_THREAD",
    "MELON_CALL_REAL_APP_BRIDGE_INIT_THREAD",
    "MELON_START_LUA_APP_DM_THREAD",
    "MELON_CALL_REAL_APP_BRIDGE_UPDATE_SURFACE_THREAD",
    "MELON_CALL_REAL_APP_BRIDGE_START_THREAD",
    "MELON_SEND_APP_READY_THREAD",
    "MELON_SEND_GAME_LOADED_THREAD",
];

const ROBLOX_DISCORD_APPLICATION_ID: &str = "363445589247131668";

fn is_discord_application_id(value: &str) -> bool {
    value.is_empty()
        || ((17..=20).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit()))
}

fn is_discord_optional_text(value: &str, maximum: usize) -> bool {
    value.len() <= maximum && value.bytes().all(|b| b >= 0x20 && b != 0x7f)
}

fn is_discord_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && is_discord_optional_text(value, maximum)
}

pub fn from_environment(env: &Env, bundled_discord_app_id: &str) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    let mut put = |out: &mut serde_json::Map<String, serde_json::Value>, k: &str, v: serde_json::Value| {
        out.insert(k.into(), v);
    };

    let headless = legacy_enabled(env, "MELON_HEADLESS");
    put(&mut out, "headless", serde_json::json!(headless));

    // VR enable/mode resolution.
    let mut vr_enabled = false;
    let mut vr_mode = 0i32; // kOff
    let mut vr_valid = true;
    if let Some(enabled) = env.get("MELON_VR_ENABLED") {
        vr_enabled = read_boolean(Some(&enabled), false, &mut vr_valid);
        vr_mode = if vr_enabled { 1 } else { 0 };
    } else if let Some(mode) = env.get("MELON_VR_MODE") {
        if mode == "auto" {
            vr_mode = 2;
        } else {
            vr_enabled = read_boolean(Some(&mode), false, &mut vr_valid);
            vr_mode = if vr_enabled { 1 } else { 0 };
        }
    }
    put(&mut out, "vr_enabled", serde_json::json!(vr_enabled));
    put(&mut out, "vr_mode", serde_json::json!(vr_mode));
    put(&mut out, "vr_valid", serde_json::json!(vr_valid));

    put(&mut out, "use_libsecret", serde_json::json!(env.get_or("MELON_USE_LIBSECRET", "0") == "1"));
    put(&mut out, "open_game_directly", serde_json::json!(env.get_or("MELON_OPEN_GAME_DIRECTLY", "0") == "1"));
    put(&mut out, "close_on_leave", serde_json::json!(env.get_or("MELON_CLOSE_ON_LEAVE", "0") == "1"));
    put(&mut out, "roblox_library_path", serde_json::json!(env.get_or("ROBLOX_LIB_PATH", "rbx_bin/libroblox.so")));
    let backend_name = env.get_or("MELON_GRAPHICS_BACKEND", "direct-vulkan");
    put(&mut out, "graphics_backend_name", serde_json::json!(backend_name));
    put(&mut out, "graphics_backend", serde_json::json!(graphics_backend_code(&backend_name)));
    put(&mut out, "window_width", serde_json::json!(read_positive_int(env.get("MELON_WIN_WIDTH").as_deref(), 1280)));
    put(&mut out, "window_height", serde_json::json!(read_positive_int(env.get("MELON_WIN_HEIGHT").as_deref(), 720)));
    put(&mut out, "window_title", serde_json::json!(env.get_or("MELON_WIN_TITLE", "Roblox")));
    let mut high_dpi_valid = true;
    let high_dpi = read_boolean(env.get("MELON_WIN_HIGH_DPI").as_deref(), false, &mut high_dpi_valid);
    put(&mut out, "window_high_dpi", serde_json::json!(high_dpi));
    put(&mut out, "window_high_dpi_valid", serde_json::json!(high_dpi_valid));
    put(&mut out, "theme_mode", serde_json::json!(env.get_or("MELON_THEME", "roblox")));
    let server_history = match env.get("MELON_SERVER_HISTORY") {
        Some(v) => parse_server_history_limit(&v).unwrap_or(20),
        None => 20,
    };
    put(&mut out, "server_history", serde_json::json!(server_history));

    // Device profile selection.
    let configured_device = env.get("MELON_DEVICE_PROFILE");
    let has_explicit_device = matches!(&configured_device, Some(v) if !v.is_empty());
    let legacy_playability = env.get("MELON_DESKTOP_PLAYABILITY");
    let has_legacy_playability = legacy_playability.is_some();
    let desktop_playability = match &legacy_playability {
        None => true,
        Some(v) => v != "0" && v != "off" && v != "false",
    };
    let selected_device: String = if has_explicit_device {
        configured_device.clone().unwrap()
    } else if has_legacy_playability {
        if desktop_playability {
            "pc-windows-11".into()
        } else {
            "mobile-pixel-7".into()
        }
    } else {
        "pc-windows-11".into()
    };
    let found_profile = find_device_profile(&selected_device);
    let mut device_profile_valid = found_profile.is_some();
    let mut profile = found_profile.unwrap_or_else(|| device_profiles()[0].clone());
    // Input capabilities start from the profile unless the legacy
    // playability switch (without an explicit device) drives them.
    let (mut touch, mut mouse, mut keyboard) = if !has_legacy_playability || has_explicit_device {
        (profile.touch_enabled, profile.mouse_enabled, profile.keyboard_enabled)
    } else {
        (false, true, true)
    };
    let raw_mouse_default = false;
    let mut raw_mouse = raw_mouse_default;
    let mut system_cursor = false;
    let mut hardware_cursor = false;
    if let Some(v) = input_enabled(env.get("MELON_TOUCH_MODE").as_deref()) { touch = v; }
    if let Some(v) = input_enabled(env.get("MELON_MOUSE_MODE").as_deref()) { mouse = v; }
    if let Some(v) = input_enabled(env.get("MELON_KEYBOARD_MODE").as_deref()) { keyboard = v; }
    if let Some(v) = input_enabled(env.get("MELON_RAW_MOUSE").as_deref()) { raw_mouse = v; }
    if let Some(v) = input_enabled(env.get("MELON_SYSTEM_CURSOR").as_deref()) { system_cursor = v; }
    if let Some(v) = input_enabled(env.get("MELON_HARDWARE_CURSOR").as_deref()) { hardware_cursor = v; }
    let mut deadzone = 5;
    if let Some(v) = env.get("MELON_CONTROLLER_DEADZONE") {
        if let Some(p) = parse_controller_deadzone(&v) {
            deadzone = p;
        }
    }
    // Device profile field overrides (short-circuit like the C++ && chain).
    let mut customized = false;
    let overrides: [(&str, usize, fn(&mut DeviceProfile) -> &mut String); 8] = [
        ("MELON_DEVICE_PLATFORM_NAME", 128, |p| &mut p.platform_name),
        ("MELON_DEVICE_NAME", 128, |p| &mut p.display_name),
        ("MELON_DEVICE_MANUFACTURER", 128, |p| &mut p.manufacturer),
        ("MELON_DEVICE_MODEL", 128, |p| &mut p.model),
        ("MELON_DEVICE_BRAND", 64, |p| &mut p.brand),
        ("MELON_DEVICE_CODE", 64, |p| &mut p.device_code),
        ("MELON_DEVICE_SKU", 64, |p| &mut p.device_sku),
        ("MELON_DEVICE_SOC_MODEL", 128, |p| &mut p.soc_model),
    ];
    for (variable, maximum, field) in overrides {
        if !device_profile_valid {
            break;
        }
        let Some(value) = env.get(variable) else { continue };
        if !valid_device_value(&value, maximum) {
            device_profile_valid = false;
            break;
        }
        let target = field(&mut profile);
        if *target != value {
            customized = true;
            *target = value;
        }
    }
    // NOTE: the C++ initializes device_profile_valid_ before overrides as
    // (profile found) && chain; a not-found profile keeps the default
    // profile values but valid=false and no overrides are applied.
    if customized && device_profile_valid {
        profile.cache_key = custom_cache_key(&profile);
    }
    put(&mut out, "device_profile_valid", serde_json::json!(device_profile_valid));
    put(&mut out, "device_profile", serde_json::json!({
        "name": profile.name,
        "cache_key": profile.cache_key,
        "device_class": profile.device_class,
        "platform_name": profile.platform_name,
        "display_name": profile.display_name,
        "manufacturer": profile.manufacturer,
        "model": profile.model,
        "brand": profile.brand,
        "device_code": profile.device_code,
        "device_sku": profile.device_sku,
        "soc_model": profile.soc_model,
        "roblox_http_user_agent": profile.roblox_http_user_agent,
        "touch_enabled": profile.touch_enabled,
        "mouse_enabled": profile.mouse_enabled,
        "keyboard_enabled": profile.keyboard_enabled,
        "pc_hardware": profile.pc_hardware,
    }));
    put(&mut out, "input_touch", serde_json::json!(touch));
    put(&mut out, "input_mouse", serde_json::json!(mouse));
    put(&mut out, "input_keyboard", serde_json::json!(keyboard));
    put(&mut out, "input_raw_mouse", serde_json::json!(raw_mouse));
    put(&mut out, "input_system_cursor", serde_json::json!(system_cursor));
    put(&mut out, "input_hardware_cursor", serde_json::json!(hardware_cursor));
    put(&mut out, "input_deadzone", serde_json::json!(deadzone));

    let user_agent = match env.get("MELON_USER_AGENT") {
        Some(v) if !v.is_empty() => Some(v),
        _ if !profile.roblox_http_user_agent.is_empty() => {
            Some(profile.roblox_http_user_agent.clone())
        }
        _ => None,
    };
    put(&mut out, "roblox_http_user_agent", serde_json::json!(user_agent));

    let (fr_mode, fr_fps) = frame_rate_parse(&env.get_or("MELON_FRAME_RATE_LIMIT", "-1"));
    let (vr_mode_fr, vr_fps) = frame_rate_parse(&env.get_or("MELON_VR_FRAME_RATE_LIMIT", "unlimited"));
    put(&mut out, "frame_rate", serde_json::json!({"mode": fr_mode, "fixed_fps": fr_fps}));
    put(&mut out, "vr_frame_rate", serde_json::json!({"mode": vr_mode_fr, "fixed_fps": vr_fps}));
    put(&mut out, "vr_anti_aliasing", serde_json::json!(env.get_or("MELON_VR_ANTI_ALIASING", "fxaa")));
    let mut vr_spatial = true;
    if let Some(v) = input_enabled(env.get("MELON_VR_SPATIAL_TOOLBAR").as_deref()) {
        vr_spatial = v;
    }
    put(&mut out, "vr_spatial_toolbar", serde_json::json!(vr_spatial));
    let vr_options: Vec<serde_json::Value> = VR_OPTION_VARIABLES
        .iter()
        .filter_map(|name| env.get(name).map(|v| serde_json::json!([name, v])))
        .collect();
    put(&mut out, "vr_options", serde_json::Value::Array(vr_options));
    put(&mut out, "vsync_mode", serde_json::json!(env.get_or("MELON_VSYNC", "auto")));

    // strtol-prefix reads for render size (no full-consume requirement).
    let render_dim = |name: &str| -> i32 {
        let text = env.get_or(name, "0");
        let (value, any) = strtol_prefix(&text);
        if any && (0..=7680).contains(&value) {
            value as i32
        } else {
            0
        }
    };
    put(&mut out, "render_width", serde_json::json!(render_dim("MELON_RENDER_WIDTH")));
    put(&mut out, "render_height", serde_json::json!(render_dim("MELON_RENDER_HEIGHT")));
    let quality = {
        let text = env.get_or("MELON_QUALITY_LEVEL", "0");
        let (value, any) = strtol_prefix(&text);
        let consumed_all = {
            // *quality_end == '\0' : digits consumed the whole string
            // (strtol also skips leading whitespace/sign; replicate by
            // checking the suffix after the numeric prefix is empty).
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') { i += 1; }
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') { i += 1; }
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() { j += 1; }
            any && j == bytes.len()
        };
        if consumed_all && (0..=21).contains(&value) {
            value as i32
        } else {
            0
        }
    };
    put(&mut out, "quality_level", serde_json::json!(quality));
    put(&mut out, "texture_compression", serde_json::json!(true));
    put(&mut out, "smooth_texture_loading", serde_json::json!(true));
    put(&mut out, "asset_overlay", serde_json::json!(env.get_or("MELON_ASSET_OVERLAY", "1") != "0"));
    put(&mut out, "texture_overrides", serde_json::json!(env.get_or("MELON_TEXTURE_OVERRIDES", "1") != "0"));

    let performance = perf_parse(
        &env.get_or("MELON_MEMORY_LIMIT_MB", "0"),
        &env.get_or("MELON_GAMEMODE", "auto"),
    );
    // Forced-best values mirror performance-policy::parse_policy: the
    // multithreaded/physics/game-mode inputs are validated in the
    // runtime-config-file layer; here only validity flags carry over.
    put(&mut out, "performance", serde_json::json!({
        "multithreaded_rendering": true,
        "physical_core_count": performance.physical_core_count,
        "memory_limit_mb": 0,
        "memory_limit_valid": performance.memory_limit_valid,
        "game_mode": 0,
        "game_mode_valid": performance.game_mode_valid,
        "physics_worker_mode": 2,
        "physics_worker_mode_valid": true,
    }));

    let audio_out = env.get_or("MELON_AUDIO_OUTPUT_DEVICE", "default");
    let audio_out_valid = valid_device_value(&audio_out, 512);
    let audio_in = env.get_or("MELON_AUDIO_INPUT_DEVICE", "default");
    let audio_in_valid = valid_device_value(&audio_in, 512);
    put(&mut out, "audio_output_device", serde_json::json!(audio_out));
    put(&mut out, "audio_output_device_valid", serde_json::json!(audio_out_valid));
    put(&mut out, "audio_input_device", serde_json::json!(audio_in));
    put(&mut out, "audio_input_device_valid", serde_json::json!(audio_in_valid));
    put(&mut out, "use_system_proxy", serde_json::json!(legacy_enabled(env, "MELON_USE_SYSTEM_PROXY")));

    let network_proxy = read_network_proxy(env);
    put(&mut out, "network_proxy", match &network_proxy {
        Some(p) => serde_json::json!({"present": true, "scheme": p.scheme, "host": p.host, "port": p.port, "username": p.username, "password": p.password}),
        None => serde_json::json!({"present": false}),
    });

    let (ca_present, ca_path, ca_valid) = match env.get("MELON_CA_BUNDLE") {
        Some(v) => {
            let valid = !v.is_empty() && std::path::Path::new(&v).is_absolute();
            (true, v, valid)
        }
        None => (false, String::new(), true),
    };
    put(&mut out, "ca_bundle", serde_json::json!({"present": ca_present, "path": ca_path, "valid": ca_valid}));

    // Discord RPC.
    let mut discord_booleans_valid = true;
    let rb = |name: &str, default: bool, valid: &mut bool| {
        read_boolean(env.get(name).as_deref(), default, valid)
    };
    let d_enabled = rb("MELON_DISCORD_RPC_ENABLED", true, &mut discord_booleans_valid);
    let d_show_place = rb("MELON_DISCORD_RPC_SHOW_PLACE_NAME", true, &mut discord_booleans_valid);
    let d_show_elapsed = rb("MELON_DISCORD_RPC_SHOW_ELAPSED_TIME", true, &mut discord_booleans_valid);
    let d_join_enabled = rb("MELON_DISCORD_RPC_JOIN_ENABLED", true, &mut discord_booleans_valid);
    let d_public_only = rb("MELON_DISCORD_RPC_PUBLIC_SERVERS_ONLY", true, &mut discord_booleans_valid);
    let join_button_label = env.get_or(
        "MELON_DISCORD_RPC_JOIN_BUTTON_LABEL",
        "Join Server",
    );
    let app = env.get_or("MELON_DISCORD_APP", "melon");
    let mut application_id = env.get_or("MELON_DISCORD_APPLICATION_ID", bundled_discord_app_id);
    if app == "roblox" && (application_id.is_empty() || application_id == bundled_discord_app_id) {
        application_id = ROBLOX_DISCORD_APPLICATION_ID.to_string();
    }
    let text_browsing = env.get_or("MELON_DISCORD_RPC_TEXT_BROWSING", "Browsing experiences");
    let text_joining = env.get_or("MELON_DISCORD_RPC_TEXT_JOINING", "Joining an experience");
    let text_playing = env.get_or("MELON_DISCORD_RPC_TEXT_PLAYING", "Playing {place_name}");
    let text_unknown = env.get_or("MELON_DISCORD_RPC_TEXT_UNKNOWN_PLACE", "Unknown experience");
    let mut discord_presence_valid = true;
    let presence = |name: &str, default: &str, maximum: usize, valid: &mut bool| -> String {
        let value = env.get(name).unwrap_or_else(|| default.to_string());
        *valid = *valid && is_discord_optional_text(&value, maximum);
        value
    };
    let text_title = presence("MELON_DISCORD_RPC_TEXT_TITLE", "Roblox", 128, &mut discord_presence_valid);
    let text_state = presence("MELON_DISCORD_RPC_TEXT_STATE", "by {creator_name}", 128, &mut discord_presence_valid);
    let image_large = presence("MELON_DISCORD_RPC_IMAGE_LARGE", "{place_icon}", 512, &mut discord_presence_valid);
    let image_large_text = presence("MELON_DISCORD_RPC_IMAGE_LARGE_TEXT", "{place_name}", 128, &mut discord_presence_valid);
    let image_small = presence("MELON_DISCORD_RPC_IMAGE_SMALL", "roblox_small", 512, &mut discord_presence_valid);
    let image_small_text = presence("MELON_DISCORD_RPC_IMAGE_SMALL_TEXT", "Roblox", 128, &mut discord_presence_valid);
    let discord_valid = discord_booleans_valid
        && discord_presence_valid
        && (app == "melon" || app == "roblox")
        && is_discord_application_id(&application_id)
        && is_discord_text(&join_button_label, 32)
        && is_discord_text(&text_browsing, 128)
        && is_discord_text(&text_joining, 128)
        && is_discord_text(&text_playing, 128)
        && is_discord_text(&text_unknown, 128);
    put(&mut out, "discord_rpc", serde_json::json!({
        "enabled": d_enabled,
        "show_place_name": d_show_place,
        "show_elapsed_time": d_show_elapsed,
        "join_enabled": d_join_enabled,
        "public_servers_only": d_public_only,
        "join_button_label": join_button_label,
        "application_id": application_id,
        "text": {
            "title": text_title,
            "browsing": text_browsing,
            "joining": text_joining,
            "playing": text_playing,
            "state": text_state,
            "unknown_place": text_unknown,
        },
        "images": {
            "large": image_large,
            "large_text": image_large_text,
            "small": image_small,
            "small_text": image_small_text,
        },
    }));
    put(&mut out, "discord_rpc_valid", serde_json::json!(discord_valid));

    let unsafe_overrides: Vec<serde_json::Value> = UNSAFE_OVERRIDES
        .iter()
        .filter(|name| legacy_enabled(env, name))
        .map(|name| serde_json::json!(name))
        .collect();
    put(&mut out, "unsafe_overrides", serde_json::Value::Array(unsafe_overrides));

    serde_json::Value::Object(out)
}

fn read_network_proxy(env: &Env) -> Option<NetworkProxy> {
    let host = env.get("MELON_HTTP_PROXY_HOST")?;
    if host.is_empty() {
        return None;
    }
    let port = env.get("MELON_HTTP_PROXY_PORT")?;
    let scheme = env.get_or("MELON_HTTP_PROXY_SCHEME", "http");
    parse_network_proxy(
        &host,
        &port,
        &scheme,
        &env.get_or("MELON_HTTP_PROXY_USERNAME", ""),
        &env.get_or("MELON_HTTP_PROXY_PASSWORD", ""),
    )
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

#[no_mangle]
pub extern "C" fn melon_rc_from_env(
    get_addr: usize,
    free_addr: usize,
    ctx: *mut c_void,
    bundled_app_id: *const c_char,
) -> *mut c_char {
    if get_addr == 0 || free_addr == 0 {
        return std::ptr::null_mut();
    }
    let env = Env {
        get: unsafe { std::mem::transmute_copy(&get_addr) },
        free: unsafe { std::mem::transmute_copy(&free_addr) },
        ctx,
        _marker: std::marker::PhantomData,
    };
    let doc = from_environment(&env, &cstr(bundled_app_id));
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_rc_parse_deadzone(value: *const c_char) -> i32 {
    parse_controller_deadzone(&cstr(value)).unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn melon_rc_graphics_backend(value: *const c_char) -> i32 {
    graphics_backend_code(&cstr(value))
}

#[no_mangle]
pub extern "C" fn melon_rc_parse_proxy(
    host: *const c_char,
    port: *const c_char,
    scheme: *const c_char,
    username: *const c_char,
    password: *const c_char,
) -> *mut c_char {
    match parse_network_proxy(&cstr(host), &cstr(port), &cstr(scheme), &cstr(username), &cstr(password)) {
        Some(p) => {
            let doc = serde_json::json!({"scheme": p.scheme, "host": p.host, "port": p.port, "username": p.username, "password": p.password});
            CString::new(doc.to_string()).unwrap_or_default().into_raw()
        }
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_rc_build_proxy_url(
    scheme: *const c_char,
    host: *const c_char,
    port: i32,
    username: *const c_char,
    password: *const c_char,
    include_credentials: i32,
) -> *mut c_char {
    let proxy = NetworkProxy {
        scheme: cstr(scheme),
        host: cstr(host),
        port,
        username: cstr(username),
        password: cstr(password),
    };
    let url = build_network_proxy_url(&proxy, include_credentials != 0);
    CString::new(url).unwrap_or_default().into_raw()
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
    use std::collections::BTreeMap;

    // Test Env backed by a BTreeMap through the same fn-pointer shape the
    // FFI uses: get copies out a CString the free fn releases.
    unsafe extern "C" fn map_get(name: *const c_char, ctx: *mut c_void) -> *mut c_char {
        let map = unsafe { &*(ctx as *const BTreeMap<String, String>) };
        let key = unsafe { CStr::from_ptr(name) }.to_string_lossy().to_string();
        match map.get(&key) {
            Some(v) => CString::new(v.clone()).unwrap().into_raw(),
            None => std::ptr::null_mut(),
        }
    }
    unsafe extern "C" fn map_free(p: *mut c_char, _ctx: *mut c_void) {
        if !p.is_null() {
            unsafe { let _ = CString::from_raw(p); }
        }
    }

    fn from_map(vars: &[(&str, &str)]) -> serde_json::Value {
        let map: BTreeMap<String, String> =
            vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let env = Env {
            get: map_get,
            free: map_free,
            ctx: &map as *const _ as *mut c_void,
            _marker: std::marker::PhantomData,
        };
        from_environment(&env, "1549428231927500843")
    }

    #[test]
    fn defaults_empty_env() {
        let v = from_map(&[]);
        assert_eq!(v["headless"], false);
        assert_eq!(v["vr_enabled"], false);
        assert_eq!(v["vr_mode"], 0);
        assert_eq!(v["graphics_backend"], 2);
        assert_eq!(v["window_width"], 1280);
        assert_eq!(v["window_title"], "Roblox");
        assert_eq!(v["server_history"], 20);
        assert_eq!(v["device_profile"]["name"], "pc-windows-11");
        assert_eq!(v["input_touch"], false);
        assert_eq!(v["input_mouse"], true);
        assert_eq!(v["frame_rate"]["mode"], 0);
        assert_eq!(v["vr_frame_rate"]["mode"], 3); // unlimited
        assert_eq!(v["discord_rpc"]["application_id"], "1549428231927500843");
        assert_eq!(v["discord_rpc_valid"], true);
        assert_eq!(v["roblox_http_user_agent"], "Roblox/WinInet");
    }

    #[test]
    fn vr_resolution() {
        let v = from_map(&[("MELON_VR_ENABLED", "on")]);
        assert_eq!(v["vr_enabled"], true);
        assert_eq!(v["vr_mode"], 1);
        let v = from_map(&[("MELON_VR_ENABLED", "yes")]);
        assert_eq!(v["vr_valid"], false);
        assert_eq!(v["vr_enabled"], false);
        let v = from_map(&[("MELON_VR_MODE", "auto")]);
        assert_eq!(v["vr_mode"], 2);
        assert_eq!(v["vr_valid"], true);
        let v = from_map(&[("MELON_VR_MODE", "on"), ("MELON_VR_ENABLED", "off")]);
        assert_eq!(v["vr_enabled"], false); // ENABLED wins
        assert_eq!(v["vr_mode"], 0);
    }

    #[test]
    fn device_selection_and_caps() {
        let v = from_map(&[("MELON_DEVICE_PROFILE", "mobile")]);
        assert_eq!(v["device_profile"]["name"], "mobile-pixel-7");
        assert_eq!(v["input_touch"], true);
        assert_eq!(v["input_mouse"], false);
        // Legacy playability off selects mobile profile but does NOT copy
        // its input caps (legacy precedence quirk).
        let v = from_map(&[("MELON_DESKTOP_PLAYABILITY", "0")]);
        assert_eq!(v["device_profile"]["name"], "mobile-pixel-7");
        assert_eq!(v["input_touch"], false);
        assert_eq!(v["input_mouse"], true);
        // Explicit touch mode still applies afterward.
        let v = from_map(&[("MELON_DESKTOP_PLAYABILITY", "0"), ("MELON_TOUCH_MODE", "on")]);
        assert_eq!(v["input_touch"], true);
        // Unknown device: invalid, default profile retained.
        let v = from_map(&[("MELON_DEVICE_PROFILE", "toaster")]);
        assert_eq!(v["device_profile_valid"], false);
        assert_eq!(v["device_profile"]["name"], "pc-windows-11");
    }

    #[test]
    fn device_overrides_and_cache_key() {
        let v = from_map(&[
            ("MELON_DEVICE_NAME", "My Deck"),
            ("MELON_DEVICE_BRAND", "Valve"),
        ]);
        assert_eq!(v["device_profile"]["display_name"], "My Deck");
        assert_eq!(v["device_profile"]["brand"], "Valve");
        let key1 = v["device_profile"]["cache_key"].as_str().unwrap().to_string();
        assert_eq!(key1.len(), 16);
        assert_ne!(key1, "pc-windows-11");
        // Invalid override value invalidates and stops the chain.
        let v = from_map(&[
            ("MELON_DEVICE_NAME", "Ok"),
            ("MELON_DEVICE_BRAND", ""),
            ("MELON_DEVICE_CODE", "should-not-apply"),
        ]);
        assert_eq!(v["device_profile_valid"], false);
        assert_eq!(v["device_profile"]["display_name"], "Ok");
        assert_eq!(v["device_profile"]["device_code"], "windows11");
    }

    #[test]
    fn strtol_quirks() {
        // ReadPositiveInt: trailing junk ignored (strtol prefix).
        let v = from_map(&[("MELON_WIN_WIDTH", "640abc"), ("MELON_WIN_HEIGHT", " 800")]);
        assert_eq!(v["window_width"], 640);
        assert_eq!(v["window_height"], 800);
        let v = from_map(&[("MELON_WIN_WIDTH", "-5"), ("MELON_WIN_HEIGHT", "0")]);
        assert_eq!(v["window_width"], 1280);
        assert_eq!(v["window_height"], 720);
        // Render dims: prefix parse, range-checked, junk tolerated.
        let v = from_map(&[("MELON_RENDER_WIDTH", "1280"), ("MELON_RENDER_HEIGHT", "99999")]);
        assert_eq!(v["render_width"], 1280);
        assert_eq!(v["render_height"], 0);
        // Quality requires full consumption.
        let v = from_map(&[("MELON_QUALITY_LEVEL", "7"), ("MELON_CONTROLLER_DEADZONE", "12")]);
        assert_eq!(v["quality_level"], 7);
        assert_eq!(v["input_deadzone"], 12);
        let v = from_map(&[("MELON_QUALITY_LEVEL", "7x")]);
        assert_eq!(v["quality_level"], 0);
    }

    #[test]
    fn discord_app_id_rules() {
        let v = from_map(&[("MELON_DISCORD_APP", "roblox")]);
        assert_eq!(v["discord_rpc"]["application_id"], "363445589247131668");
        let v = from_map(&[
            ("MELON_DISCORD_APP", "roblox"),
            ("MELON_DISCORD_APPLICATION_ID", "99999999999999999"),
        ]);
        assert_eq!(v["discord_rpc"]["application_id"], "99999999999999999");
        let v = from_map(&[("MELON_DISCORD_APP", "spotify")]);
        assert_eq!(v["discord_rpc_valid"], false);
        let v = from_map(&[("MELON_DISCORD_RPC_ENABLED", "maybe")]);
        assert_eq!(v["discord_rpc_valid"], false);
        assert_eq!(v["discord_rpc"]["enabled"], true); // default retained
    }

    #[test]
    fn proxy_from_env_and_url() {
        let v = from_map(&[
            ("MELON_HTTP_PROXY_HOST", "127.0.0.1"),
            ("MELON_HTTP_PROXY_PORT", "8080"),
            ("MELON_HTTP_PROXY_SCHEME", "socks5"),
            ("MELON_HTTP_PROXY_USERNAME", "u s"),
            ("MELON_HTTP_PROXY_PASSWORD", "p@ss"),
        ]);
        assert_eq!(v["network_proxy"]["present"], true);
        assert_eq!(v["network_proxy"]["scheme"], "socks5h");
        let v = from_map(&[
            ("MELON_HTTP_PROXY_HOST", "127.0.0.1"),
            ("MELON_HTTP_PROXY_PORT", "70000"),
        ]);
        assert_eq!(v["network_proxy"]["present"], false);
        let proxy = NetworkProxy {
            scheme: "http".into(),
            host: "::1".into(),
            port: 8080,
            username: "u s".into(),
            password: "p@ss".into(),
        };
        assert_eq!(
            build_network_proxy_url(&proxy, true),
            "http://u%20s:p%40ss@[::1]:8080"
        );
        assert_eq!(build_network_proxy_url(&proxy, false), "http://[::1]:8080");
    }

    #[test]
    fn misc_legacy_flags() {
        let v = from_map(&[
            ("MELON_HEADLESS", "1"),
            ("MELON_SEND_GAME_LOADED_THREAD", "1"),
            ("MELON_SEND_APP_READY_THREAD", "0"),
            ("MELON_FRAME_RATE_LIMIT", "120"),
            ("MELON_CA_BUNDLE", "relative/path.pem"),
        ]);
        assert_eq!(v["headless"], true);
        assert_eq!(v["unsafe_overrides"], serde_json::json!(["MELON_SEND_GAME_LOADED_THREAD"]));
        assert_eq!(v["frame_rate"], serde_json::json!({"mode": 2, "fixed_fps": 120}));
        assert_eq!(v["ca_bundle"]["valid"], false);
        assert_eq!(v["ca_bundle"]["present"], true);
    }
}
