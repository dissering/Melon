//! Melon instance/account discovery and creation for the launcher.
//!
//! Melon instances are accounts: the default instance uses the normal XDG
//! roots; named instances under `<state_root>/instances/<name>` use isolated
//! `XDG_CONFIG_HOME` / `XDG_DATA_HOME` / `XDG_STATE_HOME` directories and
//! share the default instance's downloaded Roblox payloads.
//!
//! The account a Roblox client is signed in as can be read from the
//! `.ROBLOSECURITY` cookie that Melon saves in `<data_root>/auth/roblox.cookie`:
//! its base64 payload is a protobuf message with `uname` and `uid` map entries.

use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

const MAX_COOKIE_BYTES: u64 = 1024 * 1024;
const MAX_INSTANCES: usize = 16;
const SELECTED_FILE_NAME: &str = "launcher-selected-instance";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CookieIdentity {
    pub username: String,
    pub user_id: String,
}

/// Decodes standard or URL-safe base64, tolerating missing padding.
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for ch in input.bytes() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        let value = match ch {
            b'A'..=b'Z' => (ch - b'A') as u32,
            b'a'..=b'z' => (ch - b'a' + 26) as u32,
            b'0'..=b'9' => (ch - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
        }
    }
    Some(output)
}

fn read_varint(bytes: &[u8], position: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        if *position >= bytes.len() || shift >= 64 {
            return None;
        }
        let byte = bytes[*position];
        *position += 1;
        value |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
}

fn read_length_delimited<'a>(bytes: &'a [u8], position: &mut usize) -> Option<&'a [u8]> {
    let length = read_varint(bytes, position)? as usize;
    if length > bytes.len() - *position {
        return None;
    }
    let slice = &bytes[*position..*position + length];
    *position += length;
    Some(slice)
}

/// Reads the `uname` and `uid` map entries out of the cookie's protobuf
/// payload. Lenient: stops at the first malformed tag (the payload ends in
/// opaque signature bytes), keeping what was read before it.
pub fn cookie_payload_identity(payload: &[u8]) -> Option<CookieIdentity> {
    let mut position = 0usize;
    let mut identity = CookieIdentity::default();
    while position < payload.len() {
        let Some(tag) = read_varint(payload, &mut position) else {
            break;
        };
        let field = tag >> 3;
        let wire = tag & 7;
        if field == 0 {
            break;
        }
        match wire {
            0 => {
                if read_varint(payload, &mut position).is_none() {
                    break;
                }
            }
            1 => {
                if payload.len() - position < 8 {
                    break;
                }
                position += 8;
            }
            2 => {
                let Some(slice) = read_length_delimited(payload, &mut position) else {
                    break;
                };
                // Map entry: field 1 is the key, field 2 the value.
                let mut inner = 0usize;
                let mut key: Option<&[u8]> = None;
                let mut value: Option<&[u8]> = None;
                while inner < slice.len() {
                    let Some(inner_tag) = read_varint(slice, &mut inner) else {
                        break;
                    };
                    let inner_field = inner_tag >> 3;
                    let inner_wire = inner_tag & 7;
                    if inner_field == 0 {
                        break;
                    }
                    match inner_wire {
                        0 => {
                            if read_varint(slice, &mut inner).is_none() {
                                break;
                            }
                        }
                        1 => {
                            if slice.len() - inner < 8 {
                                break;
                            }
                            inner += 8;
                        }
                        2 => {
                            let Some(part) = read_length_delimited(slice, &mut inner) else {
                                break;
                            };
                            if inner_field == 1 {
                                key = Some(part);
                            } else if inner_field == 2 {
                                value = Some(part);
                            }
                        }
                        5 => {
                            if slice.len() - inner < 4 {
                                break;
                            }
                            inner += 4;
                        }
                        _ => break,
                    }
                }
                if let (Some(k), Some(v)) = (key, value) {
                    if k == b"uname" && identity.username.is_empty() {
                        identity.username = String::from_utf8_lossy(v).to_string();
                    } else if k == b"uid" && identity.user_id.is_empty() {
                        identity.user_id = String::from_utf8_lossy(v).to_string();
                    }
                }
            }
            5 => {
                if payload.len() - position < 4 {
                    break;
                }
                position += 4;
            }
            _ => break,
        }
    }
    if valid_username(&identity.username) && valid_user_id(&identity.user_id) {
        Some(identity)
    } else if valid_username(&identity.username) {
        identity.user_id.clear();
        Some(identity)
    } else {
        None
    }
}

