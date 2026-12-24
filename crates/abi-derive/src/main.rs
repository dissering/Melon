//! Build a HostAbi profile for one approved payload without running it.
//!
//! The reference sidecar must match the reference ELF digest. The resulting
//! manifest is meant for an updater probation run; it does not mark the payload as
//! supported.
//!
//! This is a faithful Rust port of `scripts/derive_roblox_host_abi_profile.py`:
//! same argv, same validation order and messages, same JSON output encoding.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use capstone::prelude::*;
use capstone::InsnGroupType;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

type AResult<T> = Result<T, String>;

fn aerr<T>(msg: impl Into<String>) -> AResult<T> {
    Err(msg.into())
}

const MAX_ELF_BYTES: u64 = 512 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 1024 * 1024;
const MAX_RELOCATIONS: i128 = 4 * 1024 * 1024;
const MAX_INIT_ARRAY_ENTRIES: u64 = 64 * 1024;
const SHA256_CHUNK_BYTES: usize = 1024 * 1024;
const REGISTRY_INITIALIZER_MAX_BYTES: u64 = 0x1000;

const ELF_CLASS_64: u8 = 2;
const ELF_DATA_LITTLE_ENDIAN: u8 = 1;
const ELF_VERSION_CURRENT: u8 = 1;
const ELF_TYPE_SHARED_OBJECT: u16 = 3;
const ELF_MACHINE_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_GNU_RELRO: u32 = 0x6474_e552;
const PF_EXECUTE: u32 = 1;
const PF_WRITE: u32 = 2;
const PF_READ: u32 = 4;
const SHF_WRITE: u64 = 1;
const SHF_ALLOC: u64 = 2;
const SHF_EXECINSTR: u64 = 4;
const SHT_PROGBITS: u32 = 1;
const SHT_STRTAB: u32 = 3;
const SHT_NOTE: u32 = 7;
const SHT_DYNSYM: u32 = 11;
const SHT_INIT_ARRAY: u32 = 14;
const SHT_ANDROID_RELA: u32 = 0x6000_0002;
const SHT_NOBITS: u32 = 8;
const R_X86_64_RELATIVE: u64 = 8;

const APS2_GROUPED_BY_INFO: i128 = 1;
const APS2_GROUPED_BY_OFFSET_DELTA: i128 = 2;
const APS2_GROUPED_BY_ADDEND: i128 = 4;
const APS2_GROUP_HAS_ADDEND: i128 = 8;

const REQUIRED_EXPORTS: [&str; 7] = [
    "JNI_OnLoad",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeGameGlobalInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeUpdateAdapterInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2InitWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeStartLuaAppDM",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2StartAppWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeCallMessagesFromMainThread",
];

const PRIMARY_TOOLCHAIN_MARKERS: [&[u8]; 2] = [
    b"Android (13624864, +pgo, +bolt, +lto, +mlgo, based on r530567e) clang version 19.0.1",
    b"Linker: LLD 19.0.1",
];

// The native replay starts at this init-array index on x86_64.
const LEADING_CONSTRUCTOR_BEGIN: usize = 2;
// The process-load constructor, the JNI singleton initializer and two wiring
// entries. A release may put them in any order.
const LEADING_CONSTRUCTOR_COUNT: usize = 4;
// A release may also add constructors among them, such as 2.746's allocator
// tracking keys. Those run like any later constructor.
const LEADING_CONSTRUCTOR_WINDOW: usize = LEADING_CONSTRUCTOR_COUNT + 2;

// ---------------------------------------------------------------------------
// Path helpers mirroring pathlib's lexical behaviour for the messages and
// comparisons the Python script makes.
// ---------------------------------------------------------------------------

/// `str(Path(p))` for a POSIX path: collapses redundant separators and `.`
/// components (keeping a leading `//`), and maps the empty path to `.`.
fn py_path(path: &Path) -> String {
    let raw = path.to_string_lossy().into_owned();
    py_path_str(&raw)
}

fn py_path_str(raw: &str) -> String {
    if raw.is_empty() {
        return ".".to_string();
    }
    let double_slash = raw.starts_with("//") && !raw.starts_with("///");
    let absolute = raw.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return if absolute { "/".to_string() } else { ".".to_string() };
    }
    let joined = parts.join("/");
    if double_slash {
        format!("//{joined}")
    } else if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// `Path(p).parent` as a PathBuf (`.` for a bare filename, `/` for `/`).
fn python_parent(path: &Path) -> PathBuf {
    let s = py_path(path);
    if s == "/" || s == "//" {
        return PathBuf::from("/");
    }
    match s.rfind('/') {
        None => PathBuf::from("."),
        Some(0) => PathBuf::from("/"),
        Some(idx) => PathBuf::from(&s[..idx]),
    }
}

/// `Path(p).parent.name`.
fn python_parent_name(path: &Path) -> String {
    let parent = py_path(&python_parent(path));
    if parent == "/" || parent == "." {
        return String::new();
    }
    parent
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// `Path(p).name`.
fn python_name(path: &Path) -> String {
    let s = py_path(path);
    if s == "/" || s == "." {
        return String::new();
    }
    s.rsplit('/').next().unwrap_or("").to_string()
}

/// `Path.resolve()` with `strict=False`: canonicalises the longest existing
/// prefix (resolving symlinks there) and appends the remainder lexically.
fn resolve_path(path: &Path) -> PathBuf {
    let absolute: PathBuf = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    // Find the longest existing ancestor.
    let mut ancestor: &Path = &absolute;
    loop {
        if ancestor.exists() {
            break;
        }
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => break,
        }
    }
    let base = fs::canonicalize(ancestor).unwrap_or_else(|_| ancestor.to_path_buf());
    let rest = match absolute.strip_prefix(ancestor) {
        Ok(rest) => rest.to_path_buf(),
        Err(_) => PathBuf::new(),
    };
    let mut out = base;
    for component in rest.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pattern helpers (the Python module's compiled regexes).
// ---------------------------------------------------------------------------

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_elf_build_id(s: &str) -> bool {
    is_lower_hex(s, 40)
}

fn is_sha256_hex(s: &str) -> bool {
    is_lower_hex(s, 64)
}

fn is_payload_id(s: &str) -> bool {
    // ^[1-9][0-9]*-[0-9a-f]{40}$
    let Some(dash) = s.find('-') else {
        return false;
    };
    let (code, build) = s.split_at(dash);
    let build = &build[1..];
    let valid_code = !code.is_empty()
        && code.as_bytes()[0] != b'0'
        && code.bytes().all(|b| b.is_ascii_digit())
        && !code.is_empty();
    valid_code && is_elf_build_id(build)
}

fn parse_rva(value: &Value, description: &str) -> AResult<u64> {
    let Some(s) = value.as_str() else {
        return aerr(format!(
            "{description} must be a canonical nonzero hex RVA"
        ));
    };
    // ^0x[1-9a-f][0-9a-f]*$
    let valid = s.len() >= 3
        && s.starts_with("0x")
        && {
            let first = s.as_bytes()[2];
            (b'1'..=b'9').contains(&first) || (b'a'..=b'f').contains(&first)
        }
        && s.as_bytes()[3..]
            .iter()
            .all(|&b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid {
        return aerr(format!(
            "{description} must be a canonical nonzero hex RVA"
        ));
    }
    let mut result: u128 = 0;
    for digit in s[2..].chars() {
        let d = digit.to_digit(16).unwrap_or(0) as u128;
        result = result
            .checked_mul(16)
            .and_then(|r| r.checked_add(d))
            .unwrap_or(u128::MAX);
    }
    Ok(if result > u64::MAX as u128 {
        u64::MAX
    } else {
        result as u64
    })
}

fn format_rva(value: u64) -> AResult<String> {
    if value == 0 {
        return aerr("cannot encode a zero or negative RVA");
    }
    Ok(format!("0x{value:x}"))
}

// ---------------------------------------------------------------------------
// JSON helpers.
// ---------------------------------------------------------------------------

fn jnull() -> &'static Value {
    static NULL: Value = Value::Null;
    &NULL
}

fn jget_or<'a>(value: Option<&'a Value>) -> &'a Value {
    match value {
        Some(v) => v,
        None => jnull(),
    }
}

fn jget<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value.as_object() {
        Some(map) => jget_or(map.get(key)),
        None => jnull(),
    }
}

fn jkeys(value: &Value) -> BTreeSet<String> {
    match value.as_object() {
        Some(map) => map.keys().cloned().collect(),
        None => BTreeSet::new(),
    }
}

/// Python `value == 1` for JSON-decoded values (True == 1, 1.0 == 1).
fn j_eq_one(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => {
            n.as_i64() == Some(1) || n.as_u64() == Some(1) || n.as_f64() == Some(1.0)
        }
        _ => false,
    }
}

/// Python `isinstance(value, int) and not isinstance(value, bool)`.
fn j_int(value: &Value) -> Option<i128> {
    let n = value.as_number()?;
    if let Some(i) = n.as_i64() {
        Some(i as i128)
    } else if let Some(u) = n.as_u64() {
        Some(u as i128)
    } else {
        None
    }
}

fn j_int_value(value: i128) -> Value {
    if value >= i64::MIN as i128 && value <= i64::MAX as i128 {
        Value::from(value as i64)
    } else {
        Value::from(value as u64)
    }
}

fn require_exact_keys(value: &Value, expected: &[&str], description: &str) -> AResult<()> {
    let expected_set: BTreeSet<String> = expected.iter().map(|s| s.to_string()).collect();
    if !value.is_object() || jkeys(value) != expected_set {
        return aerr(format!("{description} has unknown or missing fields"));
    }
    Ok(())
}

fn require_positive_integer(value: &Value, description: &str) -> AResult<i128> {
    match j_int(value) {
        Some(v) if v > 0 => Ok(v),
        _ => aerr(format!("{description} must be a positive integer")),
    }
}

fn read_json_object(path: &Path, description: &str) -> AResult<Value> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| format!("cannot stat {description}: {}", py_path(path)))?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() || !file_type.is_file() {
        return aerr(format!("{description} must be a regular non-symlink"));
    }
    if metadata.len() == 0 || metadata.len() > MAX_JSON_BYTES {
        return aerr(format!("{description} has an invalid size"));
    }
    let contents = fs::read(path).map_err(|_| format!("cannot parse {description}"))?;
    let value: Value =
        serde_json::from_slice(&contents).map_err(|_| format!("cannot parse {description}"))?;
    // Match Python's strict UTF-8 decoding of the text (`read_text`).
    if value.is_object() {
        Ok(value)
    } else {
        aerr(format!("{description} must contain one JSON object"))
    }
}

fn validated_ranges(
    value: &Value,
    description: &str,
    count: i128,
) -> AResult<Vec<(i128, i128)>> {
    let Some(items) = value.as_array() else {
        return aerr(format!("{description} must contain constructor ranges"));
    };
    if items.is_empty() {
        return aerr(format!("{description} must contain constructor ranges"));
    }
    let mut previous_end: i128 = 0;
    let mut result = Vec::new();
    for item in items {
        if !item.is_object() {
            return aerr(format!("{description} contains a non-object range"));
        }
        require_exact_keys(item, &["begin", "end_exclusive"], description)?;
        let begin = j_int(jget(item, "begin"));
        let end = j_int(jget(item, "end_exclusive"));
        let (Some(begin), Some(end)) = (begin, end) else {
            return aerr(format!("{description} contains an invalid range"));
        };
        if begin < 0 || begin >= end || end > count || begin < previous_end {
            return aerr(format!("{description} contains an invalid range"));
        }
        previous_end = end;
        result.push((begin, end));
    }
    Ok(result)
}

