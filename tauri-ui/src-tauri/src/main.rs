// Melon launcher backend (Tauri/Rust).
//
// All state reads are cached for 1s: the launcher polls status every few
// seconds, and a cold read (current.json + config.yaml + servers.json +
// history.jsonl) is re-done at most once per second. `ping` measures both
// the cached path (sub-millisecond by design) and a forced cold recompute.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/root"))
}
fn xdg_home(var: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or(fallback)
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
fn core_config_path() -> PathBuf {
    config_home().join("melon/config.yaml")
}
fn cli_config_path() -> PathBuf {
    config_home().join("melon/config.json")
}

// -- minimal nested-YAML get/set (config.yaml shapes Melon writes)-----------

fn yaml_get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines() {
        let trimmed = line.trim_end();
        if !trimmed.starts_with(|c: char| c.is_whitespace()) && !trimmed.is_empty() {
            in_section = trimmed == format!("{section}:");
            continue;
        }
        if in_section {
            let t = trimmed.trim_start();
            if let Some((k, v)) = t.split_once(':') {
                if k.trim() == key {
                    let v = v.trim();
                    let v = match v.find(" #") {
                        Some(at) => v[..at].trim(),
                        None => v,
                    };
                    return Some(v.trim_matches('"').trim_matches('\'').to_string());
                }
            }
        }
    }
    None
}

