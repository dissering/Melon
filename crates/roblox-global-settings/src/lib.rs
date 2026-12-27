use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, OsStr};
use std::fs;
use std::io::Write as _;
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const SETTINGS_RELATIVE_PATH: &str = "files/appData/GlobalBasicSettings_13.xml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    pub kind: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub name: String,
    pub kind: String,
    pub value: String,
}

#[derive(Clone, Debug)]
struct PropertyNode {
    name: String,
    kind: String,
    value_start: usize,
    value_end: usize,
}

pub fn settings_file(android_data_root: &Path) -> PathBuf {
    android_data_root.join(SETTINGS_RELATIVE_PATH)
}

fn errno_text(error: &std::io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn find_tag_end(text: &str, open: usize, limit: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote = 0u8;
    let mut index = open + 1;
    while index < limit {
        let byte = bytes[index];
        if quote != 0 {
            if byte == quote {
                quote = 0;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = byte;
        } else if byte == b'>' {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn properties_range(text: &str) -> Result<(usize, usize), String> {
    let mut search = 0;
    loop {
        let Some(item_rel) = text[search..].find("<Item") else {
            return Err("GlobalBasicSettings_13.xml has no UserGameSettings item".to_string());
        };
        let item_open = search + item_rel;
        let Some(item_end) = find_tag_end(text, item_open, text.len()) else {
            return Err("UserGameSettings item is not closed".to_string());
        };
        let tag = text[item_open + 1..item_end].trim();
        let body = tag
            .strip_suffix('/')
            .map(|value| value.trim_end())
            .unwrap_or(tag)
            .trim();
        let name_end = body
            .find(|character: char| character.is_whitespace())
            .unwrap_or(body.len());
        let attributes = &body[name_end..];
        if attribute_value(attributes, "class").as_deref() == Some("UserGameSettings")
            && !tag.ends_with('/')
        {
            let properties_rel = text[item_end..]
                .find("<Properties")
                .ok_or_else(|| "UserGameSettings has no Properties".to_string())?;
            let properties_open = item_end + properties_rel;
            let properties_tag_end = find_tag_end(text, properties_open, text.len())
                .ok_or_else(|| "Properties tag is not closed".to_string())?;
            let content_start = properties_tag_end + 1;
            let content_end = text[content_start..]
                .find("</Properties>")
                .map(|index| content_start + index)
                .ok_or_else(|| "Properties section is not closed".to_string())?;
            return Ok((content_start, content_end));
        }
        search = item_end + 1;
    }
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        decoded.push_str(&rest[..amp]);
        rest = &rest[amp..];
        if let Some(semi) = rest.find(';') {
            let entity = &rest[1..semi];
            let character = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(character) = character {
                decoded.push(character);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        decoded.push('&');
        rest = &rest[1..];
    }
    decoded.push_str(rest);
    decoded
}

fn encode_entities(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => encoded.push_str("&amp;"),
            '<' => encoded.push_str("&lt;"),
            '>' => encoded.push_str("&gt;"),
            '"' => encoded.push_str("&quot;"),
            '\'' => encoded.push_str("&apos;"),
            _ => encoded.push(character),
        }
    }
    encoded
}

fn attribute_value(attributes: &str, wanted: &str) -> Option<String> {
    let bytes = attributes.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let key_start = index;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric()
                || bytes[index] == b'_'
                || bytes[index] == b'-'
                || bytes[index] == b':')
        {
            index += 1;
        }
        let key = &attributes[key_start..index];
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            continue;
        }
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let quote = bytes[index];
        let value = if quote == b'"' || quote == b'\'' {
            index += 1;
            let start = index;
            while index < bytes.len() && bytes[index] != quote {
                index += 1;
            }
            let value = &attributes[start..index];
            if index < bytes.len() {
                index += 1;
            }
            value
        } else {
            let start = index;
            while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            &attributes[start..index]
        };
        if key == wanted {
            return Some(decode_entities(value));
        }
    }
    None
}

fn parse_properties(text: &str, start: usize, end: usize) -> Vec<PropertyNode> {
    let mut nodes = Vec::new();
    let mut position = start;
    while position < end {
        let Some(rel) = text[position..end].find('<') else {
            break;
        };
        let open = position + rel;
        if text[open..end].starts_with("<!--") {
            match text[open..end].find("-->") {
                Some(close) => {
                    position = open + close + 3;
                    continue;
                }
                None => break,
            }
        }
        if text[open..end].starts_with("<![CDATA[") {
            match text[open..end].find("]]>") {
                Some(close) => {
                    position = open + close + 3;
                    continue;
                }
                None => break,
            }
        }
        let Some(tag_end) = find_tag_end(text, open, end) else {
            break;
        };
        let raw_tag = &text[open + 1..tag_end];
        let trimmed = raw_tag.trim();
        let self_closing = trimmed.ends_with('/');
        let body = if self_closing {
            trimmed[..trimmed.len() - 1].trim_end()
        } else {
            trimmed
        };
        if body.starts_with('/') || body.starts_with('?') || body.starts_with('!') {
            position = tag_end + 1;
            continue;
        }
        let name_end = body
            .find(|character: char| character.is_whitespace())
            .unwrap_or(body.len());
        let kind = &body[..name_end];
        if kind.is_empty() {
            position = tag_end + 1;
            continue;
        }
        let attributes = &body[name_end..];
        let name = attribute_value(attributes, "name").unwrap_or_default();
        let value_start = tag_end + 1;
        if self_closing {
            nodes.push(PropertyNode {
                name,
                kind: kind.to_string(),
                value_start,
                value_end: value_start,
            });
            position = tag_end + 1;
            continue;
        }
        let close_tag = format!("</{kind}>");
        let Some(close_rel) = text[value_start..end].find(&close_tag) else {
            break;
        };
        let value_end = value_start + close_rel;
        nodes.push(PropertyNode {
            name,
            kind: kind.to_string(),
            value_start,
            value_end,
        });
        position = value_end + close_tag.len();
    }
    nodes
}

fn format_f32(value: f32) -> String {
    let text = format!("{}", value);
    if text == "-0" {
        "0".to_string()
    } else {
        text
    }
}

fn format_f64(value: f64) -> String {
    let text = format!("{}", value);
    if text == "-0" {
        "0".to_string()
    } else {
        text
    }
}

fn vector2_parts(text: &str) -> (String, String) {
    let parts: Vec<&str> = text.split(',').collect();
    let x = parts.first().map(|part| part.trim()).unwrap_or("").to_string();
    let y = parts.get(1).map(|part| part.trim()).unwrap_or("").to_string();
    (x, y)
}

fn normalize_plain(kind: &str, text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    match kind {
        "bool" => match trimmed.to_ascii_lowercase().as_str() {
            "true" => Ok("true".to_string()),
            "false" => Ok("false".to_string()),
            _ => Err(format!("expected true or false, got {trimmed:?}")),
        },
        "int" | "token" => {
            let parsed: i32 = trimmed
                .parse()
                .map_err(|_| format!("expected a whole number, got {trimmed:?}"))?;
            Ok(parsed.to_string())
        }
        "int64" => {
            let parsed: i64 = trimmed
                .parse()
                .map_err(|_| format!("expected a whole number, got {trimmed:?}"))?;
            Ok(parsed.to_string())
        }
        "float" => {
            let parsed: f32 = trimmed
                .parse()
                .map_err(|_| format!("expected a number, got {trimmed:?}"))?;
            if !parsed.is_finite() {
                return Err(format!("expected a finite number, got {trimmed:?}"));
            }
            Ok(format_f32(parsed))
        }
        "double" => {
            let parsed: f64 = trimmed
                .parse()
                .map_err(|_| format!("expected a number, got {trimmed:?}"))?;
            if !parsed.is_finite() {
                return Err(format!("expected a finite number, got {trimmed:?}"));
            }
            Ok(format_f64(parsed))
        }
        "Vector2" => {
            let parts: Vec<&str> = if text.contains(',') {
                text.split(',').collect()
            } else {
                text.split_whitespace().collect()
            };
            if parts.len() != 2 {
                return Err("expected two numbers like 0.25, 0.25".to_string());
            }
            let x: f32 = parts[0]
                .trim()
                .parse()
                .map_err(|_| format!("expected a number, got {:?}", parts[0].trim()))?;
            let y: f32 = parts[1]
                .trim()
                .parse()
                .map_err(|_| format!("expected a number, got {:?}", parts[1].trim()))?;
            if !x.is_finite() || !y.is_finite() {
                return Err("expected finite numbers".to_string());
            }
            Ok(format!("{}, {}", format_f32(x), format_f32(y)))
        }
        "string" => {
            if text
                .chars()
                .any(|character| character == '\0' || (character < ' ' && character != '\t'))
            {
                return Err("text contains control characters".to_string());
            }
            Ok(text.to_string())
        }
        other => Err(format!("cannot change {other} property")),
    }
}

fn child_range(text: &str, start: usize, end: usize, tag: &str) -> Option<(usize, usize)> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let rel = text[start..end].find(&open)?;
    let value_start = start + rel + open.len();
    let close_rel = text[value_start..end].find(&close)?;
    Some((value_start, value_start + close_rel))
}