fn ranges_to_json(ranges: &[(i128, i128)]) -> Value {
    Value::Array(
        ranges
            .iter()
            .map(|(begin, end)| {
                let mut map = Map::new();
                map.insert("begin".to_string(), j_int_value(*begin));
                map.insert("end_exclusive".to_string(), j_int_value(*end));
                Value::Object(map)
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// ELF image.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Segment {
    offset: u64,
    virtual_address: u64,
    file_size: u64,
    memory_size: u64,
    flags: u32,
}

impl Segment {
    fn contains_memory(&self, rva: u64, size: u64) -> bool {
        let rva = rva as u128;
        let size = size as u128;
        rva >= self.virtual_address as u128
            && rva + size <= self.virtual_address as u128 + self.memory_size as u128
    }

    fn contains_file_data(&self, rva: u64, size: u64) -> bool {
        let rva = rva as u128;
        let size = size as u128;
        rva >= self.virtual_address as u128
            && rva + size <= self.virtual_address as u128 + self.file_size as u128
    }
}

#[derive(Clone, Debug)]
struct Section {
    #[allow(dead_code)]
    index: usize,
    name: String,
    section_type: u32,
    flags: u64,
    address: u64,
    offset: u64,
    size: u64,
    link: u32,
    entry_size: u64,
}

#[derive(Clone, Debug)]
struct Relocation {
    offset: u64,
    info: u64,
    addend: u64,
}

struct ElfImage {
    data: Vec<u8>,
    file_size: u64,
    sha256: String,
    sections: HashMap<String, Section>,
    sections_by_index: Vec<Section>,
    segments: Vec<Segment>,
    relro_ranges: Vec<(u64, u64)>,
    build_id: String,
}

fn le_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([
        data.get(offset).copied().unwrap_or(0),
        data.get(offset + 1).copied().unwrap_or(0),
    ])
}

fn le_u32(data: &[u8], offset: usize) -> u32 {
    let mut b = [0u8; 4];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = data.get(offset + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(b)
}

fn le_u64(data: &[u8], offset: usize) -> u64 {
    let mut b = [0u8; 8];
    for (i, byte) in b.iter_mut().enumerate() {
        *byte = data.get(offset + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(b)
}

impl ElfImage {
    fn open(path: &Path) -> AResult<ElfImage> {
        let metadata = fs::symlink_metadata(path)
            .map_err(|_| format!("cannot stat ELF file: {}", py_path(path)))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() || !file_type.is_file() {
            return aerr(format!(
                "ELF input must be a regular non-symlink: {}",
                py_path(path)
            ));
        }
        if metadata.len() < 64 || metadata.len() > MAX_ELF_BYTES {
            return aerr(format!(
                "ELF input has an invalid size: {}",
                py_path(path)
            ));
        }
        let data =
            fs::read(path).map_err(|_| format!("cannot parse ELF file: {}", py_path(path)))?;
        // Hash in the same chunk size as the Python implementation.
        let mut hasher = Sha256::new();
        for chunk in data.chunks(SHA256_CHUNK_BYTES) {
            hasher.update(chunk);
        }
        let digest = hasher.finalize();
        let mut sha256 = String::with_capacity(64);
        for byte in digest.iter() {
            sha256.push_str(&format!("{byte:02x}"));
        }
        let file_size = data.len() as u64;
        let mut image = ElfImage {
            data,
            file_size,
            sha256,
            sections: HashMap::new(),
            sections_by_index: Vec::new(),
            segments: Vec::new(),
            relro_ranges: Vec::new(),
            build_id: String::new(),
        };
        image.parse()?;
        Ok(image)
    }

    fn checked_range(&self, offset: u128, size: u128, description: &str) -> AResult<()> {
        if offset + size > self.file_size as u128 {
            // Python also rejects negative offset/size; our callers pass
            // unsigned values, and offset+size overflow is handled by u128.
            return aerr(format!("ELF {description} exceeds file bounds"));
        }
        Ok(())
    }

    fn bytes_at(&self, offset: u64, size: u64, description: &str) -> AResult<&[u8]> {
        self.checked_range(offset as u128, size as u128, description)?;
        let start = offset as usize;
        let end = start.saturating_add(size as usize);
        match self.data.get(start..end) {
            Some(bytes) => Ok(bytes),
            None => aerr(format!("ELF {description} exceeds file bounds")),
        }
    }

    fn section_bytes<'a>(&'a self, section: &Section) -> AResult<&'a [u8]> {
        self.bytes_at(section.offset, section.size, &format!("section {}", section.name))
    }

    fn section(&self, name: &str) -> &Section {
        // Callers only use sections validated during parsing.
        self.sections
            .get(name)
            .expect("required ELF section missing")
    }

    fn parse(&mut self) -> AResult<()> {
        let data = &self.data;
        let identification = &data[0..16];
        let e_type = le_u16(data, 16);
        let e_machine = le_u16(data, 18);
        let e_version = le_u32(data, 20);
        if identification[0..4] != *b"\x7fELF"
            || identification[4] != ELF_CLASS_64
            || identification[5] != ELF_DATA_LITTLE_ENDIAN
            || identification[6] != ELF_VERSION_CURRENT
            || e_type != ELF_TYPE_SHARED_OBJECT
            || e_machine != ELF_MACHINE_X86_64
            || e_version != ELF_VERSION_CURRENT as u32
        {
            return aerr("candidate must be a little-endian x86-64 ET_DYN ELF");
        }

        let program_offset = le_u64(data, 32);
        let section_offset = le_u64(data, 40);
        let program_entry_size = le_u16(data, 54) as u64;
        let program_count = le_u16(data, 56) as u64;
        let section_entry_size = le_u16(data, 58) as u64;
        let section_count = le_u16(data, 60) as u64;
        let section_names_index = le_u16(data, 62) as u64;
        if program_entry_size != 56
            || section_entry_size != 64
            || program_count == 0
            || section_count == 0
            || section_names_index == 0
            || section_names_index >= section_count
        {
            return aerr("ELF header tables use an unsupported layout");
        }
        self.checked_range(
            program_offset as u128,
            program_count as u128 * program_entry_size as u128,
            "program headers",
        )?;
        self.checked_range(
            section_offset as u128,
            section_count as u128 * section_entry_size as u128,
            "section headers",
        )?;

        let mut segments = Vec::new();
        let mut relro_ranges = Vec::new();
        for index in 0..program_count {
            let base = (program_offset + index * program_entry_size) as usize;
            let p_type = le_u32(data, base);
            let p_flags = le_u32(data, base + 4);
            let p_offset = le_u64(data, base + 8);
            let p_vaddr = le_u64(data, base + 16);
            let p_filesz = le_u64(data, base + 32);
            let p_memsz = le_u64(data, base + 40);
            if p_type == PT_GNU_RELRO {
                if p_memsz == 0 {
                    return aerr("ELF PT_GNU_RELRO range is empty");
                }
                relro_ranges.push((p_vaddr, p_memsz));
            }
            if p_type != PT_LOAD {
                continue;
            }
            let segment = Segment {
                offset: p_offset,
                virtual_address: p_vaddr,
                file_size: p_filesz,
                memory_size: p_memsz,
                flags: p_flags,
            };
            self.checked_range(
                segment.offset as u128,
                segment.file_size as u128,
                "PT_LOAD data",
            )?;
            if segment.file_size > segment.memory_size {
                return aerr("ELF PT_LOAD file size exceeds memory size");
            }
            segments.push(segment);
        }
        if segments.is_empty() {
            return aerr("ELF has no PT_LOAD segments");
        }
        self.segments = segments;
        self.relro_ranges = relro_ranges;

        #[allow(clippy::too_many_arguments)]
        struct RawSection {
            name_offset: u32,
            section_type: u32,
            flags: u64,
            address: u64,
            offset: u64,
            size: u64,
            link: u32,
            entry_size: u64,
        }
        let mut raw_sections = Vec::new();
        for index in 0..section_count {
            let base = (section_offset + index * section_entry_size) as usize;
            raw_sections.push(RawSection {
                name_offset: le_u32(data, base),
                section_type: le_u32(data, base + 4),
                flags: le_u64(data, base + 8),
                address: le_u64(data, base + 16),
                offset: le_u64(data, base + 24),
                size: le_u64(data, base + 32),
                link: le_u32(data, base + 40),
                entry_size: le_u64(data, base + 56),
            });
        }
        let names_header = &raw_sections[section_names_index as usize];
        self.checked_range(
            names_header.offset as u128,
            names_header.size as u128,
            "section-name table",
        )?;
        let names_start = names_header.offset as usize;
        let names_end = names_start.saturating_add(names_header.size as usize);
        let names: &[u8] = data.get(names_start..names_end).unwrap_or(&[]);

        let mut parsed_sections = Vec::new();
        let mut by_name: HashMap<String, Section> = HashMap::new();
        for (index, values) in raw_sections.iter().enumerate() {
            let name_offset = values.name_offset as usize;
            if name_offset >= names.len() {
                return aerr("ELF section name exceeds string table");
            }
            let Some(rel_end) = names[name_offset..].iter().position(|&b| b == 0) else {
                return aerr("ELF section name is not terminated");
            };
            let name_bytes = &names[name_offset..name_offset + rel_end];
            if !name_bytes.iter().all(|b| b.is_ascii()) {
                return aerr("ELF section name is not ASCII");
            }
            let name: String = name_bytes.iter().map(|&b| b as char).collect();
            let section = Section {
                index,
                name: name.clone(),
                section_type: values.section_type,
                flags: values.flags,
                address: values.address,
                offset: values.offset,
                size: values.size,
                link: values.link,
                entry_size: values.entry_size,
            };
            if section.section_type != SHT_NOBITS {
                self.checked_range(
                    section.offset as u128,
                    section.size as u128,
                    &format!("section {name}"),
                )?;
            }
            if !name.is_empty() && by_name.contains_key(&name) {
                return aerr(format!("ELF contains duplicate section {name}"));
            }
            if !name.is_empty() {
                by_name.insert(name, section.clone());
            }
            parsed_sections.push(section);
        }
        self.sections = by_name;
        self.sections_by_index = parsed_sections;

        self.validate_required_sections()?;
        self.build_id = self.read_build_id()?;
        Ok(())
    }

    fn require_section(&self, name: &str, section_type: u32, required_flags: u64) -> AResult<()> {
        let Some(section) = self.sections.get(name) else {
            return aerr(format!("ELF is missing required {name} section"));
        };
        if section.section_type != section_type {
            return aerr(format!("ELF is missing required {name} section"));
        }
        if section.flags & required_flags != required_flags {
            return aerr(format!("ELF {name} section has invalid flags"));
        }
        Ok(())
    }

    fn validate_required_sections(&self) -> AResult<()> {
        self.require_section(".text", SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR)?;
        let text = self.section(".text").clone();
        if text.flags & SHF_WRITE != 0 {
            return aerr("ELF .text section is writable");
        }
        self.require_section(".init_array", SHT_INIT_ARRAY, SHF_ALLOC | SHF_WRITE)?;
        let init_array = self.section(".init_array").clone();
        if init_array.flags & SHF_EXECINSTR != 0
            || (init_array.entry_size != 0 && init_array.entry_size != 8)
        {
            return aerr("ELF .init_array section has invalid flags or stride");
        }
        if init_array.size == 0
            || init_array.size % 8 != 0
            || init_array.size / 8 > MAX_INIT_ARRAY_ENTRIES
        {
            return aerr("ELF .init_array size is invalid");
        }
        self.require_section(".rela.dyn", SHT_ANDROID_RELA, SHF_ALLOC)?;
        self.require_section(".dynsym", SHT_DYNSYM, SHF_ALLOC)?;
        let dynsym = self.section(".dynsym").clone();
        self.require_section(".dynstr", SHT_STRTAB, SHF_ALLOC)?;
        self.require_section(".note.gnu.build-id", SHT_NOTE, SHF_ALLOC)?;
        self.require_section(".comment", SHT_PROGBITS, 0)?;
        if dynsym.entry_size != 24 {
            return aerr("ELF .dynsym entry size is invalid");
        }
        self.require_code_rva(text.address, text.size)?;
        self.require_writable_rva(init_array.address, init_array.size)?;
        Ok(())
    }

    fn read_build_id(&self) -> AResult<String> {
        let section = self.section(".note.gnu.build-id").clone();
        let encoded = self.section_bytes(&section)?;
        let mut offset: usize = 0;
        let mut matches: Vec<&[u8]> = Vec::new();
        while offset < encoded.len() {
            if encoded.len() - offset < 12 {
                return aerr("GNU Build ID note is truncated");
            }
            let name_size = le_u32(encoded, offset) as usize;
            let descriptor_size = le_u32(encoded, offset + 4) as usize;
            let note_type = le_u32(encoded, offset + 8);
            offset += 12;
            let name_end = offset.saturating_add(name_size);
            let descriptor_offset = (name_end + 3) & !3;
            let descriptor_end = descriptor_offset.saturating_add(descriptor_size);
            let next_note = (descriptor_end + 3) & !3;
            if name_end > encoded.len() || next_note > encoded.len() {
                return aerr("GNU Build ID note exceeds section bounds");
            }
            let name = &encoded[offset..name_end];
            let descriptor = &encoded[descriptor_offset..descriptor_end];
            if name == b"GNU\0" && note_type == 3 {
                matches.push(descriptor);
            }
            offset = next_note;
        }
        if matches.len() != 1 || matches[0].len() != 20 {
            return aerr("ELF must contain one 20-byte GNU Build ID");
        }
        let mut hex = String::with_capacity(40);
        for byte in matches[0] {
            hex.push_str(&format!("{byte:02x}"));
        }
        Ok(hex)
    }

    fn segment_for_rva(&self, rva: u64, size: u64) -> Option<&Segment> {
        let mut found: Option<&Segment> = None;
        for segment in &self.segments {
            if segment.contains_memory(rva, size) {
                if found.is_some() {
                    return None;
                }
                found = Some(segment);
            }
        }
        found
    }

    fn require_code_rva(&self, rva: u64, size: u64) -> AResult<()> {
        let segment = self.segment_for_rva(rva, size);
        let ok = match segment {
            Some(seg) => {
                seg.flags & (PF_READ | PF_EXECUTE) == (PF_READ | PF_EXECUTE)
                    && seg.flags & PF_WRITE == 0
                    && seg.contains_file_data(rva, size)
            }
            None => false,
        };
        if !ok {
            return aerr(format!("RVA 0x{rva:x} is not in a read/execute segment"));
        }
        Ok(())
    }

    fn require_writable_rva(&self, rva: u64, size: u64) -> AResult<()> {
        let segment = self.segment_for_rva(rva, size);
        let ok = match segment {
            Some(seg) => {
                seg.flags & (PF_READ | PF_WRITE) == (PF_READ | PF_WRITE)
                    && seg.flags & PF_EXECUTE == 0
            }
            None => false,
        };
        if !ok {
            return aerr(format!(
                "RVA 0x{rva:x} is not in a non-executable RW segment"
            ));
        }
        Ok(())
    }

    fn require_relro_rva(&self, rva: u64, size: u64) -> AResult<()> {
        let mut count = 0usize;
        for (begin, length) in &self.relro_ranges {
            let rva128 = rva as u128;
            if rva128 >= *begin as u128
                && rva128 + size as u128 <= *begin as u128 + *length as u128
            {
                count += 1;
            }
        }
        if count != 1 {
            return aerr(format!(
                "RVA 0x{rva:x} is not in a unique PT_GNU_RELRO range"
            ));
        }
        Ok(())
    }

    fn rva_to_offset(&self, rva: u64, size: u64) -> AResult<u64> {
        let mut found: Option<&Segment> = None;
        for segment in &self.segments {
            if segment.contains_file_data(rva, size) {
                if found.is_some() {
                    return aerr(format!("RVA 0x{rva:x} has no unique file mapping"));
                }
                found = Some(segment);
            }
        }
        let Some(segment) = found else {
            return aerr(format!("RVA 0x{rva:x} has no unique file mapping"));
        };
        let offset = segment
            .offset
            .checked_add(rva.wrapping_sub(segment.virtual_address))
            .unwrap_or(u64::MAX);
        // The segment contains the RVA's file data, so this cannot underflow
        // for a well-formed segment; keep the checked range as the guard.
        let offset = if rva >= segment.virtual_address {
            segment.offset + (rva - segment.virtual_address)
        } else {
            offset
        };
        self.checked_range(offset as u128, size as u128, "RVA mapping")?;
        Ok(offset)
    }

    fn validate_toolchain(&self) -> AResult<()> {
        let comment = self.section_bytes(&self.section(".comment").clone())?;
        for marker in PRIMARY_TOOLCHAIN_MARKERS {
            if !contains_subslice(comment, marker) {
                return aerr(
                    "ELF compiler/linker family differs from the approved reference",
                );
            }
        }
        Ok(())
    }

    fn exported_functions(&self) -> AResult<HashMap<String, u64>> {
        let dynsym = self.section(".dynsym").clone();
        if dynsym.link as usize >= self.sections_by_index.len() {
            return aerr("ELF .dynsym has an invalid string-table link");
        }
        let dynstr = self.sections_by_index[dynsym.link as usize].clone();
        if dynstr.name != ".dynstr" || dynstr.section_type != SHT_STRTAB {
            return aerr("ELF .dynsym does not reference .dynstr");
        }
        let strings = self.section_bytes(&dynstr)?.to_vec();
        let symbols = self.section_bytes(&dynsym)?.to_vec();
        if symbols.len() % 24 != 0 {
            return aerr("ELF .dynsym has a truncated entry");
        }
        let mut result: HashMap<String, u64> = HashMap::new();
        for offset in (0..symbols.len()).step_by(24) {
            let name_offset = le_u32(&symbols, offset) as usize;
            let info = symbols[offset + 4];
            let section_index = le_u16(&symbols, offset + 6);
            let value = le_u64(&symbols, offset + 8);
            let size = le_u64(&symbols, offset + 16);
            if name_offset >= strings.len() {
                return aerr("ELF dynamic symbol name exceeds .dynstr");
            }
            let Some(rel_end) = strings[name_offset..].iter().position(|&b| b == 0) else {
                return aerr("ELF dynamic symbol name is not terminated");
            };
            let symbol_type = info & 0x0f;
            let symbol_binding = info >> 4;
            if symbol_type != 2 || (symbol_binding != 1 && symbol_binding != 2) || section_index == 0
            {
                continue;
            }
            let name_bytes = &strings[name_offset..name_offset + rel_end];
            if !name_bytes.iter().all(|b| b.is_ascii()) {
                return aerr("ELF dynamic symbol name is not ASCII");
            }
            let name: String = name_bytes.iter().map(|&b| b as char).collect();
            if name.is_empty() {
                continue;
            }
            self.require_code_rva(value, 1.max(size.min(16)))?;
            if let Some(existing) = result.get(&name) {
                if *existing != value {
                    return aerr(format!("ELF contains ambiguous export {name}"));
                }
            }
            result.insert(name, value);
        }
        Ok(result)
    }

    fn init_array_relocations(&self) -> AResult<Vec<u64>> {
        let init_array = self.section(".init_array").clone();
        let rela = self.section_bytes(&self.section(".rela.dyn").clone())?.to_vec();
        let mut decoder = Aps2Iter::new(&rela);
        let mut selected: HashMap<usize, u64> = HashMap::new();
        let end = init_array.address + init_array.size;
        while let Some(relocation) = decoder.next_rel()? {
            if relocation.offset < init_array.address || relocation.offset >= end {
                continue;
            }
            if relocation.offset % 8 != 0
                || relocation.info & 0xffff_ffff != R_X86_64_RELATIVE
                || relocation.info >> 32 != 0
            {
                return aerr(".init_array contains a non-relative relocation");
            }
            let index = ((relocation.offset - init_array.address) / 8) as usize;
            if selected.contains_key(&index) {
                return aerr(".init_array relocation is duplicated");
            }
            self.require_code_rva(relocation.addend, 1)?;
            selected.insert(index, relocation.addend);
        }
        let count = (init_array.size / 8) as usize;
        if selected.len() != count || (0..count).any(|i| !selected.contains_key(&i)) {
            return aerr(".init_array is not fully covered by APS2 relocations");
        }
        Ok((0..count).map(|i| selected[&i]).collect())
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, needle, 0, haystack.len()).is_some()
}

fn find_subslice(haystack: &[u8], needle: &[u8], start: usize, end: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(start.min(end));
    }
    if end > haystack.len() || start > end || needle.len() > end - start {
        return None;
    }
    haystack[start..end]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|pos| pos + start)
}

// ---------------------------------------------------------------------------
// APS2 relocations.
// ---------------------------------------------------------------------------

struct Sleb128Reader<'a> {
    encoded: &'a [u8],
    position: usize,
}

impl<'a> Sleb128Reader<'a> {
    fn new(encoded: &'a [u8]) -> Sleb128Reader<'a> {
        Sleb128Reader {
            encoded,
            position: 0,
        }
    }

    #[allow(unused_assignments)]
    fn pop(&mut self) -> AResult<i128> {
        let mut value: i128 = 0;
        let mut shift: u32 = 0;
        let mut byte: u8 = 0;
        loop {
            if self.position >= self.encoded.len() || shift >= 70 {
                return aerr("invalid or truncated APS2 SLEB128 value");
            }
            byte = self.encoded[self.position];
            self.position += 1;
            value |= ((byte & 0x7f) as i128) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                break;
            }
        }
        if shift < 64 && byte & 0x40 != 0 {
            value -= 1i128 << shift;
        }
        if !(value >= -(1i128 << 63) && value < (1i128 << 64)) {
            return aerr("APS2 SLEB128 value exceeds 64-bit bounds");
        }
        Ok(value)
    }

    fn at_end(&self) -> bool {
        self.position == self.encoded.len()
    }
}

struct Aps2Iter<'a> {
    encoded: &'a [u8],
    reader: Option<Sleb128Reader<'a>>,
    started: bool,
    finished: bool,
    relocation_count: i128,
    emitted: i128,
    relocation_offset: i128,
    relocation_info: i128,
    relocation_addend: i128,
    group_remaining: i128,
    group_flags: i128,
    offset_delta: i128,
    addend_mode: i128,
}

