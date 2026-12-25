//! Android binary XML (AXML) manifest identity parsing: string-pool
//! decoding (UTF-8 and UTF-16) and the <manifest> element's
//! package/versionName/versionCode/split attributes. Rust port of
//! src/update/android_manifest.cc with identical bounds checks and
//! error strings. Malformed UTF-8 in pool strings is lossily decoded
//! (pool entries that matter are ASCII identifiers).

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

const STRING_POOL_CHUNK: u16 = 0x0001;
const XML_CHUNK: u16 = 0x0003;
const START_ELEMENT_CHUNK: u16 = 0x0102;
const UTF8_FLAG: u32 = 0x00000100;
const NO_INDEX: u32 = 0xffff_ffff;
const TYPE_STRING: u8 = 0x03;

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[derive(Clone, Copy, Default)]
struct Chunk {
    ty: u16,
    header_size: u16,
    size: u32,
}

fn read_chunk(bytes: &[u8], offset: usize) -> Option<Chunk> {
    let ty = u16_at(bytes, offset)?;
    let header_size = u16_at(bytes, offset.checked_add(2)?)?;
    let size = u32_at(bytes, offset.checked_add(4)?)?;
    if header_size < 8 || size < header_size as u32 {
        return None;
    }
    if offset > bytes.len() || size as usize > bytes.len() - offset {
        return None;
    }
    Some(Chunk { ty, header_size, size })
}

fn read_utf8_length(bytes: &[u8], offset: &mut usize) -> Option<usize> {
    let first = *bytes.get(*offset)?;
    *offset += 1;
    if first & 0x80 == 0 {
        return Some(first as usize);
    }
    let second = *bytes.get(*offset)?;
    *offset += 1;
    Some(((first as usize & 0x7f) << 8) | second as usize)
}

fn read_utf16_length(bytes: &[u8], offset: &mut usize) -> Option<usize> {
    let first = u16_at(bytes, *offset)? as usize;
    *offset += 2;
    if first & 0x8000 == 0 {
        return Some(first);
    }
    let second = u16_at(bytes, *offset)? as usize;
    *offset += 2;
    Some(((first & 0x7fff) << 16) | second)
}

fn append_utf8(point: u32, output: &mut String) {
    if point <= 0x7f {
        output.push(point as u8 as char);
    } else if point <= 0x7ff {
        output.push_bytes(&[0xc0 | (point >> 6) as u8, 0x80 | (point & 0x3f) as u8]);
    } else {
        output.push_bytes(&[
            0xe0 | (point >> 12) as u8,
            0x80 | ((point >> 6) & 0x3f) as u8,
            0x80 | (point & 0x3f) as u8,
        ]);
    }
}

trait PushBytes {
    fn push_bytes(&mut self, bytes: &[u8]);
}
impl PushBytes for String {
    fn push_bytes(&mut self, bytes: &[u8]) {
        self.push_str(&String::from_utf8_lossy(bytes));
    }
}

fn parse_string_pool(
    bytes: &[u8],
    chunk_offset: usize,
    chunk: &Chunk,
) -> Result<Vec<String>, String> {
    let pool_error = "Android string pool header is invalid".to_string();
    if chunk.header_size < 28 {
        return Err(pool_error);
    }
    let count = u32_at(bytes, chunk_offset + 8).ok_or_else(|| pool_error.clone())?;
    if count > 1_000_000 {
        return Err(pool_error);
    }
    let flags = u32_at(bytes, chunk_offset + 16).ok_or_else(|| pool_error.clone())?;
    let strings_start = u32_at(bytes, chunk_offset + 20).ok_or_else(|| pool_error.clone())?;
    if strings_start >= chunk.size
        || count as u64 * 4 > (chunk.size - chunk.header_size as u32) as u64
    {
        return Err(pool_error);
    }
    let utf8 = flags & UTF8_FLAG != 0;
    let mut strings = Vec::with_capacity(count as usize);
    for index in 0..count {
        let relative = u32_at(bytes, chunk_offset + chunk.header_size as usize + index as usize * 4)
            .ok_or_else(|| "Android string pool offset is invalid".to_string())?;
        if relative >= chunk.size - strings_start {
            return Err("Android string pool offset is invalid".to_string());
        }
        let storage_start = chunk_offset + strings_start as usize + relative as usize;
        let storage_end = chunk_offset + chunk.size as usize;
        let storage = &bytes[storage_start..storage_end];
        let mut cursor = 0usize;
        let mut value = String::new();
        if utf8 {
            let malformed = "Android UTF-8 string is malformed".to_string();
            let _character_length = read_utf8_length(storage, &mut cursor).ok_or(malformed.clone())?;
            let byte_length = read_utf8_length(storage, &mut cursor).ok_or(malformed.clone())?;
            if cursor > storage.len()
                || byte_length >= storage.len() - cursor
                || storage[cursor + byte_length] != 0
            {
                return Err(malformed);
            }
            value = String::from_utf8_lossy(&storage[cursor..cursor + byte_length]).to_string();
        } else {
            let malformed = "Android UTF-16 string is malformed".to_string();
            let character_length =
                read_utf16_length(storage, &mut cursor).ok_or(malformed.clone())?;
            if character_length > (storage.len() - cursor) / 2 {
                return Err(malformed);
            }
            for character in 0..character_length {
                let position = cursor + character * 2;
                let point = u16::from_le_bytes([storage[position], storage[position + 1]]);
                if (0xd800..=0xdfff).contains(&point) {
                    return Err(
                        "Android manifest contains unsupported UTF-16 surrogate".to_string(),
                    );
                }
                append_utf8(point as u32, &mut value);
            }
        }
        strings.push(value);
    }
    Ok(strings)
}