fn parse_xml_value(kind: &str, raw: &str) -> Result<String, String> {
    if kind == "Vector2" {
        let (x_start, x_end) = child_range(raw, 0, raw.len(), "X")
            .ok_or_else(|| "Vector2 property has no X value".to_string())?;
        let (y_start, y_end) = child_range(raw, 0, raw.len(), "Y")
            .ok_or_else(|| "Vector2 property has no Y value".to_string())?;
        let x = normalize_plain("float", &decode_entities(&raw[x_start..x_end]))?;
        let y = normalize_plain("float", &decode_entities(&raw[y_start..y_end]))?;
        return Ok(format!("{x}, {y}"));
    }
    normalize_plain(kind, &decode_entities(raw))
}

fn encode_value(kind: &str, value: &str) -> String {
    if kind == "string" {
        encode_entities(value)
    } else {
        value.to_string()
    }
}

pub fn read_settings_text(text: &str) -> Result<BTreeMap<String, Property>, String> {
    let (start, end) = properties_range(text)?;
    let mut properties = BTreeMap::new();
    for node in parse_properties(text, start, end) {
        if node.name.is_empty() {
            continue;
        }
        let raw = &text[node.value_start..node.value_end];
        let value = parse_xml_value(&node.kind, raw)
            .unwrap_or_else(|_| decode_entities(raw).trim().to_string());
        properties.insert(
            node.name,
            Property {
                kind: node.kind,
                value,
            },
        );
    }
    Ok(properties)
}