impl<'a> Aps2Iter<'a> {
    fn new(encoded: &'a [u8]) -> Aps2Iter<'a> {
        Aps2Iter {
            encoded,
            reader: None,
            started: false,
            finished: false,
            relocation_count: 0,
            emitted: 0,
            relocation_offset: 0,
            relocation_info: 0,
            relocation_addend: 0,
            group_remaining: 0,
            group_flags: 0,
            offset_delta: 0,
            addend_mode: 0,
        }
    }

    fn next_rel(&mut self) -> AResult<Option<Relocation>> {
        if self.finished {
            return Ok(None);
        }
        if !self.started {
            self.started = true;
            if !self.encoded.starts_with(b"APS2") {
                return aerr(".rela.dyn does not use the required APS2 encoding");
            }
            let mut reader = Sleb128Reader::new(&self.encoded[4..]);
            let relocation_count = reader.pop()?;
            self.relocation_offset = reader.pop()?;
            if relocation_count < 0 || relocation_count > MAX_RELOCATIONS {
                return aerr("APS2 relocation count is invalid");
            }
            self.relocation_count = relocation_count;
            self.reader = Some(reader);
        }
        let reader = self.reader.as_mut().expect("APS2 reader started");
        while self.emitted < self.relocation_count {
            if self.group_remaining == 0 {
                let group_size = reader.pop()?;
                let group_flags = reader.pop()?;
                if group_size <= 0
                    || group_size > self.relocation_count - self.emitted
                    || group_flags < 0
                    || group_flags & !0x0f != 0
                {
                    return aerr("APS2 relocation group is invalid");
                }
                self.offset_delta = if group_flags & APS2_GROUPED_BY_OFFSET_DELTA != 0 {
                    reader.pop()?
                } else {
                    0
                };
                if group_flags & APS2_GROUPED_BY_INFO != 0 {
                    self.relocation_info = reader.pop()?;
                }
                self.addend_mode =
                    group_flags & (APS2_GROUP_HAS_ADDEND | APS2_GROUPED_BY_ADDEND);
                if self.addend_mode == (APS2_GROUP_HAS_ADDEND | APS2_GROUPED_BY_ADDEND) {
                    self.relocation_addend += reader.pop()?;
                } else if self.addend_mode != APS2_GROUP_HAS_ADDEND {
                    self.relocation_addend = 0;
                }
                self.group_flags = group_flags;
                self.group_remaining = group_size;
            }
            self.relocation_offset += if self.group_flags & APS2_GROUPED_BY_OFFSET_DELTA != 0 {
                self.offset_delta
            } else {
                reader.pop()?
            };
            if self.group_flags & APS2_GROUPED_BY_INFO == 0 {
                self.relocation_info = reader.pop()?;
            }
            if self.addend_mode == APS2_GROUP_HAS_ADDEND {
                self.relocation_addend += reader.pop()?;
            }
            if self.relocation_offset < 0
                || self.relocation_info < 0
                || self.relocation_addend < 0
                || self.relocation_offset >= (1i128 << 64)
                || self.relocation_info >= (1i128 << 64)
                || self.relocation_addend >= (1i128 << 64)
            {
                return aerr("APS2 relocation exceeds unsigned 64-bit bounds");
            }
            self.emitted += 1;
            self.group_remaining -= 1;
            return Ok(Some(Relocation {
                offset: self.relocation_offset as u64,
                info: self.relocation_info as u64,
                addend: self.relocation_addend as u64,
            }));
        }
        if !reader.at_end() {
            return aerr("APS2 relocation stream contains trailing bytes");
        }
        self.finished = true;
        Ok(None)
    }
}

struct RelocMap {
    order: Vec<(u64, u64)>,
    map: HashMap<u64, u64>,
}

impl RelocMap {
    fn get(&self, offset: u64) -> Option<u64> {
        self.map.get(&offset).copied()
    }
}

fn relative_relocation_map(image: &ElfImage) -> AResult<RelocMap> {
    let rela = image
        .section_bytes(&image.section(".rela.dyn").clone())?
        .to_vec();
    let mut decoder = Aps2Iter::new(&rela);
    let mut order = Vec::new();
    let mut map: HashMap<u64, u64> = HashMap::new();
    while let Some(relocation) = decoder.next_rel()? {
        if relocation.info & 0xffff_ffff != R_X86_64_RELATIVE || relocation.info >> 32 != 0 {
            continue;
        }
        if map.contains_key(&relocation.offset) {
            return aerr("ELF contains duplicate relative relocations");
        }
        map.insert(relocation.offset, relocation.addend);
        order.push((relocation.offset, relocation.addend));
    }
    Ok(RelocMap { order, map })
}

// ---------------------------------------------------------------------------
// Reference sidecar / payload metadata validation.
// ---------------------------------------------------------------------------

fn validated_sidecar(path: &Path) -> AResult<Value> {
    let sidecar = read_json_object(path, "reference HostAbi sidecar")?;
    require_exact_keys(
        &sidecar,
        &[
            "schema_version",
            "elf_build_id",
            "payload_sha256",
            "payload_id",
            "payload_path",
            "reference",
            "profile",
            "derivation_anchors",
        ],
        "reference HostAbi sidecar",
    )?;
    let build_id = jget(&sidecar, "elf_build_id");
    let payload_sha256 = jget(&sidecar, "payload_sha256");
    let payload_id = jget(&sidecar, "payload_id");
    let payload_path = jget(&sidecar, "payload_path");
    let profile = jget(&sidecar, "profile");
    let anchors = jget(&sidecar, "derivation_anchors");
    let reference = jget(&sidecar, "reference");
    if !j_eq_one(jget(&sidecar, "schema_version")) {
        return aerr("reference HostAbi sidecar schema is unsupported");
    }
    if !matches!(build_id.as_str(), Some(s) if is_elf_build_id(s)) {
        return aerr("reference sidecar ELF Build ID is invalid");
    }
    let build_id = build_id.as_str().unwrap();
    if !matches!(payload_sha256.as_str(), Some(s) if is_sha256_hex(s)) {
        return aerr("reference sidecar payload SHA-256 is invalid");
    }
    let payload_sha256 = payload_sha256.as_str().unwrap();
    if !matches!(payload_id.as_str(), Some(s) if is_payload_id(s)) {
        return aerr("reference sidecar payload ID is invalid");
    }
    let payload_id = payload_id.as_str().unwrap();
    if payload_id.split_once('-').map(|(_, tail)| tail).unwrap_or("")
        != build_id
        || payload_path.as_str() != Some(&format!("payloads/{payload_id}").as_str())
    {
        return aerr("reference sidecar payload identity is inconsistent");
    }
    if !profile.is_object() || jget(profile, "elf_build_id").as_str() != Some(build_id) {
        return aerr("reference sidecar profile identity is inconsistent");
    }
    if !anchors.is_object() || !j_eq_one(jget(anchors, "signature_version")) {
        return aerr("reference sidecar derivation anchors are unavailable");
    }
    if !reference.is_object() {
        return aerr("reference sidecar provenance is unavailable");
    }
    require_exact_keys(
        reference,
        &["elf_build_id", "payload_sha256"],
        "reference sidecar provenance",
    )?;
    let ref_build_id_ok =
        matches!(jget(reference, "elf_build_id").as_str(), Some(s) if is_elf_build_id(s));
    let ref_sha_ok =
        matches!(jget(reference, "payload_sha256").as_str(), Some(s) if is_sha256_hex(s));
    if !ref_build_id_ok
        || !ref_sha_ok
        || jget(reference, "elf_build_id").as_str() == Some(build_id)
        || jget(reference, "payload_sha256").as_str() == Some(payload_sha256)
    {
        return aerr("reference sidecar provenance identity is invalid");
    }
    validate_profile_shape(profile, anchors)?;
    Ok(sidecar)
}

fn validate_profile_shape(profile: &Value, anchors: &Value) -> AResult<()> {
    require_exact_keys(
        profile,
        &[
            "elf_build_id",
            "bridge_entries",
            "data_seeds",
            "native_allocator",
            "init_array_offset",
            "init_array_count",
            "constructor_run_ranges",
            "native_mimalloc_constructor_run_ranges",
            "native_mimalloc_thread_initializer_after_constructor",
            "native_pre_jni_bootstrap",
            "default_allocator_strategy",
        ],
        "reference profile",
    )?;
    require_exact_keys(
        anchors,
        &[
            "signature_version",
            "allocator_object_initializer_rva",
            "empty_string_initializer_rva",
            "jni_singleton_initializer_rva",
            "constructor_rvas",
        ],
        "reference derivation anchors",
    )?;
    let bridge_entries = jget(profile, "bridge_entries");
    let Some(bridge_entries) = bridge_entries.as_array() else {
        return aerr("reference profile must contain six allocator bridges");
    };
    if bridge_entries.len() != 6 {
        return aerr("reference profile must contain six allocator bridges");
    }
    let required_bridge_labels: [(&str, &str); 6] = [
        ("small-allocate", "allocate"),
        ("usable-size", "usable_size"),
        ("reallocate", "reallocate"),
        ("allocate", "allocate"),
        ("aligned-allocate-direct", "aligned_allocate"),
        ("free", "free"),
    ];
    let mut seen_labels: HashSet<String> = HashSet::new();
    let mut seen_rvas: HashSet<u64> = HashSet::new();
    for entry in bridge_entries {
        if !entry.is_object() {
            return aerr("reference bridge entry must be an object");
        }
        require_exact_keys(entry, &["rva", "kind", "label"], "reference bridge")?;
        let label = jget(entry, "label").as_str();
        let expected_kind = label.and_then(|label| {
            required_bridge_labels
                .iter()
                .find(|(name, _)| *name == label)
                .map(|(_, kind)| *kind)
        });
        if expected_kind.is_none()
            || jget(entry, "kind").as_str() != expected_kind
        {
            return aerr("reference bridge entry kind/label is invalid");
        }
        let label = label.unwrap();
        let rva = parse_rva(jget(entry, "rva"), &format!("bridge {label}"))?;
        seen_labels.insert(label.to_string());
        seen_rvas.insert(rva);
    }
    let required_set: HashSet<&str> = required_bridge_labels.iter().map(|(n, _)| *n).collect();
    if seen_labels.iter().map(|s| s.as_str()).collect::<HashSet<_>>() != required_set {
        return aerr("reference bridge labels are incomplete");
    }
    if seen_rvas.len() != bridge_entries.len() {
        return aerr("reference bridge RVAs are not unique");
    }

    let data_seeds = jget(profile, "data_seeds");
    if !data_seeds.is_object() {
        return aerr("reference data seeds are unavailable");
    }
    require_exact_keys(
        data_seeds,
        &[
            "allocator_object_slot",
            "empty_string_slot",
            "jni_singleton_slot",
            "jni_singleton_bytes",
            "arena_initializer",
            "allocator_thread_initializer",
            "arena_guard_slot",
            "arena_table_slot",
            "arena_table_slot_count",
        ],
        "reference data seeds",
    )?;
    for name in [
        "allocator_object_slot",
        "empty_string_slot",
        "jni_singleton_slot",
        "arena_initializer",
        "allocator_thread_initializer",
        "arena_guard_slot",
        "arena_table_slot",
    ] {
        parse_rva(jget(data_seeds, name), &format!("data seed {name}"))?;
    }
    require_positive_integer(jget(data_seeds, "jni_singleton_bytes"), "JNI singleton size")?;
    require_positive_integer(
        jget(data_seeds, "arena_table_slot_count"),
        "arena slot count",
    )?;

    let native_allocator = jget(profile, "native_allocator");
    if !native_allocator.is_object() {
        return aerr("reference native allocator is unavailable");
    }
    require_exact_keys(
        native_allocator,
        &["allocate", "deallocate"],
        "reference native allocator",
    )?;
    parse_rva(
        jget(native_allocator, "allocate"),
        "native allocator allocate",
    )?;
    parse_rva(
        jget(native_allocator, "deallocate"),
        "native allocator deallocate",
    )?;
    let init_count = require_positive_integer(
        jget(profile, "init_array_count"),
        "init-array count",
    )?;
    parse_rva(jget(profile, "init_array_offset"), "init-array offset")?;
    validated_ranges(
        jget(profile, "constructor_run_ranges"),
        "constructor ranges",
        init_count,
    )?;
    validated_ranges(
        jget(profile, "native_mimalloc_constructor_run_ranges"),
        "native mimalloc constructor ranges",
        init_count,
    )?;
    let thread_index = j_int(jget(
        profile,
        "native_mimalloc_thread_initializer_after_constructor",
    ));
    if !matches!(thread_index, Some(v) if v >= 0 && v < init_count) {
        return aerr("reference native mimalloc thread boundary is invalid");
    }
    let bootstrap = jget(profile, "native_pre_jni_bootstrap");
    if !bootstrap.is_object() {
        return aerr("reference native pre-JNI bootstrap is unavailable");
    }
    require_exact_keys(
        bootstrap,
        &["registry_initializer", "registry_slot"],
        "reference native pre-JNI bootstrap",
    )?;
    parse_rva(jget(bootstrap, "registry_initializer"), "registry initializer")?;
    parse_rva(jget(bootstrap, "registry_slot"), "registry slot")?;
    if jget(profile, "default_allocator_strategy").as_str() != Some("native_mimalloc") {
        return aerr("reference profile must retain native mimalloc");
    }

    for name in [
        "allocator_object_initializer_rva",
        "empty_string_initializer_rva",
        "jni_singleton_initializer_rva",
    ] {
        parse_rva(jget(anchors, name), &format!("derivation anchor {name}"))?;
    }
    let constructor_rvas = jget(anchors, "constructor_rvas");
    let valid_keys = {
        let mut allowed: HashSet<String> = HashSet::new();
        for index in LEADING_CONSTRUCTOR_BEGIN
            ..LEADING_CONSTRUCTOR_BEGIN + LEADING_CONSTRUCTOR_WINDOW
        {
            allowed.insert(index.to_string());
        }
        constructor_rvas.is_object()
            && constructor_rvas.as_object().map(|m| m.len()) == Some(LEADING_CONSTRUCTOR_COUNT)
            && constructor_rvas
                .as_object()
                .unwrap()
                .keys()
                .all(|k| allowed.contains(k))
    };
    if !valid_keys {
        return aerr("reference constructor derivation anchors are incomplete");
    }
    for (index, value) in constructor_rvas.as_object().unwrap() {
        parse_rva(value, &format!("constructor {index} anchor"))?;
    }
    Ok(())
}

fn validated_payload_metadata(
    path: &Path,
    candidate_path: &Path,
    candidate: &ElfImage,
) -> AResult<Value> {
    let metadata = read_json_object(path, "payload metadata")?;
    if resolve_path(&python_parent(path)) != resolve_path(&python_parent(candidate_path)) {
        return aerr("payload metadata and candidate ELF must share a directory");
    }
    let version_name = jget(&metadata, "version_name");
    let version_code = jget(&metadata, "version_code");
    let build_id = jget(&metadata, "elf_build_id");
    let sha = jget(&metadata, "sha256");
    let expected_sha: &Value = if sha.is_object() {
        jget(sha, "libroblox")
    } else {
        jnull()
    };
    let version_code_int = j_int(version_code);
    if !j_eq_one(jget(&metadata, "schema_version"))
        || jget(&metadata, "package").as_str() != Some("com.roblox.client")
        || jget(&metadata, "abi").as_str() != Some("x86_64")
        || !matches!(version_name.as_str(), Some(s) if !s.is_empty())
        || !matches!(version_code_int, Some(v) if v > 0)
        || !matches!(build_id.as_str(), Some(s) if is_elf_build_id(s))
        || !matches!(expected_sha.as_str(), Some(s) if is_sha256_hex(s))
    {
        return aerr("payload metadata identity is incomplete or invalid");
    }
    if build_id.as_str() != Some(candidate.build_id.as_str())
        || expected_sha.as_str() != Some(candidate.sha256.as_str())
    {
        return aerr("payload metadata does not match candidate ELF bytes");
    }
    let payload_id = format!(
        "{}-{}",
        version_code_int.unwrap(),
        candidate.build_id
    );
    if python_parent_name(candidate_path) != payload_id {
        return aerr("candidate ELF parent is not the canonical payload ID");
    }
    Ok(metadata)
}

// ---------------------------------------------------------------------------
// Disassembly (capstone, x86-64, detail mode) and signature matching.
// ---------------------------------------------------------------------------

const REG_RAX: u16 = 35;
const REG_RBP: u16 = 36;
const REG_RBX: u16 = 37;
const REG_RIP: u16 = 41;
const REG_RSP: u16 = 44;

#[derive(Clone, Debug, PartialEq)]
struct MemOperand {
    segment: u16,
    segment_name: Option<String>,
    base: u16,
    base_name: Option<String>,
    index: u16,
    index_name: Option<String>,
    scale: i32,
    disp: i64,
}

#[derive(Clone, Debug, PartialEq)]
enum OperandKind {
    Reg(u16),
    Imm(i64),
    Mem(MemOperand),
    Invalid,
}

#[derive(Clone, Debug)]
struct Operand {
    size: u8,
    kind: OperandKind,
}

#[derive(Clone, Debug)]
struct Insn {
    address: u64,
    size: u64,
    mnemonic: String,
    operands: Vec<Operand>,
    groups: Vec<u32>,
    imm_offset: u64,
    imm_size: u64,
    disp_offset: u64,
    disp_size: u64,
    // Rendered register names captured when the detail was available.
    reg_names: Vec<Option<String>>,
}

impl Insn {
    fn has_group(&self, group: u32) -> bool {
        self.groups.contains(&group)
    }
}

#[derive(Clone)]
struct SignatureSpec {
    name: String,
    reference_rva: u64,
    instruction_count: usize,
    allow_registry_object_size_change: bool,
    minimum_anchor_bytes: usize,
    registry_size_indices: Vec<usize>,
    renamed_register_indices: Vec<usize>,
    field_offsets_may_change: bool,
}

fn make_spec(name: &str, reference_rva: u64, instruction_count: usize) -> SignatureSpec {
    SignatureSpec {
        name: name.to_string(),
        reference_rva,
        instruction_count,
        allow_registry_object_size_change: false,
        minimum_anchor_bytes: 6,
        registry_size_indices: vec![8, 12],
        renamed_register_indices: Vec::new(),
        field_offsets_may_change: false,
    }
}

#[derive(Clone)]
struct SignatureMatch {
    rva: u64,
    reference_instructions: Vec<Insn>,
    candidate_instructions: Vec<Insn>,
}

fn require_capstone() -> AResult<()> {
    let (major, _minor) = Capstone::lib_version();
    if major != 5 {
        return aerr("Python capstone major version 5 is required");
    }
    Ok(())
}

fn make_decoder() -> AResult<Capstone> {
    require_capstone()?;
    Capstone::new()
        .x86()
        .mode(arch::x86::ArchMode::Mode64)
        .detail(true)
        .build()
        .map_err(|_| "Python capstone 5 is required for fail-closed HostAbi analysis".to_string())
}

fn collect_insns(cs: &Capstone, insns: &[capstone::Insn]) -> Vec<Insn> {
    let mut result = Vec::new();
    for insn in insns {
        let mut groups: Vec<u32> = Vec::new();
        let mut imm_offset: u64 = 0;
        let mut imm_size: u64 = 0;
        let mut disp_offset: u64 = 0;
        let mut disp_size: u64 = 0;
        let mut operands: Vec<Operand> = Vec::new();
        let mut reg_names: Vec<Option<String>> = Vec::new();
        if let Ok(detail) = cs.insn_detail(insn) {
            groups = detail.groups().iter().map(|g| g.0 as u32).collect();
            let arch = detail.arch_detail();
            if let Some(x86_detail) = arch.x86() {
                let encoding = x86_detail.encoding();
                if let Some(span) = encoding.imm {
                    imm_offset = span.offset as u64;
                    imm_size = span.size as u64;
                }
                if let Some(span) = encoding.disp {
                    disp_offset = span.offset as u64;
                    disp_size = span.size as u64;
                }
                for op in x86_detail.operands() {
                    let kind = match op.op_type {
                        arch::x86::X86OperandType::Reg(reg) => {
                            reg_names.push(cs.reg_name(reg));
                            OperandKind::Reg(reg.0)
                        }
                        arch::x86::X86OperandType::Imm(value) => {
                            reg_names.push(None);
                            OperandKind::Imm(value)
                        }
                        arch::x86::X86OperandType::Mem(mem) => {
                            reg_names.push(None);
                            OperandKind::Mem(MemOperand {
                                segment: mem.segment().0,
                                segment_name: cs.reg_name(mem.segment()),
                                base: mem.base().0,
                                base_name: cs.reg_name(mem.base()),
                                index: mem.index().0,
                                index_name: cs.reg_name(mem.index()),
                                scale: mem.scale(),
                                disp: mem.disp(),
                            })
                        }
                        arch::x86::X86OperandType::Invalid => {
                            reg_names.push(None);
                            OperandKind::Invalid
                        }
                    };
                    operands.push(Operand {
                        size: op.size,
                        kind,
                    });
                }
            }
        }
        result.push(Insn {
            address: insn.address(),
            size: insn.len() as u64,
            mnemonic: insn.mnemonic().unwrap_or("").to_string(),
            operands,
            groups,
            imm_offset,
            imm_size,
            disp_offset,
            disp_size,
            reg_names,
        });
    }
    result
}

fn disassemble(image: &ElfImage, rva: u64, instruction_count: usize) -> AResult<Vec<Insn>> {
    require_capstone()?;
    if instruction_count == 0 || instruction_count > 256 {
        return aerr("signature instruction count is invalid");
    }
    image.require_code_rva(rva, 1)?;
    let offset = image.rva_to_offset(rva, 1)?;
    let available = 4096u64.min(image.file_size.saturating_sub(offset));
    let code = image.bytes_at(offset, available, "code signature")?.to_vec();
    let cs = make_decoder()?;
    let decoded = cs
        .disasm_all(&code, rva)
        .map_err(|_| format!("cannot decode {instruction_count} instructions at 0x{rva:x}"))?;
    let mut instructions: Vec<Insn> = collect_insns(&cs, decoded.as_ref());
    instructions.truncate(instruction_count);
    if instructions.len() != instruction_count || instructions[0].address != rva {
        return aerr(format!(
            "cannot decode {instruction_count} instructions at 0x{rva:x}"
        ));
    }
    let mut expected_address = rva;
    for instruction in &instructions {
        if instruction.address != expected_address || instruction.size == 0 {
            return aerr(format!(
                "non-contiguous instruction signature at 0x{rva:x}"
            ));
        }
        expected_address = expected_address.saturating_add(instruction.size);
    }
    image.require_code_rva(rva, expected_address - rva)?;
    Ok(instructions)
}

fn signature_bytes(
    image: &ElfImage,
    rva: u64,
    instructions: &[Insn],
) -> AResult<(Vec<u8>, Vec<u8>)> {
    let last = instructions.last().expect("signature has instructions");
    let end = last.address + last.size;
    let offset = image.rva_to_offset(rva, end - rva)?;
    let encoded = image
        .bytes_at(offset, end - rva, "code signature")?
        .to_vec();
    let mut mask = vec![1u8; encoded.len()];
    for instruction in instructions {
        let base = (instruction.address - rva) as usize;
        for (operand_offset, operand_size) in [
            (instruction.imm_offset, instruction.imm_size),
            (instruction.disp_offset, instruction.disp_size),
        ] {
            if operand_size == 0 {
                continue;
            }
            if operand_offset == 0
                || operand_offset + operand_size > instruction.size
            {
                return aerr("Capstone returned an invalid operand encoding range");
            }
            for index in operand_offset..operand_offset + operand_size {
                mask[base + index as usize] = 0;
            }
        }
    }
    Ok((encoded, mask))
}

fn longest_fixed_anchor(
    encoded: &[u8],
    mask: &[u8],
    minimum_bytes: usize,
) -> AResult<(usize, Vec<u8>)> {
    let mut best_offset: i128 = -1;
    let mut best: Vec<u8> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, &enabled) in mask.iter().chain(std::iter::once(&0u8)).enumerate() {
        if enabled != 0 && start.is_none() {
            start = Some(index);
        } else if enabled == 0 {
            if let Some(s) = start.take() {
                if index - s > best.len() {
                    best_offset = s as i128;
                    best = encoded[s..index].to_vec();
                }
            }
        }
    }
    if best_offset < 0 || best.len() < minimum_bytes {
        return aerr("normalized signature has no selective fixed anchor");
    }
    Ok((best_offset as usize, best))
}

#[derive(Clone, Debug, PartialEq)]
enum SemImm {
    ControlFlowTarget,
    RegistryObjectSize,
    Value(i64),
}

#[derive(Clone, Debug, PartialEq)]
enum SemDisp {
    RipTarget,
    FieldOffset,
    Value(i64),
}

#[derive(Clone, Debug, PartialEq)]
enum SemOperand {
    Reg(Option<String>, u8),
    Imm(SemImm, u8),
    Mem(
        Option<String>,
        Option<String>,
        Option<String>,
        i32,
        SemDisp,
        u8,
    ),
}