fn pool_string(pool: &[String], index: u32) -> Option<String> {
    if index == NO_INDEX {
        return None;
    }
    pool.get(index as usize).cloned()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManifestIdentity {
    pub package_name: String,
    pub version_name: String,
    pub split_name: String,
    pub version_code: u64,
    pub error: String,
}

pub fn parse_android_manifest(binary_xml: &[u8]) -> ManifestIdentity {
    let mut result = ManifestIdentity::default();
    let Some(xml) = read_chunk(binary_xml, 0) else {
        result.error = "AndroidManifest.xml is not valid binary XML".to_string();
        return result;
    };
    if xml.ty != XML_CHUNK || xml.size as usize != binary_xml.len() {
        result.error = "AndroidManifest.xml is not valid binary XML".to_string();
        return result;
    }
    let mut pool: Vec<String> = Vec::new();
    let mut has_pool = false;
    let mut offset = xml.header_size as usize;
    while offset < xml.size as usize {
        let Some(chunk) = read_chunk(binary_xml, offset) else {
            result.error = "AndroidManifest.xml contains an invalid chunk".to_string();
            return result;
        };
        if chunk.ty == STRING_POOL_CHUNK {
            if has_pool {
                result.error = "duplicate Android string pool".to_string();
                return result;
            }
            match parse_string_pool(binary_xml, offset, &chunk) {
                Ok(strings) => {
                    pool = strings;
                    has_pool = true;
                }
                Err(error) => {
                    result.error = error;
                    return result;
                }
            }
        } else if chunk.ty == START_ELEMENT_CHUNK && has_pool {
            let header_ok = chunk.header_size == 16 && chunk.size >= 36;
            let tag_index = u32_at(binary_xml, offset + 20);
            let attribute_start = u16_at(binary_xml, offset + 24);
            let attribute_size = u16_at(binary_xml, offset + 26);
            let attribute_count = u16_at(binary_xml, offset + 28);
            let (Some(tag_index), Some(attribute_start), Some(attribute_size), Some(attribute_count)) =
                (tag_index, attribute_start, attribute_size, attribute_count)
            else {
                result.error = "Android XML start element is malformed".to_string();
                return result;
            };
            if !header_ok || attribute_size < 20 {
                result.error = "Android XML start element is malformed".to_string();
                return result;
            }
            let tag = pool_string(&pool, tag_index);
            if tag.as_deref() != Some("manifest") {
                offset += chunk.size as usize;
                continue;
            }
            let attributes = offset + 16 + attribute_start as usize;
            let chunk_end = offset + chunk.size as usize;
            if attributes > chunk_end
                || (attribute_count as u64) * (attribute_size as u64)
                    > (chunk_end - attributes) as u64
            {
                result.error = "Android manifest attributes exceed their chunk".to_string();
                return result;
            }
            for index in 0..attribute_count {
                let attribute = attributes + index as usize * attribute_size as usize;
                let (Some(name_index), Some(raw_index), Some(typed_data)) = (
                    u32_at(binary_xml, attribute + 4),
                    u32_at(binary_xml, attribute + 8),
                    u32_at(binary_xml, attribute + 16),
                ) else {
                    result.error = "Android manifest attribute is truncated".to_string();
                    return result;
                };
                let Some(name) = pool_string(&pool, name_index) else {
                    continue;
                };
                let data_type = binary_xml.get(attribute + 15).copied().unwrap_or(0);
                let mut value = pool_string(&pool, raw_index);
                if value.is_none() && data_type == TYPE_STRING {
                    value = pool_string(&pool, typed_data);
                }
                match name.as_str() {
                    "package" => {
                        if let Some(v) = value {
                            result.package_name = v;
                        }
                    }
                    "versionName" => {
                        if let Some(v) = value {
                            result.version_name = v;
                        }
                    }
                    "split" => {
                        if let Some(v) = value {
                            result.split_name = v;
                        }
                    }
                    "versionCode" if (0x10..=0x1f).contains(&data_type) => {
                        result.version_code = typed_data as u64;
                    }
                    _ => {}
                }
            }
            if result.package_name.is_empty() || result.version_code == 0 {
                result.error = "Android manifest has no package or versionCode".to_string();
            }
            return result;
        }
        offset += chunk.size as usize;
    }
    result.error = "Android manifest element is missing".to_string();
    result
}

// -------------------------------------------------------------- C ABI --

#[no_mangle]
pub extern "C" fn melon_am_parse(data: *const u8, len: usize) -> *mut c_char {
    let bytes = if data.is_null() || len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    let identity = parse_android_manifest(bytes);
    let doc = serde_json::json!({
        "package_name": identity.package_name,
        "version_name": identity.version_name,
        "split_name": identity.split_name,
        "version_code": identity.version_code,
        "error": identity.error,
    });
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_am_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool_chunk_utf16(strings: &[&str]) -> Vec<u8> {
        let offsets_size = 4 * strings.len();
        let strings_start = 28 + offsets_size;
        let mut body: Vec<u8> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        for s in strings {
            offsets.push(body.len() as u32);
            let units: Vec<u16> = s.encode_utf16().collect();
            body.extend_from_slice(&((units.len() as u16).to_le_bytes()));
            for u in &units {
                body.extend_from_slice(&u.to_le_bytes());
            }
            body.extend_from_slice(&[0, 0]);
        }
        let size = strings_start + body.len();
        let mut out = Vec::new();
        out.extend_from_slice(&STRING_POOL_CHUNK.to_le_bytes());
        out.extend_from_slice(&28u16.to_le_bytes());
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // styles
        out.extend_from_slice(&0u32.to_le_bytes()); // flags: utf16
        out.extend_from_slice(&(strings_start as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // styles start
        for off in &offsets {
            out.extend_from_slice(&off.to_le_bytes());
        }
        out.extend_from_slice(&body);
        out
    }

    fn pool_chunk_utf8(strings: &[&str]) -> Vec<u8> {
        let offsets_size = 4 * strings.len();
        let strings_start = 28 + offsets_size;
        let mut body: Vec<u8> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        for s in strings {
            offsets.push(body.len() as u32);
            body.push(s.chars().count() as u8);
            body.push(s.len() as u8);
            body.extend_from_slice(s.as_bytes());
            body.push(0);
        }
        let size = strings_start + body.len();
        let mut out = Vec::new();
        out.extend_from_slice(&STRING_POOL_CHUNK.to_le_bytes());
        out.extend_from_slice(&28u16.to_le_bytes());
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        out.extend_from_slice(&(strings_start as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for off in &offsets {
            out.extend_from_slice(&off.to_le_bytes());
        }
        out.extend_from_slice(&body);
        out
    }

    fn start_element(tag_index: u32, attrs: &[(u32, u32, u32, u8, u32)]) -> Vec<u8> {
        // attrs: (name_index, raw_index, typed_placeholder, data_type, typed_data)
        let size = 36 + attrs.len() * 20;
        let mut out = Vec::new();
        out.extend_from_slice(&START_ELEMENT_CHUNK.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 8]); // line/comment
        out.extend_from_slice(&NO_INDEX.to_le_bytes()); // ns
        out.extend_from_slice(&tag_index.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // attribute_start
        out.extend_from_slice(&20u16.to_le_bytes()); // attribute_size
        out.extend_from_slice(&(attrs.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0u8; 6]); // id/class/style indices
        for (name_i, raw_i, _t, data_type, typed) in attrs {
            out.extend_from_slice(&NO_INDEX.to_le_bytes());
            out.extend_from_slice(&name_i.to_le_bytes());
            out.extend_from_slice(&raw_i.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // typed size
            out.push(0u8); // res0
            out.push(*data_type);
            out.extend_from_slice(&typed.to_le_bytes());
        }
        out
    }

    fn manifest_xml(pool: Vec<u8>, element: Vec<u8>) -> Vec<u8> {
        let chunks_len = pool.len() + element.len();
        let mut out = Vec::new();
        out.extend_from_slice(&XML_CHUNK.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&((8 + chunks_len) as u32).to_le_bytes());
        out.extend_from_slice(&pool);
        out.extend_from_slice(&element);
        out
    }

    #[test]
    fn parses_utf16_manifest() {
        // pool: 0=manifest, 1=package, 2=versionName, 3=versionCode, 4=split,
        //       5=com.roblox.client, 6=2.750.2046, 7=split-name
        let pool = pool_chunk_utf16(&[
            "manifest", "package", "versionName", "versionCode", "split",
            "com.roblox.client", "2.750.2046", "my-split",
        ]);
        let element = start_element(0, &[
            (1, 5, 0, 0x03, 0),
            (2, 6, 0, 0x03, 0),
            (3, NO_INDEX, 0, 0x10, 25104),
            (4, 7, 0, 0x03, 0),
        ]);
        let xml = manifest_xml(pool, element);
        let r = parse_android_manifest(&xml);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.package_name, "com.roblox.client");
        assert_eq!(r.version_name, "2.750.2046");
        assert_eq!(r.version_code, 25104);
        assert_eq!(r.split_name, "my-split");
    }

    #[test]
    fn parses_utf8_manifest() {
        let pool = pool_chunk_utf8(&[
            "manifest", "package", "versionName", "versionCode",
            "com.roblox.client", "1.0",
        ]);
        let element = start_element(0, &[
            (1, 4, 0, 0x03, 0),
            (2, 5, 0, 0x03, 0),
            (3, NO_INDEX, 0, 0x11, 42),
        ]);
        let xml = manifest_xml(pool, element);
        let r = parse_android_manifest(&xml);
        assert!(r.error.is_empty(), "{}", r.error);
        assert_eq!(r.package_name, "com.roblox.client");
        assert_eq!(r.version_code, 42);
    }

    #[test]
    fn typed_string_fallback_for_raw() {
        // raw_index = NO_INDEX but typed_data points at a string (type 0x03).
        let pool = pool_chunk_utf16(&["manifest", "package", "com.x"]);
        let element = start_element(0, &[(1, NO_INDEX, 0, 0x03, 2)]);
        // versionCode intentionally absent -> identity error, package filled.
        let xml = manifest_xml(pool, element);
        let r = parse_android_manifest(&xml);
        assert_eq!(r.package_name, "com.x");
        assert_eq!(r.error, "Android manifest has no package or versionCode");
    }

    #[test]
    fn malformed_cases() {
        // Bad chunk type.
        assert_eq!(parse_android_manifest(b"junk").error, "AndroidManifest.xml is not valid binary XML");
        assert_eq!(parse_android_manifest(&[]).error, "AndroidManifest.xml is not valid binary XML");
        // Valid pool but no manifest element.
        let xml = manifest_xml(pool_chunk_utf16(&["other"]), start_element(0, &[]));
        assert_eq!(parse_android_manifest(&xml).error, "Android manifest element is missing");
        // Truncated chunk inside valid header.
        let mut xml = manifest_xml(pool_chunk_utf16(&["manifest"]), vec![]);
        xml[12] = 0xff; // corrupt pool chunk size low byte -> oversized chunk
        let r = parse_android_manifest(&xml);
        assert!(r.error.starts_with("Android string pool") || r.error.starts_with("AndroidManifest.xml contains"), "{}", r.error);
        // Duplicate pools.
        let pool = pool_chunk_utf16(&["manifest"]);
        let mut xml = Vec::new();
        let total = 8 + pool.len() * 2;
        xml.extend_from_slice(&XML_CHUNK.to_le_bytes());
        xml.extend_from_slice(&8u16.to_le_bytes());
        xml.extend_from_slice(&(total as u32).to_le_bytes());
        xml.extend_from_slice(&pool);
        xml.extend_from_slice(&pool);
        assert_eq!(parse_android_manifest(&xml).error, "duplicate Android string pool");
    }

    #[test]
    fn surrogate_rejected() {
        // Hand-build a pool whose single string holds a lone surrogate.
        let mut body: Vec<u8> = Vec::new();
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&0xd800u16.to_le_bytes());
        body.extend_from_slice(&[0, 0]);
        let strings_start = 28 + 4;
        let size = strings_start + body.len();
        let mut pool = Vec::new();
        pool.extend_from_slice(&STRING_POOL_CHUNK.to_le_bytes());
        pool.extend_from_slice(&28u16.to_le_bytes());
        pool.extend_from_slice(&(size as u32).to_le_bytes());
        pool.extend_from_slice(&1u32.to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes());
        pool.extend_from_slice(&(strings_start as u32).to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes());
        pool.extend_from_slice(&body);
        let xml = manifest_xml(pool, vec![]);
        assert_eq!(
            parse_android_manifest(&xml).error,
            "Android manifest contains unsupported UTF-16 surrogate"
        );
    }
}