fn property_indent(text: &str, content_start: usize, content_end: usize) -> String {
    let mut chars = text[content_start..content_end].chars().peekable();
    while let Some(&character) = chars.peek() {
        if character == '\n' || character == '\r' {
            chars.next();
        } else {
            break;
        }
    }
    let mut indent = String::new();
    while let Some(&character) = chars.peek() {
        if character == ' ' || character == '\t' {
            indent.push(character);
            chars.next();
        } else {
            break;
        }
    }
    if chars.peek() == Some(&'<') {
        indent
    } else {
        "\t\t\t".to_string()
    }
}

fn valid_property_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn insert_property(
    text: &mut String,
    content_start: usize,
    content_end: usize,
    name: &str,
    kind: &str,
    normalized: &str,
) -> Result<(), String> {
    if !valid_property_name(name) {
        return Err(format!("invalid setting name {name:?}"));
    }
    let indent = property_indent(text, content_start, content_end);
    let element = if kind == "Vector2" {
        let (x, y) = vector2_parts(normalized);
        format!(
            "<Vector2 name=\"{name}\">\n{indent}\t<X>{x}</X>\n{indent}\t<Y>{y}</Y>\n{indent}</Vector2>"
        )
    } else {
        format!(
            "<{kind} name=\"{name}\">{}</{kind}>",
            encode_value(kind, normalized)
        )
    };
    let insertion = format!("\n{indent}{element}");
    text.insert_str(content_start, &insertion);
    Ok(())
}