fn valid_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn valid_user_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}

/// Account identity from a `.ROBLOSECURITY` cookie value. The payload after
/// `|_` is a dot-separated list of base64 segments; the identity protobuf is
/// the first segment that decodes to `uname`/`uid` entries. Older opaque
/// cookies carry no readable identity and yield None.
pub fn cookie_identity(cookie_text: &str) -> Option<CookieIdentity> {
    let value = cookie_text.trim();
    let value = value.strip_prefix(".ROBLOSECURITY=").unwrap_or(value);
    let (_, payload) = value.rsplit_once("|_")?;
    for segment in payload.split('.') {
        if segment.is_empty() {
            continue;
        }
        let Some(bytes) = base64_decode(segment) else {
            continue;
        };
        if let Some(identity) = cookie_payload_identity(&bytes) {
            return Some(identity);
        }
    }
    None
}

pub fn auth_dir_identity(auth_dir: &Path) -> Option<CookieIdentity> {
    let path = auth_dir.join("roblox.cookie");
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_COOKIE_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    cookie_identity(&text)
}

// ----------------------------------------------------------- running state --

/// Finds a FLOCK holder for `path` in /proc/locks without taking the lock.
pub fn flock_holder(path: &Path) -> Option<i64> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let device = metadata.dev();
    let inode = metadata.ino();
    let major = ((device >> 8) & 0xfff) | ((device >> 32) & 0xfffff000);
    let minor = (device & 0xff) | ((device >> 12) & 0xffffff00);
    let locks = std::fs::read_to_string("/proc/locks").ok()?;
    for line in locks.lines() {
        // "<n>: FLOCK  ADVISORY  WRITE <pid> <major>:<minor>:<inode> <start> <end>"
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 || fields[1] != "FLOCK" || fields[3] != "WRITE" {
            continue;
        }
        let pid: i64 = match fields[4].parse() {
            Ok(v) if v >= 0 => v,
            _ => continue,
        };
        let mut parts = fields[5].split(':');
        let (Some(maj_text), Some(min_text), Some(ino_text)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(maj), Ok(min), Ok(ino)) = (
            u64::from_str_radix(maj_text, 16),
            u64::from_str_radix(min_text, 16),
            ino_text.parse::<u64>(),
        ) else {
            continue;
        };
        if maj == major && min == minor && ino == inode {
            return Some(pid);
        }
    }
    None
}

fn pid_file_running(record_dir: &Path) -> Option<i64> {
    let text = std::fs::read_to_string(record_dir.join("pid")).ok()?;
    let pid: i64 = text.trim().parse().ok()?;
    if pid > 0 && Path::new(&format!("/proc/{pid}")).exists() {
        Some(pid)
    } else {
        None
    }
}

// ------------------------------------------------------------ instances --

fn valid_instance_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn read_selected(state_root: &Path) -> String {
    let text = std::fs::read_to_string(state_root.join(SELECTED_FILE_NAME))
        .unwrap_or_default();
    let name = text.trim().to_string();
    if name.is_empty() {
        "default".to_string()
    } else {
        name
    }
}

pub fn write_selected(state_root: &Path, name: &str) -> Result<(), String> {
    std::fs::create_dir_all(state_root)
        .map_err(|e| format!("cannot create the state directory: {e}"))?;
    let path = state_root.join(SELECTED_FILE_NAME);
    let temporary = state_root.join(format!(
        ".{SELECTED_FILE_NAME}.{}.tmp",
        std::process::id()
    ));
    std::fs::write(&temporary, format!("{name}\n"))
        .map_err(|e| format!("cannot save the selected instance: {e}"))?;
    std::fs::rename(&temporary, &path)
        .map_err(|e| format!("cannot save the selected instance: {e}"))
}

