//! Runtime-config YAML loading/flattening: bounded file read, then the
//! libyaml document walk that produces the dotted-key value map
//! (`graphics.quality_level` -> scalar text). Rust port of LoadYaml /
//! ParseYaml / ReadMapping / ReadNestedMapping in
//! src/runtime/runtime_config_file.cc. ValidateAndMap, Resolve, and the
//! environment exporters stay in C++ behind the unchanged header API.
//!
//! Fidelity notes vs libyaml scalar text: serde_yaml resolves tagged
//! scalars (`True` -> true, `0x10` -> 16) where libyaml keeps raw text,
//! maps empty/`~` values to Null (read here as the empty scalar), and
//! rejects duplicate keys and multi-document streams at parse time
//! (reported as "invalid YAML in <source>" instead of the specific
//! duplicate-key messages). Melon-written configs (lowercase booleans,
//! plain decimals) are unaffected. Error strings otherwise match.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{CStr, CString};
use std::io::Read;
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;

pub type ValueMap = BTreeMap<String, String>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoadOutcome {
    pub loaded: bool,
    pub error: String,
    pub values: ValueMap,
}

extern "C" {
    fn close(fd: i32) -> i32;
}

fn read_config_file(path: &Path) -> Result<Option<String>, String> {
    // Ok(None) = file missing (ENOENT): loaded=false, no error.
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(2) => return Ok(None),
        Err(_) => {
            return Err(format!(
                "cannot open runtime configuration: {}",
                path.display()
            ))
        }
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_CONFIG_BYTES => {}
        _ => {
            return Err(
                "runtime configuration must be a regular file no larger than 1 MiB".to_string(),
            )
        }
    }
    let mut contents: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if contents.len() as u64 + n as u64 > MAX_CONFIG_BYTES {
                    return Err("runtime configuration exceeds 1 MiB".to_string());
                }
                contents.extend_from_slice(&buffer[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(format!(
                    "cannot read runtime configuration: {}",
                    path.display()
                ))
            }
        }
    }
    // Mirror the C++ close() check before handing contents on.
    let fd = file.as_raw_fd();
    std::mem::forget(file);
    if unsafe { close(fd) } != 0 {
        return Err(format!(
            "cannot close runtime configuration: {}",
            path.display()
        ));
    }
    // libyaml consumed arbitrary bytes; serde_yaml needs UTF-8. Invalid
    // UTF-8 surfaces downstream as a parse failure, as with libyaml
    // rejecting the stream.
    Ok(Some(String::from_utf8_lossy(&contents).to_string()))
}

pub fn load_yaml_file(path: &Path) -> LoadOutcome {
    match read_config_file(path) {
        Ok(Some(contents)) => parse_yaml(&contents, &path.display().to_string()),
        Ok(None) => LoadOutcome::default(),
        Err(error) => LoadOutcome {
            loaded: false,
            error,
            values: ValueMap::new(),
        },
    }
}