fn semantic_operand(
    instruction: &Insn,
    operand_index: usize,
    wildcard_size: bool,
    any_field_offset: bool,
) -> AResult<SemOperand> {
    let operand = &instruction.operands[operand_index];
    match &operand.kind {
        OperandKind::Reg(_) => Ok(SemOperand::Reg(
            instruction.reg_names.get(operand_index).cloned().flatten(),
            operand.size,
        )),
        OperandKind::Imm(value) => {
            let is_control_flow = instruction.has_group(InsnGroupType::CS_GRP_CALL)
                || instruction.has_group(InsnGroupType::CS_GRP_JUMP);
            let semantic = if is_control_flow {
                SemImm::ControlFlowTarget
            } else if wildcard_size {
                SemImm::RegistryObjectSize
            } else {
                SemImm::Value(*value)
            };
            Ok(SemOperand::Imm(semantic, operand.size))
        }
        OperandKind::Mem(memory) => {
            let segment_name = if memory.segment != 0 {
                memory.segment_name.clone()
            } else {
                Some(String::new())
            };
            let base_name = if memory.base != 0 {
                memory.base_name.clone()
            } else {
                Some(String::new())
            };
            let index_name = if memory.index != 0 {
                memory.index_name.clone()
            } else {
                Some(String::new())
            };
            let displacement = if memory.base == REG_RIP {
                SemDisp::RipTarget
            } else if any_field_offset {
                SemDisp::FieldOffset
            } else {
                SemDisp::Value(memory.disp)
            };
            Ok(SemOperand::Mem(
                segment_name,
                base_name,
                index_name,
                memory.scale,
                displacement,
                operand.size,
            ))
        }
        OperandKind::Invalid => aerr("normalized signature contains an unsupported operand"),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SemShape {
    mnemonic: String,
    operands: Vec<SemOperand>,
}

fn semantic_shape(
    instruction: &Insn,
    wildcard_registry_object_size: bool,
    any_field_offset: bool,
) -> AResult<SemShape> {
    let mut operands = Vec::new();
    for index in 0..instruction.operands.len() {
        operands.push(semantic_operand(
            instruction,
            index,
            wildcard_registry_object_size,
            any_field_offset,
        )?);
    }
    Ok(SemShape {
        mnemonic: instruction.mnemonic.clone(),
        operands,
    })
}

fn register_family(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'r' && bytes[1].is_ascii_digit() {
        return name.trim_end_matches(['b', 'w', 'd']).to_string();
    }
    for family in ["ax", "bx", "cx", "dx", "si", "di", "bp", "sp"] {
        if name == family
            || name == format!("e{family}")
            || name == format!("r{family}")
        {
            return format!("r{family}");
        }
    }
    name.to_string()
}

fn renamed_shapes_match(
    reference_shape: &SemShape,
    candidate_shape: &SemShape,
    forward: &mut HashMap<String, String>,
    backward: &mut HashMap<String, String>,
) -> bool {
    if reference_shape.mnemonic != candidate_shape.mnemonic
        || reference_shape.operands.len() != candidate_shape.operands.len()
    {
        return false;
    }
    for (left, right) in reference_shape
        .operands
        .iter()
        .zip(candidate_shape.operands.iter())
    {
        let (SemOperand::Reg(ref_name, ref_size), SemOperand::Reg(cand_name, cand_size)) =
            (left, right)
        else {
            if left != right {
                return false;
            }
            continue;
        };
        if ref_size != cand_size {
            return false;
        }
        let reference_family = register_family(ref_name.as_deref().unwrap_or(""));
        let candidate_family = register_family(cand_name.as_deref().unwrap_or(""));
        match forward.get(&reference_family) {
            None => {
                forward.insert(reference_family.clone(), candidate_family.clone());
            }
            Some(existing) if *existing != candidate_family => return false,
            _ => {}
        }
        match backward.get(&candidate_family) {
            None => {
                backward.insert(candidate_family.clone(), reference_family.clone());
            }
            Some(existing) if *existing != reference_family => return false,
            _ => {}
        }
    }
    true
}

fn validate_semantic_match(
    reference: &[Insn],
    candidate: &[Insn],
    spec: &SignatureSpec,
) -> AResult<()> {
    if reference.len() != candidate.len() {
        return aerr("normalized signature instruction count changed");
    }
    let mut forward: HashMap<String, String> = HashMap::new();
    let mut backward: HashMap<String, String> = HashMap::new();
    for (index, (reference_instruction, candidate_instruction)) in
        reference.iter().zip(candidate.iter()).enumerate()
    {
        let wildcard_size = spec.allow_registry_object_size_change
            && spec.registry_size_indices.contains(&index);
        let reference_shape = semantic_shape(
            reference_instruction,
            wildcard_size,
            spec.field_offsets_may_change,
        )?;
        let candidate_shape = semantic_shape(
            candidate_instruction,
            wildcard_size,
            spec.field_offsets_may_change,
        )?;
        let matched = if spec.renamed_register_indices.contains(&index) {
            renamed_shapes_match(
                &reference_shape,
                &candidate_shape,
                &mut forward,
                &mut backward,
            )
        } else {
            reference_shape == candidate_shape
        };
        if !matched {
            return aerr(format!(
                "normalized instruction semantics changed at signature index {index}"
            ));
        }
    }
    if spec.allow_registry_object_size_change {
        let mut sizes: Vec<i64> = Vec::new();
        for index in &spec.registry_size_indices {
            if *index >= candidate.len() {
                return aerr("registry initializer size index is outside its signature");
            }
            let operands = &candidate[*index].operands;
            if operands.len() != 2 {
                return aerr("registry initializer size operands changed");
            }
            match &operands[1].kind {
                OperandKind::Imm(value) => sizes.push(*value),
                _ => return aerr("registry initializer size operands changed"),
            }
        }
        if sizes[0] != sizes[1]
            || sizes[0] < 0x100
            || sizes[0] > 0x1000
            || sizes[0] % 8 != 0
        {
            return aerr("registry initializer object size is inconsistent");
        }
    }
    Ok(())
}

fn find_signature_matches(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
    allow_multiple_candidates: bool,
) -> AResult<Vec<SignatureMatch>> {
    let reference_instructions =
        disassemble(reference, spec.reference_rva, spec.instruction_count)?;
    let (encoded, mask) = signature_bytes(reference, spec.reference_rva, &reference_instructions)?;
    let (anchor_offset, anchor) =
        longest_fixed_anchor(&encoded, &mask, spec.minimum_anchor_bytes)?;
    let text = candidate.section(".text").clone();
    let text_begin = text.offset as usize;
    let text_end = text.offset.saturating_add(text.size) as usize;
    let mut matches: Vec<i128> = Vec::new();
    let mut search_offset = text_begin;
    loop {
        let Some(anchor_position) =
            find_subslice(&candidate.data, &anchor, search_offset, text_end)
        else {
            break;
        };
        let signature_offset = anchor_position as i128 - anchor_offset as i128;
        if signature_offset >= text_begin as i128
            && signature_offset + encoded.len() as i128 <= text_end as i128
        {
            let start = signature_offset as usize;
            let candidate_bytes = &candidate.data[start..start + encoded.len()];
            let mask_ok = mask
                .iter()
                .zip(encoded.iter())
                .zip(candidate_bytes.iter())
                .all(|((&m, &e), &c)| m == 0 || c == e);
            if mask_ok {
                let match_rva_i =
                    text.address as i128 + (signature_offset - text.offset as i128);
                let segment_ok = if match_rva_i >= 0 && match_rva_i <= u64::MAX as i128 {
                    match candidate.segment_for_rva(match_rva_i as u64, encoded.len() as u64) {
                        Some(seg) => {
                            seg.flags & PF_EXECUTE != 0 && seg.flags & PF_WRITE == 0
                        }
                        None => false,
                    }
                } else {
                    false
                };
                if segment_ok {
                    matches.push(signature_offset);
                }
            }
        }
        search_offset = anchor_position + 1;
    }
    if matches.is_empty() {
        return aerr(format!(
            "signature {} matched 0 candidate locations",
            spec.name
        ));
    }
    if !allow_multiple_candidates && matches.len() != 1 {
        return aerr(format!(
            "signature {} matched {} candidate locations",
            spec.name,
            matches.len()
        ));
    }
    let mut semantic_matches: Vec<SignatureMatch> = Vec::new();
    let mut semantic_errors: Vec<String> = Vec::new();
    for match_offset in &matches {
        let match_rva =
            (text.address as i128 + (match_offset - text.offset as i128)) as u64;
        let candidate_instructions =
            disassemble(candidate, match_rva, spec.instruction_count)?;
        match validate_semantic_match(
            &reference_instructions,
            &candidate_instructions,
            spec,
        ) {
            Ok(()) => semantic_matches.push(SignatureMatch {
                rva: match_rva,
                reference_instructions: reference_instructions.clone(),
                candidate_instructions,
            }),
            Err(error) => semantic_errors.push(error),
        }
    }
    if semantic_matches.is_empty() && matches.len() == 1 && !semantic_errors.is_empty() {
        return aerr(semantic_errors[0].clone());
    }
    Ok(semantic_matches)
}

fn find_signature_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
) -> AResult<SignatureMatch> {
    let matches = find_signature_matches(reference, candidate, spec, false)?;
    if matches.len() != 1 {
        return aerr(format!(
            "signature {} matched {} candidate locations",
            spec.name,
            matches.len()
        ));
    }
    Ok(matches.into_iter().next().unwrap())
}

fn unique_semantic_signature_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
) -> AResult<SignatureMatch> {
    let matches = find_signature_matches(reference, candidate, spec, true)?;
    if matches.len() != 1 {
        return aerr(format!(
            "signature {} matched {} semantic candidate locations",
            spec.name,
            matches.len()
        ));
    }
    Ok(matches.into_iter().next().unwrap())
}

// ---------------------------------------------------------------------------
// Byte-level contracts and FMOD / fullscreen runtime compatibility.
// ---------------------------------------------------------------------------

