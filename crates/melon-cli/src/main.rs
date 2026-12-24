//! Melon - a simple CLI-only Roblox launcher for Linux.
//!
//! Melon is a small Rust front-end around the Melon C++ core binary
//! (`melon-core`, the standalone Melon C++ core built from this repository).
//! There is no settings UI: everything is edited in one JSON file:
//!
//!     ${XDG_CONFIG_HOME:-~/.config}/melon/config.json
//!
//! Run `melon` to open Roblox. `melon init` creates the config file
//! with defaults; delete the file and run `melon init` again to reset.
//! Invalid JSON stops the launch instead of being silently ignored.
//!
//! Multi-instance: `melon play --instance alt` (or
//! `melon instance start alt`) runs a second, fully isolated Roblox
//! (own config/session/data dirs under
//! `${XDG_STATE_HOME:-~/.local/state}/melon/instances/<name>/`),
//! so several instances/accounts can run side by side.

#![recursion_limit = "256"]

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const VERSION: &str = "0.1.0";

const USAGE: &str = r#"Melon - simple CLI Roblox launcher (config file only, no UI)

Usage:
  melon                         Open Roblox (same as `melon play`)
  melon play [URI]              Open Roblox, optionally joining URI
                                (roblox:, roblox-player:, place id, or URL)
  melon play URI --profile low  Use a launch preset from the config file
  melon play --instance alt     Run as instance "alt" (isolated config/session)
  melon play --instance alt --detach
                                Start instance "alt" in the background
  melon play --dry-run          Print the backend command, launch nothing
  melon instance list           List instances and whether they are running
  melon instance start NAME [URI]
  melon instance stop NAME
  melon instance logs NAME [--lines N]
  melon init [--force]          Create the config file with defaults
  melon config [--edit]         Print the config path (or open $EDITOR on it)
  melon sync                    Apply config.json to the core config + FFlags
  melon doctor [--fix]          Check config/backend; --fix creates dirs + syncs
  melon config [get|set|unset|list]  Read/change settings in config.json
  melon settings [get|set|unset|list|--edit]
                                Same settings, via the `settings` name
  melon profiles / profile use NAME
                                List launch presets / make one active
  melon paths                   Print config, core, log and state paths
  melon logs [-n N]             Tail the core log
  melon stop-all                Stop every running instance
  melon client-settings [show|path|backup|reset]
                                The core's cached client-settings JSON
  melon export-config FILE / import-config FILE
                                Copy the config file in/out (with backup)
  melon history [--limit N]     Show recent launches recorded by Melon
  melon history --clear         Forget all recorded launches
  melon history --forget TEXT   Forget launches matching TEXT
  melon rejoin                  Play the last URI from history
  melon update [--check]        Update Melon (CLI + core) from GitHub releases
  melon install [PATH]          Install/status: show payload status, or set a
                                libroblox.so / APK to use (--status/--rollback)
  melon accounts                List instances as accounts (own sign-in each)
  melon search <text>           Search history, profiles and FFlag presets
  melon fflags [list|search TEXT|describe TEXT|import FILE]
  melon assets [--create|--list]  Print/list the asset-overlay (mods) directory
  melon install-handler         Handle roblox-player: browser links via Melon
  melon uninstall-handler
  melon --version

Config file (edit this, nothing else):
  ${XDG_CONFIG_HOME:-~/.config}/melon/config.json

Instances: "default" uses the normal ~/.config/melon core config.
Any other name is isolated under
  ${XDG_STATE_HOME:-~/.local/state}/melon/instances/<name>/
with its own config, data and session dirs (seeded from the main
instance config on first launch). One running process per instance.

Flags after `--` are passed through to the backend unchanged.
"#;

// ---------------------------------------------------------------- defaults

fn defaults() -> Value {
    json!({
        "backend": "melon-core",
        "backend_args": [],
        "backend_config_dir": "",
        "env": {},

        "open_game_directly": true,
        "headless": false,
        "graphics_backend": "direct-vulkan",
        "use_opengl": false,
        "frame_rate_limit": "unlimited",
        "resolution_scale": 1.0,
        "roblox_library": "",
        "allow_unverified_build": false,
        "force_run_latest": false,

        "device_preset": "pc-windows-11",
        "touch_mode": "off",
        "use_console_experience": false,
        "enable_mobile_home_screen": false,
        "raw_mouse": false,
        "system_cursor": false,
        "hardware_cursor": false,
        "controller_deadzone": 5,

        "window_width": 1280,
        "window_height": 720,
        "window_title": "Roblox",
        "enable_hidpi": false,
        "close_on_leave": false,
        "use_libsecret": false,

        "physics_worker_mode": "throughput",
        "memory_limit_mb": 0,



        "discord_rpc_enabled": true,
        "discord_rpc_show_join_button": true,
        "discord_show_place_name": true,
        "discord_show_elapsed_time": true,
        "discord_text_title": null,
        "discord_text_state": null,
        "discord_text_browsing": null,
        "discord_text_joining": null,
        "discord_text_playing": null,
        "discord_text_unknown_place": null,
        "discord_images_large": null,
        "discord_images_large_text": null,
        "discord_images_small": null,
        "discord_images_small_text": null,

        "mods_enabled": true,
        "texture_overrides": true,
        "asset_overlay_dir": "",

        "updates_automatic": true,
        "updates_source": "apk-pure",
        "server_history": 20,
        "appearance_theme": "roblox",

        "sync_on_launch": true,
        "history_enabled": true,
        "history_limit": 100,

        "update_mode": "auto",
        "update_feed_url": "https://api.github.com/repos/dissering/Melon/releases/latest",
        "update_check_interval_hours": 24,
        "melon_updates": "auto",
        "roblox_version": "",
        "roblox_update_mode": "auto",
        "roblox_release_feed_url": "https://api.github.com/repos/Roblox-DeployHistory-Updates/android-runner/releases?per_page=10",
        "discord_join_public_only": true,
        "instance_accounts": {},

        "active_profile": "default",
        "profiles": {"default": {}},

        "active_fflag_presets": [],
        "fflag_presets": {"low-latency": {"FFlagDebugDisableDRS": true}},
        "fflags": {},

        "multi_instance": true,
        "active_instance": "default",
        "instance_profiles": {},
    })
}

// ------------------------------------------------------------------- paths

fn home_dir() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn xdg_home(var: &str, fallback: PathBuf) -> PathBuf {
    match env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v).expand(),
        _ => fallback,
    }
}

trait Expand {
    fn expand(self) -> PathBuf;
}
impl Expand for PathBuf {
    fn expand(self) -> PathBuf {
        let s = self.to_string_lossy();
        if let Some(rest) = s.strip_prefix("~/") {
            return home_dir().join(rest);
        }
        if s == "~" {
            return home_dir();
        }
        self
    }
}

fn config_home() -> PathBuf {
    xdg_home("XDG_CONFIG_HOME", home_dir().join(".config"))
}
fn data_home() -> PathBuf {
    xdg_home("XDG_DATA_HOME", home_dir().join(".local/share"))
}
fn state_home() -> PathBuf {
    xdg_home("XDG_STATE_HOME", home_dir().join(".local/state"))
}
fn config_path() -> PathBuf {
    config_home().join("melon/config.json")
}
fn history_path() -> PathBuf {
    state_home().join("melon/history.jsonl")
}
fn instances_root() -> PathBuf {
    state_home().join("melon/instances")
}

/// Main (default) instance core config dir: `<config>/melon` unless overridden.
fn main_backend_dir(cfg: &Value) -> PathBuf {
    let custom = get_str(cfg, "backend_config_dir");
    if !custom.trim().is_empty() {
        return PathBuf::from(custom).expand();
    }
    config_home().join("melon")
}

fn asset_overlay_dir(cfg: &Value) -> PathBuf {
    let custom = get_str(cfg, "asset_overlay_dir");
    if !custom.trim().is_empty() {
        return PathBuf::from(custom).expand();
    }
    data_home().join("melon/asset_overlay")
}

// -------------------------------------------------------------- instances

#[derive(Clone, Debug)]
struct Instance {
    name: String,
    isolated: bool,
    record_dir: PathBuf,
    cfg_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    backend_dir: PathBuf,
}

fn valid_instance_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name.chars().next().map(|c| c.is_ascii_alphanumeric()).unwrap_or(false)
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn canonical_instance_name(name: &str) -> String {
    match name {
        "main" | "1" => "default".to_string(),
        other => other.to_string(),
    }
}

fn resolve_instance_homes(
    name: &str,
    multi_instance: bool,
    cfg_home: &Path,
    data_home: &Path,
    state_home: &Path,
    main_backend: &Path,
) -> Result<Instance, String> {
    if !valid_instance_name(name) {
        return Err(format!(
            "invalid instance name {name:?} (letters, digits, '-' and '_', max 48 chars)"
        ));
    }
    let name = canonical_instance_name(name);
    if name == "default" {
        return Ok(Instance {
            name,
            isolated: false,
            record_dir: state_home.join("melon/instances/default"),
            cfg_home: cfg_home.to_path_buf(),
            data_home: data_home.to_path_buf(),
            state_home: state_home.to_path_buf(),
            backend_dir: main_backend.to_path_buf(),
        });
    }
    if !multi_instance {
        return Err(format!(
            "instance {name:?} requested but 'multi_instance' is false in the config"
        ));
    }
    let record = state_home.join("melon/instances").join(&name);
    let inst_cfg_home = record.join("config");
    // Isolated backend dir mirrors the main backend dir's folder name
    // ("melon" for the standalone core; the folder name follows the configured backend directory).
    let backend_folder = main_backend
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "melon".to_string());
    Ok(Instance {
        backend_dir: inst_cfg_home.join(backend_folder),
        cfg_home: inst_cfg_home,
        data_home: record.join("data"),
        state_home: record.join("state"),
        record_dir: record,
        isolated: true,
        name,
    })
}

fn resolve_instance(cfg: &Value, name: Option<&str>) -> Result<Instance, String> {
    let wanted = name
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| get_str(cfg, "active_instance"));
    let wanted = if wanted.trim().is_empty() { "default".to_string() } else { wanted };
    resolve_instance_homes(
        &wanted,
        get_bool(cfg, "multi_instance"),
        &config_home(),
        &data_home(),
        &state_home(),
        &main_backend_dir(cfg),
    )
}