fn instance_profile_json(
    name: &str,
    is_default: bool,
    record_dir: &Path,
    data_root: &Path,
    config_root: &Path,
    lock_paths: &[PathBuf],
) -> Value {
    let auth_dir = data_root.join("auth");
    let identity = auth_dir_identity(&auth_dir);
    let (signed_in, username, user_id) = match identity {
        Some(identity) => (true, identity.username, identity.user_id),
        None => (false, String::new(), String::new()),
    };
    let mut pid: i64 = 0;
    let mut running = false;
    if let Some(found) = pid_file_running(record_dir) {
        running = true;
        pid = found;
    }
    if !running {
        for lock_path in lock_paths {
            if let Some(holder) = flock_holder(lock_path) {
                running = true;
                pid = holder;
                break;
            }
        }
    }
    json!({
        "name": name,
        "is_default": is_default,
        "record_dir": record_dir.display().to_string(),
        "data_root": data_root.display().to_string(),
        "config_root": config_root.display().to_string(),
        "auth_dir": auth_dir.display().to_string(),
        "running": running,
        "pid": pid,
        "signed_in": signed_in,
        "username": username,
        "user_id": user_id,
    })
}

fn instance_sort_key(name: &str, is_default: bool) -> (u8, u64, String) {
    if is_default {
        return (0, 0, String::new());
    }
    if let Ok(number) = name.parse::<u64>() {
        return (1, number, String::new());
    }
    (2, 0, name.to_string())
}

pub fn list_instances(
    state_root: &Path,
    data_root: &Path,
    config_root: &Path,
    default_lock: &str,
) -> Value {
    let instances_dir = state_root.join("instances");
    let mut profiles: Vec<(String, bool, Value)> = Vec::new();

    let default_record = instances_dir.join("default");
    let mut default_locks: Vec<PathBuf> = Vec::new();
    if !default_lock.is_empty() {
        default_locks.push(PathBuf::from(default_lock));
    }
    default_locks.push(data_root.join("instance.lock"));
    profiles.push((
        "default".to_string(),
        true,
        instance_profile_json(
            "default",
            true,
            &default_record,
            data_root,
            config_root,
            &default_locks,
        ),
    ));

    if let Ok(entries) = std::fs::read_dir(&instances_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == "default" || !valid_instance_name(&name) {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                continue;
            }
            if profiles.len() >= MAX_INSTANCES {
                break;
            }
            let instance_data_root = path.join("data").join("melon");
            let instance_config_root = path.join("config").join("melon");
            let locks = vec![instance_data_root.join("instance.lock")];
            profiles.push((
                name.clone(),
                false,
                instance_profile_json(
                    &name,
                    false,
                    &path,
                    &instance_data_root,
                    &instance_config_root,
                    &locks,
                ),
            ));
        }
    }

    profiles.sort_by(|a, b| instance_sort_key(&a.0, a.1).cmp(&instance_sort_key(&b.0, b.1)));
    let selected = read_selected(state_root);
    let selected_exists = profiles.iter().any(|(name, _, _)| *name == selected);

    // Instances that are signed in to the same Roblox account are one
    // account (e.g. a fresh instance started from another one carries the
    // same sign-in until you sign in to a different account there). The
    // account list shows each account once, with every instance that uses it.
    let mut account_keys: Vec<String> = Vec::new();
    let mut accounts: Vec<Value> = Vec::new();
    let mut account_names: Vec<Vec<String>> = Vec::new();
    let mut account_running: Vec<bool> = Vec::new();
    for (name, is_default, profile) in &profiles {
        let signed_in = profile.get("signed_in").and_then(|v| v.as_bool()).unwrap_or(false);
        let running = profile.get("running").and_then(|v| v.as_bool()).unwrap_or(false);
        if !signed_in && !is_default && !running {
            continue;
        }
        let key = if signed_in {
            let user_id = profile.get("user_id").and_then(|v| v.as_str()).unwrap_or("");
            if !user_id.is_empty() {
                format!("uid:{user_id}")
            } else {
                let username = profile
                    .get("username")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                format!("name:{username}")
            }
        } else {
            format!("instance:{name}")
        };
        if let Some(position) = account_keys.iter().position(|k| *k == key) {
            account_names[position].push(name.clone());
            if running {
                account_running[position] = true;
                let was_running = accounts[position]
                    .get("running")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !was_running {
                    accounts[position] = profile.clone();
                }
            }
        } else {
            account_keys.push(key);
            accounts.push(profile.clone());
            account_names.push(vec![name.clone()]);
            account_running.push(running);
        }
    }
    for (index, account) in accounts.iter_mut().enumerate() {
        account["instance_names"] =
            json!(account_names[index]);
        account["running"] = json!(account_running[index]);
    }

    json!({
        "error": "",
        "selected": if selected_exists { selected } else { "default".to_string() },
        "instances": profiles.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>(),
        "accounts": accounts,
    })
}