/// Scalar text for a YAML node: containers and tags become "" (the
/// libyaml Scalar() helper's non-scalar result); Null is the empty
/// scalar Melon configs write for unset values.
fn scalar_text(value: &serde_yaml::Value) -> String {
    match value {
        serde_yaml::Value::Null => String::new(),
        serde_yaml::Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        serde_yaml::Value::Number(n) => n.to_string(),
        serde_yaml::Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn is_scalar(value: &serde_yaml::Value) -> bool {
    matches!(
        value,
        serde_yaml::Value::Null
            | serde_yaml::Value::Bool(_)
            | serde_yaml::Value::Number(_)
            | serde_yaml::Value::String(_)
    )
}

fn mapping_pairs(
    value: &serde_yaml::Value,
) -> Option<Vec<(serde_yaml::Value, serde_yaml::Value)>> {
    match value {
        serde_yaml::Value::Mapping(map) => {
            Some(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        }
        _ => None,
    }
}

fn read_mapping(
    section_value: &serde_yaml::Value,
    section: &str,
    values: &mut ValueMap,
) -> Result<(), String> {
    let Some(pairs) = mapping_pairs(section_value) else {
        return Err(format!("{section} must be a mapping"));
    };
    let mut keys = HashSet::new();
    for (key_node, value_node) in &pairs {
        let key = scalar_text(key_node);
        if key.is_empty() {
            return Err(format!("{section} contains a non-scalar or empty key"));
        }
        if !keys.insert(key.clone()) {
            return Err(format!("{section} contains duplicate key: {key}"));
        }
        if !is_scalar(value_node) {
            return Err(format!("{section}.{key} must be a scalar"));
        }
        values.insert(format!("{section}.{key}"), scalar_text(value_node));
    }
    Ok(())
}

fn read_nested_mapping(
    section_value: &serde_yaml::Value,
    section: &str,
    remaining_depth: i32,
    values: &mut ValueMap,
) -> Result<(), String> {
    let Some(pairs) = mapping_pairs(section_value) else {
        return Err(format!("{section} must be a mapping"));
    };
    let mut keys = HashSet::new();
    for (key_node, value_node) in &pairs {
        let key = scalar_text(key_node);
        if key.is_empty() {
            return Err(format!("{section} contains a non-scalar or empty key"));
        }
        if !keys.insert(key.clone()) {
            return Err(format!("{section} contains duplicate key: {key}"));
        }
        let path = format!("{section}.{key}");
        if is_scalar(value_node) {
            values.insert(path, scalar_text(value_node));
            continue;
        }
        if mapping_pairs(value_node).is_none() || remaining_depth <= 0 {
            return Err(format!("{path} must be a scalar"));
        }
        read_nested_mapping(value_node, &path, remaining_depth - 1, values)?;
    }
    Ok(())
}

const MAPPING_SECTIONS: &[&str] = &[
    "runtime", "appearance", "auth", "vr", "graphics", "performance", "audio", "window",
    "input", "compatibility", "network", "overlay", "assets", "launcher",
];

pub fn parse_yaml(contents: &str, source: &str) -> LoadOutcome {
    let mut outcome = LoadOutcome::default();
    let document: serde_yaml::Value = match serde_yaml::from_str(contents) {
        Ok(v) => v,
        Err(_) => {
            outcome.error = format!("invalid YAML in {source}");
            return outcome;
        }
    };
    let Some(pairs) = mapping_pairs(&document) else {
        outcome.error = "runtime configuration root must be a mapping".to_string();
        return outcome;
    };
    let mut top_level_keys = HashSet::new();
    let mut valid = true;
    for (key_node, value_node) in &pairs {
        let key = scalar_text(key_node);
        if key.is_empty() || !top_level_keys.insert(key.clone()) {
            outcome.error = "runtime configuration has an empty or duplicate key".to_string();
            valid = false;
            break;
        }
        match key.as_str() {
            "version" => {
                if !is_scalar(value_node) {
                    outcome.error = "version must be a scalar".to_string();
                    valid = false;
                    break;
                }
                outcome.values.insert("version".into(), scalar_text(value_node));
            }
            "device" => {
                if is_scalar(value_node) {
                    outcome.values.insert("device".into(), scalar_text(value_node));
                } else if mapping_pairs(value_node).is_some() {
                    outcome.values.insert("device.__mapping".into(), "true".to_string());
                    if let Err(error) =
                        read_mapping(value_node, &key, &mut outcome.values)
                    {
                        outcome.error = error;
                        valid = false;
                        break;
                    }
                } else {
                    outcome.error =
                        "device must be a preset scalar or detailed mapping".to_string();
                    valid = false;
                    break;
                }
            }
            _ if MAPPING_SECTIONS.contains(&key.as_str()) => {
                if let Err(error) = read_mapping(value_node, &key, &mut outcome.values) {
                    outcome.error = error;
                    valid = false;
                    break;
                }
            }
            "integrations" => {
                if let Err(error) =
                    read_nested_mapping(value_node, &key, 2, &mut outcome.values)
                {
                    outcome.error = error;
                    valid = false;
                    break;
                }
            }
            _ => {
                // Other top-level sections belong to subsystems such as
                // the updater; this loader ignores rather than misparses.
            }
        }
    }
    outcome.loaded = valid;
    outcome
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn outcome_json(outcome: &LoadOutcome) -> *mut c_char {
    let values: serde_json::Map<String, serde_json::Value> = outcome
        .values
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
        .collect();
    let doc = serde_json::json!({
        "loaded": outcome.loaded,
        "error": outcome.error,
        "values": values,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_rcf_load_file(path: *const c_char) -> *mut c_char {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    let p = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(path) }.to_bytes()));
    outcome_json(&load_yaml_file(p))
}

#[no_mangle]
pub extern "C" fn melon_rcf_parse_text(text: *const c_char, source: *const c_char) -> *mut c_char {
    if text.is_null() {
        return std::ptr::null_mut();
    }
    outcome_json(&parse_yaml(&cstr(text), &cstr(source)))
}

#[no_mangle]
pub extern "C" fn melon_rcf_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}


// ------------------------------------------------------- ValidateAndMap --
//
// Port of ValidateAndMap + its helpers from runtime_config_file.cc:
// translate the flattened YAML value map into environment variables,
// validating each key. Error strings and check order match the C++.
// (graphics.quality_level is intentionally absent from SUPPORTED_KEYS,
// exactly as in the C++: it is reported as an unknown key and dropped
// by Resolve's culprit loop.)

pub type EnvMap = BTreeMap<String, String>;

const SUPPORTED_KEYS: &[&str] = &[
    "version",
    "device",
    "device.__mapping",
    "device.type",
    "device.platform",
    "device.name",
    "device.manufacturer",
    "device.model",
    "device.brand",
    "device.code",
    "device.sku",
    "device.soc_model",
    "device.touch",
    "device.mouse",
    "device.keyboard",
    "runtime.headless",
    "auth.use_libsecret",
    "runtime.roblox_library",
    "vr.enabled",
    "vr.mode",
    "vr.play_button",
    "vr.anti_aliasing",
    "vr.spatial_toolbar",
    "vr.frame_rate_limit",
    "vr.runtime",
    "vr.runtime_manifest",
    "vr.srgb",
    "vr.render_scale",
    "vr.desktop_mirror",
    "vr.keyboard",
    "vr.world_scale",
    "vr.hand_pose_source",
    "vr.hand_pitch_offset",
    "launcher.server_history",
    "launcher.after_play",
    "launcher.check_servers",
    "launcher.reopen_after_game",
    "launcher.open_game_directly",
    "launcher.quick_settings",
    "launcher.home_background",
    "launcher.home_background_image",
    "launcher.window_opacity",
    "appearance.theme",
    "graphics.backend",
    "graphics.frame_rate_limit",
    "graphics.vsync",
    "graphics.render_width",
    "graphics.render_height",
    "graphics.texture_compression",
    "graphics.smooth_texture_loading",
    "assets.overlay",
    "assets.texture_overrides",
    "graphics.present_mode",
    "performance.multithreaded_rendering",
    "performance.physics_worker_mode",
    "performance.memory_limit_mb",
    "performance.gamemode",
    "audio.output_device",
    "audio.input_device",
    "window.width",
    "window.height",
    "window.title",
    "window.high_dpi",
    "window.close_on_leave",
    "input.touch_enabled",
    "input.raw_mouse",
    "input.system_cursor",
    "input.hardware_cursor",
    "input.controller_deadzone",
    "compatibility.desktop_playability",
    "network.use_system_proxy",
    "network.proxy_host",
    "network.proxy_port",
    "network.proxy_scheme",
    "network.proxy_username",
    "network.proxy_password",
    "network.ca_bundle",
    // Retired: still accepted so old configs load, and ignored.
    "graphics.small_texture_upscale",
    "integrations.fleasion.enabled",
    "integrations.fleasion.proxy_mode",
    "integrations.fleasion.proxy_port",
    "integrations.fleasion.ca_certificate",
    "integrations.fleasion.clear_cache_on_launch",
    "integrations.discord_rpc.enabled",
    "integrations.discord_rpc.show_place_name",
    "integrations.discord_rpc.show_elapsed_time",
    "integrations.discord_rpc.app",
    "integrations.discord_rpc.application_id",
    "integrations.discord_rpc.join.enabled",
    "integrations.discord_rpc.join.public_servers_only",
    "integrations.discord_rpc.join.button_label",
    "integrations.discord_rpc.text.browsing",
    "integrations.discord_rpc.text.joining",
    "integrations.discord_rpc.text.playing",
    "integrations.discord_rpc.text.state",
    "integrations.discord_rpc.text.unknown_place",
    "integrations.discord_rpc.text.title",
    "integrations.discord_rpc.images.large",
    "integrations.discord_rpc.images.large_text",
    "integrations.discord_rpc.images.small",
    "integrations.discord_rpc.images.small_text",
];

fn parse_bool_strict(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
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

fn parse_positive_int(value: &str) -> Option<i32> {
    parse_from_chars_i32(value).filter(|v| *v > 0)
}

fn parse_u64_strict(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok()
}

fn is_number_in_range(value: &str, minimum: f64, maximum: f64) -> bool {
    if value.is_empty() || value.starts_with('+') {
        return false;
    }
    match value.parse::<f64>() {
        Ok(parsed) => parsed >= minimum && parsed <= maximum,
        Err(_) => false,
    }
}

fn list_of_choices(names: &[&str]) -> String {
    let mut text = String::new();
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            text.push_str(if index + 1 < names.len() {
                ", "
            } else if names.len() > 2 {
                ", or "
            } else {
                " or "
            });
        }
        text.push_str(name);
    }
    text
}

fn format_g(value: f64) -> String {
    // Mirrors printf %g for the constants used here (0.25, 2, 0.1, 10, 90).
    let s = value.to_string();
    s
}

fn valid_bounded_value(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.bytes().all(|b| b >= 0x20 && b != 0x7f)
}

fn known_device_profile(name: &str) -> bool {
    let canonical = match name {
        "pc" => "pc-windows-11",
        "mobile" => "mobile-pixel-7",
        "console" | "console-xbox-series-x" => "console-ps5",
        other => other,
    };
    matches!(canonical, "pc-windows-11" | "mobile-pixel-7" | "console-ps5")
}

fn frame_rate_valid(value: &str) -> bool {
    if value.is_empty() || value == "-1" || value == "display" || value == "unlimited" {
        return true;
    }
    matches!(parse_from_chars_i32(value), Some(v) if v > 0)
}

fn graphics_backend_known(value: &str) -> bool {
    matches!(
        value,
        "" | "auto"
            | "system"
            | "gles"
            | "opengl"
            | "vulkan"
            | "native-vulkan"
            | "direct-vulkan"
            | "lavapipe"
            | "vulkan-lavapipe"
            | "software-vulkan"
            | "angle-vulkan"
            | "angle-swiftshader"
            | "zink"
            | "opengl-zink"
    )
}

struct ProxyConfig {
    scheme: String,
    username: String,
    password: String,
}

fn parse_network_proxy(
    host: &str,
    port: &str,
    scheme: &str,
    username: &str,
    password: &str,
) -> Option<ProxyConfig> {
    let normalized_scheme = match scheme {
        "http" | "https" => "http",
        "socks" | "socks5" | "socks5h" => "socks5h",
        _ => return None,
    };
    if (username.is_empty() && !password.is_empty())
        || username.contains('\0')
        || password.contains('\0')
        || (normalized_scheme == "socks5h" && (username.len() > 255 || password.len() > 255))
    {
        return None;
    }
    if host.is_empty()
        || port.is_empty()
        || host.contains("://")
        || host
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'/' | b'\\' | b'@' | b'[' | b']' | b'?' | b'#'))
    {
        return None;
    }
    let parsed_port = parse_from_chars_i32(port)?;
    if parsed_port <= 0 || parsed_port > 65535 {
        return None;
    }
    Some(ProxyConfig {
        scheme: normalized_scheme.to_string(),
        username: username.to_string(),
        password: password.to_string(),
    })
}