fn instance_record_dir(name: &str) -> PathBuf {
    instances_root().join(canonical_instance_name(name))
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn read_pid(record: &Path) -> Option<u32> {
    fs::read_to_string(record.join("pid")).ok()?.trim().parse().ok()
}

fn running_pid(record: &Path) -> Option<u32> {
    let pid = read_pid(record)?;
    if pid_alive(pid) { Some(pid) } else { None }
}

fn write_meta(record: &Path, meta: &Value) {
    let _ = fs::create_dir_all(record);
    let _ = fs::write(record.join("meta.json"), format!("{}\n", pretty(meta)));
}
fn read_meta(record: &Path) -> Value {
    fs::read_to_string(record.join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".to_string())
}

// ------------------------------------------------------------ config load

fn get_str(cfg: &Value, key: &str) -> String {
    cfg.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
}
fn get_bool(cfg: &Value, key: &str) -> bool {
    cfg.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}
fn get_i64(cfg: &Value, key: &str) -> i64 {
    cfg.get(key).and_then(|v| v.as_i64()).unwrap_or(0)
}

fn deep_merge(base: &mut Value, over: &Value) {
    match (base.as_object_mut(), over.as_object()) {
        (Some(b), Some(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    Some(existing) => deep_merge(existing, v),
                    None => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        _ => *base = over.clone(),
    }
}

fn read_raw_config() -> Result<Value, String> {
    let path = config_path();
    if !path.exists() {
        return Ok(json!({}));
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| {
        format!("{} is not valid JSON ({e}). Fix it or delete it and run `melon init`.", path.display())
    })?;
    if !value.is_object() {
        return Err(format!("{} must contain a JSON object. Fix it or delete it and run `melon init`.", path.display()));
    }
    Ok(value)
}

/// Keys removed from the schema (optimizations are built in, overlays
/// were removed). Accepted in old config files without warning, ignored.
const DEPRECATED_KEYS: &[&str] = &[
    "vsync",
    "enable_gamemode",
    "multithreaded_rendering",
    "mangohud",
    "overlay_fps",
    "overlay_ping",
    "overlay_position",
    "server_location_indicator_enabled",
];

fn load_config(profile: Option<&str>) -> Result<Value, String> {
    let raw = read_raw_config()?;
    if let (Some(raw_obj), Some(def_obj)) = (raw.as_object(), defaults().as_object()) {
        let unknown: Vec<&str> = raw_obj
            .keys()
            .filter(|k| !def_obj.contains_key(*k) && !DEPRECATED_KEYS.contains(&k.as_str()))
            .map(|s| s.as_str())
            .collect();
        if !unknown.is_empty() {
            eprintln!("melon: warning: unknown config key(s) ignored: {}", unknown.join(", "));
        }
    }
    let mut cfg = defaults();
    deep_merge(&mut cfg, &raw);

    let profiles = cfg.get("profiles").cloned().unwrap_or_else(|| json!({}));
    if !profiles.is_object() {
        return Err("config key 'profiles' must be an object".to_string());
    }
    let name = profile
        .map(|s| s.to_string())
        .unwrap_or_else(|| get_str(&cfg, "active_profile"))
        .trim()
        .to_string();
    let name = if name.is_empty() { "default".to_string() } else { name };
    if profile.is_some() && !profiles.as_object().map(|o| o.contains_key(&name)).unwrap_or(false) {
        let avail: Vec<String> = profiles.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
        return Err(format!("no profile named {name:?} (available: {})", avail.join(", ")));
    }
    let overrides = profiles.get(&name).cloned().unwrap_or_else(|| json!({}));
    if !overrides.is_object() {
        return Err(format!("profile {name:?} must be an object"));
    }
    deep_merge(&mut cfg, &overrides);
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert("_profile_name".to_string(), json!(name));
    }
    validate(&cfg)?;
    Ok(cfg)
}

fn validate(cfg: &Value) -> Result<(), String> {
    let one_of = |key: &str, allowed: &[&str]| -> Result<(), String> {
        let v = get_str(cfg, key);
        if allowed.contains(&v.as_str()) {
            Ok(())
        } else {
            Err(format!("config {key:?} must be one of {}, got {v:?}", allowed.join("|")))
        }
    };
    one_of("touch_mode", &["off", "on", "fake-off"])?;
    if !cfg.get("graphics_backend").map(|v| v.is_null()).unwrap_or(true) {
        one_of("graphics_backend", &["auto", "direct-vulkan", "opengl", "system", "angle-vulkan"])?;
    }
    one_of("device_preset", &["pc", "mobile", "console", "pc-windows-11", "mobile-pixel-7", "console-ps5"])?;
    match cfg.get("resolution_scale") {
        None | Some(Value::Null) => {}
        Some(v) => {
            let ok = v.as_f64().map(|n| (0.25..=1.0).contains(&n)).unwrap_or(false);
            if !ok {
                return Err("config 'resolution_scale' must be a number from 0.25 to 1.0".to_string());
            }
        }
    }
    one_of("update_mode", &["off", "notify", "auto"])?;
    one_of("roblox_update_mode", &["off", "notify", "auto"])?;
    for key in ["window_width", "window_height", "controller_deadzone", "memory_limit_mb", "server_history", "history_limit", "update_check_interval_hours"] {
        if let Some(v) = cfg.get(key) {
            if v.as_i64().map(|n| n < 0).unwrap_or(true) {
                return Err(format!("config {key:?} must be a non-negative integer"));
            }
        }
    }
    if let Some(ip) = cfg.get("instance_profiles") {
        if !ip.is_object() {
            return Err("config 'instance_profiles' must be an object".to_string());
        }
    }
    let presets = cfg.get("fflag_presets").cloned().unwrap_or_else(|| json!({}));
    if let Some(active) = cfg.get("active_fflag_presets").and_then(|v| v.as_array()) {
        for name in active {
            let n = name.as_str().unwrap_or("");
            if !presets.as_object().map(|o| o.contains_key(n)).unwrap_or(false) {
                return Err(format!("active FFlag preset {n:?} is not defined in 'fflag_presets'"));
            }
        }
    }
    Ok(())
}

fn resolve_device(cfg: &Value) -> String {
    if get_bool(cfg, "use_console_experience") {
        return "console-ps5".to_string();
    }
    if get_str(cfg, "touch_mode") == "on"
        || (get_bool(cfg, "enable_mobile_home_screen") && get_str(cfg, "touch_mode") == "off")
    {
        return "mobile-pixel-7".to_string();
    }
    match get_str(cfg, "device_preset").as_str() {
        "pc" => "pc-windows-11",
        "mobile" => "mobile-pixel-7",
        "console" => "console-ps5",
        other => other,
    }
    .to_string()
}

fn resolve_graphics(cfg: &Value) -> Option<String> {
    if get_bool(cfg, "use_opengl") {
        return Some("opengl".to_string());
    }
    match cfg.get("graphics_backend") {
        // "auto" = try Vulkan first (the core default), like Elixir's Automatic.
        Some(Value::String(s)) if s == "auto" => Some("direct-vulkan".to_string()),
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

// ------------------------------------------------------- backend yaml sync

fn yaml_scalar(v: &Value) -> String {
    match v {
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let plain = !s.is_empty()
                && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
                && !matches!(s.as_str(), "true" | "false" | "null");
            if plain {
                s.clone()
            } else {
                serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
            }
        }
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn yaml_headers(lines: &[String]) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(colon) = trimmed.find(':') {
            let key = &trimmed[..colon];
            let rest = trimmed[colon + 1..].trim();
            let valid_key = !key.is_empty()
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if valid_key && (rest.is_empty() || rest.starts_with('#')) {
                out.push((i, indent_of(line), key.to_string()));
            }
        }
    }
    out
}

fn find_section(lines: &[String], path: &[&str]) -> Option<(usize, usize)> {
    let headers = yaml_headers(lines);
    let mut start: isize = -1;
    let mut parent_indent: isize = -2;
    let mut found = None;
    for (depth, key) in path.iter().enumerate() {
        let want = (depth * 2) as isize;
        found = None;
        for (idx, indent, name) in &headers {
            if *idx as isize > start && name == key && *indent as isize == want && (*indent as isize) > parent_indent {
                found = Some((*idx, *indent));
                break;
            }
        }
        let (idx, indent) = found?;
        start = idx as isize;
        parent_indent = indent as isize;
    }
    found
}

fn section_insert_pos(lines: &[String], header_idx: usize, header_indent: usize) -> usize {
    let mut pos = header_idx + 1;
    while pos < lines.len() {
        let line = &lines[pos];
        if line.trim().is_empty() || indent_of(line) > header_indent {
            pos += 1;
        } else {
            break;
        }
    }
    pos
}

fn yaml_set(text: &str, path: &[&str], value: &Value) -> String {
    let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let rendered = yaml_scalar(value);
    let key = path[path.len() - 1];
    let key_indent = (path.len() - 1) * 2;
    let prefix = format!("{}{}:", " ".repeat(key_indent), key);

    let parent = if path.len() > 1 { find_section(&lines, &path[..path.len() - 1]) } else { None };
    let (start, parent_indent): (isize, isize) = parent.map(|(i, ind)| (i as isize, ind as isize)).unwrap_or((-1, -2));
    for i in (start + 1) as usize..lines.len() {
        let line = lines[i].clone();
        if line.trim().is_empty() {
            continue;
        }
        if indent_of(&line) as isize <= parent_indent && i as isize != start {
            break;
        }
        if let Some(rest) = line.strip_prefix(&prefix) {
            if rest.is_empty() || rest.starts_with(' ') {
                let comment = match rest.rfind('#') {
                    Some(hash) if rest[..hash].ends_with(' ') => format!(" {}", rest[hash..].trim_end()),
                    _ => String::new(),
                };
                lines[i] = format!("{}{}: {}{}", " ".repeat(key_indent), key, rendered, comment);
                return lines.join("\n") + "\n";
            }
        }
    }

    // Ensure parent sections exist.
    for depth in 1..path.len() {
        let sub = &path[..depth];
        if find_section(&lines, sub).is_none() {
            let header = format!("{}{}:", " ".repeat((depth - 1) * 2), sub[sub.len() - 1]);
            if depth > 1 {
                if let Some((g_idx, g_ind)) = find_section(&lines, &sub[..sub.len() - 1]) {
                    let pos = section_insert_pos(&lines, g_idx, g_ind);
                    lines.insert(pos, header);
                    continue;
                }
            }
            lines.push(header);
        }
    }
    let new_line = format!("{}{}: {}", " ".repeat(key_indent), key, rendered);
    match if path.len() > 1 { find_section(&lines, &path[..path.len() - 1]) } else { None } {
        Some((idx, ind)) => {
            let pos = section_insert_pos(&lines, idx, ind);
            lines.insert(pos, new_line);
        }
        None => lines.push(new_line),
    }
    lines.join("\n") + "\n"
}

fn sync_values(cfg: &Value) -> Vec<(Vec<&'static str>, Value)> {
    // The core reads `updates.melon` for its own update checks.
    let mut pairs: Vec<(Vec<&'static str>, Value)> = vec![
        (vec!["device"], json!(resolve_device(cfg))),
        (vec!["auth", "use_libsecret"], json!(get_bool(cfg, "use_libsecret"))),
        (vec!["appearance", "theme"], json!(nonempty_or(&get_str(cfg, "appearance_theme"), "roblox"))),
        (vec!["launcher", "server_history"], cfg.get("server_history").cloned().unwrap_or(json!(20))),
        (vec!["launcher", "open_game_directly"], json!(true)),
        (vec!["performance", "gamemode"], json!("auto")),
        (vec!["performance", "multithreaded_rendering"], json!(true)),
        (vec!["performance", "physics_worker_mode"], json!(nonempty_or(&get_str(cfg, "physics_worker_mode"), "throughput"))),
        (vec!["performance", "memory_limit_mb"], cfg.get("memory_limit_mb").cloned().unwrap_or(json!(0))),
        (vec!["input", "raw_mouse"], json!(get_bool(cfg, "raw_mouse"))),
        (vec!["input", "system_cursor"], json!(get_bool(cfg, "system_cursor"))),
        (vec!["input", "hardware_cursor"], json!(get_bool(cfg, "hardware_cursor"))),
        (vec!["input", "controller_deadzone"], cfg.get("controller_deadzone").cloned().unwrap_or(json!(5))),
        (vec!["integrations", "discord_rpc", "enabled"], json!(get_bool(cfg, "discord_rpc_enabled"))),
        (vec!["integrations", "discord_rpc", "show_place_name"], json!(get_bool(cfg, "discord_show_place_name"))),
        (vec!["integrations", "discord_rpc", "show_elapsed_time"], json!(get_bool(cfg, "discord_show_elapsed_time"))),
        (vec!["integrations", "discord_rpc", "join", "enabled"], json!(get_bool(cfg, "discord_rpc_show_join_button"))),
        (vec!["integrations", "discord_rpc", "join", "public_servers_only"], json!(get_bool(cfg, "discord_join_public_only"))),
        (vec!["integrations", "discord_rpc", "text", "title"], cfg.get("discord_text_title").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "text", "state"], cfg.get("discord_text_state").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "text", "browsing"], cfg.get("discord_text_browsing").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "text", "joining"], cfg.get("discord_text_joining").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "text", "playing"], cfg.get("discord_text_playing").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "text", "unknown_place"], cfg.get("discord_text_unknown_place").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "images", "large"], cfg.get("discord_images_large").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "images", "large_text"], cfg.get("discord_images_large_text").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "images", "small"], cfg.get("discord_images_small").cloned().unwrap_or(Value::Null)),
        (vec!["integrations", "discord_rpc", "images", "small_text"], cfg.get("discord_images_small_text").cloned().unwrap_or(Value::Null)),
        (vec!["window", "width"], cfg.get("window_width").cloned().unwrap_or(json!(1280))),
        (vec!["window", "height"], cfg.get("window_height").cloned().unwrap_or(json!(720))),
        (vec!["window", "title"], json!(nonempty_or(&get_str(cfg, "window_title"), "Roblox"))),
        (vec!["window", "high_dpi"], json!(get_bool(cfg, "enable_hidpi"))),
        (vec!["window", "close_on_leave"], json!(get_bool(cfg, "close_on_leave"))),
        (vec!["assets", "overlay"], json!(get_bool(cfg, "mods_enabled"))),
        (vec!["assets", "texture_overrides"], json!(get_bool(cfg, "texture_overrides"))),
        (vec!["updates", "automatic"], json!(get_bool(cfg, "updates_automatic"))),
        (vec!["updates", "source"], json!(nonempty_or(&get_str(cfg, "updates_source"), "apk-pure"))),
        (vec!["updates", "melon"], json!(nonempty_or(&get_str(cfg, "melon_updates"), "auto"))),
    ];
    if let Some(g) = resolve_graphics(cfg) {
        pairs.insert(2, (vec!["graphics", "backend"], json!(g)));
    }
    if let Some(v) = cfg.get("frame_rate_limit") {
        if !v.is_null() {
            pairs.push((vec!["graphics", "frame_rate_limit"], v.clone()));
        }
    }
    // Built-in optimizations (no toggles): automatic present mode
    // (follows refresh rate + frame cap), texture compression and
    // smooth texture loading always on.
    pairs.push((vec!["graphics", "vsync"], json!("auto")));
    pairs.push((vec!["graphics", "texture_compression"], json!(true)));
    pairs.push((vec!["graphics", "smooth_texture_loading"], json!(true)));
    pairs.push((
        vec!["graphics", "resolution_scale"],
        cfg.get("resolution_scale").cloned().unwrap_or_else(|| json!(1.0)),
    ));
    pairs.into_iter().filter(|(_, v)| !v.is_null()).collect()
}