fn hex_bytes(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(digits.len() / 2);
    let mut i = 0;
    while i + 1 < digits.len() {
        let hi = (digits[i] as char).to_digit(16).unwrap_or(0);
        let lo = (digits[i + 1] as char).to_digit(16).unwrap_or(0);
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    out
}

fn has_fullscreen_setter_contract(image: &ElfImage, rva: u64) -> bool {
    let size = 96u64;
    let code = (|| -> AResult<Vec<u8>> {
        image.require_code_rva(rva, size)?;
        let offset = image.rva_to_offset(rva, size)?;
        Ok(image
            .bytes_at(offset, size, "fullscreen setter contract")?
            .to_vec())
    })();
    let Ok(code) = code else {
        return false;
    };
    let fields: [[u8; 4]; 2] = [[0x59, 0x01, 0x00, 0x00], [0x61, 0x01, 0x00, 0x00]];
    code.starts_with(b"\x55\x48\x89\xe5")
        && contains_subslice(&code[..24], b"\x89\xf3")
        && fields.iter().any(|field| {
            let mut cmp = vec![0x38u8, 0x98];
            cmp.extend_from_slice(field);
            let mut mov = vec![0x88u8, 0x98];
            mov.extend_from_slice(field);
            contains_subslice(&code, &cmp) && contains_subslice(&code, &mov)
        })
}

fn has_fmod_string_constructor_contract(image: &ElfImage, rva: u64) -> bool {
    let expected =
        hex_bytes("55 48 89 e5 41 57 41 56 41 54 53 48 89 d3 49 89 f6 49 89 ff 48 83 fa 16");
    let result = (|| -> AResult<bool> {
        image.require_code_rva(rva, expected.len() as u64)?;
        let offset = image.rva_to_offset(rva, expected.len() as u64)?;
        Ok(image.bytes_at(offset, expected.len() as u64, "FMOD string contract")? == expected.as_slice())
    })();
    matches!(result, Ok(true))
}

// Keep in sync with compat/fmod_output_device_contract.h. The fixed bytes bind
// the int-index ABI, count slot, clamp, and FMOD system-object offset.
const FMOD_SELECT_CONTRACT_HEX: &str = "554889e5415741564154534883ec504189f74989fe4c8b2500000000498b0424488945d8803d00000000007425498b0424483b45d80f85000000004c89f74489fe4883c4505b415c415e415f5de900000000498b064c89f7ff50284439f80f8e0000000031db4585ff410f4fdf498b7e2889dee800000000";
const FMOD_SELECT_CONTRACT_STARTS: [usize; 6] = [24, 38, 55, 78, 96, 116];
// The same selector from 2.746, which ORs two feature flags where 2.738
// tested one.
const FMOD_SELECT_TWO_FLAG_CONTRACT_HEX: &str = "554889e5415741564154534883ec504189f74989fe4c8b2500000000498b0424488945d8488d05000000008a00488d0d000000000a017425498b0424483b45d80f85000000004c89f74489fe4883c4505b415c415e415f5de900000000498b064c89f7ff50284439f80f8e0000000031db4585ff410f4fdf498b7e2889dee800000000";
const FMOD_SELECT_TWO_FLAG_CONTRACT_STARTS: [usize; 7] = [24, 39, 48, 66, 89, 107, 127];

fn has_fmod_device_lists_select_contract(image: &ElfImage, rva: u64) -> bool {
    for (hex, starts) in [
        (FMOD_SELECT_CONTRACT_HEX, &FMOD_SELECT_CONTRACT_STARTS[..]),
        (
            FMOD_SELECT_TWO_FLAG_CONTRACT_HEX,
            &FMOD_SELECT_TWO_FLAG_CONTRACT_STARTS[..],
        ),
    ] {
        let expected = hex_bytes(hex);
        let code = (|| -> AResult<Vec<u8>> {
            image.require_code_rva(rva, expected.len() as u64)?;
            let offset = image.rva_to_offset(rva, expected.len() as u64)?;
            Ok(image
                .bytes_at(offset, expected.len() as u64, "FMOD device-list selector")?
                .to_vec())
        })();
        let Ok(code) = code else {
            continue;
        };
        let mut relocated: HashSet<usize> = HashSet::new();
        for start in starts {
            for index in *start..*start + 4 {
                relocated.insert(index);
            }
        }
        if code.len() == expected.len()
            && code
                .iter()
                .zip(expected.iter())
                .enumerate()
                .all(|(index, (actual, wanted))| relocated.contains(&index) || actual == wanted)
        {
            return true;
        }
    }
    false
}

const FMOD_OUTPUT_FIELDS: [&str; 6] = [
    "vtable_rva",
    "string_constructor_rva",
    "count_method_rva",
    "info_method_rva",
    "current_method_rva",
    "select_method_rva",
];
const FMOD_INPUT_FIELDS: [&str; 4] = [
    "input_count_method_rva",
    "input_info_method_rva",
    "input_current_method_rva",
    "input_select_method_rva",
];

fn fmod_vtable_slots(layout: i64, with_input: bool) -> Vec<(&'static str, u64)> {
    let mut slots: Vec<(&'static str, u64)> = vec![
        ("count_method_rva", 5),
        ("info_method_rva", 6),
        (
            "current_method_rva",
            if layout == 2 { 8 } else { 7 },
        ),
        (
            "select_method_rva",
            if layout == 2 { 19 } else { 17 },
        ),
    ];
    if with_input {
        let input_slots: [u64; 4] = if layout == 2 {
            [9, 10, 12, 18]
        } else {
            [8, 9, 10, 16]
        };
        for (field, slot) in FMOD_INPUT_FIELDS.iter().zip(input_slots.iter()) {
            slots.push((field, *slot));
        }
    }
    slots
}

fn slot_of(slots: &[(&'static str, u64)], field: &str) -> u64 {
    slots
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, slot)| *slot)
        .unwrap_or(0)
}

/// The discovered runtime anchors: fullscreen setter RVA and/or the FMOD
/// bridge description (field -> RVA, plus an optional layout version).
struct RuntimeSource {
    fullscreen_setter: Option<u64>,
    fmod: Option<Map<String, Value>>,
}

fn fmom_field_rva(source: &Map<String, Value>, field: &str) -> u64 {
    j_int(jget_or(source.get(field)))
        .map(|v| v as u64)
        .unwrap_or(0)
}

fn load_reference_runtime_profile(
    paths: &[String],
    reference_build_id: &str,
) -> AResult<RuntimeSource> {
    let mut fullscreen: Option<u64> = None;
    let mut fmod: Option<Map<String, Value>> = None;
    for path in paths {
        let document = read_json_object(
            Path::new(path),
            "reference compatibility manifest",
        )?;
        let profiles = jget(&document, "profiles");
        if !j_eq_one(jget(&document, "schema_version")) || !profiles.is_array() {
            return aerr("reference compatibility manifest schema is unsupported");
        }
        for profile in profiles.as_array().unwrap() {
            if !profile.is_object()
                || jget(profile, "elf_build_id").as_str() != Some(reference_build_id)
            {
                continue;
            }
            let mut discovered_fullscreen: Option<u64> = fullscreen;
            let mut discovered_fmod: Option<Map<String, Value>> = None;
            if profile.as_object().unwrap().contains_key(
                "user_game_settings_fullscreen_setter_rva",
            ) {
                discovered_fullscreen = Some(parse_rva(
                    jget(profile, "user_game_settings_fullscreen_setter_rva"),
                    "reference fullscreen setter",
                )?);
            }
            if profile.as_object().unwrap().contains_key("fmod_output_device_bridge") {
                let bridge = jget(profile, "fmod_output_device_bridge");
                let bridge_keys: BTreeSet<String> = jkeys(bridge);
                let output_set: HashSet<&str> = FMOD_OUTPUT_FIELDS.iter().copied().collect();
                let mut allowed_extra: HashSet<&str> = HashSet::new();
                allowed_extra.insert("vtable_layout_version");
                for field in FMOD_INPUT_FIELDS {
                    allowed_extra.insert(field);
                }
                let incomplete = !bridge.is_object()
                    || !output_set.iter().all(|f| bridge_keys.contains(*f))
                    || bridge_keys
                        .iter()
                        .any(|k| !output_set.contains(k.as_str()) && !allowed_extra.contains(k.as_str()))
                    || !matches!(
                        jget(profile, "allow_host_abi_bridges"),
                        Value::Bool(true)
                    );
                if incomplete {
                    return aerr("reference FMOD output-device profile is incomplete");
                }
                let mut bridge_map = Map::new();
                for (field, value) in bridge.as_object().unwrap() {
                    if field != "vtable_layout_version" {
                        let rva =
                            parse_rva(value, &format!("reference FMOD {field}"))?;
                        bridge_map.insert(field.clone(), Value::from(rva));
                    }
                }
                let layout_value = bridge
                    .as_object()
                    .unwrap()
                    .get("vtable_layout_version")
                    .cloned()
                    .unwrap_or_else(|| Value::from(1));
                let layout = j_int(&layout_value);
                if !matches!(layout, Some(1) | Some(2)) {
                    return aerr("reference FMOD vtable layout is unsupported");
                }
                let layout = layout.unwrap() as i64;
                if layout != 1 {
                    bridge_map.insert(
                        "vtable_layout_version".to_string(),
                        Value::from(layout),
                    );
                }
                discovered_fmod = Some(bridge_map);
            }
            if let Some(value) = discovered_fullscreen {
                if let Some(previous) = fullscreen {
                    if previous != value {
                        return aerr(
                            "reference compatibility manifests disagree on user_game_settings_fullscreen_setter_rva",
                        );
                    }
                }
                fullscreen = Some(value);
            }
            if discovered_fullscreen.is_some() && profile.as_object().unwrap().contains_key("user_game_settings_fullscreen_setter_rva") {
                fullscreen = discovered_fullscreen;
            }
            if let Some(mut value) = discovered_fmod {
                if let Some(previous) = &fmod {
                    let input_fields: HashSet<&str> =
                        FMOD_INPUT_FIELDS.iter().copied().collect();
                    let previous_keys: HashSet<&str> =
                        previous.keys().map(|k| k.as_str()).collect();
                    let value_keys: HashSet<&str> =
                        value.keys().map(|k| k.as_str()).collect();
                    let symmetric_diff: HashSet<&str> = previous_keys
                        .symmetric_difference(&value_keys)
                        .copied()
                        .collect();
                    let compatible = symmetric_diff.iter().all(|k| input_fields.contains(k))
                        && previous_keys.intersection(&value_keys).all(|key| {
                            previous.get(*key) == value.get(*key)
                        });
                    if compatible {
                        for (k, v) in previous.iter() {
                            value.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                        // {**previous, **value}: value wins on shared keys.
                        let mut merged = previous.clone();
                        for (k, v) in value.iter() {
                            merged.insert(k.clone(), v.clone());
                        }
                        value = merged;
                    } else {
                        return aerr(
                            "reference compatibility manifests disagree on fmod_output_device_bridge",
                        );
                    }
                }
                fmod = Some(value);
            }
        }
    }
    Ok(RuntimeSource {
        fullscreen_setter: fullscreen,
        fmod,
    })
}

fn derive_fmod_output_device_bridge(
    reference: &ElfImage,
    candidate: &ElfImage,
    source: &Map<String, Value>,
) -> AResult<Value> {
    let source_layout = j_int(jget_or(source.get("vtable_layout_version")))
        .unwrap_or(1) as i64;
    let indexes = fmod_vtable_slots(source_layout, false);
    let source_vtable = fmom_field_rva(source, "vtable_rva");
    let max_index = indexes.iter().map(|(_, slot)| *slot).max().unwrap_or(0);
    reference.require_relro_rva(source_vtable, (max_index + 1) * 8)?;
    let reference_relocations = relative_relocation_map(reference)?;
    for (field, index) in &indexes {
        if reference_relocations.get(source_vtable + index * 8)
            != Some(fmom_field_rva(source, field))
        {
            return aerr("reference FMOD vtable does not match its methods");
        }
        reference.require_code_rva(fmom_field_rva(source, field), 1)?;
    }
    if !has_fmod_string_constructor_contract(
        reference,
        fmom_field_rva(source, "string_constructor_rva"),
    ) {
        return aerr("reference FMOD string constructor contract changed");
    }

    let mut string_spec = make_spec(
        "fmod-string-constructor",
        fmom_field_rva(source, "string_constructor_rva"),
        32,
    );
    string_spec.minimum_anchor_bytes = 3;
    let string_constructor =
        unique_semantic_signature_match(reference, candidate, &string_spec)?.rva;

    let mut info_error: Option<String> = None;
    let info_method: Option<u64> = {
        let mut info_spec = make_spec(
            "fmod-output-info",
            fmom_field_rva(source, "info_method_rva"),
            18,
        );
        info_spec.minimum_anchor_bytes = 3;
        match unique_semantic_signature_match(reference, candidate, &info_spec) {
            Ok(m) => Some(m.rva),
            Err(error) => {
                info_error = Some(error);
                None
            }
        }
    };
    let select_method: Option<u64> = {
        let mut select_spec = make_spec(
            "fmod-output-select",
            fmom_field_rva(source, "select_method_rva"),
            18,
        );
        select_spec.minimum_anchor_bytes = 3;
        match unique_semantic_signature_match(reference, candidate, &select_spec) {
            Ok(m) => Some(m.rva),
            Err(_) => None,
        }
    };
    let mut count_spec = make_spec(
        "fmod-output-count",
        fmom_field_rva(source, "count_method_rva"),
        24,
    );
    count_spec.minimum_anchor_bytes = 3;
    let count_candidates: HashSet<u64> = find_signature_matches(
        reference,
        candidate,
        &count_spec,
        true,
    )?
    .iter()
    .map(|m| m.rva)
    .collect();
    let mut current_spec = make_spec(
        "fmod-output-current",
        fmom_field_rva(source, "current_method_rva"),
        24,
    );
    current_spec.minimum_anchor_bytes = 3;
    let current_candidates: HashSet<u64> = find_signature_matches(
        reference,
        candidate,
        &current_spec,
        true,
    )?
    .iter()
    .map(|m| m.rva)
    .collect();
    if count_candidates.is_empty() || current_candidates.is_empty() {
        return aerr("FMOD count/current method signatures have no candidates");
    }

    let relocations = relative_relocation_map(candidate);
    let relocations = relocations?;
    let info_index = slot_of(&indexes, "info_method_rva");
    let count_index = slot_of(&indexes, "count_method_rva");
    struct VtableHit {
        vtable: u64,
        count_method: u64,
        info_method: u64,
        current_method: u64,
        select_method: u64,
        layout: i64,
    }
    let mut vtables: Vec<VtableHit> = Vec::new();
    for (offset, addend) in &relocations.order {
        let vtable = if let Some(info) = info_method {
            if *addend != info || *offset < info_index * 8 {
                continue;
            }
            offset - info_index * 8
        } else {
            if !count_candidates.contains(addend) || *offset < count_index * 8 {
                continue;
            }
            offset - count_index * 8
        };
        let Some(info_slot) = relocations.get(vtable + info_index * 8) else {
            continue;
        };
        if candidate.require_code_rva(info_slot, 1).is_err() {
            continue;
        }
        let count_method = relocations.get(vtable + count_index * 8);
        for layout in [1i64, 2] {
            let layout_slots = fmod_vtable_slots(layout, false);
            let current_index = slot_of(&layout_slots, "current_method_rva");
            let select_index = slot_of(&layout_slots, "select_method_rva");
            let current_method = relocations.get(vtable + current_index * 8);
            let selected = relocations.get(vtable + select_index * 8);
            let count_ok = matches!(count_method, Some(c) if count_candidates.contains(&c));
            let current_ok =
                matches!(current_method, Some(c) if current_candidates.contains(&c));
            if vtable % 8 != 0
                || !count_ok
                || !current_ok
                || count_method == current_method
                || selected.is_none()
            {
                continue;
            }
            if candidate
                .require_relro_rva(vtable, (select_index + 1) * 8)
                .is_err()
            {
                continue;
            }
            if layout == 1 {
                if source_layout != 1
                    || select_method.is_none()
                    || selected != select_method
                {
                    continue;
                }
            } else if !has_fmod_device_lists_select_contract(candidate, selected.unwrap()) {
                continue;
            }
            vtables.push(VtableHit {
                vtable,
                count_method: count_method.unwrap(),
                info_method: info_slot,
                current_method: current_method.unwrap(),
                select_method: selected.unwrap(),
                layout,
            });
        }
    }
    if vtables.len() != 1 {
        let mut message = format!(
            "FMOD output vtable matched {} candidate locations",
            vtables.len()
        );
        if let Some(error) = &info_error {
            message.push_str(&format!(" ({error})"));
        }
        return aerr(message);
    }
    let hit = vtables.into_iter().next().unwrap();
    if !has_fmod_string_constructor_contract(candidate, string_constructor) {
        return aerr("candidate FMOD string constructor contract changed");
    }
    let mut result = Map::new();
    result.insert(
        "vtable_rva".to_string(),
        Value::from(format_rva(hit.vtable)?),
    );
    result.insert(
        "string_constructor_rva".to_string(),
        Value::from(format_rva(string_constructor)?),
    );
    result.insert(
        "count_method_rva".to_string(),
        Value::from(format_rva(hit.count_method)?),
    );
    result.insert(
        "info_method_rva".to_string(),
        Value::from(format_rva(hit.info_method)?),
    );
    result.insert(
        "current_method_rva".to_string(),
        Value::from(format_rva(hit.current_method)?),
    );
    result.insert(
        "select_method_rva".to_string(),
        Value::from(format_rva(hit.select_method)?),
    );
    if hit.layout != 1 {
        result.insert(
            "vtable_layout_version".to_string(),
            Value::from(hit.layout),
        );
    }
    if FMOD_INPUT_FIELDS.iter().any(|field| source.contains_key(*field)) {
        if !FMOD_INPUT_FIELDS.iter().all(|field| source.contains_key(*field)) {
            return aerr("reference FMOD input profile is incomplete");
        }
        let source_slots = fmod_vtable_slots(source_layout, true);
        let target_slots = fmod_vtable_slots(hit.layout, true);
        for (field, length) in FMOD_INPUT_FIELDS.iter().zip([4usize, 16, 12, 16]) {
            let old_slot = slot_of(&source_slots, field);
            let new_slot = slot_of(&target_slots, field);
            if reference_relocations.get(source_vtable + old_slot * 8)
                != Some(fmom_field_rva(source, field))
            {
                return aerr("reference FMOD input slot changed");
            }
            let Some(target) = relocations.get(hit.vtable + new_slot * 8) else {
                return aerr(format!("candidate FMOD input contract changed: {field}"));
            };
            let mut input_spec = make_spec(field, fmom_field_rva(source, field), length);
            input_spec.field_offsets_may_change = true;
            let reference_code =
                disassemble(reference, fmom_field_rva(source, field), length);
            let candidate_code = disassemble(candidate, target, length);
            let validation = (|| -> AResult<()> {
                let reference_code = reference_code?;
                let candidate_code = candidate_code?;
                validate_semantic_match(&reference_code, &candidate_code, &input_spec)
            })();
            if let Err(error) = validation {
                return aerr(format!(
                    "candidate FMOD input contract changed: {field}: {error}"
                ));
            }
            candidate.require_code_rva(target, 1)?;
            result.insert(field.to_string(), Value::from(format_rva(target)?));
        }
    }
    Ok(Value::Object(result))
}

fn derive_runtime_compatibility(
    reference: &ElfImage,
    candidate: &ElfImage,
    manifests: &[String],
    fallback: Option<&ElfImage>,
) -> AResult<Value> {
    let source = load_reference_runtime_profile(manifests, &reference.build_id)?;
    let mut result = Map::new();
    if let Some(fullscreen) = source.fullscreen_setter {
        if !has_fullscreen_setter_contract(reference, fullscreen) {
            return aerr("reference fullscreen setter contract changed");
        }
        let mut setter_spec = make_spec("fullscreen-setter", fullscreen, 32);
        setter_spec.minimum_anchor_bytes = 3;
        let setter =
            unique_semantic_signature_match(reference, candidate, &setter_spec)?.rva;
        if !has_fullscreen_setter_contract(candidate, setter) {
            return aerr("candidate fullscreen setter contract changed");
        }
        result.insert(
            "user_game_settings_fullscreen_setter_rva".to_string(),
            Value::from(format_rva(setter)?),
        );
    }
    if let Some(fmod) = &source.fmod {
        let bridge = derive_fmod_output_device_bridge(reference, candidate, fmod)?;
        result.insert("fmod_output_device_bridge".to_string(), bridge);
    } else if let Some(fallback) = fallback {
        if let Some(bridge) = derive_fallback_fmod_output_device_bridge(
            fallback, candidate, manifests,
        ) {
            result.insert("fmod_output_device_bridge".to_string(), bridge);
        }
    }
    Ok(Value::Object(result))
}

fn derive_fallback_fmod_output_device_bridge(
    fallback: &ElfImage,
    candidate: &ElfImage,
    manifests: &[String],
) -> Option<Value> {
    if fallback.build_id == candidate.build_id {
        return None;
    }
    let attempt = (|| -> AResult<Value> {
        fallback.validate_toolchain()?;
        let source = load_reference_runtime_profile(manifests, &fallback.build_id)?;
        let Some(fmod) = source.fmod.as_ref() else {
            return aerr("no FMOD bridge in fallback manifests");
        };
        derive_fmod_output_device_bridge(fallback, candidate, fmod)
    })();
    attempt.ok()
}

// ---------------------------------------------------------------------------
// Registry initializer helpers.
// ---------------------------------------------------------------------------

fn find_registry_function_entry(
    candidate: &ElfImage,
    body_rva: u64,
    reference_prologue: &[Insn],
) -> AResult<u64> {
    let prologue_instruction_count = 8usize;
    let maximum_prologue_bytes = 64u64;
    if reference_prologue.len() != prologue_instruction_count
        || body_rva < maximum_prologue_bytes
    {
        return aerr("reference registry prologue shape is invalid");
    }
    let mut entries = Vec::new();
    for rva in body_rva - maximum_prologue_bytes..body_rva {
        let Ok(instructions) = disassemble(candidate, rva, prologue_instruction_count) else {
            continue;
        };
        let last = instructions.last().unwrap();
        if last.address + last.size != body_rva {
            continue;
        }
        let mut shape_ok = true;
        for (index, (reference_instruction, candidate_instruction)) in reference_prologue
            .iter()
            .zip(instructions.iter())
            .enumerate()
        {
            let wildcard = index == 7;
            let reference_shape = semantic_shape(reference_instruction, wildcard, false);
            let candidate_shape = semantic_shape(candidate_instruction, wildcard, false);
            if reference_shape != candidate_shape {
                shape_ok = false;
                break;
            }
        }
        if !shape_ok {
            continue;
        }
        let frame = instructions.last().unwrap();
        if frame.mnemonic == "sub"
            && frame.operands.len() == 2
            && matches!(&frame.operands[0].kind, OperandKind::Reg(id) if *id == REG_RSP)
            && matches!(&frame.operands[1].kind, OperandKind::Imm(value) if (0x20..=0x400).contains(value) && value % 8 == 0)
        {
            entries.push(rva);
        }
    }
    if entries.len() != 1 {
        return aerr("registry initializer body has no unique bounded prologue");
    }
    Ok(entries[0])
}

fn find_renamed_registry_body_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    reference_body: &[Insn],
    minimum_anchor_bytes: usize,
) -> AResult<SignatureMatch> {
    let clear_index = 4usize;
    let mut clear_spec = make_spec(
        "registry-initializer-clear",
        reference_body[clear_index].address,
        4,
    );
    clear_spec.allow_registry_object_size_change = true;
    clear_spec.minimum_anchor_bytes = minimum_anchor_bytes;
    clear_spec.registry_size_indices = vec![0, 0];
    let clear_matches =
        find_signature_matches(reference, candidate, &clear_spec, true)?;
    let mut body_spec = make_spec(
        "registry-initializer-body",
        reference_body[0].address,
        reference_body.len(),
    );
    body_spec.allow_registry_object_size_change = true;
    body_spec.minimum_anchor_bytes = minimum_anchor_bytes;
    body_spec.registry_size_indices = vec![0, 4];
    body_spec.renamed_register_indices = vec![3, 8, 9, 10];
    let lead = reference_body[clear_index].address - reference_body[0].address;
    let mut found: Vec<SignatureMatch> = Vec::new();
    for clear in &clear_matches {
        if clear.rva < lead {
            continue;
        }
        let attempt = (|| -> AResult<SignatureMatch> {
            let body = disassemble(candidate, clear.rva - lead, reference_body.len())?;
            if body[clear_index].address != clear.rva {
                return aerr("clear index mismatch");
            }
            validate_semantic_match(reference_body, &body, &body_spec)?;
            Ok(SignatureMatch {
                rva: clear.rva - lead,
                reference_instructions: reference_body.to_vec(),
                candidate_instructions: body,
            })
        })();
        if let Ok(m) = attempt {
            found.push(m);
        }
    }
    if found.len() != 1 {
        return aerr(format!(
            "signature registry-initializer-body matched {} candidate locations with renamed registers",
            found.len()
        ));
    }
    Ok(found.into_iter().next().unwrap())
}

fn find_registry_signature_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
) -> AResult<SignatureMatch> {
    let body_instruction_index = 8usize;
    let body_instruction_count = 11usize;
    let reference_full = disassemble(
        reference,
        spec.reference_rva,
        spec.instruction_count,
    )?;
    if reference_full.len() < body_instruction_index + body_instruction_count {
        return aerr("reference registry signature is incomplete");
    }
    let mut body_spec = make_spec(
        "registry-initializer-body",
        reference_full[body_instruction_index].address,
        body_instruction_count,
    );
    body_spec.allow_registry_object_size_change = true;
    body_spec.minimum_anchor_bytes = spec.minimum_anchor_bytes;
    body_spec.registry_size_indices = vec![0, 4];
    let body_match = match find_signature_match(reference, candidate, &body_spec) {
        Ok(m) => m,
        Err(_) => find_renamed_registry_body_match(
            reference,
            candidate,
            &reference_full[body_instruction_index
                ..body_instruction_index + body_instruction_count],
            spec.minimum_anchor_bytes,
        )?,
    };
    let candidate_entry = find_registry_function_entry(
        candidate,
        body_match.rva,
        &reference_full[..body_instruction_index],
    )?;
    let candidate_full = disassemble(candidate, candidate_entry, spec.instruction_count)?;
    if candidate_full[body_instruction_index].address != body_match.rva {
        return aerr("candidate registry signature is incomplete");
    }
    Ok(SignatureMatch {
        rva: candidate_entry,
        reference_instructions: reference_full,
        candidate_instructions: candidate_full,
    })
}

fn direct_call_target(instruction: &Insn, description: &str) -> AResult<i64> {
    if instruction.mnemonic != "call"
        || instruction.operands.len() != 1
        || !matches!(instruction.operands[0].kind, OperandKind::Imm(_))
    {
        return aerr(format!("{description} is not one direct call"));
    }
    match instruction.operands[0].kind {
        OperandKind::Imm(value) => Ok(value),
        _ => unreachable!(),
    }
}

fn direct_jump_target(instruction: &Insn, description: &str) -> AResult<i64> {
    if instruction.mnemonic != "jmp"
        || instruction.operands.len() != 1
        || !matches!(instruction.operands[0].kind, OperandKind::Imm(_))
    {
        return aerr(format!("{description} is not one direct jump"));
    }
    match instruction.operands[0].kind {
        OperandKind::Imm(value) => Ok(value),
        _ => unreachable!(),
    }
}

fn find_constructor_boundary_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
    candidate_entries: &[u64],
) -> AResult<SignatureMatch> {
    let reference_wrapper = disassemble(reference, spec.reference_rva, 1)?;
    let reference_target = direct_jump_target(
        &reference_wrapper[0],
        "reference constructor boundary",
    )?;
    let target_spec = make_spec(
        &format!("{}-target", spec.name),
        reference_target as u64,
        spec.instruction_count,
    );
    let target_match = find_signature_match(reference, candidate, &target_spec)?;
    let mut found = Vec::new();
    for entry in candidate_entries {
        let attempt = (|| -> AResult<SignatureMatch> {
            let wrapper = disassemble(candidate, *entry, 1)?;
            let target =
                direct_jump_target(&wrapper[0], "candidate constructor boundary")?;
            if target as u64 != target_match.rva {
                return aerr("wrapper target mismatch");
            }
            Ok(SignatureMatch {
                rva: *entry,
                reference_instructions: reference_wrapper.clone(),
                candidate_instructions: wrapper,
            })
        })();
        if let Ok(m) = attempt {
            found.push(m);
        }
    }
    if found.len() != 1 {
        return aerr(format!(
            "{} no longer targets its verified boundary",
            spec.name
        ));
    }
    Ok(found.into_iter().next().unwrap())
}

fn rip_targets(instruction: &Insn) -> Vec<i128> {
    let mut targets = Vec::new();
    for operand in &instruction.operands {
        if let OperandKind::Mem(memory) = &operand.kind {
            if memory.base == REG_RIP {
                targets.push(
                    instruction.address as i128
                        + instruction.size as i128
                        + memory.disp as i128,
                );
            }
        }
    }
    targets
}

fn is_register_operand(operand: &Operand, register: u16) -> bool {
    matches!(&operand.kind, OperandKind::Reg(id) if *id == register)
}

fn jni_singleton_publication(image: &ElfImage, entry: u64) -> AResult<Vec<Insn>> {
    for frame in [0usize, 2] {
        let Ok(decoded) = disassemble(image, entry, frame + 3) else {
            continue;
        };
        if frame != 0 {
            let push = &decoded[0];
            let link = &decoded[1];
            if !(push.mnemonic == "push"
                && push.operands.len() == 1
                && is_register_operand(&push.operands[0], REG_RBP)
                && link.mnemonic == "mov"
                && link.operands.len() == 2
                && is_register_operand(&link.operands[0], REG_RBP)
                && is_register_operand(&link.operands[1], REG_RSP))
            {
                continue;
            }
        }
        let load = &decoded[frame];
        let exchange = &decoded[frame + 1];
        let store = &decoded[frame + 2];
        let object_targets = rip_targets(load);
        let slot_targets = rip_targets(exchange);
        let stored_targets = rip_targets(store);
        if load.mnemonic == "lea"
            && load.operands.len() == 2
            && is_register_operand(&load.operands[0], REG_RAX)
            && exchange.mnemonic == "xchg"
            && exchange.operands.len() == 2
            && exchange.operands[0].size == 8
            && is_register_operand(&exchange.operands[1], REG_RAX)
            && store.mnemonic == "mov"
            && store.operands.len() == 2
            && store.operands[0].size == 8
            && is_register_operand(&store.operands[1], REG_RAX)
            && object_targets.len() == 1
            && slot_targets.len() == 1
            && stored_targets.len() == 1
            && object_targets[0] == stored_targets[0]
            && (object_targets[0] == slot_targets[0] + 8
                || object_targets[0] + 0x38 == slot_targets[0])
        {
            return Ok(decoded[frame..].to_vec());
        }
    }
    aerr(format!(
        "JNI singleton initializer at {} does not publish its singleton",
        format_rva(entry)?
    ))
}