/// Removes a tree whose directories are read-only (payloads are published
/// read-only), making each directory writable as it goes.
fn remove_readonly_tree(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return std::fs::remove_file(path);
    }
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let child = entry.path();
        let child_meta = std::fs::symlink_metadata(&child)?;
        if child_meta.is_dir() && !child_meta.file_type().is_symlink() {
            remove_readonly_tree(&child)?;
        } else {
            let _ = std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o600));
            std::fs::remove_file(&child)?;
        }
    }
    std::fs::remove_dir(path)
}

/// Makes `instance_payloads` a symlink to `shared_payloads`, so instances
/// reuse the downloaded APK/payload instead of storing a copy each (the
/// biggest part of an instance's disk use). A real directory is merged
/// into the shared one first: payload versions the shared directory does
/// not have are moved there and duplicates are dropped. When merging
/// fails, the directory is left untouched rather than losing data.
/// Returns whether the directory was replaced.
fn link_shared_payloads(
    instance_payloads: &Path,
    shared_payloads: &Path,
) -> Result<bool, String> {
    let existing = std::fs::symlink_metadata(instance_payloads).ok();
    if let Some(meta) = &existing {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Ok(false);
        }
    }
    if !shared_payloads.is_dir() {
        return Ok(false);
    }
    if let Some(_) = existing {
        let entries: Vec<std::fs::DirEntry> = match std::fs::read_dir(instance_payloads) {
            Ok(entries) => entries.flatten().collect(),
            Err(e) => {
                return Err(format!(
                    "cannot read {}: {e}",
                    instance_payloads.display()
                ))
            }
        };
        for entry in &entries {
            let target = shared_payloads.join(entry.file_name());
            if target.exists() {
                continue; // already shared; this copy is a duplicate
            }
            // A directory being renamed needs write permission on itself
            // (its ".." entry changes), but payloads are read-only.
            if let Ok(meta) = std::fs::symlink_metadata(entry.path()) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = std::fs::set_permissions(
                        entry.path(),
                        std::fs::Permissions::from_mode(0o755),
                    );
                }
            }
            if std::fs::rename(entry.path(), &target).is_err() {
                // Cannot merge safely; keep this instance's own payloads.
                return Ok(false);
            }
        }
        if let Err(e) = remove_readonly_tree(instance_payloads) {
            return Err(format!(
                "cannot remove duplicate payloads in {}: {e}",
                instance_payloads.display()
            ));
        }
    }
    std::os::unix::fs::symlink(shared_payloads, instance_payloads)
        .map_err(|e| format!("cannot share the Roblox payloads: {e}"))?;
    Ok(true)
}

/// Converts every non-running isolated instance's own payload copy into a
/// symlink to the default instance's shared payloads. Returns the instance
/// names whose payloads were converted.
pub fn share_instance_payloads(
    state_root: &Path,
    default_data_root: &Path,
) -> Result<Vec<String>, String> {
    let shared_payloads = default_data_root.join("payloads");
    let instances_dir = state_root.join("instances");
    let mut converted: Vec<String> = Vec::new();
    let Ok(entries) = std::fs::read_dir(&instances_dir) else {
        return Ok(converted);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "default" || !valid_instance_name(&name) {
            continue;
        }
        let record = entry.path();
        let data_root = record.join("data").join("melon");
        if pid_file_running(&record).is_some()
            || flock_holder(&data_root.join("instance.lock")).is_some()
        {
            continue; // never touch a running instance's payloads
        }
        let payloads = data_root.join("payloads");
        if link_shared_payloads(&payloads, &shared_payloads)? {
            converted.push(name);
        }
    }
    Ok(converted)
}