fn nonempty_or(s: &str, fallback: &str) -> String {
    if s.trim().is_empty() { fallback.to_string() } else { s.to_string() }
}

fn normalize_fflag(v: &Value) -> String {
    match v {
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Returns (merged flags to write, flag names to remove from backend file).
fn collect_fflags(cfg: &Value) -> (BTreeMap<String, String>, Vec<String>) {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut removals: Vec<String> = Vec::new();
    let mut sources: Vec<Value> = Vec::new();
    if let Some(active) = cfg.get("active_fflag_presets").and_then(|v| v.as_array()) {
        for name in active {
            if let Some(n) = name.as_str() {
                if let Some(p) = cfg.get("fflag_presets").and_then(|p| p.get(n)) {
                    sources.push(p.clone());
                }
            }
        }
    }
    sources.push(cfg.get("fflags").cloned().unwrap_or_else(|| json!({})));
    for source in sources {
        if let Some(obj) = source.as_object() {
            for (k, v) in obj {
                if v.is_null() {
                    out.remove(k);
                    removals.push(k.clone());
                } else {
                    out.insert(k.clone(), normalize_fflag(v));
                }
            }
        }
    }
    (out, removals)
}

fn sync_backend_config(cfg: &Value, instance: &Instance) -> Result<(PathBuf, PathBuf), String> {
    let directory = &instance.backend_dir;
    fs::create_dir_all(directory)
        .map_err(|e| format!("cannot create {}: {e}", directory.display()))?;

    let yaml_path = directory.join("config.yaml");
    let main_dir = main_backend_dir(cfg);
    let mut text = if yaml_path.exists() {
        fs::read_to_string(&yaml_path).map_err(|e| format!("cannot read {}: {e}", yaml_path.display()))?
    } else if instance.isolated && main_dir.join("config.yaml").exists() {
        // Seed a new instance from the main instance's backend config.
        fs::read_to_string(main_dir.join("config.yaml"))
            .map_err(|e| format!("cannot read {}: {e}", main_dir.join("config.yaml").display()))?
    } else {
        "version: 1\n".to_string()
    };
    for (path, value) in sync_values(cfg) {
        text = yaml_set(&text, &path, &value);
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let yaml_unchanged = fs::read_to_string(&yaml_path).map(|old| old == text).unwrap_or(false);
    if !yaml_unchanged {
        fs::write(&yaml_path, &text).map_err(|e| format!("cannot write {}: {e}", yaml_path.display()))?;
    }

    let fflags_path = directory.join("fflags.json");
    let mut existing = Map::new();
    let seed_path = if fflags_path.exists() {
        Some(fflags_path.clone())
    } else if instance.isolated && main_dir.join("fflags.json").exists() {
        Some(main_dir.join("fflags.json"))
    } else {
        None
    };
    if let Some(path) = seed_path {
        let raw = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("{} is not valid JSON ({e}); refusing to overwrite it.", path.display()))?;
        match parsed.as_object() {
            Some(obj) => existing = obj.clone(),
            None => return Err(format!("{} must contain a JSON object; refusing to overwrite it.", path.display())),
        }
    }
    let (merged, removals) = collect_fflags(cfg);
    for key in removals {
        existing.remove(&key);
    }
    for (k, v) in merged {
        existing.insert(k, json!(v));
    }
    let new_fflags = Value::Object(existing);
    let fflags_unchanged = fs::read_to_string(&fflags_path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|old| old == new_fflags)
        .unwrap_or(false);
    if !fflags_unchanged {
        fs::write(&fflags_path, format!("{}\n", pretty(&new_fflags)))
            .map_err(|e| format!("cannot write {}: {e}", fflags_path.display()))?;
    }
    Ok((yaml_path, fflags_path))
}

// ----------------------------------------------------------------- history

fn read_history(limit: Option<usize>) -> Vec<Value> {
    let path = history_path();
    let Ok(text) = fs::read_to_string(&path) else { return Vec::new() };
    let mut entries: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if let Some(n) = limit {
        if entries.len() > n {
            entries.drain(..entries.len() - n);
        }
    }
    entries
}

fn record_history(cfg: &Value, instance_name: &str, uri: &str, started: i64, duration: f64, exit_code: Option<i32>) {
    if !get_bool(cfg, "history_enabled") && cfg.get("history_enabled").is_some() {
        // Explicit false (defaults give true for a missing key only via merge,
        // and load_config always merges defaults, so present+false = off).
        return;
    }
    let path = history_path();
    if fs::create_dir_all(path.parent().unwrap_or_else(|| Path::new("."))).is_err() {
        return;
    }
    let entry = json!({
        "time": started,
        "profile": get_str(cfg, "_profile_name"),
        "instance": instance_name,
        "uri": uri,
        "backend": get_str(cfg, "backend"),
        "duration_s": (duration * 10.0).round() / 10.0,
        "exit_code": exit_code,
    });
    let _ = fs::OpenOptions::new().create(true).append(true).open(&path).map(|mut f| {
        use std::io::Write;
        let _ = writeln!(f, "{entry}");
    });
    let keep = get_i64(cfg, "history_limit");
    if keep > 0 {
        let entries = read_history(None);
        if (entries.len() as i64) > keep {
            let tail = &entries[entries.len() - keep as usize..];
            let text: Vec<String> = tail.iter().map(|e| e.to_string()).collect();
            let _ = fs::write(&path, text.join("\n") + "\n");
        }
    }
}

// ------------------------------------------------------------------ launch

fn is_executable(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

fn find_backend(cfg: &Value) -> Result<PathBuf, String> {
    let backend = nonempty_or(&get_str(cfg, "backend"), "melon-core");
    if backend.contains('/') {
        let path = PathBuf::from(&backend).expand();
        if path.exists() && is_executable(&path) {
            return Ok(path);
        }
        return Err(format!(
            "backend not found or not executable: {backend} (set 'backend' in the config file, e.g. to your melon-core binary)"
        ));
    }
    if let Ok(paths) = env::var("PATH") {
        for dir in paths.split(':') {
            let candidate = Path::new(dir).join(&backend);
            if candidate.exists() && is_executable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "backend {backend:?} is not on PATH. Build/install the Melon core (melon-core) or set 'backend' in the config file to its full path."
    ))
}

fn build_command(cfg: &Value, uri: Option<&str>, extra: &[String]) -> Result<Vec<String>, String> {
    let mut cmd = vec![find_backend(cfg)?.to_string_lossy().to_string()];
    if let Some(args) = cfg.get("backend_args").and_then(|v| v.as_array()) {
        for a in args {
            cmd.push(value_to_string(a));
        }
    }
    let library = get_str(cfg, "roblox_library");
    if !library.trim().is_empty() {
        cmd.push("--roblox-lib".to_string());
        cmd.push(PathBuf::from(library).expand().to_string_lossy().to_string());
    }
    if get_bool(cfg, "headless") {
        cmd.push("--headless".to_string());
    }
    if let Some(g) = resolve_graphics(cfg) {
        cmd.push("--graphics".to_string());
        cmd.push(g);
    }
    if get_bool(cfg, "allow_unverified_build") {
        cmd.push("--allow-unverified-build".to_string());
    }
    if get_bool(cfg, "force_run_latest") {
        cmd.push("--force-run-latest".to_string());
    }
    if get_bool(cfg, "open_game_directly") {
        cmd.push("--play".to_string());
    }
    if let Some(uri) = uri {
        if uri.starts_with("roblox:") || uri.starts_with("roblox-player:") {
            cmd.push("--launch-uri".to_string());
            cmd.push(uri.to_string());
        } else {
            cmd.push(uri.to_string());
        }
    }
    cmd.extend(extra.iter().cloned());
    Ok(cmd)
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        _ => v.to_string(),
    }
}

fn build_env(cfg: &Value, instance: &Instance, resolution_scale: Option<&str>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = env::vars().collect();
    let set = |k: &str, v: String, env: &mut Vec<(String, String)>| {
        if let Some(slot) = env.iter_mut().find(|(ek, _)| ek == k) {
            slot.1 = v;
        } else {
            env.push((k.to_string(), v));
        }
    };
    if instance.isolated {
        set("XDG_CONFIG_HOME", instance.cfg_home.to_string_lossy().to_string(), &mut env);
        set("XDG_DATA_HOME", instance.data_home.to_string_lossy().to_string(), &mut env);
        set("XDG_STATE_HOME", instance.state_home.to_string_lossy().to_string(), &mut env);
    }
    if let Some(obj) = cfg.get("env").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            set(k, value_to_string(v), &mut env);
        }
    }
    if let Some(scale) = resolution_scale {
        set("MELON_RESOLUTION_SCALE", scale.to_string(), &mut env);
    }
    env
}

struct ParsedPlay {
    profile: Option<String>,
    instance: Option<String>,
    resolution_scale: Option<String>,
    detach: bool,
    dry_run: bool,
    no_sync: bool,
    uri: Option<String>,
    extra: Vec<String>,
}

fn parse_resolution_scale_arg(s: &str) -> Result<f64, String> {
    let v: f64 = s.parse().map_err(|_| format!("--resolution-scale {s:?} is not a number"))?;
    if !(0.25..=1.0).contains(&v) {
        return Err(format!("--resolution-scale {s:?} must be from 0.25 to 1.0"));
    }
    Ok(v)
}

fn parse_play(argv: &[String]) -> Result<ParsedPlay, String> {
    let mut p = ParsedPlay { profile: None, instance: None, resolution_scale: None, detach: false, dry_run: false, no_sync: false, uri: None, extra: Vec::new() };
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        match arg.as_str() {
            "--dry-run" => p.dry_run = true,
            "--detach" => p.detach = true,
            "--no-sync" => p.no_sync = true,
            "--profile" => {
                i += 1;
                let v = argv.get(i).ok_or_else(|| "--profile needs a name".to_string())?;
                p.profile = Some(v.clone());
            }
            "--instance" => {
                i += 1;
                let v = argv.get(i).ok_or_else(|| "--instance needs a name".to_string())?;
                p.instance = Some(v.clone());
            }
            "--" => {
                p.extra.extend(argv[i + 1..].iter().cloned());
                break;
            }
            _ if arg.starts_with("--profile=") => p.profile = Some(arg["--profile=".len()..].to_string()),
            _ if arg.starts_with("--instance=") => p.instance = Some(arg["--instance=".len()..].to_string()),
            "--resolution-scale" => {
                i += 1;
                let v = argv.get(i).ok_or_else(|| "--resolution-scale needs a value (0.25-1.0)".to_string())?;
                parse_resolution_scale_arg(v)?;
                p.resolution_scale = Some(v.clone());
            }
            _ if arg.starts_with("--resolution-scale=") => {
                let v = &arg["--resolution-scale=".len()..];
                parse_resolution_scale_arg(v)?;
                p.resolution_scale = Some(v.to_string());
            }
            _ if p.uri.is_none() && !arg.starts_with('-') => p.uri = Some(arg.clone()),
            _ => p.extra.push(arg.clone()),
        }
        i += 1;
    }
    Ok(p)
}