fn find_jni_singleton_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
    candidate_entries: &[u64],
) -> AResult<SignatureMatch> {
    if let Ok(m) = find_signature_match(reference, candidate, spec) {
        return Ok(m);
    }
    let reference_publication =
        jni_singleton_publication(reference, spec.reference_rva)?;
    let mut publication_spec = make_spec(
        "jni-singleton-publication",
        reference_publication[0].address,
        reference_publication.len(),
    );
    publication_spec.minimum_anchor_bytes = 3;
    let found = find_signature_match(reference, candidate, &publication_spec)?;
    for entry in candidate_entries {
        let Ok(publication) = jni_singleton_publication(candidate, *entry) else {
            continue;
        };
        if publication[0].address == found.rva {
            return Ok(SignatureMatch {
                rva: *entry,
                reference_instructions: reference_publication,
                candidate_instructions: publication,
            });
        }
    }
    aerr("JNI singleton initializer is not a leading constructor")
}
// ---------------------------------------------------------------------------
// Leading constructors, registry slot and the profile derivation itself.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LeadingConstructors {
    reference_index: Vec<usize>,
    candidate_offsets: Vec<usize>,
    candidate_entries: Vec<u64>,
    window: usize,
    jni_singleton: SignatureMatch,
}

fn leading_constructor_window(candidate_init_len: usize) -> AResult<usize> {
    let window = (LEADING_CONSTRUCTOR_WINDOW as i128)
        .min(candidate_init_len as i128 - LEADING_CONSTRUCTOR_BEGIN as i128 - 1);
    if window < LEADING_CONSTRUCTOR_COUNT as i128 {
        return aerr("init-array shape is not derivable");
    }
    Ok(window as usize)
}

fn match_leading_constructors(
    reference: &ElfImage,
    candidate: &ElfImage,
    constructor_anchors: &Value,
    jni_spec: &SignatureSpec,
    reference_init: &[u64],
    candidate_init: &[u64],
) -> AResult<LeadingConstructors> {
    let moved = "constructor moved outside verified init-array boundary";
    let end = LEADING_CONSTRUCTOR_BEGIN + LEADING_CONSTRUCTOR_COUNT;
    if reference_init.len() < end || candidate_init.len() < end {
        return aerr("init-array shape is not derivable");
    }
    let window = leading_constructor_window(candidate_init.len())?;
    let candidate_entries: Vec<u64> = candidate_init
        [LEADING_CONSTRUCTOR_BEGIN..LEADING_CONSTRUCTOR_BEGIN + window]
        .to_vec();
    let Some(anchors_map) = constructor_anchors.as_object() else {
        return aerr("constructor anchors are invalid");
    };
    if anchors_map.len() != LEADING_CONSTRUCTOR_COUNT {
        return aerr("constructor anchors are invalid");
    }
    let mut reference_index: Vec<usize> = Vec::new();
    for key in anchors_map.keys() {
        let valid_digits = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
        let parsed: Option<usize> = key.parse().ok();
        match parsed {
            Some(index)
                if valid_digits
                    && (LEADING_CONSTRUCTOR_BEGIN..LEADING_CONSTRUCTOR_BEGIN + LEADING_CONSTRUCTOR_WINDOW)
                        .contains(&index)
                    && index < reference_init.len() => {}
            _ => return aerr(moved),
        }
        reference_index.push(parsed.unwrap());
    }
    reference_index.sort_unstable();
    if reference_init.len() <= reference_index[reference_index.len() - 1] + 1 {
        return aerr("init-array shape is not derivable");
    }
    let mut candidate_offsets: Vec<usize> = Vec::new();
    let mut jni_match: Option<SignatureMatch> = None;
    for index in &reference_index {
        let reference_entry = reference_init[*index];
        let name = format!("constructor-{index}");
        if parse_rva(jget(constructor_anchors, &index.to_string()), &name)?
            != reference_entry
        {
            return aerr(moved);
        }
        let m = if reference_entry == jni_spec.reference_rva {
            let found = find_jni_singleton_match(
                reference,
                candidate,
                jni_spec,
                &candidate_entries,
            )?;
            jni_match = Some(found.clone());
            found
        } else {
            let constructor_spec = make_spec(&name, reference_entry, 24);
            let first = disassemble(reference, reference_entry, 1)?;
            if first[0].mnemonic == "jmp" {
                find_constructor_boundary_match(
                    reference,
                    candidate,
                    &constructor_spec,
                    &candidate_entries,
                )?
            } else {
                find_signature_match(reference, candidate, &constructor_spec)?
            }
        };
        if !candidate_entries.contains(&m.rva) {
            return aerr(moved);
        }
        let candidate_offset = candidate_entries
            .iter()
            .position(|entry| *entry == m.rva)
            .unwrap();
        if candidate_offsets.contains(&candidate_offset) {
            return aerr(moved);
        }
        candidate_offsets.push(candidate_offset);
    }
    let Some(jni_match) = jni_match else {
        return aerr("JNI singleton initializer is not a leading constructor");
    };
    Ok(LeadingConstructors {
        candidate_entries: candidate_offsets
            .iter()
            .map(|offset| candidate_entries[*offset])
            .collect(),
        reference_index,
        candidate_offsets,
        window,
        jni_singleton: jni_match,
    })
}

fn direct_calls_before_return(image: &ElfImage, entry: u64) -> AResult<Vec<i64>> {
    let mut targets: Vec<i64> = Vec::new();
    let mut address = entry as i128;
    for count in 0..64 {
        let instruction = disassemble(image, address as u64, 1)?[0].clone();
        if instruction.has_group(InsnGroupType::CS_GRP_RET) {
            break;
        }
        if count == 0 {
            // Python suppresses the failed-jump error and still records a
            // first-instruction call below; only a real jump skips ahead.
            if let Ok(target) = direct_jump_target(&instruction, "") {
                address = target as i128;
                continue;
            }
        }
        if let Ok(target) = direct_call_target(&instruction, "") {
            targets.push(target);
        }
        address += instruction.size as i128;
    }
    Ok(targets)
}

fn constant_operations(
    instructions: &[Insn],
) -> HashMap<(String, i64), usize> {
    let mut counts: HashMap<(String, i64), usize> = HashMap::new();
    for instruction in instructions {
        if ["cmp", "and", "shr", "shl", "sar"].contains(&instruction.mnemonic.as_str())
            && instruction.operands.len() == 2
        {
            if let OperandKind::Imm(value) = instruction.operands[1].kind {
                *counts
                    .entry((instruction.mnemonic.clone(), value))
                    .or_insert(0) += 1;
            }
        }
    }
    counts
}

fn find_leading_constructor_callee(
    reference: &ElfImage,
    candidate: &ElfImage,
    spec: &SignatureSpec,
    reference_init: &[u64],
    leading: &LeadingConstructors,
) -> AResult<SignatureMatch> {
    let mut scan_error: Option<String> = None;
    for (offset, index) in leading.reference_index.iter().enumerate() {
        let reference_calls = match direct_calls_before_return(
            reference,
            reference_init[*index],
        ) {
            Ok(calls) => calls,
            Err(error) => {
                if scan_error.is_none() {
                    scan_error = Some(format!(
                        "reference constructor {index} does not decode: {error}"
                    ));
                }
                continue;
            }
        };
        let reference_position = reference_calls
            .iter()
            .position(|target| *target as u64 == spec.reference_rva);
        let Some(reference_position) = reference_position else {
            continue;
        };
        let candidate_calls = direct_calls_before_return(
            candidate,
            leading.candidate_entries[offset],
        )
        .map_err(|error| {
            format!(
                "signature {} caller does not decode in the candidate: {error}",
                spec.name
            )
        })?;
        if candidate_calls.len() != reference_calls.len() {
            return aerr(format!(
                "signature {} caller made a different number of calls",
                spec.name
            ));
        }
        let rva = candidate_calls[reference_position] as u64;
        let reference_code = disassemble(
            reference,
            spec.reference_rva,
            spec.instruction_count,
        )?;
        let candidate_code =
            disassemble(candidate, rva, spec.instruction_count)?;
        let candidate_reach = disassemble(
            candidate,
            rva,
            spec.instruction_count + 16,
        )?;
        let wanted = constant_operations(&reference_code);
        let available = constant_operations(&candidate_reach);
        let missing = wanted.iter().any(|(key, count)| {
            available.get(key).copied().unwrap_or(0) < *count
        });
        if wanted.is_empty() || missing {
            return aerr(format!(
                "signature {} caller's call does not keep the wrapper's constants",
                spec.name
            ));
        }
        return Ok(SignatureMatch {
            rva,
            reference_instructions: reference_code,
            candidate_instructions: candidate_code,
        });
    }
    let mut message = format!(
        "signature {} is not called by a leading constructor",
        spec.name
    );
    if let Some(error) = scan_error {
        message.push_str(&format!(" ({error})"));
    }
    aerr(message)
}

fn mapped_rip_target(
    m: &SignatureMatch,
    reference_target: u64,
    description: &str,
) -> AResult<u64> {
    let mut candidate_targets: Vec<i128> = Vec::new();
    for (reference_instruction, candidate_instruction) in m
        .reference_instructions
        .iter()
        .zip(m.candidate_instructions.iter())
    {
        let reference_rip = rip_targets(reference_instruction);
        if reference_rip.contains(&(reference_target as i128)) {
            let targets = rip_targets(candidate_instruction);
            if targets.len() != reference_rip.len() {
                return aerr(format!(
                    "{description} RIP-relative operand count changed"
                ));
            }
            for (position, target) in reference_rip.iter().enumerate() {
                if *target == reference_target as i128 {
                    candidate_targets.push(targets[position]);
                }
            }
        }
    }
    let unique: HashSet<i128> = candidate_targets.iter().copied().collect();
    if candidate_targets.is_empty() || unique.len() != 1 {
        return aerr(format!("{description} has no unique mapped RIP target"));
    }
    Ok(candidate_targets[0] as u64)
}

fn derive_registry_slot(candidate: &ElfImage, initializer_rva: u64) -> AResult<u64> {
    candidate.require_code_rva(initializer_rva, 1)?;
    let offset = candidate.rva_to_offset(initializer_rva, 1)?;
    let window_size = REGISTRY_INITIALIZER_MAX_BYTES
        .min(candidate.file_size.saturating_sub(offset));
    let window = candidate
        .bytes_at(offset, window_size, "registry initializer")?
        .to_vec();
    let cs = make_decoder()?;
    let decoded = cs
        .disasm_all(&window, initializer_rva)
        .map_err(|_| "pre-JNI registry initializer has no bounded return".to_string())?;
    let instructions = collect_insns(&cs, decoded.as_ref());
    let mut stores: Vec<i128> = Vec::new();
    let mut expected_address = initializer_rva as i128;
    let mut found_return = false;
    for instruction in &instructions {
        if instruction.address as i128 != expected_address || instruction.size == 0 {
            return aerr("registry initializer disassembly is not contiguous");
        }
        expected_address += instruction.size as i128;
        if instruction.mnemonic == "mov"
            && instruction.operands.len() == 2
            && matches!(&instruction.operands[0].kind, OperandKind::Mem(m) if m.base == REG_RIP && instruction.operands[0].size == 8)
            && matches!(&instruction.operands[1].kind, OperandKind::Reg(id) if *id == REG_RBX)
        {
            let disp = match &instruction.operands[0].kind {
                OperandKind::Mem(m) => m.disp,
                _ => unreachable!(),
            };
            stores.push(
                instruction.address as i128 + instruction.size as i128 + disp as i128,
            );
        }
        if instruction.has_group(InsnGroupType::CS_GRP_RET) {
            found_return = true;
            break;
        }
    }
    if !found_return {
        return aerr("pre-JNI registry initializer has no bounded return");
    }
    if stores.len() != 1 {
        return aerr(
            "pre-JNI registry initializer does not publish one unique slot",
        );
    }
    let slot = stores[0];
    if slot % 8 != 0 {
        return aerr("pre-JNI registry slot is not pointer-aligned");
    }
    candidate.require_writable_rva(slot as u64, 8)?;
    Ok(slot as u64)
}

fn validate_reference_registry_slot(
    reference: &ElfImage,
    bootstrap: &Value,
) -> AResult<()> {
    let initializer = parse_rva(
        jget(bootstrap, "registry_initializer"),
        "reference registry initializer",
    )?;
    let expected_slot = parse_rva(
        jget(bootstrap, "registry_slot"),
        "reference registry slot",
    )?;
    if derive_registry_slot(reference, initializer)? != expected_slot {
        return aerr("reference registry slot does not match its ELF initializer");
    }
    Ok(())
}

fn bridge_map(profile: &Value) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    if let Some(entries) = jget(profile, "bridge_entries").as_array() {
        for entry in entries {
            if let Some(label) = jget(entry, "label").as_str() {
                map.insert(label.to_string(), entry.clone());
            }
        }
    }
    map
}

fn create_signature_specs(profile: &Value, anchors: &Value) -> Vec<SignatureSpec> {
    let bridges = bridge_map(profile);
    let bridge_rva = |label: &str, description: &str| -> u64 {
        parse_rva(
            jget(jget_or(bridges.get(label)), "rva"),
            description,
        )
        .unwrap_or(0)
    };
    let data_seeds = jget(profile, "data_seeds");
    let bootstrap = jget(profile, "native_pre_jni_bootstrap");
    let seed_rva = |name: &str, description: &str| -> u64 {
        parse_rva(jget(data_seeds, name), description).unwrap_or(0)
    };
    let mut registry_spec = make_spec(
        "registry-initializer",
        parse_rva(
            jget(bootstrap, "registry_initializer"),
            "registry initializer",
        )
        .unwrap_or(0),
        20,
    );
    registry_spec.allow_registry_object_size_change = true;
    vec![
        make_spec("small-allocate", bridge_rva("small-allocate", "small allocate"), 24),
        make_spec("usable-size", bridge_rva("usable-size", "usable size"), 18),
        make_spec("reallocate", bridge_rva("reallocate", "reallocate"), 24),
        make_spec("allocate", bridge_rva("allocate", "allocate"), 24),
        make_spec(
            "aligned-allocate-direct",
            bridge_rva("aligned-allocate-direct", "aligned allocate"),
            24,
        ),
        make_spec("free", bridge_rva("free", "free"), 24),
        make_spec(
            "arena-initializer",
            seed_rva("arena_initializer", "arena initializer"),
            24,
        ),
        make_spec(
            "allocator-thread-initializer",
            seed_rva("allocator_thread_initializer", "thread initializer"),
            19,
        ),
        registry_spec,
        make_spec(
            "allocator-object-initializer",
            parse_rva(
                jget(anchors, "allocator_object_initializer_rva"),
                "allocator object anchor",
            )
            .unwrap_or(0),
            19,
        ),
        make_spec(
            "empty-string-initializer",
            parse_rva(
                jget(anchors, "empty_string_initializer_rva"),
                "empty string anchor",
            )
            .unwrap_or(0),
            23,
        ),
        make_spec(
            "jni-singleton-initializer",
            parse_rva(
                jget(anchors, "jni_singleton_initializer_rva"),
                "JNI singleton anchor",
            )
            .unwrap_or(0),
            11,
        ),
    ]
}

fn remapped_constructor_ranges(
    ranges: &Value,
    candidate_offsets: &[usize],
    reference_count: i128,
    candidate_count: i128,
    reference_index: &[usize],
    window: usize,
) -> AResult<Value> {
    let cannot_fit = "reference constructor range cannot fit candidate init-array";
    let leading_end = *reference_index.last().unwrap_or(&0) as i128 + 1;
    let candidate_leading_end = LEADING_CONSTRUCTOR_BEGIN as i128 + window as i128;
    let ranges = validated_ranges(ranges, "reference constructor ranges", reference_count)?;
    if ranges[0].0 < LEADING_CONSTRUCTOR_BEGIN as i128
        || ranges[ranges.len() - 1].0 > leading_end
        || ranges[ranges.len() - 1].1 != reference_count
        || reference_count <= leading_end
        || candidate_count <= candidate_leading_end
    {
        return aerr(cannot_fit);
    }
    let mut runs = vec![true; window];
    for offset in candidate_offsets {
        if *offset < runs.len() {
            runs[*offset] = false;
        }
    }
    for (begin, end) in &ranges {
        for (offset, index) in reference_index.iter().enumerate() {
            if *begin <= *index as i128 && (*index as i128) < *end {
                runs[candidate_offsets[offset]] = true;
            }
        }
    }
    let mut result: Vec<(i128, i128)> = Vec::new();
    let mut run_begin: Option<i128> = None;
    for (offset, run) in runs.iter().enumerate() {
        let index = LEADING_CONSTRUCTOR_BEGIN as i128 + offset as i128;
        if *run {
            if run_begin.is_none() {
                run_begin = Some(index);
            }
        } else if let Some(begin) = run_begin.take() {
            result.push((begin, index));
            run_begin = None;
        }
    }
    result.push((
        if let Some(begin) = run_begin {
            begin
        } else {
            candidate_leading_end
        },
        candidate_count,
    ));
    let validated = validated_ranges(
        &ranges_to_json(&result),
        "derived constructor ranges",
        candidate_count,
    )?;
    Ok(ranges_to_json(&validated))
}

fn check_derivation_inputs(
    reference: &ElfImage,
    candidate: &ElfImage,
    reference_sidecar: &Value,
) -> AResult<(Vec<u64>, Vec<u64>)> {
    if reference.build_id != jget(reference_sidecar, "elf_build_id").as_str().unwrap_or("")
        || reference.sha256
            != jget(reference_sidecar, "payload_sha256").as_str().unwrap_or("")
    {
        return aerr("reference ELF bytes do not match the exact sidecar identity");
    }
    if candidate.build_id == reference.build_id
        || candidate.sha256 == reference.sha256
    {
        return aerr("candidate must be a distinct Roblox payload");
    }
    reference.validate_toolchain()?;
    candidate.validate_toolchain()?;
    let exports = candidate.exported_functions()?;
    let missing: Vec<&str> = REQUIRED_EXPORTS
        .iter()
        .filter(|name| !exports.contains_key(**name))
        .copied()
        .collect();
    if !missing.is_empty() {
        let mut sorted = missing.clone();
        sorted.sort_unstable();
        return aerr(format!(
            "candidate is missing required JNI exports: {}",
            sorted.join(", ")
        ));
    }
    let reference_init = reference.init_array_relocations()?;
    let candidate_init = candidate.init_array_relocations()?;
    let profile = jget(reference_sidecar, "profile");
    if reference_init.len() as i128
        != j_int(jget(profile, "init_array_count")).unwrap_or(-1)
    {
        return aerr(
            "reference sidecar init-array count differs from ELF metadata",
        );
    }
    if candidate_init.len() < 8 {
        return aerr("candidate init-array is unexpectedly short");
    }
    Ok((reference_init, candidate_init))
}