pub fn apply_updates_text(text: &str, updates: &[Update]) -> Result<(String, bool), String> {
    let mut output = text.to_string();
    let mut changed = false;
    for update in updates {
        if !valid_property_name(&update.name) {
            return Err(format!("invalid setting name {:?}", update.name));
        }
        let (content_start, content_end) = properties_range(&output)?;
        let nodes = parse_properties(&output, content_start, content_end);
        if let Some(node) = nodes.iter().find(|node| node.name == update.name) {
            let kind = node.kind.clone();
            if kind == "Vector2" {
                let current = parse_xml_value(&kind, &output[node.value_start..node.value_end])
                    .map_err(|error| format!("{}: {}", update.name, error))?;
                let wanted = normalize_plain(&kind, &update.value)
                    .map_err(|error| format!("{}: {}", update.name, error))?;
                if current == wanted {
                    continue;
                }
                let (x, y) = vector2_parts(&wanted);
                let (x_start, x_end) =
                    child_range(&output, node.value_start, node.value_end, "X")
                        .ok_or_else(|| format!("{} has no X value", update.name))?;
                let (y_start, y_end) =
                    child_range(&output, node.value_start, node.value_end, "Y")
                        .ok_or_else(|| format!("{} has no Y value", update.name))?;
                if y_start > x_start {
                    output.replace_range(y_start..y_end, &y);
                    output.replace_range(x_start..x_end, &x);
                } else {
                    output.replace_range(x_start..x_end, &x);
                    output.replace_range(y_start..y_end, &y);
                }
                changed = true;
            } else {
                let current = parse_xml_value(&kind, &output[node.value_start..node.value_end])
                    .map_err(|error| format!("{}: {}", update.name, error))?;
                let wanted = normalize_plain(&kind, &update.value)
                    .map_err(|error| format!("{}: {}", update.name, error))?;
                if current == wanted {
                    continue;
                }
                let encoded = encode_value(&kind, &wanted);
                output.replace_range(node.value_start..node.value_end, &encoded);
                changed = true;
            }
        } else {
            if update.kind.is_empty() {
                return Err(format!("unknown setting {}", update.name));
            }
            let kind = update.kind.clone();
            let wanted = normalize_plain(&kind, &update.value)
                .map_err(|error| format!("{}: {}", update.name, error))?;
            let (content_start, content_end) = properties_range(&output)?;
            insert_property(
                &mut output,
                content_start,
                content_end,
                &update.name,
                &kind,
                &wanted,
            )?;
            changed = true;
        }
    }
    Ok((output, changed))
}

pub fn read_settings(android_data_root: &Path) -> Result<BTreeMap<String, Property>, String> {
    let path = settings_file(android_data_root);
    match fs::read_to_string(&path) {
        Ok(text) => read_settings_text(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(format!("cannot read {}: {}", path.display(), errno_text(&error))),
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let temporary = PathBuf::from(format!("{}.melon", path.display()));
    let written = (|| -> Result<(), String> {
        let mut file = fs::File::create(&temporary)
            .map_err(|error| format!("cannot write {}: {}", temporary.display(), errno_text(&error)))?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.flush())
            .map_err(|error| format!("cannot write {}: {}", temporary.display(), errno_text(&error)))?;
        drop(file);
        if let Ok(metadata) = fs::metadata(path) {
            let _ = fs::set_permissions(&temporary, metadata.permissions());
        }
        fs::rename(&temporary, path)
            .map_err(|error| format!("cannot replace {}: {}", path.display(), errno_text(&error)))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

pub fn write_settings(android_data_root: &Path, updates: &[Update]) -> Result<bool, String> {
    let path = settings_file(android_data_root);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "Roblox has not created {} yet. Start Roblox once first.",
                path.display()
            ));
        }
        Err(error) => return Err(format!("cannot read {}: {}", path.display(), errno_text(&error))),
    };
    let (edited, changed) = apply_updates_text(&text, updates)?;
    if !changed {
        return Ok(false);
    }
    write_atomic(&path, &edited)?;
    Ok(true)
}