fn play(argv: &[String]) -> i32 {
    let parsed = match parse_play(argv) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("melon: error: {e}");
            return 1;
        }
    };

    // Profile precedence: --profile > instance_profiles[instance] > active_profile.
    let mut cfg = match load_config(parsed.profile.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("melon: error: {e}");
            return 1;
        }
    };
    if parsed.profile.is_none() {
        if let Some(inst_name) = &parsed.instance {
            let canonical = canonical_instance_name(inst_name);
            if let Some(mapped) = cfg
                .get("instance_profiles")
                .and_then(|v| v.get(&canonical))
                .and_then(|v| v.as_str())
            {
                match load_config(Some(mapped)) {
                    Ok(c) => cfg = c,
                    Err(e) => {
                        eprintln!("melon: error: {e}");
                        return 1;
                    }
                }
            }
        }
    }

    let mut instance = match resolve_instance(&cfg, parsed.instance.as_deref()) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("melon: error: {e}");
            return 1;
        }
    };
    // Built-in multi-instance: opening `melon` again while the default
    // instance is running starts the next free instance (2, 3, ...)
    // instead of colliding with it. Explicit --instance is respected.
    if parsed.instance.is_none() && !instance.isolated && get_bool(&cfg, "multi_instance") {
        if let Some(pid) = running_pid(&instance.record_dir) {
            for n in 2..100 {
                let candidate = n.to_string();
                if let Ok(next) = resolve_instance_homes(
                    &candidate,
                    true,
                    &config_home(),
                    &data_home(),
                    &state_home(),
                    &main_backend_dir(&cfg),
                ) {
                    if running_pid(&next.record_dir).is_none() {
                        eprintln!(
                            "melon: default instance is running (pid {pid}); starting instance {candidate:?} instead (use --instance default to share it)"
                        );
                        if let Some(mapped) = cfg
                            .get("instance_profiles")
                            .and_then(|v| v.get(&candidate))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                        {
                            match load_config(Some(&mapped)) {
                                Ok(c) => cfg = c,
                                Err(e) => {
                                    eprintln!("melon: error: {e}");
                                    return 1;
                                }
                            }
                        }
                        instance = next;
                        break;
                    }
                }
            }
        }
    }
    let uri = parsed.uri.as_deref().unwrap_or("");
    let cmd = match build_command(&cfg, parsed.uri.as_deref(), &parsed.extra) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("melon: error: {e}");
            return 1;
        }
    };
    let environ = build_env(&cfg, &instance, parsed.resolution_scale.as_deref());

    if parsed.dry_run {
        println!("config:  {}", config_path().display());
        println!("profile: {}", get_str(&cfg, "_profile_name"));
        println!("instance: {}{}", instance.name, if instance.isolated { " (isolated)" } else { " (default)" });
        if get_bool(&cfg, "sync_on_launch") && !parsed.no_sync {
            println!("syncs:   {}", instance.backend_dir.join("config.yaml").display());
            println!("         {}", instance.backend_dir.join("fflags.json").display());
        }
        if instance.isolated {
            println!("env:     XDG_CONFIG_HOME={}", instance.cfg_home.display());
            println!("         XDG_DATA_HOME={}", instance.data_home.display());
            println!("         XDG_STATE_HOME={}", instance.state_home.display());
        }
        if let Some(obj) = cfg.get("env").and_then(|v| v.as_object()) {
            if !obj.is_empty() {
                println!("env:     {obj:?}");
            }
        }
        if let Some(scale) = &parsed.resolution_scale {
            println!("env:     MELON_RESOLUTION_SCALE={scale}");
        }
        println!("command: {}", cmd.join(" "));
        return 0;
    }

    if instance.isolated {
        if let Some(pid) = running_pid(&instance.record_dir) {
            eprintln!(
                "melon: error: instance {:?} is already running (pid {pid}). Stop it with `melon instance stop {}` or use another --instance name.",
                instance.name, instance.name
            );
            return 1;
        }
    }

    maybe_auto_update(&cfg, &instance, &cmd[0]);

    if get_bool(&cfg, "sync_on_launch") && !parsed.no_sync {
        if let Err(e) = sync_backend_config(&cfg, &instance) {
            eprintln!("melon: error: {e}");
            return 1;
        }
    }

    if let Err(e) = fs::create_dir_all(&instance.record_dir) {
        eprintln!("melon: error: cannot create {}: {e}", instance.record_dir.display());
        return 1;
    }
    let started = now_secs();
    let begin = std::time::Instant::now();
    let log_path = instance.record_dir.join("melon.log");

    let mut command = Command::new(&cmd[0]);
    command.args(&cmd[1..]).env_clear().envs(environ.iter().map(|(k, v)| (k, v)));
    if parsed.detach {
        let log = match fs::OpenOptions::new().create(true).append(true).open(&log_path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("melon: error: cannot open log {}: {e}", log_path.display());
                return 1;
            }
        };
        let stderr = log.try_clone().unwrap_or_else(|_| fs::File::open("/dev/null").unwrap());
        command.stdin(Stdio::null()).stdout(Stdio::from(log)).stderr(Stdio::from(stderr));
        command.process_group(0);
        match command.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                let _ = fs::write(instance.record_dir.join("pid"), format!("{pid}\n"));
                write_meta(&instance.record_dir, &json!({
                    "name": instance.name, "pid": pid, "profile": get_str(&cfg, "_profile_name"),
                    "uri": uri, "started": started, "log": log_path.display().to_string(),
                    "backend": cmd[0],
                }));
                record_history(&cfg, &instance.name, uri, started, 0.0, None);
                println!("Started instance {:?} (pid {pid}) in the background.", instance.name);
                println!("Log: {}", log_path.display());
                let _ = child.try_wait();
                0
            }
            Err(e) => {
                eprintln!("melon: error: cannot start backend: {e}");
                1
            }
        }
    } else {
        match command.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                let _ = fs::write(instance.record_dir.join("pid"), format!("{pid}\n"));
                write_meta(&instance.record_dir, &json!({
                    "name": instance.name, "pid": pid, "profile": get_str(&cfg, "_profile_name"),
                    "uri": uri, "started": started, "log": log_path.display().to_string(),
                    "backend": cmd[0],
                }));
                let (exit_code, interrupted) = match child.wait() {
                    Ok(status) => {
                        let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(1));
                        (code, false)
                    }
                    Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        (1, false)
                    }
                };
                record_history(&cfg, &instance.name, uri, started, begin.elapsed().as_secs_f64(), Some(exit_code));
                let _ = fs::remove_file(instance.record_dir.join("pid"));
                if interrupted { 130 } else { exit_code }
            }
            Err(e) => {
                eprintln!("melon: error: cannot start backend: {e}");
                record_history(&cfg, &instance.name, uri, started, begin.elapsed().as_secs_f64(), Some(1));
                1
            }
        }
    }
}

// ------------------------------------------------------------------ updates

fn version_parts(s: &str) -> Vec<u64> {
    s.trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split('.')
        .map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().unwrap_or(0)
        })
        .collect()
}

fn is_newer(candidate: &str, current: &str) -> bool {
    let a = version_parts(candidate);
    let b = version_parts(current);
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[derive(Clone, Debug)]
struct RelAsset {
    name: String,
    url: String,
}

fn select_asset(assets: &[RelAsset], kind: &str) -> Option<RelAsset> {
    assets
        .iter()
        .find(|a| a.name.contains(kind) && a.name.ends_with(".tar.gz"))
        .cloned()
}

fn parse_sha256sums(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(hash), Some(name)) = (parts.next(), parts.next()) {
            let base = name.rsplit('/').next().unwrap_or(name);
            if base == filename {
                return Some(hash.to_string());
            }
        }
    }
    None
}

fn update_state_path() -> PathBuf {
    state_home().join("melon/update-check.json")
}

fn read_update_state() -> Value {
    fs::read_to_string(update_state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_update_state(latest: &str) {
    let path = update_state_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&path, format!("{}\n", pretty(&json!({"last_check": now_secs(), "latest": latest}))));
}

fn download_file(url: &str, dest: &Path) -> Result<(), String> {
    if let Ok(status) = Command::new("curl")
        .args(["-fsSL", "--max-time", "120", "-o"])
        .arg(dest)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        if status.success() {
            return Ok(());
        }
    }
    let status = Command::new("wget")
        .args(["-q", "-O"])
        .arg(dest)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("cannot download {url}: {e} (install curl or wget)"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("download failed: {url}"))
    }
}

fn sha256_of(path: &Path) -> Result<String, String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|e| format!("cannot run sha256sum: {e}"))?;
    if !out.status.success() {
        return Err(format!("sha256sum failed for {}", path.display()));
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .map(|s| s.to_string())
        .ok_or_else(|| "sha256sum produced no output".to_string())
}

fn find_file_named(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&d) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name().map(|n| n == name).unwrap_or(false) {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn replace_binary(src: &Path, dest: &Path) -> Result<(), String> {
    let tmp_name = format!(
        "{}.melon-new",
        dest.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "melon".into())
    );
    let tmp = dest.with_file_name(tmp_name);
    fs::copy(src, &tmp).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
    }
    fs::rename(&tmp, dest).map_err(|e| format!("cannot replace {}: {e}", dest.display()))
}

fn running_instance_names() -> Vec<String> {
    let mut names = Vec::new();
    let root = instances_root();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() && running_pid(&dir).is_some() {
                names.push(entry.file_name().to_string_lossy().to_string());
            }
        }
    }
    names
}

fn fetch_release(cfg: &Value, tmpdir: &Path) -> Result<(String, Vec<RelAsset>), String> {
    let url = nonempty_or(
        &get_str(cfg, "update_feed_url"),
        "https://api.github.com/repos/dissering/Melon/releases/latest",
    );
    let dest = tmpdir.join("feed.json");
    download_file(&url, &dest).map_err(|_| {
        format!("no release found at {url} (no Melon release is published yet, or the feed is unreachable)")
    })?;
    let text = fs::read_to_string(&dest).map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| format!("update feed is not valid JSON ({e})"))?;
    let tag = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "update feed has no tag_name (no releases published?)".to_string())?
        .to_string();
    let mut assets = Vec::new();
    if let Some(list) = value.get("assets").and_then(|v| v.as_array()) {
        for a in list {
            if let (Some(name), Some(url)) = (
                a.get("name").and_then(|v| v.as_str()),
                a.get("browser_download_url").and_then(|v| v.as_str()),
            ) {
                assets.push(RelAsset { name: name.to_string(), url: url.to_string() });
            }
        }
    }
    Ok((tag, assets))
}

fn apply_asset(
    tmpdir: &Path,
    sums_text: &Option<String>,
    asset: &RelAsset,
    binary_name: &str,
    dest: &Path,
) -> Result<(), String> {
    let tarball = tmpdir.join(&asset.name);
    download_file(&asset.url, &tarball)?;
    if let Some(sums) = sums_text {
        let expected = parse_sha256sums(sums, &asset.name)
            .ok_or_else(|| format!("SHA256SUMS has no entry for {}", asset.name))?;
        let actual = sha256_of(&tarball)?;
        if actual != expected {
            return Err(format!("checksum mismatch for {} (expected {expected}, got {actual})", asset.name));
        }
    }
    let extract_dir = tmpdir.join(format!("extract-{}", asset.name));
    fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;
    let status = Command::new("tar")
        .args(["-xzf"])
        .arg(&tarball)
        .arg("-C")
        .arg(&extract_dir)
        .status()
        .map_err(|e| format!("cannot run tar: {e}"))?;
    if !status.success() {
        return Err(format!("cannot extract {}", asset.name));
    }
    let found = find_file_named(&extract_dir, binary_name)
        .ok_or_else(|| format!("{} does not contain {binary_name}", asset.name))?;
    replace_binary(&found, dest)
}

fn do_update_check(
    cfg: &Value,
    backend_path: Option<&Path>,
    check_only: bool,
    apply: bool,
    verbose: bool,
) -> Result<(), String> {
    // Clear stale interrupted-check temp dirs (older than an hour).
    let tmp_root = state_home().join("melon/update-tmp");
    if let Ok(entries) = fs::read_dir(&tmp_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let stale = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .map(|t| t.elapsed().map(|d| d.as_secs() > 3600).unwrap_or(false))
                    .unwrap_or(false);
                if stale {
                    let _ = fs::remove_dir_all(&p);
                }
            }
        }
    }
    let tmpdir = state_home().join(format!("melon/update-tmp/{}-{}", std::process::id(), now_secs()));
    fs::create_dir_all(&tmpdir).map_err(|e| e.to_string())?;
    let result = do_update_inner(cfg, backend_path, check_only, apply, verbose, &tmpdir);
    let _ = fs::remove_dir_all(&tmpdir);
    result
}