fn derive_profile(
    reference: &ElfImage,
    candidate: &ElfImage,
    reference_sidecar: &Value,
) -> AResult<(Value, Value)> {
    require_capstone()?;
    let (reference_init, candidate_init) =
        check_derivation_inputs(reference, candidate, reference_sidecar)?;
    let reference_profile = jget(reference_sidecar, "profile").clone();
    let anchors = jget(reference_sidecar, "derivation_anchors").clone();
    let mut matches: HashMap<String, SignatureMatch> = HashMap::new();
    let mut allocate_matches: Vec<SignatureMatch> = Vec::new();
    let mut called_by_leading: Vec<SignatureSpec> = Vec::new();
    let mut leading: Option<LeadingConstructors> = None;
    for spec in create_signature_specs(&reference_profile, &anchors) {
        if spec.name == "allocate" {
            allocate_matches =
                find_signature_matches(reference, candidate, &spec, true)?;
        } else if spec.name == "registry-initializer" {
            let m = find_registry_signature_match(reference, candidate, &spec)?;
            matches.insert(spec.name.clone(), m);
        } else if spec.name == "jni-singleton-initializer" {
            let found = match_leading_constructors(
                reference,
                candidate,
                jget(&anchors, "constructor_rvas"),
                &spec,
                &reference_init,
                &candidate_init,
            )?;
            matches.insert(spec.name.clone(), found.jni_singleton.clone());
            leading = Some(found);
        } else {
            match find_signature_match(reference, candidate, &spec) {
                Ok(m) => {
                    matches.insert(spec.name.clone(), m);
                }
                Err(error) => {
                    if (spec.name != "small-allocate" && spec.name != "free")
                        || error
                            != format!(
                                "signature {} matched 0 candidate locations",
                                spec.name
                            )
                    {
                        return aerr(error);
                    }
                    called_by_leading.push(spec);
                }
            }
        }
    }
    for spec in &called_by_leading {
        let m = find_leading_constructor_callee(
            reference,
            candidate,
            spec,
            &reference_init,
            leading.as_ref().expect("leading constructors matched"),
        )?;
        matches.insert(spec.name.clone(), m);
    }

    let get_match = |matches: &HashMap<String, SignatureMatch>, name: &str| -> AResult<SignatureMatch> {
        matches
            .get(name)
            .cloned()
            .ok_or_else(|| format!("signature {name} matched 0 candidate locations"))
    };

    let registry_match = get_match(&matches, "registry-initializer")?;
    let reference_bridges = bridge_map(&reference_profile);
    let reference_allocate = parse_rva(
        jget(jget_or(reference_bridges.get("allocate")), "rva"),
        "reference allocate",
    )?;
    if direct_call_target(
        &registry_match.reference_instructions[9],
        "reference registry allocator call",
    )? as u64
        != reference_allocate
    {
        return aerr(
            "reference registry initializer does not call its allocator bridge",
        );
    }
    let candidate_allocate = direct_call_target(
        &registry_match.candidate_instructions[9],
        "candidate registry allocator call",
    )?;
    let selected_allocate: Vec<SignatureMatch> = allocate_matches
        .into_iter()
        .filter(|m| m.rva as i64 == candidate_allocate)
        .collect();
    if selected_allocate.len() != 1 {
        return aerr(
            "signature allocate candidates do not identify exactly one registry allocator call",
        );
    }
    matches.insert("allocate".to_string(), selected_allocate[0].clone());
    let singleton_match = get_match(&matches, "jni-singleton-initializer")?;

    let mut candidate_bridge_entries: Vec<Value> = Vec::new();
    for entry in jget(&reference_profile, "bridge_entries")
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let label = jget(&entry, "label").as_str().unwrap_or("").to_string();
        let mut candidate_entry = Map::new();
        candidate_entry.insert(
            "rva".to_string(),
            Value::from(format_rva(get_match(&matches, &label)?.rva)?),
        );
        candidate_entry.insert("kind".to_string(), jget(&entry, "kind").clone());
        candidate_entry.insert("label".to_string(), jget(&entry, "label").clone());
        candidate_bridge_entries.push(Value::Object(candidate_entry));
    }
    let candidate_bridge_map: HashMap<String, Value> = candidate_bridge_entries
        .iter()
        .filter_map(|entry| {
            jget(entry, "label")
                .as_str()
                .map(|label| (label.to_string(), entry.clone()))
        })
        .collect();

    let reference_seeds = jget(&reference_profile, "data_seeds").clone();
    let allocator_slot = mapped_rip_target(
        &get_match(&matches, "allocator-object-initializer")?,
        parse_rva(
            jget(&reference_seeds, "allocator_object_slot"),
            "allocator object slot",
        )?,
        "allocator object slot",
    )?;
    let empty_string_slot = mapped_rip_target(
        &get_match(&matches, "empty-string-initializer")?,
        parse_rva(
            jget(&reference_seeds, "empty_string_slot"),
            "empty string slot",
        )?,
        "empty string slot",
    )?;
    let jni_singleton_slot = mapped_rip_target(
        &singleton_match,
        parse_rva(
            jget(&reference_seeds, "jni_singleton_slot"),
            "JNI singleton slot",
        )?,
        "JNI singleton slot",
    )?;
    let arena_guard_slot = mapped_rip_target(
        &get_match(&matches, "arena-initializer")?,
        parse_rva(
            jget(&reference_seeds, "arena_guard_slot"),
            "arena guard slot",
        )?,
        "arena guard slot",
    )?;
    let arena_table_slot = mapped_rip_target(
        &get_match(&matches, "usable-size")?,
        parse_rva(
            jget(&reference_seeds, "arena_table_slot"),
            "arena table slot",
        )?,
        "arena table slot",
    )?;
    for slot in [
        allocator_slot,
        empty_string_slot,
        jni_singleton_slot,
        arena_guard_slot,
        arena_table_slot,
    ] {
        candidate.require_writable_rva(slot, 8)?;
    }

    validate_reference_registry_slot(
        reference,
        jget(&reference_profile, "native_pre_jni_bootstrap"),
    )?;

    let registry_match = get_match(&matches, "registry-initializer")?;
    let registry_initializer = registry_match.rva;
    let registry_slot = derive_registry_slot(candidate, registry_initializer)?;
    let allocate_rva = parse_rva(
        jget(
            jget_or(candidate_bridge_map.get("allocate")),
            "rva",
        ),
        "derived allocate",
    )?;
    let free_rva = parse_rva(
        jget(jget_or(candidate_bridge_map.get("free")), "rva"),
        "derived free",
    )?;
    let registry_call = &registry_match.candidate_instructions[9];
    if registry_call.operands.len() != 1
        || !matches!(registry_call.operands[0].kind, OperandKind::Imm(value) if value as u64 == allocate_rva)
    {
        return aerr(
            "registry initializer no longer calls the derived native allocator",
        );
    }

    let leading = leading.expect("leading constructors matched");
    let init_section = candidate.section(".init_array").clone();
    let reference_count = j_int(jget(&reference_profile, "init_array_count")).unwrap_or(0);
    let candidate_count = candidate_init.len() as i128;
    let constructor_ranges = remapped_constructor_ranges(
        jget(&reference_profile, "constructor_run_ranges"),
        &leading.candidate_offsets,
        reference_count,
        candidate_count,
        &leading.reference_index,
        leading.window,
    )?;
    let native_ranges = remapped_constructor_ranges(
        jget(
            &reference_profile,
            "native_mimalloc_constructor_run_ranges",
        ),
        &leading.candidate_offsets,
        reference_count,
        candidate_count,
        &leading.reference_index,
        leading.window,
    )?;
    let reference_thread_boundary =
        j_int(jget(&reference_profile, "native_mimalloc_thread_initializer_after_constructor"))
            .unwrap_or(-1);
    let reference_position = leading
        .reference_index
        .iter()
        .position(|index| *index as i128 == reference_thread_boundary);
    let Some(reference_position) = reference_position else {
        return aerr("native allocator TLS boundary is no longer verified");
    };
    let thread_boundary =
        LEADING_CONSTRUCTOR_BEGIN as i128 + leading.candidate_offsets[reference_position] as i128;
    let thread_in_ranges = native_ranges
        .as_array()
        .map(|ranges| {
            ranges.iter().any(|item| {
                let begin = j_int(jget(item, "begin")).unwrap_or(i128::MIN);
                let end = j_int(jget(item, "end_exclusive")).unwrap_or(i128::MIN);
                begin <= thread_boundary && thread_boundary < end
            })
        })
        .unwrap_or(false);
    if !thread_in_ranges {
        return aerr("native allocator TLS boundary is no longer verified");
    }

    let mut data_seeds = Map::new();
    data_seeds.insert(
        "allocator_object_slot".to_string(),
        Value::from(format_rva(allocator_slot)?),
    );
    data_seeds.insert(
        "empty_string_slot".to_string(),
        Value::from(format_rva(empty_string_slot)?),
    );
    data_seeds.insert(
        "jni_singleton_slot".to_string(),
        Value::from(format_rva(jni_singleton_slot)?),
    );
    data_seeds.insert(
        "jni_singleton_bytes".to_string(),
        jget(&reference_seeds, "jni_singleton_bytes").clone(),
    );
    let arena_initializer_rva = get_match(&matches, "arena-initializer")?.rva;
    data_seeds.insert(
        "arena_initializer".to_string(),
        Value::from(format_rva(arena_initializer_rva)?),
    );
    let thread_initializer_rva =
        get_match(&matches, "allocator-thread-initializer")?.rva;
    data_seeds.insert(
        "allocator_thread_initializer".to_string(),
        Value::from(format_rva(thread_initializer_rva)?),
    );
    data_seeds.insert(
        "arena_guard_slot".to_string(),
        Value::from(format_rva(arena_guard_slot)?),
    );
    data_seeds.insert(
        "arena_table_slot".to_string(),
        Value::from(format_rva(arena_table_slot)?),
    );
    data_seeds.insert(
        "arena_table_slot_count".to_string(),
        jget(&reference_seeds, "arena_table_slot_count").clone(),
    );

    let mut native_allocator = Map::new();
    native_allocator.insert(
        "allocate".to_string(),
        Value::from(format_rva(allocate_rva)?),
    );
    native_allocator.insert(
        "deallocate".to_string(),
        Value::from(format_rva(free_rva)?),
    );

    let mut bootstrap = Map::new();
    bootstrap.insert(
        "registry_initializer".to_string(),
        Value::from(format_rva(registry_initializer)?),
    );
    bootstrap.insert(
        "registry_slot".to_string(),
        Value::from(format_rva(registry_slot)?),
    );

    let mut profile = Map::new();
    profile.insert(
        "elf_build_id".to_string(),
        Value::from(candidate.build_id.clone()),
    );
    profile.insert(
        "bridge_entries".to_string(),
        Value::Array(candidate_bridge_entries),
    );
    profile.insert("data_seeds".to_string(), Value::Object(data_seeds));
    profile.insert(
        "native_allocator".to_string(),
        Value::Object(native_allocator),
    );
    profile.insert(
        "init_array_offset".to_string(),
        Value::from(format_rva(init_section.address)?),
    );
    profile.insert(
        "init_array_count".to_string(),
        Value::from(candidate_init.len() as u64),
    );
    profile.insert(
        "constructor_run_ranges".to_string(),
        constructor_ranges,
    );
    profile.insert(
        "native_mimalloc_constructor_run_ranges".to_string(),
        native_ranges,
    );
    profile.insert(
        "native_mimalloc_thread_initializer_after_constructor".to_string(),
        j_int_value(thread_boundary),
    );
    profile.insert(
        "native_pre_jni_bootstrap".to_string(),
        Value::Object(bootstrap),
    );
    profile.insert(
        "default_allocator_strategy".to_string(),
        Value::from("native_mimalloc"),
    );
    let profile = Value::Object(profile);

    let mut constructor_rvas = Map::new();
    let mut sorted_pairs: Vec<(usize, u64)> = leading
        .candidate_offsets
        .iter()
        .copied()
        .zip(leading.candidate_entries.iter().copied())
        .collect();
    sorted_pairs.sort_by_key(|(offset, _)| *offset);
    for (offset, entry) in sorted_pairs {
        constructor_rvas.insert(
            (LEADING_CONSTRUCTOR_BEGIN + offset).to_string(),
            Value::from(format_rva(entry)?),
        );
    }
    let mut derived_anchors = Map::new();
    derived_anchors.insert("signature_version".to_string(), Value::from(1));
    derived_anchors.insert(
        "allocator_object_initializer_rva".to_string(),
        Value::from(format_rva(
            get_match(&matches, "allocator-object-initializer")?.rva,
        )?),
    );
    derived_anchors.insert(
        "empty_string_initializer_rva".to_string(),
        Value::from(format_rva(
            get_match(&matches, "empty-string-initializer")?.rva,
        )?),
    );
    derived_anchors.insert(
        "jni_singleton_initializer_rva".to_string(),
        Value::from(format_rva(singleton_match.rva)?),
    );
    derived_anchors.insert(
        "constructor_rvas".to_string(),
        Value::Object(constructor_rvas),
    );
    let derived_anchors = Value::Object(derived_anchors);
    validate_profile_shape(&profile, &derived_anchors)?;
    Ok((profile, derived_anchors))
}

fn output_documents(
    candidate: &ElfImage,
    metadata: &Value,
    reference_sidecar: &Value,
    profile: Value,
    anchors: Value,
    runtime_compatibility: &Value,
) -> (Value, Value) {
    let version_code = jget(metadata, "version_code").clone();
    let payload_id = format!(
        "{}-{}",
        version_code,
        candidate.build_id
    );
    let mut reference = Map::new();
    reference.insert(
        "elf_build_id".to_string(),
        jget(reference_sidecar, "elf_build_id").clone(),
    );
    reference.insert(
        "payload_sha256".to_string(),
        jget(reference_sidecar, "payload_sha256").clone(),
    );
    let mut sidecar = Map::new();
    sidecar.insert("schema_version".to_string(), Value::from(1));
    sidecar.insert(
        "elf_build_id".to_string(),
        Value::from(candidate.build_id.clone()),
    );
    sidecar.insert(
        "payload_sha256".to_string(),
        Value::from(candidate.sha256.clone()),
    );
    sidecar.insert("payload_id".to_string(), Value::from(payload_id.clone()));
    sidecar.insert(
        "payload_path".to_string(),
        Value::from(format!("payloads/{payload_id}")),
    );
    sidecar.insert("reference".to_string(), Value::Object(reference));
    sidecar.insert("profile".to_string(), profile);
    sidecar.insert("derivation_anchors".to_string(), anchors);

    let mut compatibility_profile = Map::new();
    compatibility_profile.insert(
        "version_name".to_string(),
        jget(metadata, "version_name").clone(),
    );
    compatibility_profile.insert("version_code".to_string(), version_code);
    compatibility_profile.insert(
        "elf_build_id".to_string(),
        Value::from(candidate.build_id.clone()),
    );
    compatibility_profile.insert(
        "status".to_string(),
        Value::from("experimental"),
    );
    compatibility_profile.insert(
        "default_allowed".to_string(),
        Value::Bool(true),
    );
    compatibility_profile.insert(
        "allow_legacy_binary_patches".to_string(),
        Value::Bool(false),
    );
    compatibility_profile.insert(
        "allow_host_abi_bridges".to_string(),
        Value::Bool(true),
    );
    compatibility_profile.insert(
        "allow_host_constructor_replay".to_string(),
        Value::Bool(true),
    );
    compatibility_profile.insert(
        "reason".to_string(),
        Value::from(
            "Machine-derived exact-Build-ID profile for isolated probation only; normal activation requires two successful no-recovery Tier C canaries.",
        ),
    );
    if let Some(runtime_map) = runtime_compatibility.as_object() {
        if !runtime_map.is_empty() {
            for (key, value) in runtime_map {
                compatibility_profile.insert(key.clone(), value.clone());
            }
        }
    }
    let mut manifest = Map::new();
    manifest.insert("schema_version".to_string(), Value::from(1));
    manifest.insert(
        "profiles".to_string(),
        Value::Array(vec![Value::Object(compatibility_profile)]),
    );
    (Value::Object(sidecar), Value::Object(manifest))
}

// ---------------------------------------------------------------------------
// JSON output encoding (Python `json.dumps(..., indent=2, sort_keys=True)`).
// ---------------------------------------------------------------------------

fn escape_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            _ => {
                let code = ch as u32;
                if code < 0x20 || code > 0x7e {
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        out.push_str(&format!("\\u{unit:04x}"));
                    }
                } else {
                    out.push(ch);
                }
            }
        }
    }
    out.push('"');
}

fn encode_json_into(value: &Value, out: &mut String, level: usize) {
    let indent = "  ".repeat(level);
    let inner_indent = "  ".repeat(level + 1);
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(s) => escape_json_string(s, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
            } else {
                out.push_str("[\n");
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&inner_indent);
                    encode_json_into(item, out, level + 1);
                }
                out.push('\n');
                out.push_str(&indent);
                out.push(']');
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
            } else {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push_str("{\n");
                for (index, key) in keys.iter().enumerate() {
                    if index > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&inner_indent);
                    escape_json_string(key, out);
                    out.push_str(": ");
                    encode_json_into(&map[*key], out, level + 1);
                }
                out.push('\n');
                out.push_str(&indent);
                out.push('}');
            }
        }
    }
}

fn encode_json(document: &Value) -> String {
    let mut out = String::new();
    encode_json_into(document, &mut out, 0);
    out.push('\n');
    out
}

use std::sync::atomic::{AtomicU64, Ordering};

fn write_json_atomic(destination: &str, document: &Value) -> AResult<()> {
    let encoded = encode_json(document);
    if destination == "-" {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(encoded.as_bytes())
            .and_then(|()| stdout.flush())
            .map_err(|_| format!("cannot atomically write output: {destination}"))?;
        return Ok(());
    }
    let path = Path::new(destination);
    let parent = python_parent(path);
    if !parent.is_dir() || parent.is_symlink() {
        return aerr(format!(
            "output parent must be a non-symlink directory: {}",
            py_path(&parent)
        ));
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let prefix = format!(".{}.", python_name(path));
    let pid = std::process::id();
    let mut temporary_path: Option<PathBuf> = None;
    let result = (|| -> AResult<()> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file: Option<fs::File> = None;
        for _ in 0..1024 {
            let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let candidate =
                parent.join(format!("{prefix}{pid}-{serial}-{nanos}"));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&candidate)
            {
                Ok(opened) => {
                    temporary_path = Some(candidate);
                    file = Some(opened);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    continue;
                }
                Err(_) => return aerr("__open_failed__"),
            }
        }
        let Some(mut opened) = file else {
            return aerr("__open_failed__");
        };
        let temp = temporary_path.clone().expect("temporary path recorded");
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))
            .map_err(|_| "__write_failed__".to_string())?;
        opened
            .write_all(encoded.as_bytes())
            .map_err(|_| "__write_failed__".to_string())?;
        opened.flush().map_err(|_| "__write_failed__".to_string())?;
        opened.sync_all().map_err(|_| "__write_failed__".to_string())?;
        drop(opened);
        fs::rename(&temp, path).map_err(|_| "__write_failed__".to_string())?;
        temporary_path = None;
        Ok(())
    })();
    if result.is_err() {
        if let Some(temp) = &temporary_path {
            let _ = fs::remove_file(temp);
        }
        return aerr(format!(
            "cannot atomically write output: {}",
            py_path(path)
        ));
    }
    Ok(())
}
// ---------------------------------------------------------------------------
// Top-level analysis and the argparse-compatible command line interface.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Args {
    reference_lib: String,
    reference_profile: String,
    reference_compatibility: Vec<String>,
    runtime_fallback_lib: Option<String>,
    candidate_lib: String,
    payload_metadata: String,
    output: String,
    compatibility_output: String,
}

