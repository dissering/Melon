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
}