fn do_update_inner(
    cfg: &Value,
    backend_path: Option<&Path>,
    check_only: bool,
    apply: bool,
    verbose: bool,
    tmpdir: &Path,
) -> Result<(), String> {
    let (tag, assets) = fetch_release(cfg, tmpdir)?;
    write_update_state(&tag);
    if !is_newer(&tag, VERSION) {
        if verbose || check_only {
            println!("Melon is up to date ({VERSION}).");
        }
        return Ok(());
    }
    println!("Melon {tag} is available (you have {VERSION}).");
    if check_only || !apply {
        if !apply && !check_only {
            println!("Run `melon update` to install it.");
        }
        return Ok(());
    }

    let sums_text = match assets.iter().find(|a| a.name == "SHA256SUMS") {
        Some(sums_asset) => {
            let sums_path = tmpdir.join("SHA256SUMS");
            download_file(&sums_asset.url, &sums_path)?;
            Some(fs::read_to_string(&sums_path).map_err(|e| e.to_string())?)
        }
        None => None,
    };

    let mut failures: Vec<String> = Vec::new();
    if let Some(asset) = select_asset(&assets, "cli") {
        let target = env::var_os("MELON_CLI_PATH")
            .map(PathBuf::from)
            .or_else(|| env::current_exe().ok())
            .ok_or_else(|| "cannot locate the melon executable to update".to_string());
        match target {
            Ok(target) => match apply_asset(tmpdir, &sums_text, &asset, "melon", &target) {
                Ok(()) => println!("Updated melon CLI -> {}", target.display()),
                Err(e) => failures.push(format!("CLI update failed: {e}")),
            },
            Err(e) => failures.push(e),
        }
    } else if verbose {
        println!("No CLI asset in release {tag}; skipping CLI update.");
    }

    if let Some(asset) = select_asset(&assets, "core") {
        let running = running_instance_names();
        if !running.is_empty() {
            println!(
                "Skipping core update while instance(s) are running ({}). Stop them and run `melon update` again.",
                running.join(", ")
            );
        } else if let Some(backend) = backend_path {
            match apply_asset(tmpdir, &sums_text, &asset, "melon-core", backend) {
                Ok(()) => println!("Updated core -> {}", backend.display()),
                Err(e) => failures.push(format!("core update failed: {e}")),
            }
        } else if verbose {
            println!("No core backend found; skipping core update (set \"backend\" in the config).");
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

fn maybe_auto_update(cfg: &Value, _instance: &Instance, backend: &str) {
    let mode = get_str(cfg, "update_mode");
    if mode == "off" || mode.is_empty() {
        return;
    }
    let state = read_update_state();
    let last = state.get("last_check").and_then(|v| v.as_i64()).unwrap_or(0);
    let interval = get_i64(cfg, "update_check_interval_hours") * 3600;
    if interval > 0 && now_secs() - last < interval {
        return;
    }
    // Run the check on a side thread so a slow network never delays
    // the game launch; notices print to stderr when it finishes.
    let backend_path = PathBuf::from(backend);
    let cfg_owned = cfg.clone();
    let apply = mode == "auto";
    let latest_before = state.get("latest").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let _ = std::thread::spawn(move || {
        let backend_ref = if backend_path.exists() { Some(backend_path.as_path()) } else { None };
        if let Err(_e) = do_update_check(&cfg_owned, backend_ref, false, apply, false) {
            write_update_state(&latest_before);
        }
    });
}

fn cmd_update(argv: &[String]) -> Result<i32, String> {
    let check_only = argv.iter().any(|a| a == "--check");
    let cfg = load_config(None)?;
    let backend = find_backend(&cfg).ok();
    do_update_check(&cfg, backend.as_deref(), check_only, !check_only, true)?;
    Ok(0)
}

fn sibling_updater(cfg: &Value) -> Option<PathBuf> {
    let backend = find_backend(cfg).ok()?;
    let candidate = backend.parent()?.join("melon_updater");
    if candidate.exists() && is_executable(&candidate) {
        Some(candidate)
    } else {
        None
    }
}

fn write_config_key(key: &str, value: Value) -> Result<(), String> {
    let mut raw = read_raw_config()?;
    if let Some(obj) = raw.as_object_mut() {
        obj.insert(key.to_string(), value);
    }
    let path = config_path();
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&path, format!("{}\n", pretty(&raw))).map_err(|e| e.to_string())
}

fn cmd_install(argv: &[String]) -> Result<i32, String> {
    let mut path_arg: Option<String> = None;
    let mut no_play = false;
    let mut status_only = false;
    let mut rollback = false;
    for a in argv {
        match a.as_str() {
            "--status" => status_only = true,
            "--rollback" => rollback = true,
            "--no-play" => no_play = true,
            _ if path_arg.is_none() => path_arg = Some(a.clone()),
            _ => return Err(format!("unexpected argument {a:?}")),
        }
    }
    let cfg = load_config(None)?;

    if rollback {
        let updater = sibling_updater(&cfg)
            .ok_or_else(|| "melon_updater not found next to the backend; cannot roll back".to_string())?;
        let status = Command::new(&updater).arg("rollback").status().map_err(|e| e.to_string())?;
        return Ok(status.code().unwrap_or(1));
    }

    let print_status = |cfg: &Value| {
        match find_backend(cfg) {
            Ok(backend) => {
                println!("backend: {}", backend.display());
                if let Ok(out) = Command::new(&backend).arg("--version").output() {
                    let text = String::from_utf8_lossy(if out.stdout.is_empty() { &out.stderr } else { &out.stdout });
                    if let Some(first) = text.lines().next() {
                        println!("version: {first}");
                    }
                }
            }
            Err(e) => println!("backend: {e}"),
        }
        let lib = get_str(cfg, "roblox_library");
        if lib.trim().is_empty() {
            println!("roblox_library: (automatic payload, downloaded by the core on launch)");
        } else {
            println!("roblox_library: {}", PathBuf::from(&lib).expand().display());
        }
        match sibling_updater(cfg) {
            Some(updater) => {
                println!("payload status ({}):", updater.display());
                let _ = Command::new(&updater).arg("status").status();
            }
            None => println!("payload status: managed by the core on launch (no melon_updater next to the backend)"),
        }
    };

    if status_only || path_arg.is_none() {
        print_status(&cfg);
        if path_arg.is_none() && !status_only {
            println!("\nTo use a specific build instead:");
            println!("  melon install /path/to/libroblox.so   # extracted from an APK");
            println!("  melon install /path/to/Roblox.apk     # extracts libroblox.so, then plays");
            println!("  melon install --rollback              # back to the previous payload");
        }
        return Ok(0);
    }

    let path = PathBuf::from(path_arg.unwrap()).expand();
    if !path.exists() {
        return Err(format!("no such file: {}", path.display()));
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let library = if ext == "so" {
        path.clone()
    } else if ext == "apk" {
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "roblox".into());
        let dest_dir = state_home().join("melon/apks").join(stem);
        fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let dest = dest_dir.join("libroblox.so");
        let file = fs::File::create(&dest).map_err(|e| e.to_string())?;
        let status = Command::new("unzip")
            .args(["-p"])
            .arg(&path)
            .arg("lib/x86_64/libroblox.so")
            .stdout(Stdio::from(file.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("cannot run unzip (install it, or extract lib/x86_64/libroblox.so from the APK yourself): {e}"))?;
        if !status.success() || fs::metadata(&dest).map(|m| m.len()).unwrap_or(0) == 0 {
            let _ = fs::remove_file(&dest);
            return Err(format!("{} does not contain lib/x86_64/libroblox.so (x86_64 APK required)", path.display()));
        }
        println!("Extracted libroblox.so -> {}", dest.display());
        dest
    } else {
        return Err(format!("expected a .so (libroblox.so) or .apk file, got {}", path.display()));
    };

    write_config_key("roblox_library", json!(library.display().to_string()))?;
    println!("Set roblox_library = {} in {}", library.display(), config_path().display());
    if no_play {
        println!("Run `melon` to play with it.");
        Ok(0)
    } else {
        Ok(play(&[]))
    }
}

// ---------------------------------------------------------------- commands

fn cmd_init(argv: &[String]) -> Result<i32, String> {
    let force = argv.iter().any(|a| a == "--force");
    let path = config_path();
    if path.exists() && !force {
        println!("Config already exists: {}", path.display());
        println!("Edit it with your editor, or run `melon init --force` to reset it.");
        return Ok(0);
    }
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&path, format!("{}\n", pretty(&defaults()))).map_err(|e| e.to_string())?;
    println!("Created {}", path.display());
    println!("Edit it with your editor, then run `melon` to open Roblox.");
    Ok(0)
}

fn display_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn get_path<'a>(v: &'a Value, dotted: &str) -> Option<&'a Value> {
    let mut cur = v;
    for part in dotted.split('.') {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur)
}

fn set_path(root: &mut Value, dotted: &str, value: Value) {
    let parts: Vec<&str> = dotted.split('.').collect();
    let mut cur = root;
    for (i, part) in parts.iter().enumerate() {
        if i + 1 == parts.len() {
            if let Some(obj) = cur.as_object_mut() {
                obj.insert((*part).to_string(), value.clone());
            }
            return;
        }
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur
            .as_object_mut()
            .unwrap()
            .entry((*part).to_string())
            .or_insert_with(|| json!({}));
    }
}

fn unset_path(root: &mut Value, dotted: &str) -> bool {
    fn rec(cur: &mut Value, parts: &[&str]) -> bool {
        if parts.len() == 1 {
            return cur.as_object_mut().map(|o| o.remove(parts[0]).is_some()).unwrap_or(false);
        }
        if let Some(obj) = cur.as_object_mut() {
            if let Some(child) = obj.get_mut(parts[0]) {
                return rec(child, &parts[1..]);
            }
        }
        false
    }
    let parts: Vec<&str> = dotted.split('.').collect();
    rec(root, &parts)
}

fn write_raw_config(raw: &Value) -> Result<(), String> {
    let path = config_path();
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&path, format!("{}\n", pretty(raw))).map_err(|e| e.to_string())
}

fn cmd_config(argv: &[String]) -> Result<i32, String> {
    match argv.first().map(|s| s.as_str()) {
        Some("get") => {
            let key = argv.get(1).ok_or_else(|| "usage: melon config get <key>".to_string())?;
            let cfg = load_config(None)?;
            match get_path(&cfg, key) {
                Some(v) => {
                    println!("{}", display_value(v));
                    Ok(0)
                }
                None => Err(format!("no such config key {key:?}")),
            }
        }
        Some("set") => {
            let key = argv.get(1).ok_or_else(|| "usage: melon config set <key> <value>".to_string())?;
            if argv.len() < 3 {
                return Err("usage: melon config set <key> <value>".to_string());
            }
            let raw_value = argv[2..].join(" ");
            let parsed: Value = serde_json::from_str(&raw_value)
                .unwrap_or_else(|_| Value::String(raw_value.clone()));
            let mut raw = read_raw_config()?;
            set_path(&mut raw, key, parsed.clone());
            write_raw_config(&raw)?;
            println!("{key} = {}", display_value(&parsed));
            Ok(0)
        }
        Some("unset") => {
            let key = argv.get(1).ok_or_else(|| "usage: melon config unset <key>".to_string())?;
            let mut raw = read_raw_config()?;
            if unset_path(&mut raw, key) {
                write_raw_config(&raw)?;
                println!("Unset {key} in {}", config_path().display());
                Ok(0)
            } else {
                Err(format!("{key:?} is not set in {}", config_path().display()))
            }
        }
        Some("list") => {
            let cfg = load_config(None)?;
            if let Some(obj) = cfg.as_object() {
                let mut keys: Vec<&String> = obj.keys().filter(|k| *k != "_profile_name").collect();
                keys.sort();
                for k in keys {
                    println!("{k} = {}", display_value(&obj[k]));
                }
            }
            Ok(0)
        }
        _ => {
            let path = config_path();
            if argv.iter().any(|a| a == "--edit") {
                if !path.exists() {
                    cmd_init(&[])?;
                }
                let editor = env::var("EDITOR").ok()
                    .filter(|s| !s.is_empty())
                    .or_else(|| which_in_path("editor"))
                    .or_else(|| which_in_path("vi"))
                    .ok_or_else(|| format!("no editor found ($EDITOR is unset); edit the file by hand:\n  {}", path.display()))?;
                let status = Command::new(&editor).arg(&path).status().map_err(|e| e.to_string())?;
                return Ok(status.code().unwrap_or(1));
            }
            println!("{}", path.display());
            Ok(0)
        }
    }
}

fn cmd_settings(argv: &[String]) -> Result<i32, String> {
    if argv.is_empty() {
        return cmd_config(&["list".to_string()]);
    }
    cmd_config(argv)
}

fn cmd_profiles(_argv: &[String]) -> Result<i32, String> {
    let cfg = load_config(None)?;
    let active = get_str(&cfg, "active_profile");
    if let Some(profiles) = cfg.get("profiles").and_then(|v| v.as_object()) {
        let mut names: Vec<&String> = profiles.keys().collect();
        names.sort();
        for name in names {
            let mark = if *name == active { " (active)" } else { "" };
            let keys: Vec<&String> = profiles[name].as_object().map(|o| o.keys().collect()).unwrap_or_default();
            println!("{name}{mark} ({} override(s){})", keys.len(),
                     if keys.is_empty() { String::new() } else { format!(": {}", keys.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")) });
        }
    }
    Ok(0)
}

fn cmd_profile(argv: &[String]) -> Result<i32, String> {
    match argv.first().map(|s| s.as_str()) {
        Some("use") => {
            let name = argv.get(1).ok_or_else(|| "usage: melon profile use <name>".to_string())?;
            let cfg = load_config(None)?;
            let exists = cfg.get("profiles").and_then(|p| p.as_object()).map(|o| o.contains_key(name)).unwrap_or(false);
            if !exists {
                return Err(format!("no profile named {name:?}; see `melon profiles`"));
            }
            write_config_key("active_profile", json!(name))?;
            println!("Active profile: {name}");
            Ok(0)
        }
        _ => cmd_profiles(&[]),
    }
}

fn which_in_path(name: &str) -> Option<String> {
    let paths = env::var("PATH").ok()?;
    for dir in paths.split(':') {
        let candidate = Path::new(dir).join(name);
        if candidate.exists() && is_executable(&candidate) {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

fn cmd_sync(argv: &[String]) -> Result<i32, String> {
    let mut profile: Option<String> = None;
    let mut instance_name: Option<String> = None;
    let mut i = 0;
    while i < argv.len() {
        if argv[i] == "--profile" {
            i += 1;
            profile = argv.get(i).cloned();
        } else if argv[i].starts_with("--profile=") {
            profile = Some(argv[i]["--profile=".len()..].to_string());
        } else if argv[i] == "--instance" {
            i += 1;
            instance_name = argv.get(i).cloned();
        } else if argv[i].starts_with("--instance=") {
            instance_name = Some(argv[i]["--instance=".len()..].to_string());
        }
        i += 1;
    }
    let cfg = load_config(profile.as_deref())?;
    let instance = resolve_instance(&cfg, instance_name.as_deref())?;
    let (yaml_path, fflags_path) = sync_backend_config(&cfg, &instance)?;
    println!("Synced {}", yaml_path.display());
    println!("Synced {}", fflags_path.display());
    Ok(0)
}

fn core_log_path(instance: &Instance) -> PathBuf {
    let folder = instance
        .backend_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "melon".to_string());
    instance.state_home.join(folder).join("logs/latest.log")
}

fn find_client_settings(instance: &Instance) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    if let Ok(env_path) = env::var("MELON_CLIENT_SETTINGS_CACHE_FILE") {
        let p = PathBuf::from(env_path).expand();
        if p.exists() {
            found.push(p);
        }
    }
    let mut stack: Vec<(PathBuf, usize)> = vec![
        (instance.state_home.clone(), 0),
        (instance.data_home.clone(), 0),
    ];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push((path, depth + 1));
                } else if path.extension().map(|e| e == "json").unwrap_or(false)
                    && path
                        .parent()
                        .and_then(|p| p.file_name())
                        .map(|n| n == "clientsettings")
                        .unwrap_or(false)
                    && !found.contains(&path)
                {
                    found.push(path);
                }
            }
        }
    }
    found.sort();
    found
}