fn analyze(arguments: &Args) -> AResult<(Value, Value)> {
    let reference_sidecar = validated_sidecar(Path::new(&arguments.reference_profile))?;
    let reference = ElfImage::open(Path::new(&arguments.reference_lib))?;
    let candidate = ElfImage::open(Path::new(&arguments.candidate_lib))?;
    let fallback = arguments
        .runtime_fallback_lib
        .as_deref()
        .map(|path| ElfImage::open(Path::new(path)).ok())
        .unwrap_or(None);
    let metadata = validated_payload_metadata(
        Path::new(&arguments.payload_metadata),
        Path::new(&arguments.candidate_lib),
        &candidate,
    )?;
    let (profile, anchors) =
        derive_profile(&reference, &candidate, &reference_sidecar)?;
    let runtime_compatibility = derive_runtime_compatibility(
        &reference,
        &candidate,
        &arguments.reference_compatibility,
        fallback.as_ref(),
    )?;
    Ok(output_documents(
        &candidate,
        &metadata,
        &reference_sidecar,
        profile,
        anchors,
        &runtime_compatibility,
    ))
}

const OPTION_NAMES: [&str; 9] = [
    "help",
    "reference-lib",
    "reference-profile",
    "reference-compatibility",
    "runtime-fallback-lib",
    "candidate-lib",
    "payload-metadata",
    "output",
    "compatibility-output",
];

const REQUIRED_ORDER: [&str; 6] = [
    "reference-lib",
    "reference-profile",
    "candidate-lib",
    "payload-metadata",
    "output",
    "compatibility-output",
];

const USAGE_PARTS: [&str; 9] = [
    "[-h]",
    "--reference-lib REF",
    "--reference-profile REFJSON",
    "[--reference-compatibility MANIFEST]",
    "[--runtime-fallback-lib LIB]",
    "--candidate-lib LIB",
    "--payload-metadata META",
    "--output PROFILE",
    "--compatibility-output MANIFEST",
];

const OPTIONS_HELP: &str = "  -h, --help            show this help message and exit
  --reference-lib REF
  --reference-profile REFJSON
  --reference-compatibility MANIFEST
                        compatibility manifest containing exact reference
                        runtime anchors
  --runtime-fallback-lib LIB
                        libroblox.so of another build in the compatibility
                        manifests; supplies the FMOD output-device anchors
                        when the reference has none
  --candidate-lib LIB
  --payload-metadata META
  --output PROFILE
  --compatibility-output MANIFEST";

fn terminal_width() -> usize {
    match std::env::var("COLUMNS") {
        Ok(value) => value.trim().parse::<usize>().unwrap_or(80),
        Err(_) => 80,
    }
}

fn usage_text(prog: &str) -> String {
    let width = terminal_width().saturating_sub(2).max(20);
    let prefix = format!("usage: {prog} ");
    let indent = " ".repeat(prefix.len());
    let mut lines: Vec<String> = Vec::new();
    let mut current = prefix.clone();
    for part in USAGE_PARTS {
        let needed = if current == prefix || current == indent {
            part.len()
        } else {
            1 + part.len()
        };
        if current.len() + needed > width && current.len() > indent.len() {
            lines.push(current);
            current = format!("{indent}{part}");
        } else {
            if current != prefix && current != indent {
                current.push(' ');
            }
            current.push_str(part);
        }
    }
    lines.push(current);
    lines.join("\n")
}

fn help_text(prog: &str) -> String {
    format!(
        "{}\n\nDerive a probationary Roblox HostAbi sidecar\n\noptions:\n{}\n",
        usage_text(prog),
        OPTIONS_HELP
    )
}

#[derive(Debug, Clone, PartialEq)]
struct ParseFailure {
    code: i32,
    text: String,
    to_stdout: bool,
}

fn parser_error(prog: &str, message: &str) -> ParseFailure {
    ParseFailure {
        code: 2,
        text: format!("{}\n{prog}: error: {message}\n", usage_text(prog)),
        to_stdout: false,
    }
}

fn help_failure(prog: &str) -> ParseFailure {
    ParseFailure {
        code: 0,
        text: help_text(prog),
        to_stdout: true,
    }
}

fn is_negative_number(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('-') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let mut seen_dot = false;
    let mut seen_digit = false;
    for ch in rest.chars() {
        if ch.is_ascii_digit() {
            seen_digit = true;
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
        } else {
            return false;
        }
    }
    seen_digit
}

fn looks_like_option(token: &str) -> bool {
    token.starts_with('-') && token != "-" && !is_negative_number(token)
}

fn parse_arguments(argv: &[String], prog: &str) -> Result<Args, ParseFailure> {
    let mut values: HashMap<String, String> = HashMap::new();
    let mut compatibility: Vec<String> = Vec::new();
    let mut extras: Vec<String> = Vec::new();
    let mut after_separator = false;
    let mut index = 0usize;
    while index < argv.len() {
        let arg = argv[index].clone();
        index += 1;
        if after_separator {
            extras.push(arg);
            continue;
        }
        if arg == "--" {
            after_separator = true;
            continue;
        }
        if arg.is_empty() || arg == "-" || !arg.starts_with('-') {
            extras.push(arg);
            continue;
        }
        if let Some(body) = arg.strip_prefix("--") {
            let (name_part, explicit) = match body.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (body, None),
            };
            let resolved: Option<&str> = if OPTION_NAMES.contains(&name_part) {
                Some(OPTION_NAMES.iter().find(|n| **n == name_part).unwrap())
            } else if name_part.is_empty() {
                None
            } else {
                let candidates: Vec<&str> = OPTION_NAMES
                    .iter()
                    .filter(|name| name.starts_with(name_part))
                    .copied()
                    .collect();
                if candidates.len() > 1 {
                    return Err(parser_error(
                        prog,
                        &format!(
                            "ambiguous option: --{name_part} could match {}",
                            candidates
                                .iter()
                                .map(|c| format!("--{c}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ));
                }
                candidates.first().copied()
            };
            let Some(option) = resolved else {
                extras.push(arg);
                continue;
            };
            if option == "help" {
                if let Some(value) = explicit {
                    return Err(parser_error(
                        prog,
                        &format!(
                            "argument -h/--help: ignored explicit argument '{value}'"
                        ),
                    ));
                }
                return Err(help_failure(prog));
            }
            let value = if let Some(value) = explicit {
                value
            } else if index < argv.len() && !looks_like_option(&argv[index]) {
                let taken = argv[index].clone();
                index += 1;
                taken
            } else {
                return Err(parser_error(
                    prog,
                    &format!("argument --{option}: expected one argument"),
                ));
            };
            if option == "reference-compatibility" {
                compatibility.push(value);
            } else {
                values.insert(option.to_string(), value);
            }
            continue;
        }
        // Short options: only -h/--help is defined.
        if arg == "-h" || arg.starts_with("-h=") {
            if let Some(value) = arg.strip_prefix("-h=") {
                return Err(parser_error(
                    prog,
                    &format!(
                        "argument -h/--help: ignored explicit argument '{value}'"
                    ),
                ));
            }
            return Err(help_failure(prog));
        }
        if arg.starts_with("-h") {
            return Err(help_failure(prog));
        }
        extras.push(arg);
    }

    let missing: Vec<&str> = REQUIRED_ORDER
        .iter()
        .filter(|name| !values.contains_key(**name))
        .copied()
        .collect();
    if !missing.is_empty() {
        return Err(parser_error(
            prog,
            &format!(
                "the following arguments are required: {}",
                missing
                    .iter()
                    .map(|name| format!("--{name}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    if !extras.is_empty() {
        return Err(parser_error(
            prog,
            &format!("unrecognized arguments: {}", extras.join(" ")),
        ));
    }

    let arguments = Args {
        reference_lib: values["reference-lib"].clone(),
        reference_profile: values["reference-profile"].clone(),
        reference_compatibility: compatibility,
        runtime_fallback_lib: values.get("runtime-fallback-lib").cloned(),
        candidate_lib: values["candidate-lib"].clone(),
        payload_metadata: values["payload-metadata"].clone(),
        output: values["output"].clone(),
        compatibility_output: values["compatibility-output"].clone(),
    };
    if arguments.output == "-" && arguments.compatibility_output == "-" {
        return Err(parser_error(prog, "only one output may use stdout"));
    }
    if arguments.output != "-"
        && arguments.compatibility_output != "-"
        && resolve_path(Path::new(&arguments.output))
            == resolve_path(Path::new(&arguments.compatibility_output))
    {
        return Err(parser_error(
            prog,
            "profile and compatibility outputs must differ",
        ));
    }
    Ok(arguments)
}

fn main() {
    let argv_os: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let prog = argv_os
        .first()
        .map(|arg0| {
            let name = python_name(Path::new(arg0));
            if name.is_empty() {
                arg0.to_string_lossy().into_owned()
            } else {
                name
            }
        })
        .unwrap_or_else(|| "derive_roblox_host_abi_profile".to_string());
    let argv: Vec<String> = argv_os
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let arguments = match parse_arguments(&argv, &prog) {
        Ok(arguments) => arguments,
        Err(failure) => {
            if failure.to_stdout {
                print!("{}", failure.text);
            } else {
                eprint!("{}", failure.text);
            }
            std::process::exit(failure.code);
        }
    };
    let result = (|| -> AResult<()> {
        let (sidecar, manifest) = analyze(&arguments)?;
        write_json_atomic(&arguments.output, &sidecar)?;
        write_json_atomic(&arguments.compatibility_output, &manifest)?;
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("derive-host-abi-profile: error: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rva_parsing_and_formatting() {
        assert_eq!(parse_rva(&Value::from("0x1a2b"), "x").unwrap(), 0x1a2b);
        assert_eq!(parse_rva(&Value::from("0x0"), "x").unwrap_err(),
            "x must be a canonical nonzero hex RVA");
        assert_eq!(parse_rva(&Value::from("0x00"), "x").unwrap_err(),
            "x must be a canonical nonzero hex RVA");
        assert_eq!(parse_rva(&Value::from("123"), "x").unwrap_err(),
            "x must be a canonical nonzero hex RVA");
        assert_eq!(parse_rva(&Value::from(12), "x").unwrap_err(),
            "x must be a canonical nonzero hex RVA");
        assert_eq!(format_rva(0xabc).unwrap(), "0xabc");
        assert_eq!(format_rva(0).unwrap_err(), "cannot encode a zero or negative RVA");
    }

    #[test]
    fn identifier_patterns() {
        assert!(is_elf_build_id(&"a".repeat(40)));
        assert!(!is_elf_build_id(&"a".repeat(39)));
        assert!(!is_elf_build_id(&"A".repeat(40)));
        assert!(is_sha256_hex(&"0123456789abcdef".repeat(4)));
        assert!(is_payload_id(&format!("2746-{}", "b".repeat(40))));
        assert!(!is_payload_id(&format!("0746-{}", "b".repeat(40))));
        assert!(!is_payload_id(&format!("2746-{}", "b".repeat(39))));
    }

    #[test]
    fn register_families() {
        assert_eq!(register_family("rax"), "rax");
        assert_eq!(register_family("eax"), "rax");
        assert_eq!(register_family("r8b"), "r8");
        assert_eq!(register_family("r9w"), "r9");
        // Python only normalises the bare/e/r forms, not the low-byte name.
        assert_eq!(register_family("sil"), "sil");
        assert_eq!(register_family("xmm1"), "xmm1");
    }

    #[test]
    fn sleb128_round_trip_and_truncation() {
        let encode = |mut value: i128| -> Vec<u8> {
            let mut out = Vec::new();
            loop {
                let mut byte = (value & 0x7f) as u8;
                value >>= 7;
                let done = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
                if !done {
                    byte |= 0x80;
                }
                out.push(byte);
                if done {
                    break;
                }
            }
            out
        };
        for value in [0i128, 1, 63, 64, -1, -64, 0x1000, -123456] {
            let encoded = encode(value);
            let mut reader = Sleb128Reader::new(&encoded);
            assert_eq!(reader.pop().unwrap(), value);
            assert!(reader.at_end());
        }
        let mut truncated = Sleb128Reader::new(&[0x80]);
        assert_eq!(
            truncated.pop().unwrap_err(),
            "invalid or truncated APS2 SLEB128 value"
        );
    }

    #[test]
    fn aps2_decoding_matches_stream_layout() {
        // count=1, base offset=0; one group of 1, flags=0 (per-item offset
        // and info), offset delta 0x1000, info 8, addend stays 0.
        let encoded: Vec<u8> = vec![
            b'A', b'P', b'S', b'2', 0x01, 0x00, 0x01, 0x00, 0x80, 0x20, 0x08,
        ];
        let mut decoder = Aps2Iter::new(&encoded);
        let relocation = decoder.next_rel().unwrap().unwrap();
        assert_eq!(relocation.offset, 0x1000);
        assert_eq!(relocation.info, 8);
        assert_eq!(relocation.addend, 0);
        assert!(decoder.next_rel().unwrap().is_none());

        let mut bad = Aps2Iter::new(b"NOPE");
        assert_eq!(
            bad.next_rel().unwrap_err(),
            ".rela.dyn does not use the required APS2 encoding"
        );
    }

    #[test]
    fn longest_anchor_selection() {
        let encoded = b"aaabbbcccddd";
        let mask = [1, 1, 0, 1, 1, 1, 1, 0, 1, 1, 1, 0];
        let (offset, anchor) = longest_fixed_anchor(encoded, &mask, 3).unwrap();
        assert_eq!(offset, 3);
        assert_eq!(anchor, b"bbbc");
        assert!(longest_fixed_anchor(encoded, &mask, 6).is_err());
    }

    #[test]
    fn json_encoding_matches_python() {
        let mut map = Map::new();
        map.insert("b".to_string(), Value::from(1));
        map.insert(
            "a".to_string(),
            Value::String("\u{e9}\u{1f600}\"\\\n\u{1}".to_string()),
        );
        assert_eq!(
            encode_json(&Value::Object(map)),
            "{\n  \"a\": \"\\u00e9\\ud83d\\ude00\\\"\\\\\\n\\u0001\",\n  \"b\": 1\n}\n"
        );
        let mut nested = Map::new();
        nested.insert("a".to_string(), Value::Array(vec![]));
        nested.insert("z".to_string(), Value::Object(Map::new()));
        assert_eq!(
            encode_json(&Value::Object(nested)),
            "{\n  \"a\": [],\n  \"z\": {}\n}\n"
        );
    }

    #[test]
    fn python_path_display() {
        assert_eq!(py_path_str("./x"), "x");
        assert_eq!(py_path_str("a//b"), "a/b");
        assert_eq!(py_path_str("a/./b"), "a/b");
        assert_eq!(py_path_str(""), ".");
        assert_eq!(py_path_str("/"), "/");
        assert_eq!(py_path_str("../x"), "../x");
        assert_eq!(py_path_str("/a/../b"), "/a/../b");
    }

    #[test]
    fn argument_parsing_replicates_argparse() {
        // Full valid invocation, including an abbreviated option and `=`.
        let args = parse_arguments(
            &strings(&[
                "--reference-l", "ref.so",
                "--reference-profile=ref.json",
                "--reference-compatibility", "compat.json",
                "--reference-compatibility", "compat2.json",
                "--candidate-lib", "cand.so",
                "--payload-metadata", "meta.json",
                "--output", "-",
                "--compatibility-output", "out.json",
            ]),
            "prog",
        )
        .unwrap();
        assert_eq!(args.reference_lib, "ref.so");
        assert_eq!(args.reference_compatibility, vec!["compat.json", "compat2.json"]);
        assert_eq!(args.runtime_fallback_lib, None);

        // Missing required arguments, in definition order.
        let err = parse_arguments(&strings(&[]), "prog").unwrap_err();
        assert_eq!(err.code, 2);
        assert!(err
            .text
            .ends_with("prog: error: the following arguments are required: --reference-lib, --reference-profile, --candidate-lib, --payload-metadata, --output, --compatibility-output\n"));

        // Both outputs on stdout.
        let err = parse_arguments(
            &strings(&[
                "--reference-lib", "r",
                "--reference-profile", "p",
                "--candidate-lib", "c",
                "--payload-metadata", "m",
                "--output", "-",
                "--compatibility-output", "-",
            ]),
            "prog",
        )
        .unwrap_err();
        assert!(err.text.ends_with("prog: error: only one output may use stdout\n"));

        // Ambiguous abbreviation.
        let err = parse_arguments(&strings(&["--reference", "x"]), "prog").unwrap_err();
        assert!(err.text.ends_with(
            "prog: error: ambiguous option: --reference could match --reference-lib, --reference-profile, --reference-compatibility\n"
        ));

        // Missing option value.
        let err = parse_arguments(&strings(&["--output"]), "prog").unwrap_err();
        assert!(err
            .text
            .ends_with("prog: error: argument --output: expected one argument\n"));

        // Help exits 0 on stdout.
        let err = parse_arguments(&strings(&["-h", "extra"]), "prog").unwrap_err();
        assert_eq!(err.code, 0);
        assert!(err.to_stdout);
        assert!(err.text.contains("Derive a probationary Roblox HostAbi sidecar"));

        // Unrecognized argument after everything required is present.
        let err = parse_arguments(
            &strings(&[
                "--reference-lib", "r",
                "--reference-profile", "p",
                "--candidate-lib", "c",
                "--payload-metadata", "m",
                "--output", "o",
                "--compatibility-output", "m2",
                "--bogus",
            ]),
            "prog",
        )
        .unwrap_err();
        assert!(err.text.ends_with("prog: error: unrecognized arguments: --bogus\n"));
    }

    #[test]
    fn constructor_range_remapping() {
        let ranges = serde_json::json!([
            {"begin": 2, "end_exclusive": 4},
            {"begin": 5, "end_exclusive": 12},
        ]);
        // Reference leading constructors live at 3, 4, 5 and 6 (window from 2);
        // in the candidate they sit at offsets 0, 2, 3 and 5 of a 6-window.
        let remapped = remapped_constructor_ranges(
            &ranges,
            &[0, 2, 3, 5],
            12,
            14,
            &[3, 4, 5, 6],
            6,
        )
        .unwrap();
        // Runs flags over the candidate window end up [T,T,F,T,T,T]:
        // reference index 4 (candidate offset 1 -> window slot 2) is the one
        // leading constructor outside every reference run range.
        assert_eq!(
            remapped,
            serde_json::json!([
                {"begin": 2, "end_exclusive": 4},
                {"begin": 5, "end_exclusive": 14},
            ])
        );
    }

    #[test]
    fn fmod_vtable_slot_layouts() {
        assert_eq!(slot_of(&fmod_vtable_slots(1, false), "select_method_rva"), 17);
        assert_eq!(slot_of(&fmod_vtable_slots(2, false), "select_method_rva"), 19);
        assert_eq!(
            slot_of(&fmod_vtable_slots(2, true), "input_select_method_rva"),
            18
        );
        assert_eq!(
            slot_of(&fmod_vtable_slots(1, true), "input_current_method_rva"),
            10
        );
    }

    #[test]
    fn capstone_detail_matches_python_shape() {
        require_capstone().unwrap();
        let cs = make_decoder().unwrap();
        let code: &[u8] = &[
            0x55, 0x48, 0x89, 0xe5, 0x48, 0x8d, 0x05, 0x00, 0x10, 0x00, 0x00, 0x48, 0x83, 0xec,
            0x20, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x74, 0x05, 0xc3,
        ];
        let insns = cs.disasm_all(code, 0x1000).unwrap();
        let collected = collect_insns(&cs, insns.as_ref());
        assert_eq!(collected[0].mnemonic, "push");
        assert_eq!(collected[2].mnemonic, "lea");
        assert_eq!((collected[2].disp_offset, collected[2].disp_size), (3, 4));
        assert_eq!((collected[3].imm_offset, collected[3].imm_size), (3, 1));
        assert!(collected[4].has_group(InsnGroupType::CS_GRP_CALL));
        assert!(collected[5].has_group(InsnGroupType::CS_GRP_JUMP));
        assert!(collected[6].has_group(InsnGroupType::CS_GRP_RET));
        let shape = semantic_shape(&collected[2], false, false).unwrap();
        assert_eq!(shape.mnemonic, "lea");
        assert_eq!(
            shape.operands[1],
            SemOperand::Mem(
                Some(String::new()),
                Some("rip".to_string()),
                Some(String::new()),
                1,
                SemDisp::RipTarget,
                8,
            )
        );
    }
}