fn copy_regular_file(source: &Path, destination: &Path) -> Result<(), String> {
    let bytes = std::fs::read(source)
        .map_err(|e| format!("cannot read {}: {e}", source.display()))?;
    std::fs::write(destination, bytes)
        .map_err(|e| format!("cannot write {}: {e}", destination.display()))?;
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(destination, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Creates (or reuses, when not running) the next instance and seeds it from
/// `source`: the default instance's payloads are shared by symlink, the
/// config is copied once, and the saved Roblox sign-in is copied when the
/// instance has none yet, so the account stays signed in.
pub fn prepare_instance(
    state_root: &Path,
    default_data_root: &Path,
    source_data_root: &Path,
    source_config_root: &Path,
    requested_name: &str,
) -> Result<Value, String> {
    let instances_dir = state_root.join("instances");
    std::fs::create_dir_all(&instances_dir)
        .map_err(|e| format!("cannot create the instances directory: {e}"))?;

    let name = if !requested_name.is_empty() {
        if !valid_instance_name(requested_name) {
            return Err(format!(
                "invalid instance name {requested_name:?} (letters, digits, '-' and '_')"
            ));
        }
        if requested_name == "default" {
            return Err("the default instance already exists".to_string());
        }
        let record = instances_dir.join(requested_name);
        if pid_file_running(&record).is_some()
            || flock_holder(&record.join("data/melon/instance.lock")).is_some()
        {
            return Err(format!("instance \"{requested_name}\" is already running"));
        }
        requested_name.to_string()
    } else {
        let mut picked: Option<String> = None;
        for n in 2..100 {
            let candidate = n.to_string();
            let record = instances_dir.join(&candidate);
            if pid_file_running(&record).is_some()
                || flock_holder(&record.join("data/melon/instance.lock")).is_some()
            {
                continue;
            }
            picked = Some(candidate);
            break;
        }
        match picked {
            Some(name) => name,
            None => {
                return Err(
                    "no free instance slot (instances 2 to 99 are all running)"
                        .to_string(),
                )
            }
        }
    };

    let record = instances_dir.join(&name);
    let data_home = record.join("data");
    let config_home = record.join("config");
    let state_home = record.join("state");
    let data_root = data_home.join("melon");
    let config_root = config_home.join("melon");
    let state_root_dir = state_home.join("melon");
    for dir in [&data_root, &config_root, &state_root_dir] {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }

    // Share the default instance's downloaded Roblox payloads (the APK and
    // assets), converting any duplicate copy this instance had, so each
    // instance only stores its own data.
    let payloads = data_root.join("payloads");
    let shared_payloads = default_data_root.join("payloads");
    let _ = link_shared_payloads(&payloads, &shared_payloads)?;

    // Copy the config once, so the instance starts with the same settings.
    for file in ["config.yaml", "fflags.json"] {
        let destination = config_root.join(file);
        let source = source_config_root.join(file);
        if !destination.exists() && source.is_file() {
            let _ = copy_regular_file(&source, &destination);
        }
    }

    // Copy the saved sign-in when this instance has none yet, so the account
    // stays there. Once copied, the instance's sign-in is its own.
    let source_auth = source_data_root.join("auth");
    let destination_auth = data_root.join("auth");
    if !destination_auth.join("roblox.cookie").exists() && source_auth.is_dir() {
        std::fs::create_dir_all(&destination_auth)
            .map_err(|e| format!("cannot create {}: {e}", destination_auth.display()))?;
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(
            &destination_auth,
            std::fs::Permissions::from_mode(0o700),
        );
        if let Ok(entries) = std::fs::read_dir(&source_auth) {
            for entry in entries.flatten() {
                let file_name = entry.file_name().to_string_lossy().to_string();
                if file_name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let _ = copy_regular_file(&path, &destination_auth.join(&file_name));
            }
        }
    }

    let locks = vec![data_root.join("instance.lock")];
    Ok(instance_profile_json(
        &name,
        false,
        &record,
        &data_root,
        &config_root,
        &locks,
    ))
}

// ------------------------------------------------------------------- FFI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }
        .to_string_lossy()
        .to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

fn path_field(input: &Value, key: &str) -> PathBuf {
    PathBuf::from(input.get(key).and_then(|v| v.as_str()).unwrap_or(""))
}

#[no_mangle]
pub extern "C" fn melon_ip_list(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let default_lock = input
        .get("default_lock")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let doc = list_instances(
        &path_field(&input, "state_root"),
        &path_field(&input, "data_root"),
        &path_field(&input, "config_root"),
        default_lock,
    );
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_ip_prepare(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let state_root = path_field(&input, "state_root");
    let default_data_root = path_field(&input, "default_data_root");
    let source = input.get("source").cloned().unwrap_or(Value::Null);
    let source_data_root = path_field(&source, "data_root");
    let source_config_root = path_field(&source, "config_root");
    let requested = input.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let doc = match prepare_instance(
        &state_root,
        &default_data_root,
        &source_data_root,
        &source_config_root,
        requested,
    ) {
        Ok(instance) => json!({"error": "", "instance": instance}),
        Err(error) => json!({"error": error, "instance": Value::Null}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_ip_select(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let state_root = path_field(&input, "state_root");
    let name = input
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("default");
    let doc = match write_selected(&state_root, name) {
        Ok(()) => json!({"error": ""}),
        Err(error) => json!({"error": error}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_ip_share_payloads(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let state_root = path_field(&input, "state_root");
    let default_data_root = path_field(&input, "default_data_root");
    let doc = match share_instance_payloads(&state_root, &default_data_root) {
        Ok(shared) => json!({"error": "", "shared": shared}),
        Err(error) => json!({"error": error, "shared": Vec::<String>::new()}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_ip_parse_cookie(text: *const c_char) -> *mut c_char {
    if text.is_null() {
        return out_string("{\"username\":\"\",\"user_id\":\"\"}");
    }
    let doc = match cookie_identity(&cstr(text)) {
        Some(identity) => {
            json!({"username": identity.username, "user_id": identity.user_id})
        }
        None => json!({"username": "", "user_id": ""}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_ip_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64encode(data: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            out.push(TABLE[(b[0] >> 2) as usize] as char);
            out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
            out.push(if chunk.len() > 1 { TABLE[(((b[1] & 0xf) << 2) | (b[2] >> 6)) as usize] as char } else { '=' });
            out.push(if chunk.len() > 2 { TABLE[(b[2] & 0x3f) as usize] as char } else { '=' });
        }
        out
    }

    fn lp(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut len = data.len() as u32;
        loop {
            let mut byte = (len & 0x7f) as u8;
            len >>= 7;
            if len != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if len == 0 {
                break;
            }
        }
        out.extend_from_slice(data);
        out
    }

    // Mirrors the observed cookie payload shape: a few varint fields, a
    // nested message, map entries (field 4) with key/value, and trailing
    // opaque bytes.
    fn synthetic_cookie(username: &str, user_id: &str) -> String {
        let mut payload: Vec<u8> = Vec::new();
        payload.extend_from_slice(&[0x08, 0x01, 0x10, 0x02]);
        payload.extend_from_slice(&[0x1a, 0x06, 0x08, 0x02, 0x10, 0x04, 0x18, 0x01]);
        for (key, value) in [("duid", "8324464003609703580"), ("uname", username), ("uid", user_id)] {
            let mut entry = Vec::new();
            entry.extend_from_slice(&lp(key.as_bytes()));
            // wrap key in field 1 and value in field 2
            let mut entry_full = Vec::new();
            entry_full.push(0x0a);
            entry_full.extend_from_slice(&entry);
            entry_full.push(0x12);
            entry_full.extend_from_slice(&lp(value.as_bytes()));
            payload.push(0x22);
            payload.extend_from_slice(&lp(&entry_full));
        }
        payload.extend_from_slice(&[0x28, 0x03, 0x00, 0x44, 0x81, 0xbe, 0x68]);
        // The real cookie has dot-separated base64 segments: the identity
        // protobuf first, then opaque token/signature segments.
        let opaque = b64encode(&[0xde, 0xad, 0xbe, 0xef, 0x01, 0x02, 0x03, 0x04]);
        format!(
            ".ROBLOSECURITY=_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you-and-to-steal-your-ROBUX-and-items.|_{}.{}.{}",
            b64encode(&payload),
            opaque,
            opaque
        )
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("melon-ip-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_cookie(auth_dir: &Path, cookie: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(auth_dir).unwrap();
        std::fs::set_permissions(auth_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = auth_dir.join("roblox.cookie");
        std::fs::write(&path, cookie).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn cookie_identity_extracted() {
        let cookie = synthetic_cookie("sorrydissering", "10756582874");
        let identity = cookie_identity(&cookie).unwrap();
        assert_eq!(identity.username, "sorrydissering");
        assert_eq!(identity.user_id, "10756582874");
        // Prefix is optional.
        let bare = cookie.strip_prefix(".ROBLOSECURITY=").unwrap();
        let identity = cookie_identity(bare).unwrap();
        assert_eq!(identity.username, "sorrydissering");
    }

    #[test]
    fn legacy_and_malformed_cookies_have_no_identity() {
        assert!(cookie_identity("_|WARNING|_not-base64!!!").is_none());
        assert!(cookie_identity(".ROBLOSECURITY=_|WARNING-only").is_none());
        assert!(cookie_identity("CAEQAhoG").is_none());
        assert!(cookie_identity("").is_none());
        // Invalid payload characters in username are rejected.
        let cookie = synthetic_cookie("bad\x01name", "123");
        assert!(cookie_identity(&cookie).is_none());
        // Username without uid is still returned.
        let mut entry_full = Vec::new();
        entry_full.push(0x0a);
        entry_full.extend_from_slice(&lp(b"uname"));
        entry_full.push(0x12);
        entry_full.extend_from_slice(&lp(b"onlyname"));
        let mut payload: Vec<u8> = Vec::new();
        payload.push(0x22);
        payload.extend_from_slice(&lp(&entry_full));
        let identity = cookie_identity(&format!("_|W|_{}", b64encode(&payload))).unwrap();
        assert_eq!(identity.username, "onlyname");
        assert_eq!(identity.user_id, "");
    }

    #[test]
    fn list_instances_orders_and_detects_accounts() {
        let root = temp_root("list");
        let config_root = root.join("config/melon");
        let data_root = root.join("data/melon");
        let state_root = root.join("state/melon");
        write_cookie(&data_root.join("auth"), &synthetic_cookie("mainacct", "100"));
        let inst2 = state_root.join("instances/2");
        write_cookie(
            &inst2.join("data/melon/auth"),
            &synthetic_cookie("altacct", "200"),
        );
        let alt = state_root.join("instances/alt");
        std::fs::create_dir_all(alt.join("data/melon")).unwrap();
        // Mark instance "2" as running through its pid file.
        std::fs::write(inst2.join("pid"), format!("{}\n", std::process::id())).unwrap();

        let doc = list_instances(&state_root, &data_root, &config_root, "");
        assert_eq!(doc["error"], "");
        assert_eq!(doc["selected"], "default");
        let list = doc["instances"].as_array().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0]["name"], "default");
        assert_eq!(list[0]["username"], "mainacct");
        assert_eq!(list[0]["user_id"], "100");
        assert_eq!(list[0]["running"], false);
        assert_eq!(list[1]["name"], "2");
        assert_eq!(list[1]["username"], "altacct");
        assert_eq!(list[1]["running"], true);
        assert_eq!(list[2]["name"], "alt");
        assert_eq!(list[2]["signed_in"], false);
        assert_eq!(list[2]["running"], false);

        // Selection persists and is reported.
        write_selected(&state_root, "2").unwrap();
        let doc = list_instances(&state_root, &data_root, &config_root, "");
        assert_eq!(doc["selected"], "2");
        write_selected(&state_root, "missing").unwrap();
        let doc = list_instances(&state_root, &data_root, &config_root, "");
        assert_eq!(doc["selected"], "default");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_reuses_payloads_config_and_auth() {
        let root = temp_root("prepare");
        let config_root = root.join("config/melon");
        let data_root = root.join("data/melon");
        let state_root = root.join("state/melon");
        std::fs::create_dir_all(&config_root).unwrap();
        write_cookie(&data_root.join("auth"), &synthetic_cookie("mainacct", "100"));
        std::fs::create_dir_all(data_root.join("payloads")).unwrap();
        std::fs::write(config_root.join("config.yaml"), "version: 1\n").unwrap();
        std::fs::write(config_root.join("fflags.json"), "{}\n").unwrap();

        let first = prepare_instance(&state_root, &data_root, &data_root, &config_root, "").unwrap();
        assert_eq!(first["name"], "2");
        let record = state_root.join("instances/2");
        assert!(first["signed_in"].as_bool().unwrap());
        assert_eq!(first["username"], "mainacct");
        let link = record.join("data/melon/payloads");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), data_root.join("payloads"));
        assert_eq!(std::fs::read_to_string(record.join("config/melon/config.yaml")).unwrap(), "version: 1\n");
        assert!(record.join("data/melon/auth/roblox.cookie").is_file());

        // Mark instance 2 running: the next preparation takes 3.
        std::fs::write(record.join("pid"), format!("{}\n", std::process::id())).unwrap();
        let second = prepare_instance(&state_root, &data_root, &data_root, &config_root, "").unwrap();
        assert_eq!(second["name"], "3");
        assert_eq!(second["username"], "mainacct");

        // Preparing the same non-running instance again keeps its own account.
        write_cookie(
            &record.join("data/melon/auth"),
            &synthetic_cookie("ownacct", "300"),
        );
        std::fs::remove_file(record.join("pid")).unwrap();
        let again = prepare_instance(&state_root, &data_root, &data_root, &config_root, "").unwrap();
        assert_eq!(again["name"], "2");
        assert_eq!(again["username"], "ownacct");
        assert_eq!(again["user_id"], "300");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn accounts_merge_instances_with_the_same_sign_in() {
        let root = temp_root("accounts");
        let config_root = root.join("config/melon");
        let data_root = root.join("data/melon");
        let state_root = root.join("state/melon");
        write_cookie(&data_root.join("auth"), &synthetic_cookie("someone", "100"));
        // Instance 2 carries a copy of the same sign-in.
        let inst2 = state_root.join("instances/2");
        write_cookie(
            &inst2.join("data/melon/auth"),
            &synthetic_cookie("someone", "100"),
        );
        // Instance 3 is signed in to another account.
        let inst3 = state_root.join("instances/3");
        write_cookie(
            &inst3.join("data/melon/auth"),
            &synthetic_cookie("other", "200"),
        );
        // Instance alt has no sign-in and is not running: not an account.
        std::fs::create_dir_all(state_root.join("instances/alt/data/melon")).unwrap();

        let doc = list_instances(&state_root, &data_root, &config_root, "");
        let accounts = doc["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0]["username"], "someone");
        assert_eq!(accounts[0]["instance_names"], serde_json::json!(["default", "2"]));
        assert_eq!(accounts[1]["username"], "other");
        assert_eq!(accounts[1]["instance_names"], serde_json::json!(["3"]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn share_payloads_converts_duplicate_copy() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = temp_root("share");
        let state_root = root.join("state/melon");
        let default_data = root.join("data/melon");
        let shared = default_data.join("payloads");
        std::fs::create_dir_all(shared.join("25104-aaa")).unwrap();
        std::fs::write(shared.join("25104-aaa/payload.bin"), b"shared").unwrap();
        std::fs::set_permissions(&shared.join("25104-aaa"), std::fs::Permissions::from_mode(0o555)).unwrap();
        // Instance 2 has a duplicate copy plus a payload the shared dir lacks.
        let inst2 = state_root.join("instances/2/data/melon/payloads");
        std::fs::create_dir_all(inst2.join("25104-aaa")).unwrap();
        std::fs::write(inst2.join("25104-aaa/payload.bin"), b"shared").unwrap();
        std::fs::create_dir_all(inst2.join("25104-bbb")).unwrap();
        std::fs::write(inst2.join("25104-bbb/payload.bin"), b"only-here").unwrap();
        std::fs::set_permissions(&inst2.join("25104-aaa"), std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::set_permissions(&inst2.join("25104-bbb"), std::fs::Permissions::from_mode(0o555)).unwrap();
        // Instance 3 is running: its payloads are left untouched.
        let inst3 = state_root.join("instances/3");
        std::fs::create_dir_all(inst3.join("data/melon/payloads/25104-aaa")).unwrap();
        std::fs::write(inst3.join("pid"), format!("{}\n", std::process::id())).unwrap();

        let shared_names = share_instance_payloads(&state_root, &default_data).unwrap();
        assert_eq!(shared_names, vec!["2".to_string()]);
        let link = state_root.join("instances/2/data/melon/payloads");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), shared);
        // The payload only instance 2 had was merged into the shared dir.
        assert!(shared.join("25104-bbb/payload.bin").is_file());
        assert!(shared.join("25104-aaa/payload.bin").is_file());
        // Running instance 3 kept its own real directory.
        let inst3_payloads = state_root.join("instances/3/data/melon/payloads");
        assert!(!std::fs::symlink_metadata(&inst3_payloads).unwrap().file_type().is_symlink());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_rejects_running_named_instance() {
        let root = temp_root("prepare-running");
        let state_root = root.join("state/melon");
        let record = state_root.join("instances/alt");
        std::fs::create_dir_all(&record).unwrap();
        std::fs::write(record.join("pid"), format!("{}\n", std::process::id())).unwrap();
        let error = prepare_instance(&state_root, &root.join("data"), &root.join("data"), &root.join("config"), "alt").unwrap_err();
        assert_eq!(error, "instance \"alt\" is already running");
        let _ = std::fs::remove_dir_all(&root);
    }
}