fn cmd_client_settings(argv: &[String]) -> Result<i32, String> {
    let mut instance_name: Option<String> = None;
    let mut action = "show";
    for arg in argv {
        if let Some(v) = arg.strip_prefix("--instance=") {
            instance_name = Some(v.to_string());
        } else if arg == "--instance" {
            // handled below via position scan
        } else if ["show", "path", "backup", "reset"].contains(&arg.as_str()) {
            action = arg.as_str();
        }
    }
    if let Some(pos) = argv.iter().position(|a| a == "--instance") {
        instance_name = argv.get(pos + 1).cloned();
    }
    let cfg = load_config(None).unwrap_or_else(|_| defaults());
    let instance = resolve_instance(&cfg, instance_name.as_deref())?;
    let files = find_client_settings(&instance);
    if files.is_empty() {
        println!(
            "No client-settings cache found under {} or {}",
            instance.state_home.display(),
            instance.data_home.display()
        );
        println!("Play once so the core downloads it, or set MELON_CLIENT_SETTINGS_CACHE_FILE.");
        return Ok(0);
    }
    match action {
        "path" => {
            for f in &files {
                println!("{}", f.display());
            }
        }
        "backup" => {
            for f in &files {
                let backup = PathBuf::from(format!("{}.bak-{}", f.display(), now_secs()));
                fs::copy(f, &backup).map_err(|e| e.to_string())?;
                println!("{} -> {}", f.display(), backup.display());
            }
        }
        "reset" => {
            for f in &files {
                let backup = PathBuf::from(format!("{}.bak-{}", f.display(), now_secs()));
                fs::copy(f, &backup).map_err(|e| e.to_string())?;
                fs::remove_file(f).map_err(|e| e.to_string())?;
                let record = PathBuf::from(format!("{}.server", f.display()));
                let _ = fs::remove_file(&record);
                println!("Reset {} (backup: {})", f.display(), backup.display());
            }
        }
        _ => {
            for f in &files {
                let size = fs::metadata(f).map(|m| m.len()).unwrap_or(0);
                println!("==> {} ({size} bytes)", f.display());
                let text = fs::read_to_string(f).unwrap_or_default();
                let shown: String = text.chars().take(200_000).collect();
                println!("{shown}");
                if text.chars().count() > 200_000 {
                    println!("… (truncated)");
                }
            }
        }
    }
    Ok(0)
}

fn cmd_paths(_argv: &[String]) -> Result<i32, String> {
    let cfg = load_config(None).unwrap_or_else(|_| defaults());
    let main_instance = resolve_instance(&cfg, Some("default"))?;
    println!("config file:       {}", config_path().display());
    println!("core config:       {}", main_instance.backend_dir.join("config.yaml").display());
    println!("fflags:            {}", main_instance.backend_dir.join("fflags.json").display());
    println!("asset overlay:     {}", asset_overlay_dir(&cfg).display());
    println!("history:           {}", history_path().display());
    println!("state dir:         {}", state_home().join("melon").display());
    println!("instances:         {}", instances_root().display());
    println!("core log:          {}", core_log_path(&main_instance).display());
    for f in find_client_settings(&main_instance) {
        println!("client settings:   {}", f.display());
    }
    Ok(0)
}

fn cmd_logs(argv: &[String]) -> Result<i32, String> {
    let mut instance_name: Option<String> = None;
    let mut lines = 50usize;
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--instance" {
            i += 1;
            instance_name = argv.get(i).cloned();
        } else if let Some(v) = arg.strip_prefix("--instance=") {
            instance_name = Some(v.to_string());
        } else if arg == "-n" || arg == "--lines" {
            i += 1;
            let v = argv.get(i).ok_or_else(|| "-n needs a number".to_string())?;
            lines = v.parse().map_err(|_| "-n needs a number".to_string())?;
        } else if let Some(v) = arg.strip_prefix("--lines=") {
            lines = v.parse().map_err(|_| "--lines needs a number".to_string())?;
        } else if arg.starts_with("-n") && arg.len() > 2 {
            lines = arg[2..].parse().map_err(|_| "-n needs a number".to_string())?;
        }
        i += 1;
    }
    let cfg = load_config(None).unwrap_or_else(|_| defaults());
    let instance = resolve_instance(&cfg, instance_name.as_deref())?;
    let log_path = core_log_path(&instance);
    if !log_path.exists() {
        println!("No core log yet at {}", log_path.display());
        println!("Play once first (the core writes logs/latest.log per session).");
        return Ok(0);
    }
    let text = fs::read_to_string(&log_path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    for line in &all[start..] {
        println!("{line}");
    }
    Ok(0)
}

fn cmd_export_config(argv: &[String]) -> Result<i32, String> {
    let dest_arg = argv.get(0).ok_or_else(|| "usage: melon export-config <file>".to_string())?;
    let src = config_path();
    if !src.exists() {
        return Err(format!("{} does not exist; run `melon init` first", src.display()));
    }
    let text = fs::read_to_string(&src).map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not valid JSON ({e})", src.display()))?;
    if !parsed.is_object() {
        return Err(format!("{} must contain a JSON object", src.display()));
    }
    let dest = PathBuf::from(dest_arg).expand();
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&dest, text).map_err(|e| e.to_string())?;
    println!("Exported {} -> {}", src.display(), dest.display());
    Ok(0)
}

fn cmd_import_config(argv: &[String]) -> Result<i32, String> {
    let src_arg = argv.get(0).ok_or_else(|| "usage: melon import-config <file>".to_string())?;
    let src = PathBuf::from(src_arg).expand();
    let text = fs::read_to_string(&src)
        .map_err(|e| format!("cannot read {}: {e}", src.display()))?;
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not valid JSON ({e})", src.display()))?;
    if !parsed.is_object() {
        return Err(format!("{} must contain a JSON object", src.display()));
    }
    let dest = config_path();
    if dest.exists() {
        let backup = PathBuf::from(format!("{}.bak-{}", dest.display(), now_secs()));
        fs::copy(&dest, &backup).map_err(|e| e.to_string())?;
        println!("Backed up existing config to {}", backup.display());
    }
    fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&dest, format!("{}\n", pretty(&parsed))).map_err(|e| e.to_string())?;
    println!("Imported {} -> {}", src.display(), dest.display());
    Ok(0)
}

fn cmd_doctor(argv: &[String]) -> Result<i32, String> {
    let fix = argv.iter().any(|a| a == "--fix");
    let mut ok = true;
    let check = |label: String, good: bool, detail: &str, required: bool, ok: &mut bool| {
        let mark = if good { "ok  " } else if required { "FAIL" } else { "warn" };
        if !good && required {
            *ok = false;
        }
        if detail.is_empty() {
            println!("[{mark}] {label}");
        } else {
            println!("[{mark}] {label} - {detail}");
        }
    };

    let path = config_path();
    check(format!("config file {}", path.display()), path.exists(),
          if path.exists() { "" } else { "run `melon init`" }, true, &mut ok);
    let mut cfg_opt: Option<Value> = None;
    if path.exists() {
        match load_config(None) {
            Ok(c) => {
                let prof = get_str(&c, "_profile_name");
                check("config is valid".to_string(), true, &format!("profile {prof:?}"), true, &mut ok);
                cfg_opt = Some(c);
            }
            Err(e) => check("config is valid".to_string(), false, &e, true, &mut ok),
        }
    }
    if let Some(cfg) = cfg_opt {
        if fix {
            let main_instance = resolve_instance(&cfg, Some("default"))?;
            let _ = fs::create_dir_all(&main_instance.backend_dir);
            let _ = fs::create_dir_all(asset_overlay_dir(&cfg));
            let _ = fs::create_dir_all(instances_root());
            match sync_backend_config(&cfg, &main_instance) {
                Ok(_) => println!("[ok  ] applied --fix: created missing dirs and synced core config"),
                Err(e) => println!("[warn] --fix sync failed: {e}"),
            }
        }
        match find_backend(&cfg) {
            Ok(backend) => {
                check(format!("backend {:?}", get_str(&cfg, "backend")), true,
                      &backend.to_string_lossy(), true, &mut ok);
                match Command::new(&backend).arg("--version").output() {
                    Ok(out) => {
                        let text = String::from_utf8_lossy(if out.stdout.is_empty() { &out.stderr } else { &out.stdout });
                        let first = text.lines().next().unwrap_or("");
                        check("backend runs".to_string(), out.status.success(), first, true, &mut ok);
                    }
                    Err(e) => check("backend runs".to_string(), false, &e.to_string(), true, &mut ok),
                }
            }
            Err(e) => check(format!("backend {:?}", get_str(&cfg, "backend")), false,
                            &e, true, &mut ok),
        }
        let main_instance = resolve_instance(&cfg, Some("default"))?;
        let directory = &main_instance.backend_dir;
        check(format!("backend config dir {}", directory.display()), directory.exists(),
              if directory.exists() { "" } else { "created on first `melon sync`/launch" }, false, &mut ok);
        if directory.join("config.yaml").exists() {
            check("backend config.yaml".to_string(), true,
                  &directory.join("config.yaml").display().to_string(), true, &mut ok);
        }
        let fflags_file = directory.join("fflags.json");
        if fflags_file.exists() {
            let valid = fs::read_to_string(&fflags_file)
                .map(|t| serde_json::from_str::<Value>(&t).is_ok()).unwrap_or(false);
            check("backend fflags.json is valid".to_string(), valid,
                  &fflags_file.display().to_string(), true, &mut ok);
        }
        let overlay = asset_overlay_dir(&cfg);
        check(format!("asset overlay dir {}", overlay.display()), overlay.exists(),
              if overlay.exists() { "" } else { "optional; `melon assets --create` makes it" }, false, &mut ok);
        let core_folder = main_instance
            .backend_dir
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "melon".to_string());
        let log_path = state_home().join(&core_folder).join("logs/latest.log");
        let discord_line = fs::read_to_string(&log_path).ok().and_then(|t| {
            t.lines()
                .rev()
                .find(|l| l.to_lowercase().contains("[discord-rpc]"))
                .map(|l| l.trim().to_string())
        });
        check(
            "Discord RPC (latest core log)".to_string(),
            discord_line.is_some(),
            discord_line.as_deref().unwrap_or("no [discord-rpc] line yet - enable discord_rpc_enabled and play"),
            false,
            &mut ok,
        );
        let core_folder = main_instance
            .backend_dir
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "melon".to_string());
        let log_path = state_home().join(&core_folder).join("logs/latest.log");
        let discord_line = fs::read_to_string(&log_path).ok().and_then(|t| {
            t.lines()
                .rev()
                .find(|l| l.to_lowercase().contains("[discord-rpc]"))
                .map(|l| l.trim().to_string())
        });
        check(
            "Discord RPC (latest core log)".to_string(),
            discord_line.is_some(),
            discord_line.as_deref().unwrap_or("no [discord-rpc] line yet - enable discord_rpc_enabled and play"),
            false,
            &mut ok,
        );
        let root = instances_root();
        if root.exists() {
            if let Ok(entries) = fs::read_dir(&root) {
                let mut names: Vec<String> = entries.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().to_string()).collect();
                names.sort();
                for name in names {
                    let record = root.join(&name);
                    if let Some(pid) = read_pid(&record) {
                        check(format!("instance {name:?}"), pid_alive(pid),
                              &format!("pid {pid}"), name == "default", &mut ok);
                    }
                }
            }
        }
    }
    println!("{}", if ok { "Melon is ready." } else { "Melon has problems (see above)." });
    Ok(if ok { 0 } else { 1 })
}