fn yaml_set(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("{section}:");
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    let mut section_at: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim_end() == header && !line.starts_with(|c: char| c.is_whitespace()) {
            section_at = Some(i);
            break;
        }
    }
    let Some(start) = section_at else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("{section}:\n  {key}: {value}\n"));
        return out;
    };
    let mut key_at: Option<usize> = None;
    let mut insert_at = lines.len();
    for i in (start + 1)..lines.len() {
        let line = &lines[i];
        if !line.is_empty() && !line.starts_with(|c: char| c.is_whitespace()) {
            insert_at = i;
            break;
        }
        let t = line.trim_start();
        if let Some((k, _)) = t.split_once(':') {
            if k.trim() == key {
                key_at = Some(i);
                break;
            }
        }
    }
    if let Some(at) = key_at {
        let indent: String = lines[at].chars().take_while(|c| *c == ' ').collect();
        let comment = match lines[at].find(" #") {
            Some(pos) => format!(" {}", lines[at][pos + 1..].trim_end()),
            None => String::new(),
        };
        lines[at] = format!("{indent}{key}: {value}{comment}");
    } else {
        if insert_at == lines.len() {
            // append after last line of section (insert_at == len handled by insert)
        }
        lines.insert(insert_at, format!("  {key}: {value}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn yaml_delete(text: &str, section: &str, key: &str) -> String {
    let header = format!("{section}:");
    let mut in_section = false;
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_end();
        if !trimmed.starts_with(|c: char| c.is_whitespace()) && !trimmed.is_empty() {
            in_section = trimmed == header;
        }
        if in_section {
            let t = trimmed.trim_start();
            if let Some((k, _)) = t.split_once(':') {
                if k.trim() == key {
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

// -- status ------------------------------------------------------------------

#[derive(Serialize, Clone, Default)]
pub struct RecentServer {
    pub name: String,
    pub place_id: u64,
    pub icon: String,
    pub last_played: u64,
}

#[derive(Serialize, Clone, Default)]
pub struct InstanceInfo {
    pub name: String,
    pub pid: u32,
}

#[derive(Serialize, Clone, Default)]
pub struct Status {
    pub melon_version: String,
    pub roblox_version: String,
    pub roblox_updated_at: u64,
    pub backend: String,
    pub render_width: String,
    pub render_height: String,
    pub quality_level: String,
    pub frame_rate_limit: String,
    pub device: String,
    pub download_source: String,
    pub recent: Vec<RecentServer>,
    pub weekly_hours: Vec<f64>,
    pub total_hours: f64,
    pub sessions: u64,
    pub instances: Vec<InstanceInfo>,
}

fn read_json(path: &PathBuf) -> Option<serde_json::Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn melon_core_version() -> String {
    let backend = backend_binary();
    let out = Command::new(&backend).arg("--version").stdout(Stdio::piped()).stderr(Stdio::null()).output();
    match out {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
            // "Melon 0.7.3 (abc123, modified)" / "melon-mac 0.1.0 (...)"
            text.split_whitespace().nth(1).unwrap_or("unknown").to_string()
        }
        Err(_) => "unknown".to_string(),
    }
}

fn backend_binary() -> String {
    if let Some(v) = read_json(&cli_config_path()) {
        if let Some(b) = v.get("backend").and_then(|b| b.as_str()) {
            if !b.is_empty() {
                return b.to_string();
            }
        }
    }
    "melon-core".to_string()
}

fn pid_alive(pid: u32) -> bool {
    PathBuf::from(format!("/proc/{pid}")).exists()
}

fn compute_status() -> Status {
    let mut st = Status::default();
    st.melon_version = melon_core_version();
    if let Some(cur) = read_json(&data_home().join("melon/current.json")) {
        st.roblox_version = cur.get("version_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        st.roblox_updated_at = cur.get("activated_at_epoch").and_then(|v| v.as_u64()).unwrap_or(0);
    }
    let yaml = fs::read_to_string(core_config_path()).unwrap_or_default();
    let get = |sec: &str, key: &str| yaml_get(&yaml, sec, key).unwrap_or_default();
    st.backend = get("graphics", "backend");
    if st.backend.is_empty() {
        st.backend = "direct-vulkan".to_string();
    }
    st.render_width = get("graphics", "render_width");
    st.render_height = get("graphics", "render_height");
    st.quality_level = get("graphics", "quality_level");
    st.frame_rate_limit = get("graphics", "frame_rate_limit");
    st.device = get("device", "name");
    if st.device.is_empty() {
        st.device = "Default preset".to_string();
    }
    st.download_source = get("updates", "source");
    if st.download_source.is_empty() {
        st.download_source = "github".to_string();
    }

    if let Some(doc) = read_json(&state_home().join("melon/servers.json")) {
        if let Some(servers) = doc.get("servers").and_then(|v| v.as_array()) {
            let mut recent: Vec<RecentServer> = servers
                .iter()
                .map(|s| RecentServer {
                    name: s.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    place_id: s.get("place_id").and_then(|v| v.as_u64()).unwrap_or(0),
                    icon: s.get("icon").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    last_played: s.get("last_played").and_then(|v| v.as_u64()).unwrap_or(0),
                })
                .collect();
            recent.sort_by_key(|s| std::cmp::Reverse(s.last_played));
            recent.truncate(8);
            st.recent = recent;
        }
    }

    // history.jsonl: weekly hours (UTC days) + totals.
    let mut weekly = vec![0f64; 7];
    let today = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() / 86400).unwrap_or(0);
    if let Ok(text) = fs::read_to_string(state_home().join("melon/history.jsonl")) {
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let t = v.get("time").and_then(|x| x.as_u64()).unwrap_or(0);
            let dur = v.get("duration_s").and_then(|x| x.as_f64()).unwrap_or(0.0);
            st.sessions += 1;
            st.total_hours += dur / 3600.0;
            let day = t / 86400;
            if today >= day && today - day < 7 {
                weekly[6 - (today - day) as usize] += dur / 3600.0;
            }
        }
    }
    st.weekly_hours = weekly;

    let instances_root = state_home().join("melon/instances");
    if let Ok(rd) = fs::read_dir(&instances_root) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Ok(pid_text) = fs::read_to_string(entry.path().join("pid")) {
                if let Ok(pid) = pid_text.trim().parse::<u32>() {
                    if pid_alive(pid) {
                        st.instances.push(InstanceInfo { name, pid });
                    }
                }
            }
        }
    }
    st.instances.sort_by(|a, b| a.name.cmp(&b.name));
    st
}

fn status_cache() -> &'static Mutex<Option<(Instant, Status)>> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Status)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn cached_status() -> Status {
    let mut guard = status_cache().lock().unwrap();
    if let Some((at, st)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(1) {
            return st.clone();
        }
    }
    let st = compute_status();
    *guard = Some((Instant::now(), st.clone()));
    st
}

/// Live player counts for the recent places, from Roblox's public
/// games API via curl. Best-effort: empty map on any failure.
#[tauri::command]
fn get_playing_counts() -> std::collections::BTreeMap<String, u64> {
    let mut counts = std::collections::BTreeMap::new();
    let Some(doc) = read_json(&state_home().join("melon/servers.json")) else {
        return counts;
    };
    let Some(servers) = doc.get("servers").and_then(|v| v.as_array()) else {
        return counts;
    };
    let mut ids: Vec<String> = Vec::new();
    for s in servers {
        if let Some(id) = s.get("place_id").and_then(|v| v.as_u64()) {
            if id > 0 && !ids.iter().any(|x| x == &id.to_string()) {
                ids.push(id.to_string());
            }
        }
    }
    ids.truncate(16);
    if ids.is_empty() {
        return counts;
    }
    let url = format!(
        "https://games.roblox.com/v1/games/multiget-place-details?placeIds={}",
        ids.join(",")
    );
    let Ok(out) = Command::new("curl")
        .args(["-fsSL", "-m", "6", &url])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return counts;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Ok(details) = serde_json::from_str::<serde_json::Value>(&text) else {
        return counts;
    };
    if let Some(items) = details.as_array() {
        for item in items {
            if let (Some(id), Some(playing)) = (
                item.get("placeId").and_then(|v| v.as_u64()),
                item.get("playing").and_then(|v| v.as_u64()),
            ) {
                counts.insert(id.to_string(), playing);
            }
        }
    }
    counts
}

#[tauri::command]
fn get_status() -> Status {
    cached_status()
}

#[derive(Serialize)]
pub struct Ping {
    pub cached_avg_us: f64,
    pub cold_avg_us: f64,
}

#[tauri::command]
fn ping() -> Ping {
    let _ = cached_status();
    let start = Instant::now();
    for _ in 0..200 {
        let _ = cached_status();
    }
    let cached_avg_us = start.elapsed().as_micros() as f64 / 200.0;
    let start = Instant::now();
    for _ in 0..20 {
        let _ = compute_status();
    }
    let cold_avg_us = start.elapsed().as_micros() as f64 / 20.0;
    Ping { cached_avg_us, cold_avg_us }
}

#[tauri::command]
fn play(place_id: Option<String>) -> Result<u32, String> {
    let binary = backend_binary();
    let mut cmd = Command::new(&binary);
    cmd.arg("--play").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(id) = place_id.filter(|s| !s.is_empty()) {
        let uri = if id.chars().all(|c| c.is_ascii_digit()) {
            format!("roblox-player://placeId={id}")
        } else {
            id
        };
        cmd.arg("--launch-uri").arg(uri);
    }
    let child = cmd.spawn().map_err(|e| format!("cannot start {binary}: {e}"))?;
    Ok(child.id())
}

#[tauri::command]
fn play_new_instance() -> Result<String, String> {
    // Next free numbered instance via the melon CLI (detached), which sets
    // up its isolated roots and shared payloads itself.
    let root = state_home().join("melon/instances");
    let mut n = 2u32;
    while root.join(n.to_string()).exists() {
        n += 1;
    }
    let name = n.to_string();
    Command::new("melon")
        .args(["play", "--instance", &name, "--detach"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start melon CLI: {e}"))?;
    Ok(name)
}

fn fflags_path() -> PathBuf {
    config_home().join("melon/fflags.json")
}

fn read_fflags() -> serde_json::Map<String, serde_json::Value> {
    read_json(&fflags_path())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_fflags(map: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let path = fflags_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(map.clone()))
        .map_err(|e| format!("cannot serialize fflags: {e}"))?;
    fs::write(&tmp, format!("{text}\n")).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

#[tauri::command]
fn get_fflags() -> BTreeMap<String, String> {
    read_fflags()
        .iter()
        .map(|(k, v)| {
            let s = match v {
                serde_json::Value::Bool(b) => {
                    if *b {
                        "True".to_string()
                    } else {
                        "False".to_string()
                    }
                }
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            (k.clone(), s)
        })
        .collect()
}

#[tauri::command]
fn set_fflag(name: String, value: Option<String>) -> Result<(), String> {
    if name.is_empty() || name.len() > 128 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("invalid flag name {name:?}"));
    }
    let mut map = read_fflags();
    match value {
        Some(v) => {
            map.insert(name, serde_json::Value::String(v));
        }
        None => {
            map.remove(&name);
        }
    }
    write_fflags(&map)
}

#[tauri::command]
fn clear_fflags() -> Result<(), String> {
    write_fflags(&serde_json::Map::new())
}

#[tauri::command]
fn get_settings() -> BTreeMap<String, String> {
    let yaml = fs::read_to_string(core_config_path()).unwrap_or_default();
    let mut out = BTreeMap::new();
    for (section, key) in [
        ("graphics", "backend"),
        ("graphics", "render_width"),
        ("graphics", "render_height"),
        ("graphics", "quality_level"),
        ("graphics", "frame_rate_limit"),
        ("updates", "source"),
        ("window", "width"),
        ("window", "height"),
        ("window", "title"),
        ("window", "high_dpi"),
        ("window", "close_on_leave"),
        ("input", "raw_mouse"),
        ("input", "system_cursor"),
        ("input", "hardware_cursor"),
        ("audio", "output_device"),
        ("audio", "input_device"),
        ("appearance", "theme"),
        ("device", "name"),
        ("device", "platform"),
        ("device", "manufacturer"),
        ("device", "model"),
        ("device", "brand"),
        ("device", "code"),
        ("device", "sku"),
        ("device", "soc_model"),
    ] {
        out.insert(
            format!("{section}.{key}"),
            yaml_get(&yaml, section, key).unwrap_or_default(),
        );
    }
    out
}

#[tauri::command]
fn set_setting(key: String, value: String) -> Result<(), String> {
    let known = [
        "graphics.backend",
        "graphics.render_width",
        "graphics.render_height",
        "graphics.quality_level",
        "graphics.frame_rate_limit",
        "updates.source",
        "window.width",
        "window.height",
        "window.title",
        "window.high_dpi",
        "window.close_on_leave",
        "input.raw_mouse",
        "input.system_cursor",
        "input.hardware_cursor",
        "audio.output_device",
        "audio.input_device",
        "appearance.theme",
        "device.name",
        "device.platform",
        "device.manufacturer",
        "device.model",
        "device.brand",
        "device.code",
        "device.sku",
        "device.soc_model",
    ];
    if !known.contains(&key.as_str()) {
        return Err(format!("unknown setting {key}"));
    }
    let (section, name) = key.split_once('.').unwrap();
    match key.as_str() {
        "graphics.quality_level" => {
            let n: i64 = value.parse().map_err(|_| "quality must be 0-21".to_string())?;
            if !(0..=21).contains(&n) {
                return Err("quality must be from 0 to 21".to_string());
            }
        }
        "graphics.render_width" | "graphics.render_height" => {
            if !value.is_empty() {
                let n: i64 = value.parse().map_err(|_| "render size must be a whole number of pixels".to_string())?;
                if !(0..=7680).contains(&n) {
                    return Err("render size must be from 0 to 7680".to_string());
                }
            }
        }
        "updates.source" => {
            if !["github", "apk-pure", "auto"].contains(&value.as_str()) {
                return Err("source must be github, apk-pure or auto".to_string());
            }
        }
        _ => {}
    }
    let path = core_config_path();
    let text = fs::read_to_string(&path).unwrap_or_else(|_| "version: 1\n".to_string());
    let updated = if key == "graphics.frame_rate_limit" && value.is_empty() {
        yaml_delete(&text, section, name)
    } else {
        yaml_set(&text, section, name, &value)
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    fs::write(&path, updated).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[tauri::command]
fn open_config_file() -> Result<(), String> {
    let path = cli_config_path();
    Command::new("xdg-open").arg(&path).spawn().map_err(|e| format!("cannot open config: {e}"))?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![get_status, get_playing_counts, ping, play, play_new_instance, get_settings, set_setting, open_config_file, get_fflags, set_fflag, clear_fflags])
        .run(tauri::generate_context!())
        .expect("error while running Melon");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_roundtrip() {
        let text = "version: 1\ngraphics:\n  backend: direct-vulkan # keep\n  render_width: 0\n";
        assert_eq!(yaml_get(text, "graphics", "backend").as_deref(), Some("direct-vulkan"));
        let out = yaml_set(text, "graphics", "render_width", "1280");
        assert_eq!(yaml_get(&out, "graphics", "render_width").as_deref(), Some("1280"));
        assert!(out.contains("# keep"));
        let out = yaml_set(&out, "updates", "source", "github");
        assert_eq!(yaml_get(&out, "updates", "source").as_deref(), Some("github"));
        let out = yaml_delete(&out, "graphics", "render_width");
        assert_eq!(yaml_get(&out, "graphics", "render_width"), None);
    }

    #[test]
    fn cached_status_is_fast() {
        let _ = cached_status();
        let start = Instant::now();
        for _ in 0..100 {
            let _ = cached_status();
        }
        let avg_us = start.elapsed().as_micros() as f64 / 100.0;
        assert!(avg_us < 1000.0, "cached status avg {avg_us}us must be < 1ms");
    }
}