pub fn validate_and_map(yaml: &ValueMap) -> (EnvMap, String) {
    let mut environment: EnvMap = BTreeMap::new();
    let value = |key: &str| yaml.get(key);
    macro_rules! fail {
        ($msg:expr) => {
            return (environment, $msg.to_string())
        };
    }

    for key in yaml.keys() {
        if !SUPPORTED_KEYS.contains(&key.as_str()) {
            fail!(format!("unknown runtime configuration key: {key}"));
        }
    }
    if let Some(version) = value("version") {
        if version != "1" {
            fail!(format!("unsupported runtime configuration version: {version}"));
        }
    }
    let scalar_device = value("device");
    let detailed_device = value("device.__mapping").is_some();
    let detailed_type = value("device.type");
    if detailed_device && detailed_type.is_none() {
        fail!("device.type is required for detailed device configuration");
    }
    let selected_device = scalar_device.or(detailed_type);
    if let Some(selected) = selected_device {
        if !known_device_profile(selected) {
            fail!("device must be pc, mobile, console, pc-windows-11, mobile-pixel-7, or console-ps5");
        }
        if value("input.touch_enabled").is_some()
            || value("compatibility.desktop_playability").is_some()
        {
            fail!("device cannot be combined with input.touch_enabled or compatibility.desktop_playability");
        }
        environment.insert("MELON_DEVICE_PROFILE".into(), selected.clone());
    }
    if detailed_device {
        for (key, variable, maximum) in [
            ("device.platform", "MELON_DEVICE_PLATFORM_NAME", 128usize),
            ("device.name", "MELON_DEVICE_NAME", 128),
            ("device.manufacturer", "MELON_DEVICE_MANUFACTURER", 128),
            ("device.model", "MELON_DEVICE_MODEL", 128),
            ("device.brand", "MELON_DEVICE_BRAND", 64),
            ("device.code", "MELON_DEVICE_CODE", 64),
            ("device.sku", "MELON_DEVICE_SKU", 64),
            ("device.soc_model", "MELON_DEVICE_SOC_MODEL", 128),
        ] {
            let Some(configured) = value(key) else { continue };
            if !valid_bounded_value(configured, maximum) {
                fail!(format!("{key} must be non-empty, bounded, and contain no control bytes"));
            }
            environment.insert(variable.into(), configured.clone());
        }
        for (key, variable) in [
            ("device.touch", "MELON_TOUCH_MODE"),
            ("device.mouse", "MELON_MOUSE_MODE"),
            ("device.keyboard", "MELON_KEYBOARD_MODE"),
        ] {
            let Some(configured) = value(key) else { continue };
            match parse_bool_strict(configured) {
                Some(parsed) => {
                    environment.insert(variable.into(), if parsed { "on" } else { "off" }.into());
                }
                None => fail!(format!("{key} must be true or false")),
            }
        }
    }
    if let Some(headless) = value("runtime.headless") {
        match parse_bool_strict(headless) {
            Some(parsed) => {
                environment.insert("MELON_HEADLESS".into(), if parsed { "1" } else { "0" }.into());
            }
            None => fail!("runtime.headless must be true or false"),
        }
    }
    if let Some(library) = value("runtime.roblox_library") {
        if library.is_empty() {
            fail!("runtime.roblox_library must not be empty");
        }
        environment.insert("ROBLOX_LIB_PATH".into(), library.clone());
    }
    if let Some(theme) = value("appearance.theme") {
        if !matches!(theme.as_str(), "roblox" | "system" | "light" | "dark") {
            fail!("appearance.theme must be roblox, system, light, or dark");
        }
        environment.insert("MELON_THEME".into(), theme.clone());
    }
    let enabled = value("vr.enabled");
    let mode = value("vr.mode");
    if enabled.is_some() && mode.is_some() {
        fail!("set either vr.mode or vr.enabled, not both");
    }
    if let Some(enabled) = enabled {
        match parse_bool_strict(enabled) {
            Some(parsed) => {
                environment.insert(
                    "MELON_VR_MODE".into(),
                    if parsed { "on" } else { "off" }.into(),
                );
            }
            None => fail!("vr.enabled must be true or false"),
        }
    }
    if let Some(mode) = mode {
        if !matches!(mode.as_str(), "on" | "off" | "auto") {
            fail!("vr.mode must be on, off, or auto");
        }
        environment.insert("MELON_VR_MODE".into(), mode.clone());
    }
    if let Some(aa) = value("vr.anti_aliasing") {
        if !matches!(aa.as_str(), "fxaa" | "smaa" | "off") {
            fail!("vr.anti_aliasing must be fxaa, smaa, or off");
        }
        environment.insert("MELON_VR_ANTI_ALIASING".into(), aa.clone());
    }
    if let Some(spatial) = value("vr.spatial_toolbar") {
        match parse_bool_strict(spatial) {
            Some(parsed) => {
                environment.insert(
                    "MELON_VR_SPATIAL_TOOLBAR".into(),
                    if parsed { "on" } else { "off" }.into(),
                );
            }
            None => fail!("vr.spatial_toolbar must be true or false"),
        }
    }
    if let Some(frame_rate) = value("vr.frame_rate_limit") {
        if !frame_rate_valid(frame_rate) {
            fail!(format!("vr.frame_rate_limit is not supported: {frame_rate}"));
        }
        environment.insert("MELON_VR_FRAME_RATE_LIMIT".into(), frame_rate.clone());
    }
    if let Some(manifest) = value("vr.runtime_manifest") {
        if manifest.is_empty() || !Path::new(manifest).is_absolute() {
            fail!("vr.runtime_manifest must be an absolute file path");
        }
        environment.insert("XR_RUNTIME_JSON".into(), manifest.clone());
    }
    for (key, variable, choices) in [
        (
            "vr.runtime",
            "MELON_VR_RUNTIME",
            vec![
                ("auto", "auto"),
                ("system", "system"),
                ("wivrn", "wivrn"),
                ("monado", "monado"),
                ("steamvr", "steamvr"),
                ("alvr", "alvr"),
            ],
        ),
        (
            "vr.srgb",
            "MELON_VR_SRGB",
            vec![("auto", "auto"), ("true", "1"), ("false", "0")],
        ),
        (
            "vr.desktop_mirror",
            "MELON_VR_DESKTOP_MIRROR",
            vec![("true", "1"), ("false", "0")],
        ),
        (
            "vr.keyboard",
            "MELON_VR_KEYBOARD",
            vec![("true", "1"), ("false", "0")],
        ),
        (
            "vr.hand_pose_source",
            "MELON_VR_HAND_POSE_SOURCE",
            vec![("aim", "aim"), ("grip", "grip")],
        ),
    ] {
        let Some(configured) = value(key) else { continue };
        match choices.iter().find(|(name, _)| name == configured) {
            Some((_, mapped)) => {
                environment.insert(variable.into(), mapped.to_string());
            }
            None => {
                let names: Vec<&str> = choices.iter().map(|(n, _)| *n).collect();
                fail!(format!("{key} must be {}", list_of_choices(&names)));
            }
        }
    }
    for (key, variable, minimum, maximum) in [
        ("vr.render_scale", "MELON_VR_RENDER_SCALE", 0.25f64, 2.0f64),
        ("vr.world_scale", "MELON_VR_WORLD_SCALE", 0.1f64, 10.0f64),
        ("vr.hand_pitch_offset", "MELON_VR_HAND_PITCH_OFFSET", -90.0f64, 90.0f64),
    ] {
        let Some(configured) = value(key) else { continue };
        if !is_number_in_range(configured, minimum, maximum) {
            fail!(format!(
                "{key} must be a number from {} to {}",
                format_g(minimum),
                format_g(maximum)
            ));
        }
        environment.insert(variable.into(), configured.clone());
    }
    if let Some(backend) = value("graphics.backend") {
        if !graphics_backend_known(backend) {
            fail!(format!("graphics.backend is not supported: {backend}"));
        }
        environment.insert("MELON_GRAPHICS_BACKEND".into(), backend.clone());
    }
    if let Some(frame_rate) = value("graphics.frame_rate_limit") {
        if !frame_rate_valid(frame_rate) {
            fail!(format!("graphics.frame_rate_limit is not supported: {frame_rate}"));
        }
        environment.insert("MELON_FRAME_RATE_LIMIT".into(), frame_rate.clone());
    }
    if let Some(vsync) = value("graphics.vsync") {
        if !matches!(vsync.as_str(), "auto" | "on" | "off") {
            fail!("graphics.vsync must be auto, on, or off");
        }
        environment.insert("MELON_VSYNC".into(), vsync.clone());
    }
    for (key, variable) in [
        ("graphics.render_width", "MELON_RENDER_WIDTH"),
        ("graphics.render_height", "MELON_RENDER_HEIGHT"),
    ] {
        if let Some(dim) = value(key) {
            let mut parsed = 0i32;
            if dim != "0" {
                match parse_positive_int(dim) {
                    Some(p) => parsed = p,
                    None => {
                        fail!(format!("{key} must be a whole number of pixels (0-7680)"));
                    }
                }
            }
            if parsed > 7680 {
                fail!(format!("{key} must be at most 7680"));
            }
            environment.insert(variable.into(), dim.clone());
        }
    }
    if let Some(quality) = value("graphics.quality_level") {
        match parse_positive_int(quality) {
            Some(p) if p <= 21 => {}
            _ => fail!("graphics.quality_level must be from 0 to 21"),
        }
        environment.insert("MELON_QUALITY_LEVEL".into(), quality.clone());
    }
    if let Some(compression) = value("graphics.texture_compression") {
        if parse_bool_strict(compression).is_none() {
            fail!("graphics.texture_compression must be true or false");
        }
        // Built-in optimization: always on; the file value is validated
        // but no longer honoured.
        environment.insert("MELON_ETC2_BC_TRANSCODE".into(), "1".into());
    }
    environment.insert("MELON_ETC2_ENCODE_BUDGET".into(), "1".into());
    for (key, variable) in [
        ("assets.overlay", "MELON_ASSET_OVERLAY"),
        ("assets.texture_overrides", "MELON_TEXTURE_OVERRIDES"),
    ] {
        if let Some(setting) = value(key) {
            match parse_bool_strict(setting) {
                Some(parsed) => {
                    environment.insert(variable.into(), if parsed { "1" } else { "0" }.into());
                }
                None => fail!(format!("{key} must be true or false")),
            }
        }
    }
    // graphics.present_mode is a recognized legacy key with no effect.
    if let Some(mt) = value("performance.multithreaded_rendering") {
        if parse_bool_strict(mt).is_none() {
            fail!("performance.multithreaded_rendering must be true or false");
        }
        environment.insert("MELON_MULTITHREADED_RENDERING".into(), "1".into());
    }
    if let Some(physics) = value("performance.physics_worker_mode") {
        if !matches!(physics.as_str(), "" | "auto" | "latency" | "throughput") {
            fail!("performance.physics_worker_mode must be auto, latency, or throughput");
        }
        environment.insert("MELON_PHYSICS_WORKER_MODE".into(), "throughput".into());
    }
    if let Some(memory_limit) = value("performance.memory_limit_mb") {
        let valid = matches!(
            parse_u64_strict(memory_limit),
            Some(v) if v <= u64::MAX / (1024 * 1024)
        );
        if !valid {
            fail!("performance.memory_limit_mb must be a non-negative integer");
        }
        environment.insert("MELON_MEMORY_LIMIT_MB".into(), "0".into());
    }
    if let Some(game_mode) = value("performance.gamemode") {
        if !matches!(game_mode.as_str(), "auto" | "on" | "1" | "true" | "off" | "0" | "false") {
            fail!("performance.gamemode must be auto, on, or off");
        }
        environment.insert("MELON_GAMEMODE".into(), "auto".into());
    }
    if let Some(output_device) = value("audio.output_device") {
        if !valid_bounded_value(output_device, 512) {
            fail!("audio.output_device must be non-empty, bounded, and contain no control bytes");
        }
        environment.insert("MELON_AUDIO_OUTPUT_DEVICE".into(), output_device.clone());
    }
    if let Some(input_device) = value("audio.input_device") {
        if !valid_bounded_value(input_device, 512) {
            fail!("audio.input_device must be non-empty, bounded, and contain no control bytes");
        }
        environment.insert("MELON_AUDIO_INPUT_DEVICE".into(), input_device.clone());
    }
    for (key, variable) in [
        ("window.width", "MELON_WIN_WIDTH"),
        ("window.height", "MELON_WIN_HEIGHT"),
    ] {
        if let Some(configured) = value(key) {
            match parse_positive_int(configured) {
                Some(parsed) => {
                    environment.insert(variable.into(), parsed.to_string());
                }
                None => fail!(format!("{key} must be a positive integer")),
            }
        }
    }
    if let Some(title) = value("window.title") {
        if title.is_empty() {
            fail!("window.title must not be empty");
        }
        environment.insert("MELON_WIN_TITLE".into(), title.clone());
    }
    if let Some(high_dpi) = value("window.high_dpi") {
        match parse_bool_strict(high_dpi) {
            Some(parsed) => {
                environment.insert(
                    "MELON_WIN_HIGH_DPI".into(),
                    if parsed { "1" } else { "0" }.into(),
                );
            }
            None => fail!("window.high_dpi must be true or false"),
        }
    }
    for (key, variable) in [
        ("input.touch_enabled", "MELON_TOUCH_MODE"),
        ("input.raw_mouse", "MELON_RAW_MOUSE"),
        ("input.system_cursor", "MELON_SYSTEM_CURSOR"),
        ("input.hardware_cursor", "MELON_HARDWARE_CURSOR"),
    ] {
        if let Some(configured) = value(key) {
            match parse_bool_strict(configured) {
                Some(parsed) => {
                    environment.insert(
                        variable.into(),
                        if parsed { "on" } else { "off" }.into(),
                    );
                }
                None => fail!(format!("{key} must be true or false")),
            }
        }
    }
    if let Some(deadzone) = value("input.controller_deadzone") {
        match parse_from_chars_i32(deadzone) {
            Some(p) if (0..=50).contains(&p) => {}
            _ => fail!("input.controller_deadzone must be a whole number from 0 to 50"),
        }
        environment.insert("MELON_CONTROLLER_DEADZONE".into(), deadzone.clone());
    }
    if let Some(servers) = value("launcher.server_history") {
        match parse_from_chars_i32(servers) {
            Some(p) if (0..=100).contains(&p) => {}
            _ => fail!("launcher.server_history must be a whole number from 0 to 100"),
        }
        environment.insert("MELON_SERVER_HISTORY".into(), servers.clone());
    }
    if let Some(quick) = value("launcher.quick_settings") {
        let ok = quick.len() <= 512
            && quick
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b','));
        if !ok {
            fail!("launcher.quick_settings must be setting keys separated by commas");
        }
        environment.insert("MELON_QUICK_SETTINGS".into(), quick.clone());
    }
    if let Some(after_play) = value("launcher.after_play") {
        if !matches!(after_play.as_str(), "keep" | "minimize" | "close") {
            fail!("launcher.after_play must be keep, minimize, or close");
        }
        environment.insert("MELON_AFTER_PLAY".into(), after_play.clone());
    }
    if let Some(background) = value("launcher.home_background") {
        if !matches!(background.as_str(), "melon" | "off" | "custom") {
            fail!("launcher.home_background must be melon, off, or custom");
        }
        environment.insert("MELON_HOME_BACKGROUND".into(), background.clone());
    }
    if let Some(image) = value("launcher.home_background_image") {
        if image.is_empty() || !Path::new(image).is_absolute() {
            fail!("launcher.home_background_image must be an absolute file path");
        }
        environment.insert("MELON_HOME_BACKGROUND_IMAGE".into(), image.clone());
    }
    if let Some(opacity) = value("launcher.window_opacity") {
        match parse_from_chars_i32(opacity) {
            Some(p) if (50..=100).contains(&p) => {}
            _ => fail!("launcher.window_opacity must be a whole number from 50 to 100"),
        }
        environment.insert("MELON_WINDOW_OPACITY".into(), opacity.clone());
    }
    if let Some(playability) = value("compatibility.desktop_playability") {
        match parse_bool_strict(playability) {
            Some(parsed) => {
                environment.insert(
                    "MELON_DESKTOP_PLAYABILITY".into(),
                    if parsed { "1" } else { "0" }.into(),
                );
            }
            None => fail!("compatibility.desktop_playability must be true or false"),
        }
    }
    let proxy_host = value("network.proxy_host");
    let proxy_port = value("network.proxy_port");
    let proxy_scheme = value("network.proxy_scheme");
    let proxy_username = value("network.proxy_username");
    let proxy_password = value("network.proxy_password");
    let mut use_system_proxy = false;
    if let Some(system_proxy) = value("network.use_system_proxy") {
        match parse_bool_strict(system_proxy) {
            Some(parsed) => {
                use_system_proxy = parsed;
                environment.insert(
                    "MELON_USE_SYSTEM_PROXY".into(),
                    if parsed { "1" } else { "0" }.into(),
                );
            }
            None => fail!("network.use_system_proxy must be true or false"),
        }
    }
    if proxy_host.is_some() != proxy_port.is_some()
        || (proxy_scheme.is_some() && proxy_host.is_none())
    {
        fail!("network.proxy_host and network.proxy_port must be configured together");
    }
    if use_system_proxy && proxy_host.is_some() {
        fail!("network.use_system_proxy cannot be combined with a fixed proxy");
    }
    if proxy_username.is_some() != proxy_password.is_some()
        || (proxy_username.is_some()
            && (proxy_host.is_none() || proxy_username.map(|u| u.is_empty()).unwrap_or(false)))
    {
        fail!("proxy_username and proxy_password require a fixed proxy and must be configured together with a nonempty username");
    }
    if let (Some(host), Some(port)) = (proxy_host, proxy_port) {
        let proxy = parse_network_proxy(
            host,
            port,
            proxy_scheme.map(|s| s.as_str()).unwrap_or("http"),
            proxy_username.map(|s| s.as_str()).unwrap_or(""),
            proxy_password.map(|s| s.as_str()).unwrap_or(""),
        );
        let Some(proxy) = proxy else {
            fail!("network proxy must use a valid host without a scheme, a port from 1 to 65535, an HTTP or SOCKS5 scheme, and valid credentials");
        };
        environment.insert("MELON_HTTP_PROXY_HOST".into(), host.clone());
        environment.insert("MELON_HTTP_PROXY_PORT".into(), port.clone());
        environment.insert("MELON_HTTP_PROXY_SCHEME".into(), proxy.scheme);
        environment.insert("MELON_HTTP_PROXY_USERNAME".into(), proxy.username);
        environment.insert("MELON_HTTP_PROXY_PASSWORD".into(), proxy.password);
    }
    if let Some(ca_bundle) = value("network.ca_bundle") {
        if ca_bundle.is_empty() || !Path::new(ca_bundle).is_absolute() {
            fail!("network.ca_bundle must be an absolute file path");
        }
        environment.insert("MELON_CA_BUNDLE".into(), ca_bundle.clone());
    }
    for (key, variable) in [
        ("integrations.discord_rpc.enabled", "MELON_DISCORD_RPC_ENABLED"),
        ("auth.use_libsecret", "MELON_USE_LIBSECRET"),
        ("launcher.open_game_directly", "MELON_OPEN_GAME_DIRECTLY"),
        ("launcher.check_servers", "MELON_CHECK_SERVERS"),
        ("launcher.reopen_after_game", "MELON_REOPEN_AFTER_GAME"),
        ("window.close_on_leave", "MELON_CLOSE_ON_LEAVE"),
        ("vr.play_button", "MELON_VR_PLAY_BUTTON"),
        ("integrations.discord_rpc.show_place_name", "MELON_DISCORD_RPC_SHOW_PLACE_NAME"),
        ("integrations.discord_rpc.show_elapsed_time", "MELON_DISCORD_RPC_SHOW_ELAPSED_TIME"),
        ("integrations.discord_rpc.join.enabled", "MELON_DISCORD_RPC_JOIN_ENABLED"),
        ("integrations.discord_rpc.join.public_servers_only", "MELON_DISCORD_RPC_PUBLIC_SERVERS_ONLY"),
    ] {
        let Some(configured) = value(key) else { continue };
        match parse_bool_strict(configured) {
            Some(parsed) => {
                environment.insert(variable.into(), if parsed { "1" } else { "0" }.into());
            }
            None => fail!(format!("{key} must be true or false")),
        }
    }
    if let Some(app) = value("integrations.discord_rpc.app") {
        if !matches!(app.as_str(), "melon" | "roblox") {
            fail!("integrations.discord_rpc.app must be melon or roblox");
        }
        environment.insert("MELON_DISCORD_APP".into(), app.clone());
    }
    if let Some(application_id) = value("integrations.discord_rpc.application_id") {
        let ok = (17..=20).contains(&application_id.len())
            && application_id.bytes().all(|b| b.is_ascii_digit());
        if !ok {
            fail!("integrations.discord_rpc.application_id must be a Discord snowflake");
        }
        environment.insert("MELON_DISCORD_APPLICATION_ID".into(), application_id.clone());
    }
    for (key, variable, maximum) in [
        ("integrations.discord_rpc.join.button_label", "MELON_DISCORD_RPC_JOIN_BUTTON_LABEL", 32usize),
        ("integrations.discord_rpc.text.browsing", "MELON_DISCORD_RPC_TEXT_BROWSING", 128),
        ("integrations.discord_rpc.text.joining", "MELON_DISCORD_RPC_TEXT_JOINING", 128),
        ("integrations.discord_rpc.text.playing", "MELON_DISCORD_RPC_TEXT_PLAYING", 128),
        ("integrations.discord_rpc.text.unknown_place", "MELON_DISCORD_RPC_TEXT_UNKNOWN_PLACE", 128),
    ] {
        let Some(configured) = value(key) else { continue };
        if !valid_bounded_value(configured, maximum) {
            fail!(format!("{key} must be non-empty, bounded, and contain no control bytes"));
        }
        environment.insert(variable.into(), configured.clone());
    }
    // Presence fields may be empty: an empty value hides that field.
    for (key, variable, maximum) in [
        ("integrations.discord_rpc.text.title", "MELON_DISCORD_RPC_TEXT_TITLE", 128usize),
        ("integrations.discord_rpc.text.state", "MELON_DISCORD_RPC_TEXT_STATE", 128),
        ("integrations.discord_rpc.images.large", "MELON_DISCORD_RPC_IMAGE_LARGE", 512),
        ("integrations.discord_rpc.images.large_text", "MELON_DISCORD_RPC_IMAGE_LARGE_TEXT", 128),
        ("integrations.discord_rpc.images.small", "MELON_DISCORD_RPC_IMAGE_SMALL", 512),
        ("integrations.discord_rpc.images.small_text", "MELON_DISCORD_RPC_IMAGE_SMALL_TEXT", 128),
    ] {
        let Some(configured) = value(key) else { continue };
        let ok = configured.len() <= maximum
            && configured.bytes().all(|b| b >= 0x20 && b != 0x7f);
        if !ok {
            fail!(format!("{key} must be bounded and contain no control bytes"));
        }
        environment.insert(variable.into(), configured.clone());
    }
    (environment, String::new())
}

