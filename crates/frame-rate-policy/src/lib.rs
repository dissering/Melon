//! Frame-rate policy and Roblox GlobalBasicSettings XML writes.
//! Port of src/runtime/frame_rate_policy.cc with identical semantics and
//! error strings. The C++ header/API is unchanged; the .cc is a thin FFI
//! wrapper around this crate. Note: client-settings JSON output keys are
//! sorted (serde_json BTreeMap) where the C++ used ordered_json insertion
//! order; the JSON content is equivalent.

use std::ffi::{CStr, CString};
use std::fs;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const MAX_SCHEDULER_FPS: i32 = 240;
pub const UNLIMITED_CAP: i32 = 9999;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Unmanaged = 0,
    Display = 1,
    Fixed = 2,
    Unlimited = 3,
    Invalid = 4,
}

impl Mode {
    fn from_discriminant(v: i32) -> Mode {
        match v {
            1 => Mode::Display,
            2 => Mode::Fixed,
            3 => Mode::Unlimited,
            4 => Mode::Invalid,
            _ => Mode::Unmanaged,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy {
    pub mode: Mode,
    pub fixed_fps: i32,
}

impl Default for Policy {
    fn default() -> Self {
        Policy { mode: Mode::Unmanaged, fixed_fps: 0 }
    }
}

impl Policy {
    pub fn valid(&self) -> bool {
        self.mode != Mode::Invalid
    }
}

/// Mirrors std::from_chars full-string i32 parsing (no leading '+').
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

pub fn parse_frame_rate(value: &str) -> Policy {
    if value.is_empty() || value == "-1" {
        return Policy::default();
    }
    if value == "display" {
        return Policy { mode: Mode::Display, fixed_fps: 0 };
    }
    if value == "unlimited" {
        return Policy { mode: Mode::Unlimited, fixed_fps: 0 };
    }
    if let Some(fps) = parse_from_chars_i32(value) {
        if fps > 0 {
            return Policy { mode: Mode::Fixed, fixed_fps: fps };
        }
    }
    Policy { mode: Mode::Invalid, fixed_fps: 0 }
}

pub fn roblox_settings_cap(policy: &Policy) -> Option<i32> {
    if policy.mode == Mode::Unlimited {
        return Some(UNLIMITED_CAP);
    }
    if policy.mode == Mode::Fixed && policy.fixed_fps > MAX_SCHEDULER_FPS {
        return Some(policy.fixed_fps);
    }
    None
}

fn set_compatible(
    object: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    if let Some(existing) = object.get(key) {
        if existing.as_str() != Some(value) {
            return Err(format!("frame-rate policy conflicts with {key}"));
        }
        return Ok(());
    }
    object.insert(key.to_string(), serde_json::Value::String(value.to_string()));
    Ok(())
}

pub fn merge_client_settings(policy: &Policy, base_json: &str) -> Result<String, String> {
    if !policy.valid() {
        return Err("invalid frame-rate policy".to_string());
    }
    let parsed: serde_json::Value =
        serde_json::from_str(if base_json.is_empty() { "{}" } else { base_json })
            .unwrap_or(serde_json::Value::Null);
    let mut overrides = match parsed {
        serde_json::Value::Object(map) => map,
        _ => return Err("client-settings overrides must be a JSON object".to_string()),
    };
    set_compatible(&mut overrides, "FFlagGameBasicSettingsFramerateCap5", "True")?;
    if policy.mode == Mode::Unmanaged
        || policy.mode == Mode::Display
        || roblox_settings_cap(policy).is_some()
    {
        return Ok(serde_json::Value::Object(overrides).to_string());
    }
    set_compatible(
        &mut overrides,
        "DFIntTaskSchedulerTargetFps",
        &policy.fixed_fps.to_string(),
    )?;
    Ok(serde_json::Value::Object(overrides).to_string())
}

// ------------------------------------------------------------ XML writes

fn settings_file(android_data_root: &Path) -> PathBuf {
    android_data_root.join("files/appData/GlobalBasicSettings_13.xml")
}

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn set_roblox_setting(text: &mut String, ty: &str, name: &str, value: &str, file: &Path) -> Result<(), String> {
    let open = format!("<{ty} name=\"{name}\">");
    let close = format!("</{ty}>");
    if let Some(found) = text.find(&open) {
        let start = found + open.len();
        let end = text[start..]
            .find(&close)
            .map(|e| e + start)
            .ok_or_else(|| format!("{name} in {} is not closed", file.display()))?;
        text.replace_range(start..end, value);
        return Ok(());
    }
    let properties = "<Properties>\n";
    let at = text
        .find(properties)
        .ok_or_else(|| format!("{} has no Properties section", file.display()))?
        + properties.len();
    text.insert_str(at, &format!("{open}{value}{close}\n"));
    Ok(())
}

fn update_roblox_settings(
    android_data_root: &Path,
    settings: &[(&str, &str, &str)],
) -> Result<bool, String> {
    let file = settings_file(android_data_root);
    if !file.exists() {
        return Ok(true);
    }
    let mut text = fs::read_to_string(&file)
        .map_err(|e| format!("cannot read {}: {}", file.display(), errno_text(&e)))?;
    let original = text.clone();
    for (ty, name, value) in settings {
        set_roblox_setting(&mut text, ty, name, value, &file)?;
    }
    if text == original {
        return Ok(true);
    }
    let temporary = PathBuf::from(format!("{}.melon", file.display()));
    {
        let mut output = fs::File::create(&temporary)
            .map_err(|_| format!("cannot write {}", temporary.display()))?;
        output
            .write_all(text.as_bytes())
            .and_then(|_| output.flush())
            .map_err(|_| format!("cannot write {}", temporary.display()))?;
    }
    if let Ok(meta) = fs::metadata(&file) {
        let _ = fs::set_permissions(&temporary, meta.permissions());
    }
    fs::rename(&temporary, &file).map_err(|_| {
        let _ = fs::remove_file(&temporary);
        format!("cannot replace {}", file.display())
    })?;
    Ok(true)
}

pub fn write_quality_level(android_data_root: &Path, level: i32) -> Result<bool, String> {
    let level = level.to_string();
    update_roblox_settings(
        android_data_root,
        &[
            ("token", "SavedQualityLevel", &level),
            ("int", "GraphicsQualityLevel", &level),
        ],
    )
}

pub fn write_framerate_cap(android_data_root: &Path, fps: i32) -> Result<bool, String> {
    update_roblox_settings(android_data_root, &[("int", "FramerateCap", &fps.to_string())])
}

pub fn write_vr_enabled(android_data_root: &Path) -> Result<bool, String> {
    update_roblox_settings(
        android_data_root,
        &[("bool", "VREnabled", "true"), ("bool", "HasEverUsedVR", "true")],
    )
}

pub fn describe_quality_settings(android_data_root: &Path) -> String {
    let Ok(text) = fs::read_to_string(settings_file(android_data_root)) else {
        return String::new();
    };
    let mut description = String::new();
    for name in ["SavedQualityLevel", "GraphicsQualityLevel"] {
        let open = format!("name=\"{name}\">");
        let Some(found) = text.find(&open) else { continue };
        let start = found + open.len();
        let Some(end) = text[start..].find('<').map(|e| e + start) else { continue };
        if !description.is_empty() {
            description.push(' ');
        }
        description.push_str(&format!("{name}={}", &text[start..end]));
    }
    description
}

// -------------------------------------------------------------- C ABI --

fn cstr_to_string(p: *const std::os::raw::c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn set_error(err_out: *mut *mut std::os::raw::c_char, msg: &str) {
    if !err_out.is_null() {
        if let Ok(cs) = CString::new(msg) {
            unsafe { *err_out = cs.into_raw() };
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_fps_parse(value: *const std::os::raw::c_char, out_mode: *mut i32, out_fps: *mut i32) {
    let policy = parse_frame_rate(&cstr_to_string(value));
    if !out_mode.is_null() {
        unsafe { *out_mode = policy.mode as i32 };
    }
    if !out_fps.is_null() {
        unsafe { *out_fps = policy.fixed_fps };
    }
}

#[no_mangle]
pub extern "C" fn melon_fps_cap(mode: i32, fps: i32) -> i32 {
    let policy = Policy { mode: Mode::from_discriminant(mode), fixed_fps: fps };
    roblox_settings_cap(&policy).unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn melon_fps_merge(
    base_json: *const std::os::raw::c_char,
    mode: i32,
    fps: i32,
    out_json: *mut *mut std::os::raw::c_char,
    err_out: *mut *mut std::os::raw::c_char,
) -> i32 {
    let policy = Policy { mode: Mode::from_discriminant(mode), fixed_fps: fps };
    match merge_client_settings(&policy, &cstr_to_string(base_json)) {
        Ok(merged) => {
            if !out_json.is_null() {
                let cs = CString::new(merged).unwrap_or_default();
                unsafe { *out_json = cs.into_raw() };
            }
            1
        }
        Err(e) => {
            set_error(err_out, &e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_fps_write_quality(root: *const std::os::raw::c_char, level: i32, err_out: *mut *mut std::os::raw::c_char) -> i32 {
    let path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    match write_quality_level(path, level) {
        Ok(_) => 1,
        Err(e) => {
            set_error(err_out, &e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_fps_write_cap(root: *const std::os::raw::c_char, fps: i32, err_out: *mut *mut std::os::raw::c_char) -> i32 {
    let path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    match write_framerate_cap(path, fps) {
        Ok(_) => 1,
        Err(e) => {
            set_error(err_out, &e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_fps_write_vr(root: *const std::os::raw::c_char, err_out: *mut *mut std::os::raw::c_char) -> i32 {
    let path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    match write_vr_enabled(path) {
        Ok(_) => 1,
        Err(e) => {
            set_error(err_out, &e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_fps_describe_quality(root: *const std::os::raw::c_char) -> *mut std::os::raw::c_char {
    let path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(root) }.to_bytes()));
    CString::new(describe_quality_settings(path)).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_fps_free_string(p: *mut std::os::raw::c_char) {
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
    fn parse_modes() {
        assert_eq!(parse_frame_rate(""), Policy::default());
        assert_eq!(parse_frame_rate("-1").mode, Mode::Unmanaged);
        assert_eq!(parse_frame_rate("display").mode, Mode::Display);
        assert_eq!(parse_frame_rate("unlimited").mode, Mode::Unlimited);
        assert_eq!(parse_frame_rate("120"), Policy { mode: Mode::Fixed, fixed_fps: 120 });
        assert_eq!(parse_frame_rate("0").mode, Mode::Invalid);
        assert_eq!(parse_frame_rate("-5").mode, Mode::Invalid);
        assert_eq!(parse_frame_rate("+120").mode, Mode::Invalid);
        assert_eq!(parse_frame_rate("12a").mode, Mode::Invalid);
        assert_eq!(parse_frame_rate("999999999999").mode, Mode::Invalid);
        assert_eq!(parse_frame_rate(" 120").mode, Mode::Invalid);
    }

    #[test]
    fn cap_logic() {
        assert_eq!(roblox_settings_cap(&Policy { mode: Mode::Unlimited, fixed_fps: 0 }), Some(9999));
        assert_eq!(roblox_settings_cap(&Policy { mode: Mode::Fixed, fixed_fps: 240 }), None);
        assert_eq!(roblox_settings_cap(&Policy { mode: Mode::Fixed, fixed_fps: 241 }), Some(241));
        assert_eq!(roblox_settings_cap(&Policy { mode: Mode::Fixed, fixed_fps: 120 }), None);
        assert_eq!(roblox_settings_cap(&Policy::default()), None);
    }

    #[test]
    fn merge_conflicts_and_scheduler() {
        let fixed = Policy { mode: Mode::Fixed, fixed_fps: 120 };
        let merged = merge_client_settings(&fixed, "{\"Other\":\"x\"}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(v["FFlagGameBasicSettingsFramerateCap5"], "True");
        assert_eq!(v["DFIntTaskSchedulerTargetFps"], "120");
        assert_eq!(v["Other"], "x");
        // >240 goes through the XML cap instead of the scheduler target.
        let high = Policy { mode: Mode::Fixed, fixed_fps: 300 };
        let merged = merge_client_settings(&high, "{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert!(v.get("DFIntTaskSchedulerTargetFps").is_none());
        // Conflict on an existing different value.
        let err = merge_client_settings(&fixed, "{\"FFlagGameBasicSettingsFramerateCap5\":\"False\"}").unwrap_err();
        assert_eq!(err, "frame-rate policy conflicts with FFlagGameBasicSettingsFramerateCap5");
        // Non-object base rejected; invalid policy rejected.
        assert!(merge_client_settings(&fixed, "[1,2]").is_err());
        assert!(merge_client_settings(&Policy { mode: Mode::Invalid, fixed_fps: 0 }, "{}").is_err());
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-fps-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let appdata = dir.join("files/appData");
        fs::create_dir_all(&appdata).unwrap();
        appdata
    }

    #[test]
    fn xml_writes_and_describe() {
        let appdata = temp_root("xml");
        let root = appdata.parent().unwrap().parent().unwrap();
        // Missing file: writes are no-ops reporting success (C++ semantics).
        write_quality_level(root, 7).unwrap();
        assert!(!settings_file(root).exists());
        fs::write(
            settings_file(root),
            "<roblox version=\"4\">\n\t<Item class=\"UserGameSettings\">\n\t\t<Properties>\n\t\t\t<int name=\"FramerateCap\">60</int>\n\t\t</Properties>\n\t</Item>\n</roblox>\n",
        )
        .unwrap();
        write_quality_level(root, 7).unwrap();
        write_framerate_cap(root, 9999).unwrap();
        let text = fs::read_to_string(settings_file(root)).unwrap();
        assert!(text.contains("<token name=\"SavedQualityLevel\">7</token>"), "{text}");
        assert!(text.contains("<int name=\"GraphicsQualityLevel\">7</int>"), "{text}");
        assert!(text.contains("<int name=\"FramerateCap\">9999</int>"), "{text}");
        assert_eq!(describe_quality_settings(root), "SavedQualityLevel=7 GraphicsQualityLevel=7");
        // Idempotent second write.
        write_quality_level(root, 7).unwrap();
    }
}