fn cmd_history(argv: &[String]) -> Result<i32, String> {
    if argv.iter().any(|a| a == "--clear") {
        let count = read_history(None).len();
        let path = history_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&path, "").map_err(|e| e.to_string())?;
        println!("Cleared {count} recorded launch(es).");
        return Ok(0);
    }
    if let Some(pos) = argv.iter().position(|a| a == "--forget") {
        let needle = argv.get(pos + 1).ok_or_else(|| "--forget needs TEXT".to_string())?.to_lowercase();
        let entries = read_history(None);
        let kept: Vec<Value> = entries
            .iter()
            .filter(|e| {
                let hay = format!(
                    "{} {} {}",
                    e.get("uri").and_then(|v| v.as_str()).unwrap_or(""),
                    e.get("profile").and_then(|v| v.as_str()).unwrap_or(""),
                    e.get("instance").and_then(|v| v.as_str()).unwrap_or("")
                )
                .to_lowercase();
                !hay.contains(&needle)
            })
            .cloned()
            .collect();
        let removed = entries.len() - kept.len();
        let path = history_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let text: Vec<String> = kept.iter().map(|e| e.to_string()).collect();
        fs::write(&path, if text.is_empty() { String::new() } else { text.join("\n") + "\n" })
            .map_err(|e| e.to_string())?;
        println!("Forgot {removed} launch(es) matching {needle:?}.");
        return Ok(0);
    }
    let mut limit = 20usize;
    if let Some(pos) = argv.iter().position(|a| a == "--limit") {
        let v = argv.get(pos + 1).ok_or_else(|| "--limit needs an integer".to_string())?;
        limit = v.parse().map_err(|_| "--limit needs an integer".to_string())?;
    }
    let entries = read_history(Some(limit));
    if entries.is_empty() {
        println!("No launches recorded yet. Run `melon` first.");
        return Ok(0);
    }
    for e in &entries {
        let uri = e.get("uri").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("(home)");
        println!(
            "{}  profile={}  instance={}  {}s  exit={}  {}",
            e.get("time").map(value_to_string).unwrap_or_else(|| "?".into()),
            e.get("profile").map(value_to_string).unwrap_or_else(|| "?".into()),
            e.get("instance").and_then(|v| v.as_str()).unwrap_or("default"),
            e.get("duration_s").map(value_to_string).unwrap_or_else(|| "?".into()),
            e.get("exit_code").map(value_to_string).unwrap_or_else(|| "?".into()),
            uri
        );
    }
    Ok(0)
}

fn cmd_rejoin(argv: &[String]) -> Result<i32, String> {
    // Optional selector: `melon rejoin [TEXT]` rejoins the most recent
    // launch whose URI contains TEXT (e.g. a placeId), like Elixir's
    // per-game Details -> rejoin. Remaining argv are play flags.
    let (selector, rest): (Option<String>, &[String]) = match argv.first() {
        Some(first) if !first.starts_with('-') => (Some(first.clone()), &argv[1..]),
        _ => (None, argv),
    };
    for entry in read_history(None).iter().rev() {
        if let Some(uri) = entry.get("uri").and_then(|v| v.as_str()) {
            if uri.is_empty() {
                continue;
            }
            if let Some(sel) = &selector {
                if !uri.to_lowercase().contains(&sel.to_lowercase()) {
                    continue;
                }
            }
            let mut args = vec![uri.to_string()];
            if let Some(inst) = entry.get("instance").and_then(|v| v.as_str()) {
                if !inst.is_empty() && inst != "default" {
                    args.push("--instance".to_string());
                    args.push(inst.to_string());
                }
            }
            if let Some(prof) = entry.get("profile").and_then(|v| v.as_str()) {
                if !prof.is_empty() && prof != "default" {
                    args.push("--profile".to_string());
                    args.push(prof.to_string());
                }
            }
            args.extend(rest.iter().cloned());
            return Ok(play(&args));
        }
    }
    match &selector {
        Some(sel) => Err(format!("no history entry matching {sel:?}; see `melon history`")),
        None => Err("no URI in history to rejoin; play something first, e.g. `melon play <uri>`".to_string()),
    }
}

fn cmd_search(argv: &[String]) -> Result<i32, String> {
    if argv.is_empty() {
        return Err("usage: melon search <text>".to_string());
    }
    let needle = argv.join(" ").to_lowercase();
    let cfg = load_config(None)?;
    let mut hits = 0;
    for e in read_history(None) {
        let uri = e.get("uri").and_then(|v| v.as_str()).unwrap_or("");
        if uri.to_lowercase().contains(&needle) {
            println!("history: {}  {}", e.get("time").map(value_to_string).unwrap_or_else(|| "?".into()), uri);
            hits += 1;
        }
    }
    if let Some(profiles) = cfg.get("profiles").and_then(|v| v.as_object()) {
        for name in profiles.keys() {
            if name.to_lowercase().contains(&needle) {
                println!("profile: {name}");
                hits += 1;
            }
        }
    }
    if let Some(presets) = cfg.get("fflag_presets").and_then(|v| v.as_object()) {
        for name in presets.keys() {
            if name.to_lowercase().contains(&needle) {
                println!("fflag preset: {name}");
                hits += 1;
            }
        }
    }
    if let Some(def) = defaults().as_object() {
        let mut keys: Vec<&String> = def.keys().collect();
        keys.sort();
        for key in keys {
            if key.to_lowercase().contains(&needle) {
                println!("setting: {key} (config.json)");
                hits += 1;
            }
        }
    }
    if hits == 0 {
        println!("No matches for {needle:?}.");
    }
    Ok(0)
}

const FFLAGS_DOC: &str = include_str!("../fflags.md");

fn doc_lines_matching(text: &str, needle: &str, limit: usize) -> Vec<String> {
    let needle = needle.to_lowercase();
    text.lines()
        .filter(|l| l.to_lowercase().contains(&needle))
        .take(limit)
        .map(|l| l.to_string())
        .collect()
}

fn cmd_fflags(argv: &[String]) -> Result<i32, String> {
    let cfg = load_config(None)?;
    let action = argv.get(0).map(|s| s.as_str()).unwrap_or("list");
    match action {
        "list" => {
            let (merged, _) = collect_fflags(&cfg);
            println!("Active FFlags (presets + config):");
            if merged.is_empty() {
                println!("  (none)");
            } else {
                for (k, v) in &merged {
                    println!("  {k} = {v}");
                }
            }
            let presets: Vec<String> = cfg.get("fflag_presets").and_then(|v| v.as_object())
                .map(|o| o.keys().cloned().collect()).unwrap_or_default();
            println!("Presets: {}", if presets.is_empty() { "(none)".into() } else { presets.join(", ") });
            let active: Vec<String> = cfg.get("active_fflag_presets").and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                .unwrap_or_default();
            println!("Active presets: {}", if active.is_empty() { "(none)".into() } else { active.join(", ") });
            Ok(0)
        }
        "search" => {
            if argv.len() < 2 {
                return Err("usage: melon fflags search <text>".to_string());
            }
            let needle = argv[1..].join(" ").to_lowercase();
            if let Some(presets) = cfg.get("fflag_presets").and_then(|v| v.as_object()) {
                let mut names: Vec<&String> = presets.keys().collect();
                names.sort();
                for name in names {
                    let flags = presets[name].as_object().cloned().unwrap_or_default();
                    if name.to_lowercase().contains(&needle)
                        || flags.keys().any(|k| k.to_lowercase().contains(&needle))
                    {
                        let mut keys: Vec<&String> = flags.keys().collect();
                        keys.sort();
                        println!("{name}: {}", keys.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
                    }
                }
            }
            if let Some(ff) = cfg.get("fflags").and_then(|v| v.as_object()) {
                for key in ff.keys() {
                    if key.to_lowercase().contains(&needle) {
                        println!("fflags: {key}");
                    }
                }
            }
            Ok(0)
        }
        "import" => {
            let src = argv.get(1).ok_or_else(|| "usage: melon fflags import <file.json>".to_string())?;
            let source = PathBuf::from(src).expand();
            let text = fs::read_to_string(&source)
                .map_err(|e| format!("cannot read {}: {e}", source.display()))?;
            let imported: Value = serde_json::from_str(&text)
                .map_err(|e| format!("{} is not valid JSON ({e})", source.display()))?;
            if !imported.is_object() {
                return Err(format!("{} must contain a JSON object", source.display()));
            }
            let mut raw = read_raw_config()?;
            let count = imported.as_object().map(|o| o.len()).unwrap_or(0);
            let obj = raw.as_object_mut().unwrap();
            let entry = obj.entry("fflags".to_string()).or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            if let (Some(eo), Some(io)) = (entry.as_object_mut(), imported.as_object()) {
                for (k, v) in io {
                    eo.insert(k.clone(), v.clone());
                }
            }
            let path = config_path();
            fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            fs::write(&path, format!("{}\n", pretty(&raw))).map_err(|e| e.to_string())?;
            println!("Imported {count} FFlag(s) into {} under 'fflags'.", path.display());
            Ok(0)
        }
        "describe" => {
            if argv.len() < 2 {
                return Err("usage: melon fflags describe <flag or text>".to_string());
            }
            let needle = argv[1..].join(" ");
            let matches = doc_lines_matching(FFLAGS_DOC, &needle, 30);
            if matches.is_empty() {
                println!("No FFlag documentation matches {needle:?}.");
            } else {
                for line in matches {
                    println!("{line}");
                }
            }
            Ok(0)
        }
        _ => Err(format!("unknown fflags action {action:?} (list|search|describe|import)")),
    }
}

fn cmd_assets(argv: &[String]) -> Result<i32, String> {
    let cfg = load_config(None)?;
    let directory = asset_overlay_dir(&cfg);
    if argv.iter().any(|a| a == "--list") {
        if !directory.exists() {
            println!("{} (missing)", directory.display());
            return Ok(0);
        }
        let mut found: Vec<(String, u64)> = Vec::new();
        let mut stack = vec![directory.clone()];
        while let Some(dir) = stack.pop() {
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else {
                        let rel = path.strip_prefix(&directory).map(|p| p.display().to_string()).unwrap_or_else(|_| path.display().to_string());
                        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                        found.push((rel, size));
                    }
                }
            }
        }
        found.sort();
        if found.is_empty() {
            println!("{} (empty)", directory.display());
        } else {
            println!("{} ({} file(s)):", directory.display(), found.len());
            for (rel, size) in found.iter().take(200) {
                println!("  {rel} ({size} B)");
            }
        }
        return Ok(0);
    }
    if argv.iter().any(|a| a == "--create") {
        fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        println!("Created {}", directory.display());
    } else {
        println!("{}", directory.display());
        println!("{}", if directory.exists() { "exists" } else { "missing (run `melon assets --create`)" });
    }
    println!("Put custom cursors/fonts/sounds in subfolders here, in the Sober asset-overlay layout.");
    Ok(0)
}

fn kill_pid(pid: u32, group: bool, signal: &str) -> bool {
    let target = if group { format!("-{pid}") } else { pid.to_string() };
    Command::new("kill")
        .args([format!("-{signal}"), target])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().map(|s| s.success()).unwrap_or(false)
}