fn path_from_c_char(pointer: *const c_char) -> PathBuf {
    if pointer.is_null() {
        return PathBuf::new();
    }
    let bytes = unsafe { CStr::from_ptr(pointer) }.to_bytes();
    PathBuf::from(OsStr::from_bytes(bytes))
}

fn cstr_to_string(pointer: *const c_char) -> String {
    if pointer.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(pointer) }.to_string_lossy().to_string()
}

fn json_pointer(value: &Value) -> *mut c_char {
    CString::new(value.to_string()).unwrap_or_default().into_raw()
}

fn parse_updates(text: &str) -> Result<Vec<Update>, String> {
    let parsed: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid update request: {error}"))?;
    let list = parsed
        .as_array()
        .ok_or_else(|| "invalid update request".to_string())?;
    let mut updates = Vec::with_capacity(list.len());
    for entry in list {
        updates.push(Update {
            name: entry.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            kind: entry.get("type").and_then(Value::as_str).unwrap_or("").to_string(),
            value: entry.get("value").and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }
    Ok(updates)
}

#[no_mangle]
pub extern "C" fn melon_gs_read(root: *const c_char) -> *mut c_char {
    let path = path_from_c_char(root);
    let payload = match read_settings(&path) {
        Ok(settings) => {
            let mut map = Map::new();
            for (name, property) in settings {
                map.insert(
                    name,
                    json!({"type": property.kind, "value": property.value}),
                );
            }
            json!({"settings": Value::Object(map), "error": ""})
        }
        Err(error) => json!({"settings": {}, "error": error}),
    };
    json_pointer(&payload)
}

#[no_mangle]
pub extern "C" fn melon_gs_write(
    root: *const c_char,
    updates_json: *const c_char,
) -> *mut c_char {
    let path = path_from_c_char(root);
    let text = cstr_to_string(updates_json);
    let payload = match parse_updates(&text) {
        Ok(updates) => match write_settings(&path, &updates) {
            Ok(changed) => json!({"changed": changed, "error": ""}),
            Err(error) => json!({"changed": false, "error": error}),
        },
        Err(error) => json!({"changed": false, "error": error}),
    };
    json_pointer(&payload)
}

#[no_mangle]
pub extern "C" fn melon_gs_free_string(pointer: *mut c_char) {
    if !pointer.is_null() {
        unsafe {
            let _ = CString::from_raw(pointer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SAMPLE: &str = "<roblox version=\"4\">\n\t<External>null</External>\n\t<External>nil</External>\n\t<Item class=\"UserGameSettings\" referent=\"RBX1\">\n\t\t<Properties>\n\t\t\t<bool name=\"AllTutorialsDisabled\">false</bool>\n\t\t\t<token name=\"CameraMode\">0</token>\n\t\t\t<string name=\"ChatTranslationLocale\">en_us</string>\n\t\t\t<float name=\"MouseSensitivity\">0.150000006</float>\n\t\t\t<Vector2 name=\"MouseSensitivityFirstPerson\">\n\t\t\t\t<X>0.150000006</X>\n\t\t\t\t<Y>0.150000006</Y>\n\t\t\t</Vector2>\n\t\t\t<int name=\"FramerateCap\">9999</int>\n\t\t\t<bool name=\"ReducedMotion\">false</bool>\n\t\t</Properties>\n\t</Item>\n\t<SharedStrings>\n\t\t<SharedString md5=\"yuZpQdnvvUBOTYh1jqZ2cA==\"></SharedString>\n\t</SharedStrings>\n</roblox>\n";

    fn update(name: &str, kind: &str, value: &str) -> Update {
        Update {
            name: name.to_string(),
            kind: kind.to_string(),
            value: value.to_string(),
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "melon-gs-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("files/appData")).unwrap();
        dir
    }

    #[test]
    fn reads_scalars_and_vectors() {
        let properties = read_settings_text(SAMPLE).unwrap();
        assert_eq!(properties["MouseSensitivity"].kind, "float");
        assert_eq!(properties["MouseSensitivity"].value, "0.15");
        assert_eq!(properties["MouseSensitivityFirstPerson"].kind, "Vector2");
        assert_eq!(properties["MouseSensitivityFirstPerson"].value, "0.15, 0.15");
        assert_eq!(properties["AllTutorialsDisabled"].value, "false");
        assert_eq!(properties["CameraMode"].value, "0");
        assert_eq!(properties["ChatTranslationLocale"].value, "en_us");
        assert_eq!(properties["FramerateCap"].value, "9999");
    }

    #[test]
    fn writes_scalars_and_preserves_layout() {
        let (edited, changed) = apply_updates_text(
            SAMPLE,
            &[update("MouseSensitivity", "", "0.25")],
        )
        .unwrap();
        assert!(changed);
        assert!(edited.contains("\t\t\t<float name=\"MouseSensitivity\">0.25</float>\n"));
        assert!(edited.contains("<int name=\"FramerateCap\">9999</int>"));
        assert!(edited.contains("<SharedString md5=\"yuZpQdnvvUBOTYh1jqZ2cA==\"></SharedString>"));
        assert_eq!(edited.lines().count(), SAMPLE.lines().count());
        let properties = read_settings_text(&edited).unwrap();
        assert_eq!(properties["MouseSensitivity"].value, "0.25");
    }

    #[test]
    fn writes_vector_components() {
        let (edited, changed) = apply_updates_text(
            SAMPLE,
            &[update("MouseSensitivityFirstPerson", "", "0.2, 0.3")],
        )
        .unwrap();
        assert!(changed);
        assert!(edited.contains("<X>0.2</X>"));
        assert!(edited.contains("<Y>0.3</Y>"));
        let properties = read_settings_text(&edited).unwrap();
        assert_eq!(properties["MouseSensitivityFirstPerson"].value, "0.2, 0.3");
        assert_eq!(properties["MouseSensitivity"].value, "0.15");
    }

    #[test]
    fn writes_space_separated_vector() {
        let (edited, changed) =
            apply_updates_text(SAMPLE, &[update("MouseSensitivityFirstPerson", "", "0.4 0.5")])
                .unwrap();
        assert!(changed);
        let properties = read_settings_text(&edited).unwrap();
        assert_eq!(properties["MouseSensitivityFirstPerson"].value, "0.4, 0.5");
    }

    #[test]
    fn inserts_missing_scalar_and_vector() {
        let (edited, changed) = apply_updates_text(
            SAMPLE,
            &[
                update("PreferredTransparency", "float", "1"),
                update("StartScreenSize", "Vector2", "800, 600"),
            ],
        )
        .unwrap();
        assert!(changed);
        assert!(edited.contains("\t\t\t<float name=\"PreferredTransparency\">1</float>\n"));
        assert!(edited.contains("<Vector2 name=\"StartScreenSize\">"));
        let properties = read_settings_text(&edited).unwrap();
        assert_eq!(properties["PreferredTransparency"].value, "1");
        assert_eq!(properties["StartScreenSize"].value, "800, 600");
    }

    #[test]
    fn missing_type_for_missing_property_is_an_error() {
        let error = apply_updates_text(SAMPLE, &[update("PreferredTransparency", "", "1")]).unwrap_err();
        assert_eq!(error, "unknown setting PreferredTransparency");
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(apply_updates_text(SAMPLE, &[update("MouseSensitivity", "", "abc")]).is_err());
        assert!(apply_updates_text(SAMPLE, &[update("MouseSensitivity", "", "NaN")]).is_err());
        assert!(apply_updates_text(SAMPLE, &[update("MouseSensitivity", "", "inf")]).is_err());
        assert!(apply_updates_text(SAMPLE, &[update("CameraMode", "", "1.5")]).is_err());
        assert!(apply_updates_text(SAMPLE, &[update("ReducedMotion", "", "yes")]).is_err());
        assert!(apply_updates_text(SAMPLE, &[update("MouseSensitivityFirstPerson", "", "0.2")]).is_err());
        assert!(apply_updates_text(SAMPLE, &[update("Bad name", "", "1")]).is_err());
    }

    #[test]
    fn no_change_when_value_matches() {
        let (edited, changed) =
            apply_updates_text(SAMPLE, &[update("MouseSensitivity", "", "0.15")]).unwrap();
        assert!(!changed);
        assert_eq!(edited, SAMPLE);
        let (edited, changed) =
            apply_updates_text(SAMPLE, &[update("MouseSensitivityFirstPerson", "", "0.15, 0.15")])
                .unwrap();
        assert!(!changed);
        assert_eq!(edited, SAMPLE);
    }

    #[test]
    fn string_entities_roundtrip() {
        let (edited, changed) =
            apply_updates_text(SAMPLE, &[update("ChatTranslationLocale", "", "a & b <c>")]).unwrap();
        assert!(changed);
        assert!(edited.contains("<string name=\"ChatTranslationLocale\">a &amp; b &lt;c&gt;</string>"));
        let properties = read_settings_text(&edited).unwrap();
        assert_eq!(properties["ChatTranslationLocale"].value, "a & b <c>");
    }

    #[test]
    fn file_roundtrip_preserves_permissions_and_reports_changes() {
        let root = temp_root("file");
        let path = settings_file(&root);
        fs::write(&path, SAMPLE).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_settings(&root).unwrap()["CameraMode"].value, "0");
        let changed = write_settings(&root, &[update("CameraMode", "", "2")]).unwrap();
        assert!(changed);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(read_settings(&root).unwrap()["CameraMode"].value, "2");
        let changed = write_settings(&root, &[update("CameraMode", "", "2")]).unwrap();
        assert!(!changed);
        assert!(!PathBuf::from(format!("{}.melon", path.display())).exists());
    }

    #[test]
    fn missing_file_reads_empty_and_write_errors() {
        let root = temp_root("missing");
        assert!(read_settings(&root).unwrap().is_empty());
        let error = write_settings(&root, &[update("CameraMode", "token", "1")]).unwrap_err();
        assert!(error.contains("GlobalBasicSettings_13.xml"));
        assert!(!settings_file(&root).exists());
    }

    #[test]
    fn malformed_xml_is_an_error() {
        assert!(read_settings_text("<roblox></roblox>").is_err());
        assert!(read_settings_text("<roblox><Item class=\"Other\"><Properties></Properties></Item></roblox>").is_err());
    }

    #[test]
    fn finds_usergamesettings_after_other_items() {
        let xml = "<roblox version=\"4\">\n\t<Item class=\"Other\"><Properties><int name=\"X\">1</int></Properties></Item>\n\t<Item class=\"UserGameSettings\"><Properties>\n\t\t<token name=\"CameraMode\">2</token>\n\t</Properties></Item>\n</roblox>\n";
        let properties = read_settings_text(xml).unwrap();
        assert_eq!(properties["CameraMode"].value, "2");
        assert!(!properties.contains_key("X"));
    }
}