#[no_mangle]
pub extern "C" fn melon_rcf_validate(yaml_json: *const c_char) -> *mut c_char {
    if yaml_json.is_null() {
        return std::ptr::null_mut();
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&cstr(yaml_json)).unwrap_or(serde_json::Value::Null);
    let mut yaml: ValueMap = BTreeMap::new();
    if let Some(object) = parsed.as_object() {
        for (key, value) in object {
            if let Some(text) = value.as_str() {
                yaml.insert(key.clone(), text.to_string());
            }
        }
    }
    let (environment, error) = validate_and_map(&yaml);
    let env_obj: serde_json::Map<String, serde_json::Value> = environment
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();
    let doc = serde_json::json!({"error": error, "environment": env_obj});
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}


// ---------------------------------------------------------------- Resolve --
//
// Port of the culprit-drop loop in Resolve() (runtime_config_file.cc):
// validate the YAML map; when validation fails naming a single key,
// drop that key (recording it as ignored) and retry. The version key
// and the loader's device.__mapping marker are never dropped. An error
// naming no single key (e.g. cross-key proxy credential rules) fails
// the load. The caller still builds RuntimeConfig::FromEnvironment and
// runs the config validity checks in C++.

#[derive(Clone, Debug, PartialEq)]
pub struct IgnoredKey {
    pub key: String,
    pub reason: String,
    pub unknown_key: bool,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolveOutcome {
    pub fallback: EnvMap,
    pub ignored: Vec<IgnoredKey>,
    pub error: String,
}

pub fn resolve_fallback(
    mut yaml: ValueMap,
    file_loaded: bool,
    eye_offset_scale_present: bool,
    world_scale_present: bool,
) -> ResolveOutcome {
    let mut outcome = ResolveOutcome::default();
    if file_loaded {
        loop {
            let (environment, error) = validate_and_map(&yaml);
            outcome.fallback = environment;
            if error.is_empty() {
                break;
            }
            // Leave out only the key the error names: an unknown key, or
            // a value this build rejects.
            let mut culprit: Option<String> = None;
            for key in yaml.keys() {
                if key == "version" || key == "device.__mapping" {
                    continue;
                }
                let unknown_suffix = format!(": {key}");
                if error.starts_with(&format!("{key} "))
                    || (error.len() > unknown_suffix.len()
                        && error.ends_with(&unknown_suffix))
                {
                    culprit = Some(key.clone());
                    break;
                }
            }
            let Some(culprit) = culprit else {
                outcome.error = error;
                return outcome;
            };
            outcome.ignored.push(IgnoredKey {
                unknown_key: error.starts_with("unknown runtime configuration key: "),
                value: yaml.get(&culprit).cloned().unwrap_or_default(),
                key: culprit.clone(),
                reason: error.clone(),
            });
            yaml.remove(&culprit);
            outcome.fallback.clear();
        }
    }
    // The older name for MELON_VR_WORLD_SCALE overrides vr.world_scale too.
    if eye_offset_scale_present && !world_scale_present {
        outcome.fallback.remove("MELON_VR_WORLD_SCALE");
    }
    outcome
}

#[no_mangle]
pub extern "C" fn melon_rcf_resolve(
    yaml_json: *const c_char,
    file_loaded: i32,
    eye_offset_present: i32,
    world_scale_present: i32,
) -> *mut c_char {
    if yaml_json.is_null() {
        return std::ptr::null_mut();
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&cstr(yaml_json)).unwrap_or(serde_json::Value::Null);
    let mut yaml: ValueMap = BTreeMap::new();
    if let Some(object) = parsed.as_object() {
        for (key, value) in object {
            if let Some(text) = value.as_str() {
                yaml.insert(key.clone(), text.to_string());
            }
        }
    }
    let outcome = resolve_fallback(
        yaml,
        file_loaded != 0,
        eye_offset_present != 0,
        world_scale_present != 0,
    );
    let fallback: serde_json::Map<String, serde_json::Value> = outcome
        .fallback
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();
    let ignored: Vec<serde_json::Value> = outcome
        .ignored
        .iter()
        .map(|i| {
            serde_json::json!({
                "key": i.key, "reason": i.reason,
                "unknown_key": i.unknown_key, "value": i.value,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "error": outcome.error,
        "fallback": fallback,
        "ignored": ignored,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> LoadOutcome {
        parse_yaml(text, "test source")
    }

    #[test]
    fn valid_flattening() {
        let o = parse(
            "version: 1\ngraphics:\n  quality_level: 7\n  render_width: 1280\nwindow:\n  width: 800\nupdates:\n  automatic: false\nunknown_section:\n  x: y\n",
        );
        assert!(o.loaded, "error: {}", o.error);
        assert_eq!(o.values["version"], "1");
        assert_eq!(o.values["graphics.quality_level"], "7");
        assert_eq!(o.values["graphics.render_width"], "1280");
        assert_eq!(o.values["window.width"], "800");
        // updates/unknown sections ignored by this loader.
        assert!(!o.values.contains_key("updates.automatic"));
        assert!(!o.values.contains_key("unknown_section.x"));
    }

    #[test]
    fn device_scalar_and_mapping() {
        let o = parse("device: steam-deck\n");
        assert!(o.loaded);
        assert_eq!(o.values["device"], "steam-deck");
        let o = parse("device:\n  name: deck\n  platform: linux\n");
        assert!(o.loaded, "error: {}", o.error);
        assert_eq!(o.values["device.__mapping"], "true");
        assert_eq!(o.values["device.name"], "deck");
        let o = parse("device: [1, 2]\n");
        assert!(!o.loaded);
        assert_eq!(o.error, "device must be a preset scalar or detailed mapping");
    }

    #[test]
    fn version_and_root_errors() {
        let o = parse("version:\n  nested: 1\n");
        assert_eq!(o.error, "version must be a scalar");
        let o = parse("- item\n");
        assert_eq!(o.error, "runtime configuration root must be a mapping");
        let o = parse("just a scalar");
        assert_eq!(o.error, "runtime configuration root must be a mapping");
        let o = parse("version: [1,\n");
        assert_eq!(o.error, "invalid YAML in test source");
        assert!(!o.loaded);
    }

    #[test]
    fn section_mapping_errors() {
        let o = parse("graphics: 5\n");
        assert_eq!(o.error, "graphics must be a mapping");
        let o = parse("graphics:\n  quality_level: [1, 2]\n");
        assert_eq!(o.error, "graphics.quality_level must be a scalar");
        let o = parse("graphics:\n  \"\": 3\n");
        assert_eq!(o.error, "graphics contains a non-scalar or empty key");
        // Empty value is the empty scalar.
        let o = parse("window:\n  title:\n");
        assert!(o.loaded, "error: {}", o.error);
        assert_eq!(o.values["window.title"], "");
    }

    #[test]
    fn integrations_nesting_depth() {
        let o = parse("integrations:\n  discord:\n    app_id: \"123\"\n");
        assert!(o.loaded, "error: {}", o.error);
        assert_eq!(o.values["integrations.discord.app_id"], "123");
        // Depth 2 exceeded by a third mapping level.
        let o = parse("integrations:\n  a:\n    b:\n      c:\n        d: 1\n");
        assert_eq!(o.error, "integrations.a.b.c must be a scalar");
        // Sequence value inside integrations.
        let o = parse("integrations:\n  a: [1]\n");
        assert_eq!(o.error, "integrations.a must be a scalar");
    }

    #[test]
    fn scalar_conversions() {
        let o = parse("window:\n  high_dpi: true\n  width: 1280\n  title: \"Hello World\"\n");
        assert!(o.loaded, "error: {}", o.error);
        assert_eq!(o.values["window.high_dpi"], "true");
        assert_eq!(o.values["window.width"], "1280");
        assert_eq!(o.values["window.title"], "Hello World");
    }

    #[test]
    fn file_loading_bounds() {
        let dir = std::env::temp_dir().join(format!("melon-rcf-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Missing: not loaded, no error.
        let o = load_yaml_file(&dir.join("missing.yaml"));
        assert!(!o.loaded && o.error.is_empty());
        // Directory: bounded-regular-file error.
        let o = load_yaml_file(&dir);
        assert_eq!(o.error, "runtime configuration must be a regular file no larger than 1 MiB");
        // Oversize.
        let big = dir.join("big.yaml");
        std::fs::write(&big, "x".repeat(1024 * 1024 + 1)).unwrap();
        let o = load_yaml_file(&big);
        assert_eq!(o.error, "runtime configuration must be a regular file no larger than 1 MiB");
        // Valid file parses with path as source.
        let good = dir.join("config.yaml");
        std::fs::write(&good, "version: 1\ngraphics:\n  quality_level: 3\n").unwrap();
        let o = load_yaml_file(&good);
        assert!(o.loaded, "error: {}", o.error);
        assert_eq!(o.values["graphics.quality_level"], "3");
    }

    fn vm(pairs: &[(&str, &str)]) -> ValueMap {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn validate_unknown_and_version() {
        let (env, err) = validate_and_map(&vm(&[("bogus.key", "1")]));
        assert_eq!(err, "unknown runtime configuration key: bogus.key");
        assert!(env.get("MELON_ETC2_ENCODE_BUDGET").is_none());
        let (_, err) = validate_and_map(&vm(&[("version", "2")]));
        assert_eq!(err, "unsupported runtime configuration version: 2");
        // quality_level is not in the supported set (pre-existing quirk).
        let (_, err) = validate_and_map(&vm(&[("graphics.quality_level", "7")]));
        assert_eq!(err, "unknown runtime configuration key: graphics.quality_level");
    }

    #[test]
    fn validate_device_rules() {
        let (env, err) = validate_and_map(&vm(&[("device", "pc")]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_DEVICE_PROFILE"], "pc");
        let (_, err) = validate_and_map(&vm(&[("device", "toaster")]));
        assert_eq!(err, "device must be pc, mobile, console, pc-windows-11, mobile-pixel-7, or console-ps5");
        let (_, err) = validate_and_map(&vm(&[("device", "pc"), ("input.touch_enabled", "true")]));
        assert_eq!(err, "device cannot be combined with input.touch_enabled or compatibility.desktop_playability");
        let (_, err) = validate_and_map(&vm(&[("device.__mapping", "true")]));
        assert_eq!(err, "device.type is required for detailed device configuration");
        let (env, err) = validate_and_map(&vm(&[
            ("device.__mapping", "true"),
            ("device.type", "mobile"),
            ("device.name", "Phone"),
            ("device.touch", "true"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_DEVICE_PROFILE"], "mobile");
        assert_eq!(env["MELON_DEVICE_NAME"], "Phone");
        assert_eq!(env["MELON_TOUCH_MODE"], "on");
        let (_, err) = validate_and_map(&vm(&[
            ("device.__mapping", "true"),
            ("device.type", "pc"),
            ("device.brand", ""),
        ]));
        assert_eq!(err, "device.brand must be non-empty, bounded, and contain no control bytes");
    }

    #[test]
    fn validate_graphics_and_vr() {
        let (env, err) = validate_and_map(&vm(&[
            ("graphics.backend", "direct-vulkan"),
            ("graphics.frame_rate_limit", "unlimited"),
            ("graphics.render_width", "0123"),
            ("graphics.render_height", "0"),
            ("graphics.texture_compression", "false"),
            ("vr.render_scale", "1.5"),
            ("vr.frame_rate_limit", "120"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_GRAPHICS_BACKEND"], "direct-vulkan");
        assert_eq!(env["MELON_RENDER_WIDTH"], "0123"); // original text kept
        assert_eq!(env["MELON_ETC2_BC_TRANSCODE"], "1"); // forced on
        assert_eq!(env["MELON_ETC2_ENCODE_BUDGET"], "1");
        let (_, err) = validate_and_map(&vm(&[("graphics.backend", "metal")]));
        assert_eq!(err, "graphics.backend is not supported: metal");
        for name in [
            "zink",
            "opengl-zink",
            "lavapipe",
            "vulkan-lavapipe",
            "software-vulkan",
            "angle-swiftshader",
        ] {
            let (env, err) = validate_and_map(&vm(&[("graphics.backend", name)]));
            assert!(err.is_empty(), "{name}: {err}");
            assert_eq!(env["MELON_GRAPHICS_BACKEND"], name);
        }
        let (_, err) = validate_and_map(&vm(&[("graphics.render_width", "7681")]));
        assert_eq!(err, "graphics.render_width must be at most 7680");
        let (_, err) = validate_and_map(&vm(&[("graphics.render_width", "-5")]));
        assert_eq!(err, "graphics.render_width must be a whole number of pixels (0-7680)");
        let (_, err) = validate_and_map(&vm(&[("vr.render_scale", "3")]));
        assert_eq!(err, "vr.render_scale must be a number from 0.25 to 2");
        let (_, err) = validate_and_map(&vm(&[("vr.runtime", "bogus")]));
        assert_eq!(err, "vr.runtime must be auto, system, wivrn, monado, steamvr, or alvr");
        let (_, err) = validate_and_map(&vm(&[("vr.enabled", "true"), ("vr.mode", "on")]));
        assert_eq!(err, "set either vr.mode or vr.enabled, not both");
        let (_, err) = validate_and_map(&vm(&[("graphics.frame_rate_limit", "fast")]));
        assert_eq!(err, "graphics.frame_rate_limit is not supported: fast");
    }

    #[test]
    fn validate_performance_forced() {
        let (env, err) = validate_and_map(&vm(&[
            ("performance.multithreaded_rendering", "false"),
            ("performance.physics_worker_mode", "latency"),
            ("performance.memory_limit_mb", "2048"),
            ("performance.gamemode", "off"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_MULTITHREADED_RENDERING"], "1");
        assert_eq!(env["MELON_PHYSICS_WORKER_MODE"], "throughput");
        assert_eq!(env["MELON_MEMORY_LIMIT_MB"], "0");
        assert_eq!(env["MELON_GAMEMODE"], "auto");
        let (_, err) = validate_and_map(&vm(&[("performance.memory_limit_mb", "-1")]));
        assert_eq!(err, "performance.memory_limit_mb must be a non-negative integer");
        let (_, err) = validate_and_map(&vm(&[("performance.memory_limit_mb", "abc")]));
        assert_eq!(err, "performance.memory_limit_mb must be a non-negative integer");
        let (_, err) = validate_and_map(&vm(&[("performance.gamemode", "yes")]));
        assert_eq!(err, "performance.gamemode must be auto, on, or off");
    }

    #[test]
    fn validate_window_input_launcher() {
        let (env, err) = validate_and_map(&vm(&[
            ("window.width", "0123"),
            ("window.title", "Roblox"),
            ("input.raw_mouse", "true"),
            ("input.controller_deadzone", "10"),
            ("launcher.server_history", "25"),
            ("launcher.window_opacity", "80"),
            ("launcher.after_play", "close"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_WIN_WIDTH"], "123"); // normalized
        assert_eq!(env["MELON_RAW_MOUSE"], "on");
        assert_eq!(env["MELON_CONTROLLER_DEADZONE"], "10");
        let (_, err) = validate_and_map(&vm(&[("input.controller_deadzone", "51")]));
        assert_eq!(err, "input.controller_deadzone must be a whole number from 0 to 50");
        let (_, err) = validate_and_map(&vm(&[("launcher.server_history", "101")]));
        assert_eq!(err, "launcher.server_history must be a whole number from 0 to 100");
        let (_, err) = validate_and_map(&vm(&[("launcher.quick_settings", "Bad Key")]));
        assert_eq!(err, "launcher.quick_settings must be setting keys separated by commas");
        let (_, err) = validate_and_map(&vm(&[("launcher.window_opacity", "49")]));
        assert_eq!(err, "launcher.window_opacity must be a whole number from 50 to 100");
        let (_, err) = validate_and_map(&vm(&[("window.title", "")]));
        assert_eq!(err, "window.title must not be empty");
    }

    #[test]
    fn validate_proxy_rules() {
        let (_, err) = validate_and_map(&vm(&[("network.proxy_host", "127.0.0.1")]));
        assert_eq!(err, "network.proxy_host and network.proxy_port must be configured together");
        let (_, err) = validate_and_map(&vm(&[
            ("network.use_system_proxy", "true"),
            ("network.proxy_host", "127.0.0.1"),
            ("network.proxy_port", "8080"),
        ]));
        assert_eq!(err, "network.use_system_proxy cannot be combined with a fixed proxy");
        let (env, err) = validate_and_map(&vm(&[
            ("network.proxy_host", "127.0.0.1"),
            ("network.proxy_port", "8080"),
            ("network.proxy_scheme", "https"),
            ("network.proxy_username", "u"),
            ("network.proxy_password", "p"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_HTTP_PROXY_SCHEME"], "http"); // https normalizes to http
        assert_eq!(env["MELON_HTTP_PROXY_USERNAME"], "u");
        let (_, err) = validate_and_map(&vm(&[
            ("network.proxy_host", "127.0.0.1"),
            ("network.proxy_port", "0"),
        ]));
        assert_eq!(err, "network proxy must use a valid host without a scheme, a port from 1 to 65535, an HTTP or SOCKS5 scheme, and valid credentials");
        let (_, err) = validate_and_map(&vm(&[
            ("network.proxy_host", "http://127.0.0.1"),
            ("network.proxy_port", "8080"),
        ]));
        assert_eq!(err, "network proxy must use a valid host without a scheme, a port from 1 to 65535, an HTTP or SOCKS5 scheme, and valid credentials");
        let (env, err) = validate_and_map(&vm(&[
            ("network.proxy_host", "::1"),
            ("network.proxy_port", "1080"),
            ("network.proxy_scheme", "socks5"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_HTTP_PROXY_SCHEME"], "socks5h");
    }

    #[test]
    fn validate_discord_fields() {
        let (env, err) = validate_and_map(&vm(&[
            ("integrations.discord_rpc.enabled", "true"),
            ("integrations.discord_rpc.application_id", "1549428231927500843"),
            ("integrations.discord_rpc.text.title", ""),
            ("integrations.discord_rpc.app", "roblox"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_DISCORD_RPC_ENABLED"], "1");
        assert_eq!(env["MELON_DISCORD_APPLICATION_ID"], "1549428231927500843");
        assert_eq!(env["MELON_DISCORD_RPC_TEXT_TITLE"], "");
        let (_, err) = validate_and_map(&vm(&[("integrations.discord_rpc.application_id", "123")]));
        assert_eq!(err, "integrations.discord_rpc.application_id must be a Discord snowflake");
        let (_, err) = validate_and_map(&vm(&[("integrations.discord_rpc.join.button_label", "")]));
        assert_eq!(err, "integrations.discord_rpc.join.button_label must be non-empty, bounded, and contain no control bytes");
        let (_, err) = validate_and_map(&vm(&[("integrations.discord_rpc.app", "spotify")]));
        assert_eq!(err, "integrations.discord_rpc.app must be melon or roblox");
    }

    #[test]
    fn validate_happy_combo_and_always_budget() {
        let (env, err) = validate_and_map(&vm(&[
            ("version", "1"),
            ("runtime.headless", "false"),
            ("appearance.theme", "dark"),
            ("graphics.vsync", "off"),
            ("auth.use_libsecret", "true"),
        ]));
        assert!(err.is_empty(), "{err}");
        assert_eq!(env["MELON_HEADLESS"], "0");
        assert_eq!(env["MELON_THEME"], "dark");
        assert_eq!(env["MELON_ETC2_ENCODE_BUDGET"], "1");
        assert_eq!(env["MELON_USE_LIBSECRET"], "1");
        // Empty map still exports the built-in budget.
        let (env, err) = validate_and_map(&vm(&[]));
        assert!(err.is_empty());
        assert_eq!(env.len(), 1);
    }

    #[test]
    fn resolve_not_loaded_skips_validation() {
        let o = resolve_fallback(vm(&[("bogus", "1")]), false, false, false);
        assert!(o.error.is_empty());
        assert!(o.fallback.is_empty());
        assert!(o.ignored.is_empty());
    }

    #[test]
    fn resolve_drops_unknown_keys() {
        let o = resolve_fallback(
            vm(&[("bogus.key", "1"), ("graphics.vsync", "off")]),
            true, false, false,
        );
        assert!(o.error.is_empty(), "error: {}", o.error);
        assert_eq!(o.ignored.len(), 1);
        assert_eq!(o.ignored[0].key, "bogus.key");
        assert!(o.ignored[0].unknown_key);
        assert_eq!(o.ignored[0].value, "1");
        assert_eq!(o.fallback["MELON_VSYNC"], "off");
        // Multiple unknowns drop one per round.
        let o = resolve_fallback(vm(&[("a_unknown", "1"), ("z_unknown", "2")]), true, false, false);
        assert!(o.error.is_empty());
        assert_eq!(o.ignored.len(), 2);
    }

    #[test]
    fn resolve_drops_invalid_values_by_name() {
        let o = resolve_fallback(vm(&[("window.title", "")]), true, false, false);
        assert!(o.error.is_empty(), "error: {}", o.error);
        assert_eq!(o.ignored.len(), 1);
        assert_eq!(o.ignored[0].key, "window.title");
        assert!(!o.ignored[0].unknown_key);
        assert_eq!(o.ignored[0].reason, "window.title must not be empty");
        // Host-without-port error names the host key at its start: dropped.
        let o = resolve_fallback(vm(&[("network.proxy_host", "127.0.0.1")]), true, false, false);
        assert!(o.error.is_empty(), "error: {}", o.error);
        assert_eq!(o.ignored[0].key, "network.proxy_host");
    }

    #[test]
    fn resolve_hard_errors_survive() {
        // Bad version: version is never dropped.
        let o = resolve_fallback(vm(&[("version", "2")]), true, false, false);
        assert_eq!(o.error, "unsupported runtime configuration version: 2");
        assert!(o.ignored.is_empty());
        // Cross-key proxy credential rule names no single yaml key.
        let o = resolve_fallback(
            vm(&[
                ("network.proxy_host", "127.0.0.1"),
                ("network.proxy_port", "8080"),
                ("network.proxy_username", "u"),
            ]),
            true, false, false,
        );
        assert_eq!(
            o.error,
            "proxy_username and proxy_password require a fixed proxy and must be configured together with a nonempty username"
        );
        // Detailed device without type: marker key is never the culprit.
        let o = resolve_fallback(vm(&[("device.__mapping", "true")]), true, false, false);
        assert_eq!(o.error, "device.type is required for detailed device configuration");
    }

    #[test]
    fn resolve_eye_offset_overrides_world_scale() {
        let yaml = vm(&[("vr.world_scale", "2.0")]);
        let o = resolve_fallback(yaml.clone(), true, true, false);
        assert!(o.error.is_empty(), "error: {}", o.error);
        assert!(!o.fallback.contains_key("MELON_VR_WORLD_SCALE"));
        let o = resolve_fallback(yaml, true, true, true);
        assert_eq!(o.fallback["MELON_VR_WORLD_SCALE"], "2.0");
    }
}