fn terminate_pid(pid: u32) {
    let group = Command::new("ps")
        .args(["-o", "pgid=", &pid.to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok())
        .map(|pgid| pgid == pid)
        .unwrap_or(false);
    kill_pid(pid, group, "TERM");
    for _ in 0..50 {
        if !pid_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if pid_alive(pid) {
        kill_pid(pid, group, "KILL");
        for _ in 0..20 {
            if !pid_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn cmd_stop_all(_argv: &[String]) -> Result<i32, String> {
    let root = instances_root();
    let mut stopped: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&root) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            if let Some(pid) = running_pid(&dir) {
                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                terminate_pid(pid);
                let _ = fs::remove_file(dir.join("pid"));
                let mut meta = read_meta(&dir);
                if let Some(obj) = meta.as_object_mut() {
                    obj.insert("pid".to_string(), Value::Null);
                    obj.insert("stopped".to_string(), json!(now_secs()));
                }
                write_meta(&dir, &meta);
                stopped.push(name);
            }
        }
    }
    if stopped.is_empty() {
        println!("No instances running.");
    } else {
        println!("Stopped instance(s): {}", stopped.join(", "));
    }
    Ok(0)
}

fn cmd_accounts(_argv: &[String]) -> Result<i32, String> {
    println!("Accounts are instances: each named instance has its own sign-in session.");
    println!("Sign in inside that instance's Roblox window; label them with \"instance_accounts\" in the config file.");
    cmd_instance(&["list".to_string()])
}

fn cmd_instance(argv: &[String]) -> Result<i32, String> {
    let action = argv.get(0).map(|s| s.as_str()).unwrap_or("list");
    match action {
        "list" => {
            let cfg = load_config(None).unwrap_or_else(|_| defaults());
            let labels = cfg.get("instance_accounts").cloned().unwrap_or_else(|| json!({}));
            let active = canonical_instance_name(&get_str(&cfg, "active_instance"));
            let root = instances_root();
            let mut printed = false;
            if root.exists() {
                if let Ok(entries) = fs::read_dir(&root) {
                    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                    dirs.sort();
                    for dir in dirs {
                        let meta = read_meta(&dir);
                        let name = meta.get("name").and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().to_string());
                        let pid = read_pid(&dir);
                        let status = match pid {
                            Some(p) if pid_alive(p) => format!("running (pid {p})"),
                            Some(p) => format!("not running (stale pid {p})"),
                            None => "not running".to_string(),
                        };
                        let profile = meta.get("profile").and_then(|v| v.as_str()).unwrap_or("?");
                        let uri = meta.get("uri").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("(home)");
                        let label = labels.get(&name).and_then(|v| v.as_str()).unwrap_or("");
                        let active_mark = if name == active { " (active)" } else { "" };
                        let account_part = if label.is_empty() { String::new() } else { format!("  account={label}") };
                        println!("{name}{active_mark}: {status}  profile={profile}{account_part}  {uri}");
                        printed = true;
                    }
                }
            }
            if !printed {
                println!("No instances yet. Start one with `melon play --instance alt` or `melon instance start alt`.");
            }
            Ok(0)
        }
        "start" => {
            let name = argv.get(1).ok_or_else(|| "usage: melon instance start NAME [URI] [--profile P]".to_string())?;
            if !valid_instance_name(name) {
                return Err(format!("invalid instance name {name:?}"));
            }
            let mut args: Vec<String> = vec!["--instance".to_string(), name.clone(), "--detach".to_string()];
            args.extend(argv[2..].iter().cloned());
            Ok(play(&args))
        }
        "stop" => {
            let name = argv.get(1).ok_or_else(|| "usage: melon instance stop NAME".to_string())?;
            if !valid_instance_name(name) {
                return Err(format!("invalid instance name {name:?}"));
            }
            let record = instance_record_dir(name);
            let canonical = canonical_instance_name(name);
            let Some(pid) = read_pid(&record) else {
                println!("Instance {canonical:?} is not running.");
                return Ok(0);
            };
            if !pid_alive(pid) {
                let _ = fs::remove_file(record.join("pid"));
                println!("Instance {canonical:?} is not running (stale pid {pid} removed).");
                return Ok(0);
            }
            terminate_pid(pid);
            let _ = fs::remove_file(record.join("pid"));
            let mut meta = read_meta(&record);
            if let Some(obj) = meta.as_object_mut() {
                obj.insert("pid".to_string(), Value::Null);
                obj.insert("stopped".to_string(), json!(now_secs()));
            }
            write_meta(&record, &meta);
            println!("Stopped instance {canonical:?} (pid {pid}).");
            Ok(0)
        }
        "logs" => {
            let name = argv.get(1).ok_or_else(|| "usage: melon instance logs NAME [--lines N]".to_string())?;
            if !valid_instance_name(name) {
                return Err(format!("invalid instance name {name:?}"));
            }
            let mut lines = 50usize;
            if let Some(pos) = argv.iter().position(|a| a == "--lines") {
                let v = argv.get(pos + 1).ok_or_else(|| "--lines needs an integer".to_string())?;
                lines = v.parse().map_err(|_| "--lines needs an integer".to_string())?;
            }
            let record = instance_record_dir(name);
            let log_path = record.join("melon.log");
            if !log_path.exists() {
                println!("No log yet for instance {:?} ({})", canonical_instance_name(name), log_path.display());
                return Ok(0);
            }
            let text = fs::read_to_string(&log_path).unwrap_or_default();
            let all: Vec<&str> = text.lines().collect();
            let start = all.len().saturating_sub(lines);
            for line in &all[start..] {
                println!("{line}");
            }
            Ok(0)
        }
        "use" => {
            let name = argv.get(1).ok_or_else(|| "usage: melon instance use NAME".to_string())?;
            if !valid_instance_name(name) {
                return Err(format!("invalid instance name {name:?}"));
            }
            let canonical = canonical_instance_name(name);
            write_config_key("active_instance", json!(canonical))?;
            println!("Active instance: {canonical}");
            Ok(0)
        }
        _ => Err(format!("unknown instance action {action:?} (list|start|stop|logs|use)")),
    }
}

fn handler_desktop_path() -> PathBuf {
    data_home().join("applications/melon-roblox-handler.desktop")
}

fn cmd_install_handler(_argv: &[String]) -> Result<i32, String> {
    let melon_bin = env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "melon".to_string());
    let path = handler_desktop_path();
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&path, concat!(
        "[Desktop Entry]\n",
        "Type=Application\n",
        "Name=Melon Roblox Handler\n",
        "Comment=Open Roblox links with Melon\n",
    ).to_string() + &format!("Exec={melon_bin} play %u\n") + concat!(
        "Terminal=false\n",
        "NoDisplay=true\n",
        "Icon=melon\n",
        "MimeType=x-scheme-handler/roblox;x-scheme-handler/roblox-player;\n",
        "Categories=Game;\n",
    )).map_err(|e| e.to_string())?;
    let _ = Command::new("update-desktop-database")
        .arg(path.parent().unwrap()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    println!("Installed {}", path.display());
    println!("roblox: and roblox-player: browser links now open through Melon.");
    Ok(0)
}

fn cmd_uninstall_handler(_argv: &[String]) -> Result<i32, String> {
    let path = handler_desktop_path();
    if path.exists() {
        fs::remove_file(&path).map_err(|e| e.to_string())?;
        println!("Removed {}", path.display());
    } else {
        println!("Not installed: {}", path.display());
    }
    Ok(0)
}

// --------------------------------------------------------------------- main

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn run(argv: &[String]) -> i32 {
    if argv.is_empty() {
        return play(&[]);
    }
    let first = argv[0].as_str();
    match first {
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            0
        }
        "--version" | "-V" | "version" => {
            println!("Melon {VERSION}");
            0
        }
        "--install" => finish(cmd_install(&argv[1..])),
        "play" | "launch" | "open" => play(&argv[1..]),
        "init" => finish(cmd_init(&argv[1..])),
        "config" => finish(cmd_config(&argv[1..])),
        "sync" => finish(cmd_sync(&argv[1..])),
        "doctor" => finish(cmd_doctor(&argv[1..])),
        "history" => finish(cmd_history(&argv[1..])),
        "rejoin" => finish(cmd_rejoin(&argv[1..])),
        "search" => finish(cmd_search(&argv[1..])),
        "fflags" => finish(cmd_fflags(&argv[1..])),
        "assets" => finish(cmd_assets(&argv[1..])),
        "instance" | "instances" => finish(cmd_instance(&argv[1..])),
        "update" => finish(cmd_update(&argv[1..])),
        "install" => finish(cmd_install(&argv[1..])),
        "accounts" => finish(cmd_accounts(&argv[1..])),
        "settings" => finish(cmd_settings(&argv[1..])),
        "profiles" => finish(cmd_profiles(&argv[1..])),
        "profile" => finish(cmd_profile(&argv[1..])),
        "paths" => finish(cmd_paths(&argv[1..])),
        "logs" => finish(cmd_logs(&argv[1..])),
        "stop-all" => finish(cmd_stop_all(&argv[1..])),
        "export-config" => finish(cmd_export_config(&argv[1..])),
        "import-config" => finish(cmd_import_config(&argv[1..])),
        "client-settings" => finish(cmd_client_settings(&argv[1..])),
        "install-handler" => finish(cmd_install_handler(&argv[1..])),
        "uninstall-handler" => finish(cmd_uninstall_handler(&argv[1..])),
        _ => play(argv),
    }
}

fn finish(result: Result<i32, String>) -> i32 {
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("melon: error: {e}");
            1
        }
    }
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_set_replaces_and_preserves_comment() {
        let text = "# keep me\ngraphics:\n  backend: direct-vulkan # keep this\n  frame_rate_limit: unlimited\ncustom: yes\n";
        let out = yaml_set(text, &["graphics", "backend"], &json!("opengl"));
        assert!(out.contains("# keep me"));
        assert!(out.contains("backend: opengl # keep this"), "{out}");
        assert!(out.contains("custom: yes"));
    }

    #[test]
    fn yaml_set_inserts_new_nested_section() {
        let text = "version: 1\nintegrations:\n  discord_rpc:\n    enabled: true\n";
        let out = yaml_set(text, &["integrations", "discord_rpc", "join", "enabled"], &json!(false));
        assert!(out.contains("join:\n      enabled: false"), "{out}");
        assert!(out.contains("enabled: true"));
    }

    #[test]
    fn yaml_set_creates_missing_top_section() {
        let out = yaml_set("version: 1\n", &["window", "title"], &json!("Roblox"));
        assert!(out.contains("window:\n  title: Roblox"), "{out}");
    }

    #[test]
    fn device_and_graphics_resolution() {
        let mut cfg = defaults();
        assert_eq!(resolve_device(&cfg), "pc-windows-11");
        cfg["touch_mode"] = json!("on");
        assert_eq!(resolve_device(&cfg), "mobile-pixel-7");
        cfg["use_console_experience"] = json!(true);
        assert_eq!(resolve_device(&cfg), "console-ps5");
        cfg["use_opengl"] = json!(true);
        assert_eq!(resolve_graphics(&cfg).as_deref(), Some("opengl"));
    }

    #[test]
    fn instance_resolution_isolates_named_instances() {
        let cfgh = Path::new("/x/config");
        let datah = Path::new("/x/data");
        let stateh = Path::new("/x/state");
        let main_backend = Path::new("/x/config/backend");
        let def = resolve_instance_homes("main", true, cfgh, datah, stateh, main_backend).unwrap();
        assert!(!def.isolated);
        assert_eq!(def.name, "default");
        assert_eq!(def.backend_dir, main_backend);
        let alt = resolve_instance_homes("alt", true, cfgh, datah, stateh, main_backend).unwrap();
        assert!(alt.isolated);
        assert_eq!(alt.backend_dir, Path::new("/x/state/melon/instances/alt/config/backend"));
        assert!(resolve_instance_homes("alt", false, cfgh, datah, stateh, main_backend).is_err());
        assert!(resolve_instance_homes("bad/name", true, cfgh, datah, stateh, main_backend).is_err());
        assert!(resolve_instance_homes("", true, cfgh, datah, stateh, main_backend).is_err());
    }

    #[test]
    fn fflags_normalize_and_removal() {
        let mut cfg = defaults();
        cfg["fflag_presets"] = json!({"p": {"A": 1, "B": true}});
        cfg["active_fflag_presets"] = json!(["p"]);
        cfg["fflags"] = json!({"B": null, "C": "x", "D": 2.5});
        let (merged, removals) = collect_fflags(&cfg);
        assert_eq!(merged.get("A").map(|s| s.as_str()), Some("1"));
        assert!(!merged.contains_key("B"));
        assert_eq!(merged.get("D").map(|s| s.as_str()), Some("2.5"));
        assert_eq!(removals, vec!["B".to_string()]);
    }

    #[test]
    fn deep_merge_profile_fflags() {
        let mut cfg = defaults();
        let over = json!({"fflags": {"X": 1}});
        deep_merge(&mut cfg, &over);
        assert_eq!(cfg["fflags"]["X"], json!(1));
        assert!(cfg["fflags"].is_object());
    }

    #[test]
    fn version_compare() {
        assert!(is_newer("v1.2.4", "1.2.3"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(!is_newer("1.2.3", "v1.2.3"));
        assert!(!is_newer("v1.2", "1.2.0"));
        assert!(is_newer("v1.2.1", "1.2"));
    }

    #[test]
    fn updates_key_is_always_melon() {
        let mut cfg = defaults();
        assert!(sync_values(&cfg).iter().any(|(p, _)| p == &vec!["updates", "melon"]));
        cfg["backend"] = json!("/usr/bin/other-core");
        assert!(sync_values(&cfg).iter().any(|(p, _)| p == &vec!["updates", "melon"]));
    }

    #[test]
    fn resolution_scale_arg_range() {
        assert!(parse_resolution_scale_arg("0.5").is_ok());
        assert!(parse_resolution_scale_arg("1").is_ok());
        assert!(parse_resolution_scale_arg("0.24").is_err());
        assert!(parse_resolution_scale_arg("1.5").is_err());
        assert!(parse_resolution_scale_arg("abc").is_err());
    }

    #[test]
    fn asset_selection_and_sha_parse() {
        let assets = vec![
            RelAsset { name: "melon-core-v1.tar.gz".into(), url: "u1".into() },
            RelAsset { name: "melon-cli-v1.tar.gz".into(), url: "u2".into() },
            RelAsset { name: "SHA256SUMS".into(), url: "u3".into() },
        ];
        assert_eq!(select_asset(&assets, "cli").unwrap().url, "u2");
        assert_eq!(select_asset(&assets, "core").unwrap().url, "u1");
        let sums = "abc123  melon-cli-v1.tar.gz\ndef456  ./melon-core-v1.tar.gz\n";
        assert_eq!(parse_sha256sums(sums, "melon-cli-v1.tar.gz").as_deref(), Some("abc123"));
        assert_eq!(parse_sha256sums(sums, "melon-core-v1.tar.gz").as_deref(), Some("def456"));
        assert_eq!(parse_sha256sums(sums, "missing.tar.gz"), None);
    }

    #[test]
    fn fflag_doc_search() {
        let doc = "# Guide\n|`DFIntFoo` | Does foo things. |\n| `Bar` | Other. |\n";
        let hits = doc_lines_matching(doc, "dfintfoo", 30);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].contains("Does foo"));
        assert!(FFLAGS_DOC.contains("DFIntTaskSchedulerTargetFps"));
    }
}
