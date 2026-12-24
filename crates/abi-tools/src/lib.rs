//! Rust port of the Melon HostAbi evidence-scoring solver chain:
//! `roblox_function_index.py`, `roblox_abi_targets.py`,
//! `roblox_abi_solver.py` and the comparison driver `roblox_abi_check.py`.
//!
//! Deriver helpers those scripts call (`derive_roblox_host_abi_profile.py`)
//! are reimplemented here where the solver chain needs them: ELF parsing,
//! APS2 relocations, RVA/JSON validation, profile-shape validation,
//! constructor-range remapping, the byte-pattern contracts, registry-slot
//! derivation, `check_derivation_inputs`, `load_reference_runtime_profile`
//! and `validated_sidecar`. The deriver's own signature-based
//! `derive_profile` / `derive_runtime_compatibility` are not ported; see
//! [`deriver_derive_profile`].

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use blake2::digest::{Update, VariableOutput};
use blake2::Blake2bVar;
use capstone::prelude::*;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use sha2::Digest as _;
use sha2::Sha256;

pub type Result<T> = std::result::Result<T, AnalyzerError>;

#[derive(Debug, Clone)]
pub struct AnalyzerError(pub String);

impl AnalyzerError {
    pub fn new(message: impl Into<String>) -> Self {
        AnalyzerError(message.into())
    }
}

impl fmt::Display for AnalyzerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnalyzerError {}

fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(AnalyzerError::new(message))
}

// ---------------------------------------------------------------------------
// Small JSON / hex helpers (deriver: parse_rva, format_rva, read_json_object)
// ---------------------------------------------------------------------------

pub fn is_rva_str(value: &str) -> bool {
    // ^0x[1-9a-f][0-9a-f]*$
    let b = value.as_bytes();
    b.len() >= 3
        && b[0] == b'0'
        && b[1] == b'x'
        && ((b'1'..=b'9').contains(&b[2]) || (b'a'..=b'f').contains(&b[2]))
        && b[2..]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

fn is_hex_len(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub fn parse_rva(value: &Value, description: &str) -> Result<u64> {
    match value.as_str() {
        Some(s) if is_rva_str(s) => u64::from_str_radix(&s[2..], 16)
            .map_err(|_| AnalyzerError::new(format!("{description} must be a canonical nonzero hex RVA"))),
        _ => err(format!(
            "{description} must be a canonical nonzero hex RVA"
        )),
    }
}

pub fn format_rva(value: u64) -> Result<String> {
    if value == 0 {
        return err("cannot encode a zero or negative RVA");
    }
    Ok(format!("0x{value:x}"))
}

/// Strict JSON integer (Python `type(x) is int`, booleans excluded).
pub fn strict_int(value: &Value) -> Option<i128> {
    if let Some(v) = value.as_i64() {
        if value.is_i64() {
            return Some(v as i128);
        }
    }
    if let Some(v) = value.as_u64() {
        if value.is_u64() {
            return Some(v as i128);
        }
    }
    None
}

/// Python `value == target` numeric equality (bool/float count as numbers).
pub fn json_number_eq_int(value: &Value, target: i128) -> bool {
    match value {
        Value::Bool(b) => (*b as i128) == target,
        Value::Number(_) => {
            if let Some(v) = strict_int(value) {
                v == target
            } else if let Some(f) = value.as_f64() {
                f.fract() == 0.0 && f == target as f64
            } else {
                false
            }
        }
        _ => false,
    }
}

pub fn require_positive_integer(value: &Value, description: &str) -> Result<i128> {
    match strict_int(value) {
        Some(v) if v > 0 => Ok(v),
        _ => err(format!("{description} must be a positive integer")),
    }
}

pub fn require_exact_keys(value: &Value, expected: &[&str], description: &str) -> Result<()> {
    let keys: Option<BTreeSet<&str>> = value
        .as_object()
        .map(|m| m.keys().map(|k| k.as_str()).collect());
    let expected_set: BTreeSet<&str> = expected.iter().copied().collect();
    match keys {
        Some(k) if k == expected_set => Ok(()),
        _ => err(format!("{description} has unknown or missing fields")),
    }
}

pub fn read_json_object(path: &Path, description: &str) -> Result<Value> {
    const MAX_JSON_BYTES: u64 = 1024 * 1024;
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| AnalyzerError::new(format!("cannot stat {description}: {}", path.display())))?;
    let ft = metadata.file_type();
    if ft.is_symlink() || !ft.is_file() {
        return err(format!("{description} must be a regular non-symlink"));
    }
    if metadata.len() == 0 || metadata.len() > MAX_JSON_BYTES {
        return err(format!("{description} has an invalid size"));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|_| AnalyzerError::new(format!("cannot parse {description}")))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|_| AnalyzerError::new(format!("cannot parse {description}")))?;
    if !value.is_object() {
        return err(format!("{description} must contain one JSON object"));
    }
    Ok(value)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_encode(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut i = 0;
    while i < b.len() {
        out.push((val(b[i])? << 4) | val(b[i + 1])?);
        i += 2;
    }
    Some(out)
}

fn json_u64(value: &Value) -> Option<u64> {
    strict_int(value).and_then(|v| if v >= 0 { u64::try_from(v).ok() } else { None })
}

fn object_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|m| m.get(key))
}

// ---------------------------------------------------------------------------
// ELF image (deriver: ElfImage, APS2 decoding)
// ---------------------------------------------------------------------------

pub const MAX_ELF_BYTES: u64 = 512 * 1024 * 1024;
const ELF_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;
const SECTION_HEADER_SIZE: usize = 64;
const SYMBOL_ENTRY_SIZE: usize = 24;
const NOTE_HEADER_SIZE: usize = 12;

const ELF_CLASS_64: u8 = 2;
const ELF_DATA_LITTLE_ENDIAN: u8 = 1;
const ELF_VERSION_CURRENT: u8 = 1;
const ELF_TYPE_SHARED_OBJECT: u16 = 3;
const ELF_MACHINE_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_GNU_RELRO: u32 = 0x6474_E552;
const PF_EXECUTE: u64 = 1;
const PF_WRITE: u64 = 2;
const PF_READ: u64 = 4;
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
const MAX_RELOCATIONS: i128 = 4 * 1024 * 1024;
const MAX_INIT_ARRAY_ENTRIES: u64 = 64 * 1024;

const APS2_GROUPED_BY_INFO: i128 = 1;
const APS2_GROUPED_BY_OFFSET_DELTA: i128 = 2;
const APS2_GROUPED_BY_ADDEND: i128 = 4;
const APS2_GROUP_HAS_ADDEND: i128 = 8;

pub const REQUIRED_EXPORTS: &[&str] = &[
    "JNI_OnLoad",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeGameGlobalInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeUpdateAdapterInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2InitWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeStartLuaAppDM",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2StartAppWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeCallMessagesFromMainThread",
];

const PRIMARY_TOOLCHAIN_MARKERS: &[&[u8]] = &[
    b"Android (13624864, +pgo, +bolt, +lto, +mlgo, based on r530567e) clang version 19.0.1",
    b"Linker: LLD 19.0.1",
];

#[derive(Debug, Clone, Copy)]
pub struct Segment {
    pub offset: u64,
    pub virtual_address: u64,
    pub file_size: u64,
    pub memory_size: u64,
    pub flags: u64,
}

impl Segment {
    pub fn contains_memory(&self, rva: u64, size: u64) -> bool {
        (self.virtual_address as u128) <= (rva as u128)
            && (rva as u128) + (size as u128)
                <= (self.virtual_address as u128) + (self.memory_size as u128)
    }
    pub fn contains_file_data(&self, rva: u64, size: u64) -> bool {
        (self.virtual_address as u128) <= (rva as u128)
            && (rva as u128) + (size as u128)
                <= (self.virtual_address as u128) + (self.file_size as u128)
    }
}

#[derive(Debug, Clone)]
pub struct Section {
    pub index: usize,
    pub name: String,
    pub section_type: u32,
    pub flags: u64,
    pub address: u64,
    pub offset: u64,
    pub size: u64,
    pub link: u32,
    pub entry_size: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Relocation {
    pub offset: u64,
    pub info: u64,
    pub addend: u64,
}

pub struct Sleb128Reader<'a> {
    encoded: &'a [u8],
    position: usize,
}

impl<'a> Sleb128Reader<'a> {
    pub fn new(encoded: &'a [u8]) -> Self {
        Sleb128Reader { encoded, position: 0 }
    }
    pub fn pop(&mut self) -> Result<i128> {
        let mut value: i128 = 0;
        let mut shift: u32 = 0;
        loop {
            if self.position >= self.encoded.len() || shift >= 70 {
                return err("invalid or truncated APS2 SLEB128 value");
            }
            let byte = self.encoded[self.position];
            self.position += 1;
            value |= ((byte & 0x7F) as i128) << shift;
            shift += 7;
            if (byte & 0x80) == 0 {
                break;
            }
        }
        if shift < 64 && (self.encoded[self.position - 1] & 0x40) != 0 {
            value -= 1i128 << shift;
        }
        if !(-(1i128 << 63)..(1i128 << 64)).contains(&value) {
            return err("APS2 SLEB128 value exceeds 64-bit bounds");
        }
        Ok(value)
    }
    pub fn at_end(&self) -> bool {
        self.position == self.encoded.len()
    }
}

pub fn decode_aps2_relocations(encoded: &[u8]) -> Result<Vec<Relocation>> {
    if !encoded.starts_with(b"APS2") {
        return err(".rela.dyn does not use the required APS2 encoding");
    }
    let mut reader = Sleb128Reader::new(&encoded[4..]);
    let relocation_count = reader.pop()?;
    let mut relocation_offset = reader.pop()?;
    if relocation_count < 0 || relocation_count > MAX_RELOCATIONS {
        return err("APS2 relocation count is invalid");
    }
    let mut relocation_info: i128 = 0;
    let mut relocation_addend: i128 = 0;
    let mut emitted: i128 = 0;
    let mut out = Vec::new();
    while emitted < relocation_count {
        let group_size = reader.pop()?;
        let group_flags = reader.pop()?;
        if group_size <= 0
            || group_size > relocation_count - emitted
            || group_flags < 0
            || (group_flags & !0x0F) != 0
        {
            return err("APS2 relocation group is invalid");
        }
        let offset_delta = if (group_flags & APS2_GROUPED_BY_OFFSET_DELTA) != 0 {
            reader.pop()?
        } else {
            0
        };
        if (group_flags & APS2_GROUPED_BY_INFO) != 0 {
            relocation_info = reader.pop()?;
        }
        let addend_mode = group_flags & (APS2_GROUP_HAS_ADDEND | APS2_GROUPED_BY_ADDEND);
        if addend_mode == (APS2_GROUP_HAS_ADDEND | APS2_GROUPED_BY_ADDEND) {
            relocation_addend += reader.pop()?;
        } else if addend_mode != APS2_GROUP_HAS_ADDEND {
            relocation_addend = 0;
        }
        for _ in 0..group_size {
            relocation_offset += if (group_flags & APS2_GROUPED_BY_OFFSET_DELTA) != 0 {
                offset_delta
            } else {
                reader.pop()?
            };
            if (group_flags & APS2_GROUPED_BY_INFO) == 0 {
                relocation_info = reader.pop()?;
            }
            if addend_mode == APS2_GROUP_HAS_ADDEND {
                relocation_addend += reader.pop()?;
            }
            if relocation_offset < 0
                || relocation_info < 0
                || relocation_addend < 0
                || relocation_offset >= (1i128 << 64)
                || relocation_info >= (1i128 << 64)
                || relocation_addend >= (1i128 << 64)
            {
                return err("APS2 relocation exceeds unsigned 64-bit bounds");
            }
            emitted += 1;
            out.push(Relocation {
                offset: relocation_offset as u64,
                info: relocation_info as u64,
                addend: relocation_addend as u64,
            });
        }
    }
    if !reader.at_end() {
        return err("APS2 relocation stream contains trailing bytes");
    }
    Ok(out)
}

fn u16le(d: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([d[off], d[off + 1]])
}
fn u32le(d: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([d[off], d[off + 1], d[off + 2], d[off + 3]])
}
fn u64le(d: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[off..off + 8]);
    u64::from_le_bytes(b)
}
fn i32le(d: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([d[off], d[off + 1], d[off + 2], d[off + 3]])
}

pub struct ElfImage {
    pub path: PathBuf,
    pub data: Vec<u8>,
    pub file_size: u64,
    pub sha256: String,
    pub sections: IndexMap<String, Section>,
    pub sections_by_index: Vec<Section>,
    pub segments: Vec<Segment>,
    pub relro_ranges: Vec<(u64, u64)>,
    pub build_id: String,
}

impl ElfImage {
    pub fn open(path: &Path) -> Result<Self> {
        let metadata = std::fs::symlink_metadata(path).map_err(|_| {
            AnalyzerError::new(format!("cannot stat ELF file: {}", path.display()))
        })?;
        let ft = metadata.file_type();
        if ft.is_symlink() || !ft.is_file() {
            return err(format!(
                "ELF input must be a regular non-symlink: {}",
                path.display()
            ));
        }
        let file_size = metadata.len();
        if file_size < ELF_HEADER_SIZE as u64 || file_size > MAX_ELF_BYTES {
            return err(format!(
                "ELF input has an invalid size: {}",
                path.display()
            ));
        }
        let data = std::fs::read(path).map_err(|_| {
            AnalyzerError::new(format!("cannot parse ELF file: {}", path.display()))
        })?;
        let sha256 = sha256_hex(&data);
        let mut image = ElfImage {
            path: path.to_path_buf(),
            data,
            file_size,
            sha256,
            sections: IndexMap::new(),
            sections_by_index: Vec::new(),
            segments: Vec::new(),
            relro_ranges: Vec::new(),
            build_id: String::new(),
        };
        image.parse()?;
        Ok(image)
    }

    fn checked_range(&self, offset: u64, size: u64, description: &str) -> Result<()> {
        if (size as u128) > (self.file_size as u128)
            || (offset as u128) > (self.file_size as u128) - (size as u128)
        {
            return err(format!("ELF {description} exceeds file bounds"));
        }
        Ok(())
    }

    pub fn bytes_at(&self, offset: u64, size: u64, description: &str) -> Result<&[u8]> {
        self.checked_range(offset, size, description)?;
        Ok(&self.data[offset as usize..(offset + size) as usize])
    }

    pub fn section_bytes(&self, section: &Section) -> Result<&[u8]> {
        self.bytes_at(section.offset, section.size, &format!("section {}", section.name))
    }

    fn parse(&mut self) -> Result<()> {
        let d = &self.data;
        let ident_ok = d.len() >= 16
            && &d[0..4] == b"\x7fELF"
            && d[4] == ELF_CLASS_64
            && d[5] == ELF_DATA_LITTLE_ENDIAN
            && d[6] == ELF_VERSION_CURRENT
            && u16le(d, 16) == ELF_TYPE_SHARED_OBJECT
            && u16le(d, 18) == ELF_MACHINE_X86_64
            && u32le(d, 20) == ELF_VERSION_CURRENT as u32;
        if !ident_ok {
            return err("candidate must be a little-endian x86-64 ET_DYN ELF");
        }
        let program_offset = u64le(d, 32);
        let section_offset = u64le(d, 40);
        let program_entry_size = u16le(d, 54) as u64;
        let program_count = u16le(d, 56) as u64;
        let section_entry_size = u16le(d, 58) as u64;
        let section_count = u16le(d, 60) as u64;
        let section_names_index = u16le(d, 62) as u64;
        if program_entry_size != PROGRAM_HEADER_SIZE as u64
            || section_entry_size != SECTION_HEADER_SIZE as u64
            || program_count == 0
            || section_count == 0
            || section_names_index == 0
            || section_names_index >= section_count
        {
            return err("ELF header tables use an unsupported layout");
        }
        self.checked_range(
            program_offset,
            program_count * program_entry_size,
            "program headers",
        )?;
        self.checked_range(
            section_offset,
            section_count * section_entry_size,
            "section headers",
        )?;

        let mut segments = Vec::new();
        let mut relro_ranges = Vec::new();
        for index in 0..program_count {
            let base = (program_offset + index * program_entry_size) as usize;
            let p_type = u32le(d, base);
            let p_flags = u32le(d, base + 4) as u64;
            let p_offset = u64le(d, base + 8);
            let p_vaddr = u64le(d, base + 16);
            let p_filesz = u64le(d, base + 32);
            let p_memsz = u64le(d, base + 40);
            if p_type == PT_GNU_RELRO {
                if p_memsz == 0 {
                    return err("ELF PT_GNU_RELRO range is empty");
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
            self.checked_range(segment.offset, segment.file_size, "PT_LOAD data")?;
            if segment.file_size > segment.memory_size {
                return err("ELF PT_LOAD file size exceeds memory size");
            }
            segments.push(segment);
        }
        if segments.is_empty() {
            return err("ELF has no PT_LOAD segments");
        }
        self.segments = segments;
        self.relro_ranges = relro_ranges;

        let raw: Vec<[u64; 10]> = (0..section_count)
            .map(|index| {
                let base = (section_offset + index * section_entry_size) as usize;
                [
                    u32le(d, base) as u64,
                    u32le(d, base + 4) as u64,
                    u64le(d, base + 8),
                    u64le(d, base + 16),
                    u64le(d, base + 24),
                    u64le(d, base + 32),
                    u32le(d, base + 40) as u64,
                    u32le(d, base + 44) as u64,
                    u64le(d, base + 48),
                    u64le(d, base + 56),
                ]
            })
            .collect();
        let names_header = raw[section_names_index as usize];
        self.checked_range(names_header[4], names_header[5], "section-name table")?;
        let names = &d[names_header[4] as usize..(names_header[4] + names_header[5]) as usize];

        let mut parsed = Vec::new();
        let mut by_name: IndexMap<String, Section> = IndexMap::new();
        for (index, values) in raw.iter().enumerate() {
            let name_offset = values[0] as usize;
            if name_offset >= names.len() {
                return err("ELF section name exceeds string table");
            }
            let name_end = names[name_offset..]
                .iter()
                .position(|&b| b == 0)
                .map(|p| name_offset + p);
            let name_end = match name_end {
                Some(e) => e,
                None => return err("ELF section name is not terminated"),
            };
            let name_bytes = &names[name_offset..name_end];
            let name = match std::str::from_utf8(name_bytes) {
                Ok(s) if s.is_ascii() => s.to_string(),
                _ => return err("ELF section name is not ASCII"),
            };
            let section = Section {
                index,
                name: name.clone(),
                section_type: values[1] as u32,
                flags: values[2],
                address: values[3],
                offset: values[4],
                size: values[5],
                link: values[6] as u32,
                entry_size: values[9],
            };
            if section.section_type != SHT_NOBITS {
                self.checked_range(section.offset, section.size, &format!("section {name}"))?;
            }
            if !name.is_empty() && by_name.contains_key(&name) {
                return err(format!("ELF contains duplicate section {name}"));
            }
            if !name.is_empty() {
                by_name.insert(name.clone(), section.clone());
            }
            parsed.push(section);
        }
        self.sections = by_name;
        self.sections_by_index = parsed;
        self.validate_required_sections()?;
        self.build_id = self.read_build_id()?;
        Ok(())
    }

    fn require_section(&self, name: &str, section_type: u32, required_flags: u64) -> Result<Section> {
        let section = match self.sections.get(name) {
            Some(s) if s.section_type == section_type => s,
            _ => return err(format!("ELF is missing required {name} section")),
        };
        if section.flags & required_flags != required_flags {
            return err(format!("ELF {name} section has invalid flags"));
        }
        Ok(section.clone())
    }

    fn validate_required_sections(&self) -> Result<()> {
        let text = self.require_section(".text", SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR)?;
        if text.flags & SHF_WRITE != 0 {
            return err("ELF .text section is writable");
        }
        let init_array = self.require_section(".init_array", SHT_INIT_ARRAY, SHF_ALLOC | SHF_WRITE)?;
        if init_array.flags & SHF_EXECINSTR != 0 || !matches!(init_array.entry_size, 0 | 8) {
            return err("ELF .init_array section has invalid flags or stride");
        }
        if init_array.size == 0 || init_array.size % 8 != 0 || init_array.size / 8 > MAX_INIT_ARRAY_ENTRIES {
            return err("ELF .init_array size is invalid");
        }
        self.require_section(".rela.dyn", SHT_ANDROID_RELA, SHF_ALLOC)?;
        let dynsym = self.require_section(".dynsym", SHT_DYNSYM, SHF_ALLOC)?;
        self.require_section(".dynstr", SHT_STRTAB, SHF_ALLOC)?;
        self.require_section(".note.gnu.build-id", SHT_NOTE, SHF_ALLOC)?;
        self.require_section(".comment", SHT_PROGBITS, 0)?;
        if dynsym.entry_size != SYMBOL_ENTRY_SIZE as u64 {
            return err("ELF .dynsym entry size is invalid");
        }
        self.require_code_rva(text.address, text.size)?;
        self.require_writable_rva(init_array.address, init_array.size)?;
        Ok(())
    }

    fn read_build_id(&self) -> Result<String> {
        let section = self.sections.get(".note.gnu.build-id").unwrap().clone();
        let encoded = self.section_bytes(&section)?;
        let mut offset = 0usize;
        let mut matches: Vec<Vec<u8>> = Vec::new();
        while offset < encoded.len() {
            if encoded.len() - offset < NOTE_HEADER_SIZE {
                return err("GNU Build ID note is truncated");
            }
            let name_size = u32le(encoded, offset) as usize;
            let descriptor_size = u32le(encoded, offset + 4) as usize;
            let note_type = u32le(encoded, offset + 8);
            offset += NOTE_HEADER_SIZE;
            let name_end = offset + name_size;
            let descriptor_offset = (name_end + 3) & !3;
            let descriptor_end = descriptor_offset + descriptor_size;
            let next_note = (descriptor_end + 3) & !3;
            if name_end > encoded.len() || next_note > encoded.len() || descriptor_end > encoded.len() {
                return err("GNU Build ID note exceeds section bounds");
            }
            let name = &encoded[offset..name_end];
            let descriptor = &encoded[descriptor_offset..descriptor_end];
            if name == b"GNU\0" && note_type == 3 {
                matches.push(descriptor.to_vec());
            }
            offset = next_note;
        }
        if matches.len() != 1 || matches[0].len() != 20 {
            return err("ELF must contain one 20-byte GNU Build ID");
        }
        Ok(hex_encode(&matches[0]))
    }

    pub fn segment_for_rva(&self, rva: u64, size: u64) -> Option<Segment> {
        let matches: Vec<Segment> = self
            .segments
            .iter()
            .copied()
            .filter(|s| s.contains_memory(rva, size))
            .collect();
        if matches.len() == 1 {
            Some(matches[0])
        } else {
            None
        }
    }

    pub fn require_code_rva(&self, rva: u64, size: u64) -> Result<()> {
        let segment = self.segment_for_rva(rva, size);
        let ok = match segment {
            Some(s) => {
                s.flags & (PF_READ | PF_EXECUTE) == (PF_READ | PF_EXECUTE)
                    && s.flags & PF_WRITE == 0
                    && s.contains_file_data(rva, size)
            }
            None => false,
        };
        if !ok {
            return err(format!("RVA 0x{rva:x} is not in a read/execute segment"));
        }
        Ok(())
    }

    pub fn require_writable_rva(&self, rva: u64, size: u64) -> Result<()> {
        let segment = self.segment_for_rva(rva, size);
        let ok = match segment {
            Some(s) => {
                s.flags & (PF_READ | PF_WRITE) == (PF_READ | PF_WRITE)
                    && s.flags & PF_EXECUTE == 0
            }
            None => false,
        };
        if !ok {
            return err(format!("RVA 0x{rva:x} is not in a non-executable RW segment"));
        }
        Ok(())
    }

    pub fn require_relro_rva(&self, rva: u64, size: u64) -> Result<()> {
        let count = self
            .relro_ranges
            .iter()
            .filter(|&&(begin, length)| {
                (begin as u128) <= (rva as u128)
                    && (rva as u128) + (size as u128) <= (begin as u128) + (length as u128)
            })
            .count();
        if count != 1 {
            return err(format!("RVA 0x{rva:x} is not in a unique PT_GNU_RELRO range"));
        }
        Ok(())
    }

    pub fn rva_to_offset(&self, rva: u64, size: u64) -> Result<u64> {
        let matches: Vec<Segment> = self
            .segments
            .iter()
            .copied()
            .filter(|s| s.contains_file_data(rva, size))
            .collect();
        if matches.len() != 1 {
            return err(format!("RVA 0x{rva:x} has no unique file mapping"));
        }
        let segment = matches[0];
        let offset = segment.offset + rva - segment.virtual_address;
        self.checked_range(offset, size, "RVA mapping")?;
        Ok(offset)
    }

    pub fn validate_toolchain(&self) -> Result<()> {
        let comment = self.section_bytes(self.sections.get(".comment").unwrap())?;
        for marker in PRIMARY_TOOLCHAIN_MARKERS {
            if !contains_bytes(comment, marker) {
                return err("ELF compiler/linker family differs from the approved reference");
            }
        }
        Ok(())
    }

    pub fn exported_functions(&self) -> Result<IndexMap<String, u64>> {
        let dynsym = self.sections.get(".dynsym").unwrap().clone();
        if dynsym.link as usize >= self.sections_by_index.len() {
            return err("ELF .dynsym has an invalid string-table link");
        }
        let dynstr = self.sections_by_index[dynsym.link as usize].clone();
        if dynstr.name != ".dynstr" || dynstr.section_type != SHT_STRTAB {
            return err("ELF .dynsym does not reference .dynstr");
        }
        let strings = self.section_bytes(&dynstr)?.to_vec();
        let symbols = self.section_bytes(&dynsym)?.to_vec();
        if symbols.len() % SYMBOL_ENTRY_SIZE != 0 {
            return err("ELF .dynsym has a truncated entry");
        }
        let mut result: IndexMap<String, u64> = IndexMap::new();
        for chunk in symbols.chunks_exact(SYMBOL_ENTRY_SIZE) {
            let name_offset = u32le(chunk, 0) as usize;
            let info = chunk[4];
            let section_index = u16le(chunk, 6);
            let value = u64le(chunk, 8);
            let size = u64le(chunk, 16);
            if name_offset >= strings.len() {
                return err("ELF dynamic symbol name exceeds .dynstr");
            }
            let name_end = match strings[name_offset..].iter().position(|&b| b == 0) {
                Some(p) => name_offset + p,
                None => return err("ELF dynamic symbol name is not terminated"),
            };
            let symbol_type = info & 0x0F;
            let symbol_binding = info >> 4;
            if symbol_type != 2 || !matches!(symbol_binding, 1 | 2) || section_index == 0 {
                continue;
            }
            let name = match std::str::from_utf8(&strings[name_offset..name_end]) {
                Ok(s) if s.is_ascii() => s.to_string(),
                _ => return err("ELF dynamic symbol name is not ASCII"),
            };
            if name.is_empty() {
                continue;
            }
            self.require_code_rva(value, size.min(16).max(1))?;
            if let Some(&existing) = result.get(&name) {
                if existing != value {
                    return err(format!("ELF contains ambiguous export {name}"));
                }
            }
            result.insert(name, value);
        }
        Ok(result)
    }

    pub fn init_array_relocations(&self) -> Result<Vec<u64>> {
        let init_array = self.sections.get(".init_array").unwrap().clone();
        let relocations = decode_aps2_relocations(
            self.section_bytes(self.sections.get(".rela.dyn").unwrap())?,
        )?;
        let mut selected: IndexMap<usize, u64> = IndexMap::new();
        let end = (init_array.address as u128) + (init_array.size as u128);
        for relocation in &relocations {
            if (relocation.offset as u128) < (init_array.address as u128)
                || (relocation.offset as u128) >= end
            {
                continue;
            }
            if relocation.offset % 8 != 0
                || (relocation.info & 0xFFFF_FFFF) != R_X86_64_RELATIVE
                || (relocation.info >> 32) != 0
            {
                return err(".init_array contains a non-relative relocation");
            }
            let index = ((relocation.offset - init_array.address) / 8) as usize;
            if selected.contains_key(&index) {
                return err(".init_array relocation is duplicated");
            }
            self.require_code_rva(relocation.addend, 1)?;
            selected.insert(index, relocation.addend);
        }
        let count = (init_array.size / 8) as usize;
        let keys: Vec<usize> = selected.keys().copied().collect();
        let mut sorted_keys = keys.clone();
        sorted_keys.sort_unstable();
        if sorted_keys != (0..count).collect::<Vec<_>>() {
            return err(".init_array is not fully covered by APS2 relocations");
        }
        Ok((0..count).map(|i| selected[&i]).collect())
    }
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    find_bytes_from(haystack, needle, 0).is_some()
}

pub fn find_bytes_from(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        // still allow from == len when needle empty handled above
        if from >= haystack.len() {
            return None;
        }
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

// ---------------------------------------------------------------------------
// Capstone helpers and instruction decoding (roblox_function_index.py)
// ---------------------------------------------------------------------------

pub fn require_capstone() -> Result<()> {
    let (major, _minor) = Capstone::lib_version();
    if major != 5 {
        return err("capstone major version 5 is required");
    }
    Ok(())
}

pub fn capstone_version_string() -> String {
    let (major, minor) = Capstone::lib_version();
    format!("{major}.{minor}")
}

pub fn make_decoder(detail: bool) -> Result<Capstone> {
    Capstone::new()
        .x86()
        .mode(capstone::arch::x86::ArchMode::Mode64)
        .detail(detail)
        .build()
        .map_err(|e| AnalyzerError::new(format!("cannot create capstone decoder: {e}")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instruction {
    pub address: u64,
    pub shape: String,
    pub rip_targets: Vec<u64>,
    pub branch_target: Option<u64>,
}

pub const STABLE_IMMEDIATE_LIMIT: u64 = 0x1000;

/// Replaces `[rip ± N]` operands (used internally) and large immediates.
pub fn normalize_operands(operands: &str) -> String {
    let rip_replaced = replace_rip_operands(operands);
    replace_large_immediates(&rip_replaced)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn replace_large_immediates(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < b.len() {
        // hex immediate: 0x[0-9a-f]+
        if b[i] == b'0' && i + 1 < b.len() && b[i + 1] == b'x' {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_digit() || (b'a'..=b'f').contains(&b[j])) {
                j += 1;
            }
            if j > i + 2 {
                let text = &s[i..j];
                let value = u64::from_str_radix(&text[2..], 16).unwrap_or(u64::MAX);
                if value >= STABLE_IMMEDIATE_LIMIT {
                    out.push('I');
                } else {
                    out.push_str(text);
                }
                i = j;
                continue;
            }
        }
        // decimal immediate: \b\d+\b
        if b[i].is_ascii_digit() {
            let prev_is_word = i > 0 && is_word_byte(b[i - 1]);
            if !prev_is_word {
                let mut j = i;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                let next_is_word = j < b.len() && is_word_byte(b[j]);
                if !next_is_word {
                    let text = &s[i..j];
                    let value: u64 = text.parse().unwrap_or(u64::MAX);
                    if value >= STABLE_IMMEDIATE_LIMIT {
                        out.push('I');
                    } else {
                        out.push_str(text);
                    }
                    i = j;
                    continue;
                }
            }
        }
        // copy one char (operands are ASCII from capstone)
        let ch_len = utf8_len(b[i]);
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// Finds `[rip (+|-) (0x[0-9a-f]+|\d+)]` occurrences: (start, end, sign, value).
fn find_rip_operands(s: &str) -> Vec<(usize, usize, bool, i128)> {
    let mut found = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i + 5 <= bytes.len() {
        if &s[i..i + 5] == "[rip " {
            let j = i + 5;
            if j + 1 < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') && bytes[j + 1] == b' ' {
                let neg = bytes[j] == b'-';
                let num_start = j + 2;
                let mut k = num_start;
                let value: Option<i128> = if num_start + 1 < bytes.len()
                    && bytes[num_start] == b'0'
                    && bytes[num_start + 1] == b'x'
                {
                    k = num_start + 2;
                    while k < bytes.len()
                        && (bytes[k].is_ascii_digit() || (b'a'..=b'f').contains(&bytes[k]))
                    {
                        k += 1;
                    }
                    if k > num_start + 2 {
                        i128::from_str_radix(&s[num_start + 2..k], 16).ok()
                    } else {
                        None
                    }
                } else {
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > num_start {
                        s[num_start..k].parse::<i128>().ok()
                    } else {
                        None
                    }
                };
                if let Some(v) = value {
                    if k < bytes.len() && bytes[k] == b']' {
                        found.push((i, k + 1, neg, v));
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    found
}

fn replace_rip_operands(s: &str) -> String {
    let matches = find_rip_operands(s);
    if matches.is_empty() {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut last = 0usize;
    for (start, end, _, _) in matches {
        out.push_str(&s[last..start]);
        out.push_str("[rip]");
        last = end;
    }
    out.push_str(&s[last..]);
    out
}

pub fn decode_function(decoder: &Capstone, code: &[u8], start: u64) -> Vec<Instruction> {
    let end = (start as u128) + (code.len() as u128);
    let mut instructions = Vec::new();
    let insns = match decoder.disasm_all(code, start) {
        Ok(insns) => insns,
        Err(_) => return instructions,
    };
    for insn in insns.iter() {
        let address = insn.address();
        let size = insn.len() as u64;
        let mnemonic = insn.mnemonic().unwrap_or("").to_string();
        let operands = insn.op_str().unwrap_or("").to_string();
        if (mnemonic == "call" || mnemonic.starts_with('j')) && operands.starts_with("0x") {
            if let Ok(target) = u64::from_str_radix(&operands[2..], 16) {
                let shape = if mnemonic == "call" {
                    "call".to_string()
                } else {
                    let inside = (start as u128) <= (target as u128) && (target as u128) < end;
                    format!("{mnemonic}{}", if inside { " in" } else { " out" })
                };
                instructions.push(Instruction {
                    address,
                    shape,
                    rip_targets: Vec::new(),
                    branch_target: Some(target),
                });
                continue;
            }
            // Python int(operands,16) would succeed for any 0x... text; fall
            // through generically if the Rust parse fails (e.g. overflow).
        }
        let mut rip_targets = Vec::new();
        for (_, _, neg, disp) in find_rip_operands(&operands) {
            let base = address as i128 + size as i128;
            let target = if neg { base - disp } else { base + disp };
            rip_targets.push(target as u64);
        }
        let shape_operands = normalize_operands(&operands);
        instructions.push(Instruction {
            address,
            shape: format!("{mnemonic} {shape_operands}"),
            rip_targets,
            branch_target: None,
        });
    }
    instructions
}

// ---------------------------------------------------------------------------
// Function index (roblox_function_index.py)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionInfo {
    pub size: u64,
    pub shape_hash: Vec<u8>,
    pub calls: Vec<u64>,
    pub refs: Vec<u64>,
}

pub fn function_table(image: &ElfImage) -> Result<Vec<(u64, u64)>> {
    let header = match image.sections.get(".eh_frame_hdr") {
        Some(h) => h.clone(),
        None => return err("libroblox has no .eh_frame_hdr"),
    };
    let raw = image.section_bytes(&header)?.to_vec();
    if raw.len() < 12 || raw[0] != 1 || raw[2] != 0x03 || raw[3] != 0x3B {
        return err(".eh_frame_hdr uses an unsupported encoding");
    }
    if raw[1] == 0xFF || !matches!(raw[1] & 0x0F, 0x03 | 0x0B) {
        return err(".eh_frame_hdr eh_frame_ptr encoding is not 4 bytes");
    }
    let count = u32le(&raw, 8) as u64;
    if 12 + count * 8 > raw.len() as u64 {
        return err(".eh_frame_hdr table exceeds its section");
    }
    let mut table = Vec::new();
    for index in 0..count as usize {
        let base = 12 + index * 8;
        let location = i32le(&raw, base) as i128;
        let fde = i32le(&raw, base + 4) as i128;
        let start = header.address as i128 + location;
        let fde_rva = header.address as i128 + fde;
        let offset = image.rva_to_offset(fde_rva as u64, 16)?;
        let at = offset as usize;
        let length = u32le(&image.data, at);
        let begin = i32le(&image.data, at + 8) as i128;
        let size = u32le(&image.data, at + 12) as u64;
        if length == 0xFFFF_FFFF || fde_rva + 8 + begin != start {
            return err(".eh_frame FDE does not match its index entry");
        }
        table.push((start as u64, size));
    }
    table.sort();
    Ok(table)
}

fn source_digest() -> &'static str {
    static DIGEST: OnceLock<String> = OnceLock::new();
    DIGEST.get_or_init(|| sha256_hex(include_str!("lib.rs").as_bytes())[..16].to_string())
}

pub fn cache_path(cache_dir: &Path, library_sha256: &str) -> PathBuf {
    cache_dir.join(format!(
        "{}-{}-capstone{}.json.gz",
        library_sha256,
        source_digest(),
        capstone_version_string()
    ))
}

pub fn shape_hash(shapes: &[String]) -> Result<Vec<u8>> {
    let joined = shapes.join("\n");
    let mut hasher = Blake2bVar::new(8).map_err(|_| AnalyzerError::new("blake2b init failed"))?;
    hasher.update(joined.as_bytes());
    let mut hash = [0u8; 8];
    hasher
        .finalize_variable(&mut hash)
        .map_err(|_| AnalyzerError::new("blake2b failed"))?;
    Ok(hash.to_vec())
}

pub fn link_functions(
    functions: &IndexMap<u64, FunctionInfo>,
) -> (IndexMap<u64, Vec<u64>>, IndexMap<u64, Vec<u64>>) {
    let mut callers: IndexMap<u64, Vec<u64>> = IndexMap::new();
    let mut data_users: IndexMap<u64, Vec<u64>> = IndexMap::new();
    for (start, info) in functions.iter() {
        let mut seen: HashSet<u64> = HashSet::new();
        for &target in &info.calls {
            if seen.insert(target) && functions.contains_key(&target) {
                callers.entry(target).or_default().push(*start);
            }
        }
        let mut seen_refs: HashSet<u64> = HashSet::new();
        for &target in &info.refs {
            if seen_refs.insert(target) {
                data_users.entry(target).or_default().push(*start);
            }
        }
    }
    (callers, data_users)
}

fn int_list(value: &Value) -> Option<Vec<u64>> {
    let arr = value.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(json_u64(item)?);
    }
    Some(out)
}

fn read_cache(path: &Path) -> Option<IndexMap<u64, FunctionInfo>> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = flate2::read::GzDecoder::new(file);
    let mut text = String::new();
    decoder.read_to_string(&mut text).ok()?;
    let entries: Value = serde_json::from_str(&text).ok()?;
    let entries = entries.as_array()?;
    if entries.is_empty() {
        return None;
    }
    let mut functions: IndexMap<u64, FunctionInfo> = IndexMap::new();
    for entry in entries {
        let parts = entry.as_array()?;
        if parts.len() != 5 {
            return None;
        }
        let start = json_u64(&parts[0])?;
        let size = json_u64(&parts[1])?;
        let shape_hash_str = parts[2].as_str()?;
        let shape_hash = hex_decode(shape_hash_str)?;
        let calls = int_list(&parts[3])?;
        let refs = int_list(&parts[4])?;
        functions.insert(start, FunctionInfo { size, shape_hash, calls, refs });
    }
    Some(functions)
}

fn write_cache(path: &Path, functions: &IndexMap<u64, FunctionInfo>) {
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let entries: Vec<Value> = functions
        .iter()
        .map(|(start, info)| {
            serde_json::json!([
                start,
                info.size,
                hex_encode(&info.shape_hash),
                info.calls,
                info.refs
            ])
        })
        .collect();
    let text = serde_json::to_string(&Value::Array(entries)).unwrap_or_default();
    let parent = path.parent().unwrap_or(Path::new("."));
    let unique = format!(
        ".tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let temporary = parent.join(unique);
    let write_result = (|| -> std::io::Result<()> {
        let file = std::fs::File::create(&temporary)?;
        let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        encoder.write_all(text.as_bytes())?;
        encoder.finish()?;
        Ok(())
    })();
    if write_result.is_ok() && std::fs::rename(&temporary, path).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(&temporary);
}

pub struct FunctionIndex {
    pub image: ElfImage,
    decoder: Capstone,
    pub text: Section,
    decoded: std::cell::RefCell<HashMap<u64, Vec<Instruction>>>,
    pub functions: IndexMap<u64, FunctionInfo>,
    pub starts: Vec<u64>,
    pub callers: IndexMap<u64, Vec<u64>>,
    pub data_users: IndexMap<u64, Vec<u64>>,
}

impl FunctionIndex {
    pub fn new(image: ElfImage, cache_dir: Option<&Path>) -> Result<Self> {
        require_capstone()?;
        let decoder = make_decoder(false)?;
        let text = image.sections.get(".text").cloned().unwrap_or(Section {
            index: 0,
            name: ".text".to_string(),
            section_type: 0,
            flags: 0,
            address: 0,
            offset: 0,
            size: 0,
            link: 0,
            entry_size: 0,
        });
        let mut index = FunctionIndex {
            image,
            decoder,
            text,
            decoded: std::cell::RefCell::new(HashMap::new()),
            functions: IndexMap::new(),
            starts: Vec::new(),
            callers: IndexMap::new(),
            data_users: IndexMap::new(),
        };
        let path = cache_dir.map(|dir| cache_path(dir, &index.image.sha256.clone()));
        let mut functions = path.as_ref().and_then(|p| read_cache(p));
        if functions.is_none() {
            functions = Some(index.decode_all()?);
            if let (Some(p), Some(f)) = (&path, &functions) {
                write_cache(p, f);
            }
        }
        let functions = functions.unwrap();
        let (callers, data_users) = link_functions(&functions);
        let mut starts: Vec<u64> = functions.keys().copied().collect();
        starts.sort_unstable();
        index.functions = functions;
        index.starts = starts;
        index.callers = callers;
        index.data_users = data_users;
        Ok(index)
    }

    fn decode_all(&self) -> Result<IndexMap<u64, FunctionInfo>> {
        let text_end = (self.text.address as u128) + (self.text.size as u128);
        let mut functions: IndexMap<u64, FunctionInfo> = IndexMap::new();
        for (start, size) in function_table(&self.image)? {
            if size == 0 || (start as u128) < (self.text.address as u128) || (start as u128) >= text_end {
                continue;
            }
            let instructions = self.instructions_inner(start, Some(size), false)?;
            let shapes: Vec<String> = instructions.iter().map(|i| i.shape.clone()).collect();
            let hash = shape_hash(&shapes)?;
            let calls: Vec<u64> = instructions
                .iter()
                .filter(|item| {
                    item.branch_target.is_some()
                        && (item.shape == "call" || item.shape.ends_with(" out"))
                })
                .map(|item| item.branch_target.unwrap())
                .collect();
            let refs: Vec<u64> = instructions
                .iter()
                .flat_map(|item| item.rip_targets.iter().copied())
                .collect();
            functions.insert(start, FunctionInfo { size, shape_hash: hash.to_vec(), calls, refs });
        }
        Ok(functions)
    }

    fn instructions_inner(&self, start: u64, size: Option<u64>, cache: bool) -> Result<Vec<Instruction>> {
        if cache {
            if let Some(hit) = self.decoded.borrow().get(&start) {
                return Ok(hit.clone());
            }
        }
        let size = match size {
            Some(s) => s,
            None => match self.functions.get(&start) {
                Some(info) => info.size,
                None => return err(format!("{start}")),
            },
        };
        let offset = (self.text.offset as i128 + start as i128 - self.text.address as i128) as usize;
        let end = (offset as u128 + size as u128).min(self.image.data.len() as u128) as usize;
        let code = if offset <= self.image.data.len() {
            &self.image.data[offset..end.max(offset)]
        } else {
            &[][..]
        };
        let decoded = decode_function(&self.decoder, code, start);
        if cache {
            self.decoded.borrow_mut().insert(start, decoded.clone());
        }
        Ok(decoded)
    }

    pub fn instructions(&self, start: u64) -> Result<Vec<Instruction>> {
        self.instructions_inner(start, None, true)
    }

    pub fn shapes(&self, start: u64) -> Result<Vec<String>> {
        let cached = self.decoded.borrow().contains_key(&start);
        Ok(self
            .instructions_inner(start, None, cached)?
            .into_iter()
            .map(|i| i.shape)
            .collect())
    }

    pub fn containing(&self, rva: u64) -> Option<u64> {
        // bisect_right(starts, rva) - 1
        let idx = self.starts.partition_point(|&s| s <= rva);
        if idx == 0 {
            return None;
        }
        let start = self.starts[idx - 1];
        if (rva as u128) < (start as u128) + (self.functions[&start].size as u128) {
            Some(start)
        } else {
            None
        }
    }

    pub fn string_at(&self, rva: u64) -> Result<Option<Vec<u8>>> {
        let segment = match self.image.segment_for_rva(rva, 1) {
            Some(s) => s,
            None => return Ok(None),
        };
        if !segment.contains_file_data(rva, 1) {
            return Ok(None);
        }
        let offset = self.image.rva_to_offset(rva, 1)? as usize;
        let end = (offset + 96).min(self.image.data.len());
        let raw = &self.image.data[offset..end];
        let nul = raw.iter().position(|&b| b == 0);
        let end_idx = match nul {
            Some(p) => p,
            None => return Ok(None),
        };
        if end_idx < 4 || !raw[..end_idx].iter().all(|&b| (32..127).contains(&b)) {
            return Ok(None);
        }
        Ok(Some(raw[..end_idx].to_vec()))
    }
}

// ---------------------------------------------------------------------------
// difflib.SequenceMatcher port (autojunk=False, no junk function)
// ---------------------------------------------------------------------------

pub fn sequence_matching_blocks(a: &[String], b: &[String]) -> Vec<(usize, usize, usize)> {
    let mut b2j: HashMap<&str, Vec<usize>> = HashMap::new();
    for (j, item) in b.iter().enumerate() {
        b2j.entry(item.as_str()).or_default().push(j);
    }
    fn find_longest_match(
        a: &[String],
        b: &[String],
        b2j: &HashMap<&str, Vec<usize>>,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = b2j.get(a[i].as_str()) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = if j == 0 {
                        1
                    } else {
                        j2len.get(&(j - 1)).copied().unwrap_or(0) + 1
                    };
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && a[besti + bestsize] == b[bestj + bestsize]
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    let mut queue: Vec<(usize, usize, usize, usize)> = vec![(0, a.len(), 0, b.len())];
    let mut matching: Vec<(usize, usize, usize)> = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = find_longest_match(a, b, &b2j, alo, ahi, blo, bhi);
        if k > 0 {
            matching.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    matching.sort();
    let mut non_adjacent: Vec<(usize, usize, usize)> = Vec::new();
    let (mut i1, mut j1, mut k1) = (0usize, 0usize, 0usize);
    for (i2, j2, k2) in matching {
        if i1 + k1 == i2 && j1 + k1 == j2 {
            k1 += k2;
        } else {
            if k1 > 0 {
                non_adjacent.push((i1, j1, k1));
            }
            i1 = i2;
            j1 = j2;
            k1 = k2;
        }
    }
    if k1 > 0 {
        non_adjacent.push((i1, j1, k1));
    }
    non_adjacent.push((a.len(), b.len(), 0));
    non_adjacent
}

pub fn sequence_ratio(a: &[String], b: &[String]) -> f64 {
    let matches: usize = sequence_matching_blocks(a, b)
        .iter()
        .map(|block| block.2)
        .sum();
    let length = a.len() + b.len();
    if length > 0 {
        2.0 * matches as f64 / length as f64
    } else {
        1.0
    }
}

// ---------------------------------------------------------------------------
// Deriver pure helpers: FMOD fields/slots, contracts, ranges, profile shape
// ---------------------------------------------------------------------------

pub const FMOD_OUTPUT_FIELDS: &[&str] = &[
    "vtable_rva",
    "string_constructor_rva",
    "count_method_rva",
    "info_method_rva",
    "current_method_rva",
    "select_method_rva",
];
pub const FMOD_INPUT_FIELDS: &[&str] = &[
    "input_count_method_rva",
    "input_info_method_rva",
    "input_current_method_rva",
    "input_select_method_rva",
];
pub const FMOD_SLOT_DECIDES_MIN: usize = 3;

pub fn fmod_vtable_slots(layout: i128, with_input: bool) -> IndexMap<String, u64> {
    let mut slots: IndexMap<String, u64> = IndexMap::new();
    slots.insert("count_method_rva".to_string(), 5);
    slots.insert("info_method_rva".to_string(), 6);
    slots.insert(
        "current_method_rva".to_string(),
        if layout == 2 { 8 } else { 7 },
    );
    slots.insert(
        "select_method_rva".to_string(),
        if layout == 2 { 19 } else { 17 },
    );
    if with_input {
        let input_slots: [u64; 4] = if layout == 2 { [9, 10, 12, 18] } else { [8, 9, 10, 16] };
        for (field, slot) in FMOD_INPUT_FIELDS.iter().zip(input_slots) {
            slots.insert(field.to_string(), slot);
        }
    }
    slots
}

/// Alias matching `roblox_abi_targets.fmod_slots`.
pub fn fmod_slots(layout: i128, with_input: bool) -> IndexMap<String, u64> {
    fmod_vtable_slots(layout, with_input)
}

pub fn validate_fmod_source(source: &Value) -> Result<i128> {
    let obj = match source.as_object() {
        Some(o) => o,
        None => return err("reference FMOD output-device profile is incomplete"),
    };
    let keys: BTreeSet<&str> = obj.keys().map(|k| k.as_str()).collect();
    let output: BTreeSet<&str> = FMOD_OUTPUT_FIELDS.iter().copied().collect();
    if !output.is_subset(&keys) {
        return err("reference FMOD output-device profile is incomplete");
    }
    let allowed: BTreeSet<&str> = output
        .iter()
        .copied()
        .chain(FMOD_INPUT_FIELDS.iter().copied())
        .chain(["vtable_layout_version"])
        .collect();
    if !keys.is_subset(&allowed) {
        return err("reference FMOD output-device profile is incomplete");
    }
    let present = FMOD_INPUT_FIELDS.iter().filter(|f| obj.contains_key(**f)).count();
    if present > 0 && present != FMOD_INPUT_FIELDS.len() {
        return err("reference FMOD input profile is incomplete");
    }
    let layout_value = obj.get("vtable_layout_version").cloned().unwrap_or(Value::from(1));
    let layout = match strict_int(&layout_value) {
        Some(v) if v == 1 || v == 2 => v,
        _ => return err("reference FMOD vtable layout is unsupported"),
    };
    Ok(layout)
}

pub fn has_fullscreen_setter_contract(image: &ElfImage, rva: u64) -> bool {
    let size = 96u64;
    let code = match (|| -> Result<Vec<u8>> {
        image.require_code_rva(rva, size)?;
        let offset = image.rva_to_offset(rva, size)?;
        Ok(image.bytes_at(offset, size, "fullscreen setter contract")?.to_vec())
    })() {
        Ok(c) => c,
        Err(_) => return false,
    };
    let fields: [[u8; 4]; 2] = [[0x59, 0x01, 0x00, 0x00], [0x61, 0x01, 0x00, 0x00]];
    code.starts_with(&[0x55, 0x48, 0x89, 0xE5])
        && contains_bytes(&code[..24.min(code.len())], &[0x89, 0xF3])
        && fields.iter().any(|field| {
            let mut cmp_needle = vec![0x38, 0x98];
            cmp_needle.extend_from_slice(field);
            let mut mov_needle = vec![0x88, 0x98];
            mov_needle.extend_from_slice(field);
            contains_bytes(&code, &cmp_needle) && contains_bytes(&code, &mov_needle)
        })
}

pub fn has_fmod_string_constructor_contract(image: &ElfImage, rva: u64) -> bool {
    let expected: [u8; 24] = [
        0x55, 0x48, 0x89, 0xe5, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x53, 0x48, 0x89, 0xd3, 0x49,
        0x89, 0xf6, 0x49, 0x89, 0xff, 0x48, 0x83, 0xfa, 0x16,
    ];
    match (|| -> Result<Vec<u8>> {
        image.require_code_rva(rva, expected.len() as u64)?;
        let offset = image.rva_to_offset(rva, expected.len() as u64)?;
        Ok(image
            .bytes_at(offset, expected.len() as u64, "FMOD string contract")?
            .to_vec())
    })() {
        Ok(code) => code == expected,
        Err(_) => false,
    }
}

fn hex_bytes(s: &str) -> Vec<u8> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    hex_decode(&cleaned).unwrap_or_default()
}

pub fn has_fmod_device_lists_select_contract(image: &ElfImage, rva: u64) -> bool {
    let contracts: Vec<(Vec<u8>, Vec<usize>)> = vec![
        (
            hex_bytes(
                "55 48 89 e5 41 57 41 56 41 54 53 48 83 ec 50 41 \
                 89 f7 49 89 fe 4c 8b 25 00 00 00 00 49 8b 04 24 \
                 48 89 45 d8 80 3d 00 00 00 00 00 74 25 49 8b 04 \
                 24 48 3b 45 d8 0f 85 00 00 00 00 4c 89 f7 44 89 \
                 fe 48 83 c4 50 5b 41 5c 41 5e 41 5f 5d e9 00 00 \
                 00 00 49 8b 06 4c 89 f7 ff 50 28 44 39 f8 0f 8e \
                 00 00 00 00 31 db 45 85 ff 41 0f 4f df 49 8b 7e \
                 28 89 de e8 00 00 00 00",
            ),
            vec![24, 38, 55, 78, 96, 116],
        ),
        (
            hex_bytes(
                "55 48 89 e5 41 57 41 56 41 54 53 48 83 ec 50 41 \
                 89 f7 49 89 fe 4c 8b 25 00 00 00 00 49 8b 04 24 \
                 48 89 45 d8 48 8d 05 00 00 00 00 8a 00 48 8d 0d \
                 00 00 00 00 0a 01 74 25 49 8b 04 24 48 3b 45 d8 \
                 0f 85 00 00 00 00 4c 89 f7 44 89 fe 48 83 c4 50 \
                 5b 41 5c 41 5e 41 5f 5d e9 00 00 00 00 49 8b 06 \
                 4c 89 f7 ff 50 28 44 39 f8 0f 8e 00 00 00 00 31 \
                 db 45 85 ff 41 0f 4f df 49 8b 7e 28 89 de e8 00 \
                 00 00 00",
            ),
            vec![24, 39, 48, 66, 89, 107, 127],
        ),
    ];
    for (expected, starts) in &contracts {
        let code = match (|| -> Result<Vec<u8>> {
            image.require_code_rva(rva, expected.len() as u64)?;
            let offset = image.rva_to_offset(rva, expected.len() as u64)?;
            Ok(image
                .bytes_at(offset, expected.len() as u64, "FMOD device-list selector")?
                .to_vec())
        })() {
            Ok(c) => c,
            Err(_) => continue,
        };
        let relocated: HashSet<usize> = starts
            .iter()
            .flat_map(|&start| start..start + 4)
            .collect();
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

pub fn relative_relocation_map(image: &ElfImage) -> Result<IndexMap<u64, u64>> {
    let mut result: IndexMap<u64, u64> = IndexMap::new();
    let relocations = decode_aps2_relocations(
        image.section_bytes(image.sections.get(".rela.dyn").unwrap())?,
    )?;
    for relocation in &relocations {
        if (relocation.info & 0xFFFF_FFFF) != R_X86_64_RELATIVE || (relocation.info >> 32) != 0 {
            continue;
        }
        if result.contains_key(&relocation.offset) {
            return err("ELF contains duplicate relative relocations");
        }
        result.insert(relocation.offset, relocation.addend);
    }
    Ok(result)
}

pub fn validated_ranges(value: &Value, description: &str, count: i128) -> Result<Vec<Value>> {
    let items = match value.as_array() {
        Some(a) if !a.is_empty() => a,
        _ => return err(format!("{description} must contain constructor ranges")),
    };
    let mut previous_end: i128 = 0;
    let mut result = Vec::new();
    for item in items {
        if !item.is_object() {
            return err(format!("{description} contains a non-object range"));
        }
        require_exact_keys(item, &["begin", "end_exclusive"], description)?;
        let begin_v = object_get(item, "begin").cloned().unwrap_or(Value::Null);
        let end_v = object_get(item, "end_exclusive").cloned().unwrap_or(Value::Null);
        let begin = strict_int(&begin_v);
        let end = strict_int(&end_v);
        let valid = match (begin, end) {
            (Some(b), Some(e)) => b >= 0 && b < e && e <= count && b >= previous_end,
            _ => false,
        };
        if !valid {
            return err(format!("{description} contains an invalid range"));
        }
        previous_end = end.unwrap();
        let mut obj = Map::new();
        obj.insert("begin".to_string(), Value::from(begin.unwrap() as i64));
        obj.insert(
            "end_exclusive".to_string(),
            Value::from(end.unwrap() as i64),
        );
        result.push(Value::Object(obj));
    }
    Ok(result)
}

fn range_of(item: &Value) -> (i128, i128) {
    (
        strict_int(object_get(item, "begin").unwrap()).unwrap(),
        strict_int(object_get(item, "end_exclusive").unwrap()).unwrap(),
    )
}

pub fn validate_profile_shape(profile: &Value, anchors: &Value) -> Result<()> {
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
    let bridge_entries = object_get(profile, "bridge_entries").cloned().unwrap_or(Value::Null);
    let bridge_entries = match bridge_entries.as_array() {
        Some(a) if a.len() == 6 => a.clone(),
        _ => return err("reference profile must contain six allocator bridges"),
    };
    let required: IndexMap<&str, &str> = [
        ("small-allocate", "allocate"),
        ("usable-size", "usable_size"),
        ("reallocate", "reallocate"),
        ("allocate", "allocate"),
        ("aligned-allocate-direct", "aligned_allocate"),
        ("free", "free"),
    ]
    .into_iter()
    .collect();
    let mut seen_labels: HashSet<String> = HashSet::new();
    let mut seen_rvas: HashSet<u64> = HashSet::new();
    for entry in &bridge_entries {
        if !entry.is_object() {
            return err("reference bridge entry must be an object");
        }
        require_exact_keys(entry, &["rva", "kind", "label"], "reference bridge")?;
        let label = object_get(entry, "label").and_then(|v| v.as_str()).unwrap_or("");
        let kind_ok = required
            .get(label)
            .map(|expected| object_get(entry, "kind").and_then(|v| v.as_str()) == Some(*expected))
            .unwrap_or(false);
        if !required.contains_key(label) || !kind_ok {
            return err("reference bridge entry kind/label is invalid");
        }
        let rva_value = object_get(entry, "rva").cloned().unwrap_or(Value::Null);
        let rva = parse_rva(&rva_value, &format!("bridge {label}"))?;
        seen_labels.insert(label.to_string());
        seen_rvas.insert(rva);
    }
    let required_labels: HashSet<&str> = required.keys().copied().collect();
    if seen_labels != required_labels.iter().map(|s| s.to_string()).collect() {
        return err("reference bridge labels are incomplete");
    }
    if seen_rvas.len() != bridge_entries.len() {
        return err("reference bridge RVAs are not unique");
    }

    let data_seeds = object_get(profile, "data_seeds").cloned().unwrap_or(Value::Null);
    if !data_seeds.is_object() {
        return err("reference data seeds are unavailable");
    }
    require_exact_keys(
        &data_seeds,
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
        parse_rva(
            object_get(&data_seeds, name).unwrap(),
            &format!("data seed {name}"),
        )?;
    }
    require_positive_integer(object_get(&data_seeds, "jni_singleton_bytes").unwrap(), "JNI singleton size")?;
    require_positive_integer(object_get(&data_seeds, "arena_table_slot_count").unwrap(), "arena slot count")?;

    let native_allocator = object_get(profile, "native_allocator").cloned().unwrap_or(Value::Null);
    if !native_allocator.is_object() {
        return err("reference native allocator is unavailable");
    }
    require_exact_keys(&native_allocator, &["allocate", "deallocate"], "reference native allocator")?;
    parse_rva(object_get(&native_allocator, "allocate").unwrap(), "native allocator allocate")?;
    parse_rva(
        object_get(&native_allocator, "deallocate").unwrap(),
        "native allocator deallocate",
    )?;
    let init_count = require_positive_integer(
        object_get(profile, "init_array_count").unwrap(),
        "init-array count",
    )?;
    parse_rva(object_get(profile, "init_array_offset").unwrap(), "init-array offset")?;
    validated_ranges(
        object_get(profile, "constructor_run_ranges").unwrap(),
        "constructor ranges",
        init_count,
    )?;
    validated_ranges(
        object_get(profile, "native_mimalloc_constructor_run_ranges").unwrap(),
        "native mimalloc constructor ranges",
        init_count,
    )?;
    let thread_index = object_get(profile, "native_mimalloc_thread_initializer_after_constructor").cloned().unwrap_or(Value::Null);
    let thread_ok = match strict_int(&thread_index) {
        Some(v) => v >= 0 && v < init_count,
        None => false,
    };
    if !thread_ok {
        return err("reference native mimalloc thread boundary is invalid");
    }
    let bootstrap = object_get(profile, "native_pre_jni_bootstrap").cloned().unwrap_or(Value::Null);
    if !bootstrap.is_object() {
        return err("reference native pre-JNI bootstrap is unavailable");
    }
    require_exact_keys(&bootstrap, &["registry_initializer", "registry_slot"], "reference native pre-JNI bootstrap")?;
    parse_rva(object_get(&bootstrap, "registry_initializer").unwrap(), "registry initializer")?;
    parse_rva(object_get(&bootstrap, "registry_slot").unwrap(), "registry slot")?;
    if object_get(profile, "default_allocator_strategy").and_then(|v| v.as_str()) != Some("native_mimalloc") {
        return err("reference profile must retain native mimalloc");
    }

    for name in [
        "allocator_object_initializer_rva",
        "empty_string_initializer_rva",
        "jni_singleton_initializer_rva",
    ] {
        parse_rva(
            object_get(anchors, name).unwrap_or(&Value::Null),
            &format!("derivation anchor {name}"),
        )?;
    }
    let constructor_rvas = object_get(anchors, "constructor_rvas").cloned().unwrap_or(Value::Null);
    let allowed: HashSet<String> = (LEADING_CONSTRUCTOR_BEGIN..LEADING_CONSTRUCTOR_BEGIN + LEADING_CONSTRUCTOR_WINDOW)
        .map(|i| i.to_string())
        .collect();
    let anchors_ok = match constructor_rvas.as_object() {
        Some(m) => {
            m.len() == LEADING_CONSTRUCTOR_COUNT as usize
                && m.keys().all(|k| allowed.contains(k))
        }
        None => false,
    };
    if !anchors_ok {
        return err("reference constructor derivation anchors are incomplete");
    }
    for (index, value) in constructor_rvas.as_object().unwrap() {
        parse_rva(value, &format!("constructor {index} anchor"))?;
    }
    Ok(())
}

pub const LEADING_CONSTRUCTOR_BEGIN: u64 = 2;
pub const LEADING_CONSTRUCTOR_COUNT: u64 = 4;
pub const LEADING_CONSTRUCTOR_WINDOW: u64 = LEADING_CONSTRUCTOR_COUNT + 2;

pub fn leading_constructor_window(candidate_init_len: i128) -> Result<usize> {
    let window = (LEADING_CONSTRUCTOR_WINDOW as i128).min(candidate_init_len - LEADING_CONSTRUCTOR_BEGIN as i128 - 1);
    if window < LEADING_CONSTRUCTOR_COUNT as i128 {
        return err("init-array shape is not derivable");
    }
    Ok(window as usize)
}

pub fn remapped_constructor_ranges(
    ranges: &Value,
    candidate_offsets: &[usize],
    reference_count: i128,
    candidate_count: i128,
    reference_index: &[u64],
    window: usize,
) -> Result<Vec<Value>> {
    let cannot_fit = "reference constructor range cannot fit candidate init-array";
    if reference_index.is_empty() {
        return err(cannot_fit);
    }
    let leading_end = reference_index[reference_index.len() - 1] as i128 + 1;
    let candidate_leading_end = LEADING_CONSTRUCTOR_BEGIN as i128 + window as i128;
    let ranges = validated_ranges(ranges, "reference constructor ranges", reference_count)?;
    let first = range_of(&ranges[0]);
    let last = range_of(&ranges[ranges.len() - 1]);
    if first.0 < LEADING_CONSTRUCTOR_BEGIN as i128
        || last.0 > leading_end
        || last.1 != reference_count
        || reference_count <= leading_end
        || candidate_count <= candidate_leading_end
    {
        return err(cannot_fit);
    }
    let mut runs = vec![true; window];
    for &offset in candidate_offsets {
        if offset >= window {
            return err(cannot_fit);
        }
        runs[offset] = false;
    }
    for item in &ranges {
        let (begin, end) = range_of(item);
        for (offset, &index) in reference_index.iter().enumerate() {
            if begin <= index as i128 && (index as i128) < end {
                runs[candidate_offsets[offset]] = true;
            }
        }
    }
    let mut result = Vec::new();
    let mut run_begin: Option<i128> = None;
    for (offset, &run) in runs.iter().enumerate() {
        let index = LEADING_CONSTRUCTOR_BEGIN as i128 + offset as i128;
        if run {
            if run_begin.is_none() {
                run_begin = Some(index);
            }
        } else if let Some(begin) = run_begin.take() {
            let mut obj = Map::new();
            obj.insert("begin".to_string(), Value::from(begin as i64));
            obj.insert("end_exclusive".to_string(), Value::from(index as i64));
            result.push(Value::Object(obj));
        }
    }
    let mut obj = Map::new();
    let begin = run_begin.unwrap_or(candidate_leading_end);
    obj.insert("begin".to_string(), Value::from(begin as i64));
    obj.insert(
        "end_exclusive".to_string(),
        Value::from(candidate_count as i64),
    );
    result.push(Value::Object(obj));
    validated_ranges(&Value::Array(result), "derived constructor ranges", candidate_count)
}

pub fn bridge_map(profile: &Value) -> IndexMap<String, Value> {
    let mut map: IndexMap<String, Value> = IndexMap::new();
    if let Some(entries) = object_get(profile, "bridge_entries").and_then(|v| v.as_array()) {
        for entry in entries {
            if let Some(label) = object_get(entry, "label").and_then(|v| v.as_str()) {
                map.insert(label.to_string(), entry.clone());
            }
        }
    }
    map
}

pub fn validated_sidecar(path: &Path) -> Result<Value> {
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
    if !json_number_eq_int(object_get(&sidecar, "schema_version").unwrap_or(&Value::Null), 1) {
        return err("reference HostAbi sidecar schema is unsupported");
    }
    let build_id = object_get(&sidecar, "elf_build_id").cloned().unwrap_or(Value::Null);
    let build_id_str = build_id.as_str().unwrap_or("");
    if build_id.as_str().map(|s| !is_hex_len(s, 40)).unwrap_or(true) {
        return err("reference sidecar ELF Build ID is invalid");
    }
    let payload_sha256 = object_get(&sidecar, "payload_sha256").cloned().unwrap_or(Value::Null);
    if payload_sha256.as_str().map(|s| !is_hex_len(s, 64)).unwrap_or(true) {
        return err("reference sidecar payload SHA-256 is invalid");
    }
    let payload_id = object_get(&sidecar, "payload_id").cloned().unwrap_or(Value::Null);
    let payload_id_str = payload_id.as_str().unwrap_or("");
    let payload_id_valid = {
        match payload_id_str.split_once('-') {
            Some((head, tail)) => {
                !head.is_empty()
                    && head.bytes().next().map(|c| (b'1'..=b'9').contains(&c)).unwrap_or(false)
                    && head.bytes().all(|c| c.is_ascii_digit())
                    && is_hex_len(tail, 40)
            }
            None => false,
        }
    };
    if !payload_id_valid {
        return err("reference sidecar payload ID is invalid");
    }
    let payload_path = object_get(&sidecar, "payload_path").cloned().unwrap_or(Value::Null);
    if payload_id_str.split('-').nth(1).unwrap_or("") != build_id_str
        || payload_path.as_str() != Some(format!("payloads/{payload_id_str}").as_str())
    {
        return err("reference sidecar payload identity is inconsistent");
    }
    let profile = object_get(&sidecar, "profile").cloned().unwrap_or(Value::Null);
    if !profile.is_object()
        || object_get(&profile, "elf_build_id") != Some(&build_id)
    {
        return err("reference sidecar profile identity is inconsistent");
    }
    let anchors = object_get(&sidecar, "derivation_anchors").cloned().unwrap_or(Value::Null);
    if !anchors.is_object()
        || !json_number_eq_int(object_get(&anchors, "signature_version").unwrap_or(&Value::Null), 1)
    {
        return err("reference sidecar derivation anchors are unavailable");
    }
    let reference = object_get(&sidecar, "reference").cloned().unwrap_or(Value::Null);
    if !reference.is_object() {
        return err("reference sidecar provenance is unavailable");
    }
    require_exact_keys(&reference, &["elf_build_id", "payload_sha256"], "reference sidecar provenance")?;
    let ref_build = object_get(&reference, "elf_build_id").cloned().unwrap_or(Value::Null);
    let ref_sha = object_get(&reference, "payload_sha256").cloned().unwrap_or(Value::Null);
    if ref_build.as_str().map(|s| !is_hex_len(s, 40)).unwrap_or(true)
        || ref_sha.as_str().map(|s| !is_hex_len(s, 64)).unwrap_or(true)
        || ref_build == build_id
        || ref_sha == payload_sha256
    {
        return err("reference sidecar provenance identity is invalid");
    }
    validate_profile_shape(&profile, &anchors)?;
    Ok(sidecar)
}

pub fn check_derivation_inputs(
    reference: &ElfImage,
    candidate: &ElfImage,
    reference_sidecar: &Value,
) -> Result<(Vec<u64>, Vec<u64>)> {
    if reference.build_id != object_get(reference_sidecar, "elf_build_id").and_then(|v| v.as_str()).unwrap_or("")
        || reference.sha256 != object_get(reference_sidecar, "payload_sha256").and_then(|v| v.as_str()).unwrap_or("")
    {
        return err("reference ELF bytes do not match the exact sidecar identity");
    }
    if candidate.build_id == reference.build_id || candidate.sha256 == reference.sha256 {
        return err("candidate must be a distinct Roblox payload");
    }
    reference.validate_toolchain()?;
    candidate.validate_toolchain()?;
    let exported = candidate.exported_functions()?;
    let missing: Vec<&str> = REQUIRED_EXPORTS
        .iter()
        .copied()
        .filter(|name| !exported.contains_key(*name))
        .collect();
    if !missing.is_empty() {
        let mut sorted = missing.clone();
        sorted.sort_unstable();
        return err(format!(
            "candidate is missing required JNI exports: {}",
            sorted.join(", ")
        ));
    }
    let reference_init = reference.init_array_relocations()?;
    let candidate_init = candidate.init_array_relocations()?;
    let sidecar_count = object_get(reference_sidecar, "profile")
        .and_then(|p| object_get(p, "init_array_count"))
        .and_then(strict_int);
    if Some(reference_init.len() as i128) != sidecar_count {
        return err("reference sidecar init-array count differs from ELF metadata");
    }
    if candidate_init.len() < 8 {
        return err("candidate init-array is unexpectedly short");
    }
    Ok((reference_init, candidate_init))
}

pub fn check_inputs(reference: &ElfImage, candidate: &ElfImage, reference_sidecar: &Value) -> Result<()> {
    check_derivation_inputs(reference, candidate, reference_sidecar).map(|_| ())
}

// ---------------------------------------------------------------------------
// Registry slot derivation (deriver: derive_registry_slot)
// ---------------------------------------------------------------------------

const CS_GRP_RET: u8 = 3;

pub fn derive_registry_slot(candidate: &ElfImage, initializer_rva: u64) -> Result<u64> {
    candidate.require_code_rva(initializer_rva, 1)?;
    let offset = candidate.rva_to_offset(initializer_rva, 1)?;
    let decoder = make_decoder(true)?;
    let window_size = (0x1000u64).min(candidate.file_size - offset);
    let window = candidate
        .bytes_at(offset, window_size, "registry initializer")?
        .to_vec();
    let insns = decoder
        .disasm_all(&window, initializer_rva)
        .map_err(|_| AnalyzerError::new("registry initializer disassembly is not contiguous"))?;
    let mut stores: Vec<i128> = Vec::new();
    let mut expected_address = initializer_rva as i128;
    let mut found_return = false;
    for insn in insns.iter() {
        if insn.address() as i128 != expected_address || insn.len() == 0 {
            return err("registry initializer disassembly is not contiguous");
        }
        expected_address += insn.len() as i128;
        let mnemonic = insn.mnemonic().unwrap_or("");
        let detail = decoder.insn_detail(insn);
        let is_ret = match &detail {
            Ok(d) => d.groups().iter().any(|g| g.0 == CS_GRP_RET),
            Err(_) => false,
        };
        if mnemonic == "mov" {
            if let Ok(detail) = &detail {
                if let capstone::arch::ArchDetail::X86Detail(x86) = detail.arch_detail() {
                    let ops: Vec<_> = x86.operands().collect();
                    if ops.len() == 2 {
                        if let (
                            capstone::arch::x86::X86OperandType::Mem(mem),
                            capstone::arch::x86::X86OperandType::Reg(reg),
                        ) = (&ops[0].op_type, &ops[1].op_type)
                        {
                            let base_name = decoder.reg_name(mem.base());
                            if base_name.as_deref() == Some("rip")
                                && ops[0].size == 8
                                && decoder.reg_name(*reg).as_deref() == Some("rbx")
                            {
                                stores.push(
                                    insn.address() as i128 + insn.len() as i128 + mem.disp() as i128,
                                );
                            }
                        }
                    }
                }
            }
        }
        if is_ret {
            found_return = true;
            break;
        }
    }
    if !found_return {
        return err("pre-JNI registry initializer has no bounded return");
    }
    if stores.len() != 1 {
        return err("pre-JNI registry initializer does not publish one unique slot");
    }
    let slot = stores[0];
    if slot % 8 != 0 {
        return err("pre-JNI registry slot is not pointer-aligned");
    }
    let slot_u64 = slot as u64;
    candidate.require_writable_rva(slot_u64, 8)?;
    Ok(slot_u64)
}

pub fn validate_reference_registry_slot(reference: &ElfImage, bootstrap: &Value) -> Result<()> {
    let initializer = parse_rva(
        object_get(bootstrap, "registry_initializer").unwrap_or(&Value::Null),
        "reference registry initializer",
    )?;
    let expected_slot = parse_rva(
        object_get(bootstrap, "registry_slot").unwrap_or(&Value::Null),
        "reference registry slot",
    )?;
    if derive_registry_slot(reference, initializer)? != expected_slot {
        return err("reference registry slot does not match its ELF initializer");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Runtime compatibility source loading (deriver) and solver conversion
// ---------------------------------------------------------------------------

pub fn load_reference_runtime_profile(paths: &[PathBuf], reference_build_id: &str) -> Result<Value> {
    let mut result = Map::new();
    for path in paths {
        let document = read_json_object(path, "reference compatibility manifest")?;
        if !json_number_eq_int(object_get(&document, "schema_version").unwrap_or(&Value::Null), 1)
            || object_get(&document, "profiles").map(|v| !v.is_array()).unwrap_or(true)
        {
            return err("reference compatibility manifest schema is unsupported");
        }
        let profiles = object_get(&document, "profiles").unwrap().as_array().unwrap().clone();
        for profile in &profiles {
            if !profile.is_object()
                || object_get(profile, "elf_build_id") != Some(&Value::String(reference_build_id.to_string()))
            {
                continue;
            }
            let mut discovered = Map::new();
            if let Some(v) = object_get(profile, "user_game_settings_fullscreen_setter_rva") {
                discovered.insert(
                    "user_game_settings_fullscreen_setter_rva".to_string(),
                    Value::from(parse_rva(v, "reference fullscreen setter")?),
                );
            }
            if let Some(bridge) = object_get(profile, "fmod_output_device_bridge") {
                let bridge_obj = match bridge.as_object() {
                    Some(o) => o.clone(),
                    None => {
                        return err("reference FMOD output-device profile is incomplete");
                    }
                };
                let keys: BTreeSet<&str> = bridge_obj.keys().map(|k| k.as_str()).collect();
                let output: BTreeSet<&str> = FMOD_OUTPUT_FIELDS.iter().copied().collect();
                let allowed: BTreeSet<&str> = output
                    .iter()
                    .copied()
                    .chain(FMOD_INPUT_FIELDS.iter().copied())
                    .chain(["vtable_layout_version"])
                    .collect();
                if !output.is_subset(&keys)
                    || !keys.is_subset(&allowed)
                    || object_get(profile, "allow_host_abi_bridges") != Some(&Value::Bool(true))
                {
                    return err("reference FMOD output-device profile is incomplete");
                }
                let mut parsed = Map::new();
                let mut layout_value = Value::from(1);
                for (field, value) in &bridge_obj {
                    if field == "vtable_layout_version" {
                        layout_value = value.clone();
                        continue;
                    }
                    parsed.insert(field.clone(), Value::from(parse_rva(value, &format!("reference FMOD {field}"))?));
                }
                let layout = match strict_int(&layout_value) {
                    Some(v) if v == 1 || v == 2 => v,
                    _ => return err("reference FMOD vtable layout is unsupported"),
                };
                if layout != 1 {
                    parsed.insert("vtable_layout_version".to_string(), Value::from(layout as i64));
                }
                discovered.insert("fmod_output_device_bridge".to_string(), Value::Object(parsed));
            }
            for (field, value) in discovered {
                if let Some(previous) = result.get(&field).cloned() {
                    let compatible = if field == "fmod_output_device_bridge" {
                        let prev_obj = previous.as_object().cloned().unwrap_or_default();
                        let val_obj = value.as_object().cloned().unwrap_or_default();
                        let input_fields: BTreeSet<&str> = FMOD_INPUT_FIELDS.iter().copied().collect();
                        let symmetric_diff: BTreeSet<&str> = prev_obj
                            .keys()
                            .map(|k| k.as_str())
                            .collect::<BTreeSet<_>>()
                            .symmetric_difference(&val_obj.keys().map(|k| k.as_str()).collect::<BTreeSet<_>>())
                            .copied()
                            .collect();
                        symmetric_diff.is_subset(&input_fields)
                            && prev_obj
                                .iter()
                                .filter(|(k, _)| val_obj.contains_key(*k))
                                .all(|(k, v)| val_obj.get(k) == Some(v))
                    } else {
                        previous == value
                    };
                    let merged_value = if compatible && field == "fmod_output_device_bridge" {
                        let mut merged = previous.as_object().cloned().unwrap_or_default();
                        for (k, v) in value.as_object().unwrap() {
                            merged.insert(k.clone(), v.clone());
                        }
                        Value::Object(merged)
                    } else {
                        value.clone()
                    };
                    if !compatible {
                        return err(format!("reference compatibility manifests disagree on {field}"));
                    }
                    result.insert(field, merged_value);
                } else {
                    result.insert(field, value);
                }
            }
        }
    }
    Ok(Value::Object(result))
}

/// Converts integer runtime anchors (deriver loader output) to the hex
/// strings the solver targets read. Mirrors `_solver_runtime_source`.
pub fn solver_runtime_source(source: &Value) -> Result<Value> {
    let obj = match source.as_object() {
        Some(o) => o,
        None => return Ok(Value::Object(Map::new())),
    };
    let mut result = Map::new();
    for (key, value) in obj {
        if let Some(inner) = value.as_object() {
            let mut converted = Map::new();
            for (field, item) in inner {
                if field == "vtable_layout_version" {
                    converted.insert(field.clone(), item.clone());
                } else {
                    let n = strict_int(item).unwrap_or(0);
                    converted.insert(field.clone(), Value::String(format_rva(n as u64)?));
                }
            }
            result.insert(key.clone(), Value::Object(converted));
        } else {
            let n = strict_int(value).unwrap_or(0);
            result.insert(key.clone(), Value::String(format_rva(n as u64)?));
        }
    }
    Ok(Value::Object(result))
}

// ---------------------------------------------------------------------------
// Unported deriver side (used only by roblox_abi_check's deriver attempt)
// ---------------------------------------------------------------------------

pub const DERIVER_UNPORTED_MESSAGE: &str = "deriver derive_profile/derive_runtime_compatibility (signature-based HostAbi deriver) is not ported in the Rust abi-tools crate";

pub fn deriver_derive_profile(
    _reference: &ElfImage,
    _candidate: &ElfImage,
    _reference_sidecar: &Value,
) -> Result<(Value, Value)> {
    err(DERIVER_UNPORTED_MESSAGE)
}

pub fn deriver_derive_runtime_compatibility(
    _reference: &ElfImage,
    _candidate: &ElfImage,
    _manifests: &[PathBuf],
) -> Result<Value> {
    err(DERIVER_UNPORTED_MESSAGE)
}

// ---------------------------------------------------------------------------
// roblox_abi_check comparison helpers
// ---------------------------------------------------------------------------

pub fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if n.is_i64() {
                    return i.to_string();
                }
            }
            if let Some(u) = n.as_u64() {
                if n.is_u64() {
                    return u.to_string();
                }
            }
            if let Some(f) = n.as_f64() {
                let s = format!("{f:?}");
                return s;
            }
            n.to_string()
        }
        Value::String(s) => python_str_repr(s),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(python_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", python_str_repr(k), python_repr(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

fn python_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || (c as u32) == 0x7F => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python f-string `{value}` formatting: strings raw, containers repr'd.
fn python_format(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        _ => python_repr(value),
    }
}

pub fn compare_results(derived: &Value, solved: &Value, path: &str) -> Vec<String> {
    if let (Some(dmap), Some(smap)) = (derived.as_object(), solved.as_object()) {
        let mut keys: BTreeSet<&str> = dmap.keys().map(|k| k.as_str()).collect();
        keys.extend(smap.keys().map(|k| k.as_str()));
        let mut lines = Vec::new();
        for key in keys {
            let child = if path.is_empty() {
                key.to_string()
            } else {
                format!("{path}.{key}")
            };
            match (dmap.get(key), smap.get(key)) {
                (Some(dv), None) => {
                    lines.push(format!("{child}: deriver {}, solver missing", python_format(dv)))
                }
                (None, Some(sv)) => {
                    lines.push(format!("{child}: deriver missing, solver {}", python_format(sv)))
                }
                (Some(dv), Some(sv)) => lines.extend(compare_results(dv, sv, &child)),
                (None, None) => {}
            }
        }
        return lines;
    }
    if let (Some(darr), Some(sarr)) = (derived.as_array(), solved.as_array()) {
        if darr.len() == sarr.len() {
            let mut lines = Vec::new();
            for (index, (left, right)) in darr.iter().zip(sarr.iter()).enumerate() {
                lines.extend(compare_results(left, right, &format!("{path}[{index}]")));
            }
            return lines;
        }
    }
    if derived == solved {
        Vec::new()
    } else {
        vec![format!(
            "{path}: deriver {}, solver {}",
            python_format(derived),
            python_format(solved)
        )]
    }
}

pub fn check_status(
    derived: Option<&Value>,
    solved: Option<&Value>,
    deriver_error: Option<&str>,
    solver_error: Option<&str>,
) -> (i32, Vec<String>) {
    let mut lines = Vec::new();
    if let Some(e) = deriver_error {
        lines.push(format!("deriver failed: {e}"));
    }
    if let Some(e) = solver_error {
        lines.push(format!("solver failed: {e}"));
    }
    if deriver_error.is_some() && solver_error.is_some() {
        return (2, lines);
    }
    if deriver_error.is_some() || solver_error.is_some() {
        return (1, lines);
    }
    let empty = Value::Null;
    let differences = compare_results(derived.unwrap_or(&empty), solved.unwrap_or(&empty), "");
    if !differences.is_empty() {
        return (1, differences);
    }
    (0, vec!["deriver and solver agree on every field".to_string()])
}

pub fn describe_error(error: &AnalyzerError) -> String {
    error.0.clone()
}

// ---------------------------------------------------------------------------
// Solver (roblox_abi_solver.py) and targets (roblox_abi_targets.py)
// ---------------------------------------------------------------------------

pub const ACCEPT_SCORE: f64 = 0.6;
pub const ACCEPT_LEAD: f64 = 0.2;
pub const FULL_SCORE_LIMIT: usize = 64;
pub const XREF_FANOUT_LIMIT: usize = 64;
pub const DATA_DECIDES_MIN: usize = 4;
const SCORE_TOLERANCE: f64 = 1e-9;

pub fn near_best(scored: &[(f64, u64)], rva: u64) -> bool {
    let best = scored.iter().map(|(v, _)| *v).fold(0.0f64, f64::max);
    scored
        .iter()
        .any(|(value, other)| *other == rva && best - value < ACCEPT_LEAD - SCORE_TOLERANCE)
}

pub fn choose_candidate(scored: &[(f64, u64)], tie_breaker: Option<u64>) -> Option<u64> {
    if scored.is_empty() {
        return None;
    }
    let mut ranked: Vec<(f64, u64)> = scored.to_vec();
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let (best_score, best) = ranked[0];
    let runner_up = if ranked.len() > 1 { ranked[1].0 } else { 0.0 };
    if best_score >= ACCEPT_SCORE && best_score - runner_up >= ACCEPT_LEAD - SCORE_TOLERANCE {
        return Some(best);
    }
    let tied: HashSet<u64> = ranked
        .iter()
        .filter(|(value, _)| *value >= ACCEPT_SCORE && best_score - value < ACCEPT_LEAD - SCORE_TOLERANCE)
        .map(|(_, rva)| *rva)
        .collect();
    match tie_breaker {
        Some(tb) if tied.contains(&tb) => Some(tb),
        _ => None,
    }
}

pub fn align_instructions(
    reference_shapes: &[String],
    candidate_shapes: &[String],
) -> IndexMap<usize, usize> {
    let mut mapping: IndexMap<usize, usize> = IndexMap::new();
    for (a, b, size) in sequence_matching_blocks(reference_shapes, candidate_shapes) {
        for offset in 0..size {
            mapping.insert(a + offset, b + offset);
        }
    }
    mapping
}

#[derive(Debug, Clone)]
pub struct Match {
    pub rva: u64,
    pub score: f64,
    pub lead: f64,
    pub decided_by: String,
}

fn share<T: Eq + std::hash::Hash>(expected: &[T], present: &HashSet<T>) -> Option<f64> {
    if expected.is_empty() {
        return None;
    }
    let hits = expected.iter().filter(|item| present.contains(*item)).count();
    Some(hits as f64 / expected.len() as f64)
}

fn weighted(parts: &[(Option<f64>, f64)]) -> f64 {
    let mut weighted_sum = 0.0;
    let mut weight_sum = 0.0;
    for (value, weight) in parts {
        if let Some(v) = value {
            weighted_sum += v * weight;
            weight_sum += weight;
        }
    }
    if weight_sum == 0.0 {
        return 0.0;
    }
    weighted_sum / weight_sum
}

/// Counter.most_common with first-encounter tie order (insertion order).
fn counter_most_common<T: Eq + std::hash::Hash + Clone>(
    counter: &IndexMap<T, usize>,
    limit: Option<usize>,
) -> Vec<(T, usize)> {
    let mut items: Vec<(T, usize)> = counter.iter().map(|(k, v)| (k.clone(), *v)).collect();
    items.sort_by(|a, b| b.1.cmp(&a.1));
    if let Some(n) = limit {
        items.truncate(n);
    }
    items
}

pub type ContractFn = fn(&ElfImage, u64) -> bool;

/// Python `TargetDerivation` is the mixin `Solver` inherits; in Rust the
/// target-derivation methods live on `Solver` directly.
pub type TargetDerivation = Solver;

pub struct Solver {
    pub reference: FunctionIndex,
    pub candidate: FunctionIndex,
    pub pairs: IndexMap<u64, u64>,
    owners: IndexMap<u64, u64>,
    pub data_map: IndexMap<u64, u64>,
    pub matches: IndexMap<String, Match>,
    claimed: HashMap<u64, u64>,
}

impl Solver {
    pub fn new(reference: ElfImage, candidate: ElfImage, cache_dir: Option<&Path>) -> Result<Self> {
        let reference_index = FunctionIndex::new(reference, cache_dir)?;
        let candidate_index = FunctionIndex::new(candidate, cache_dir)?;
        Ok(Self::from_indexes(reference_index, candidate_index))
    }

    pub fn from_indexes(reference: FunctionIndex, candidate: FunctionIndex) -> Self {
        let mut solver = Solver {
            reference,
            candidate,
            pairs: IndexMap::new(),
            owners: IndexMap::new(),
            data_map: IndexMap::new(),
            matches: IndexMap::new(),
            claimed: HashMap::new(),
        };
        let anchors = solver.shape_anchors();
        for (start, other) in anchors {
            solver.pair(start, other);
        }
        solver.propagate_calls();
        solver.data_map = solver.map_data_references();
        solver
    }

    fn pair(&mut self, start: u64, other: u64) {
        if let Some(&owner) = self.owners.get(&other) {
            if owner != start {
                self.pairs.shift_remove(&owner);
            }
        }
        if let Some(&previous) = self.pairs.get(&start) {
            if previous != other {
                self.owners.shift_remove(&previous);
            }
        }
        self.pairs.insert(start, other);
        self.owners.insert(other, start);
    }

    fn shape_anchors(&self) -> IndexMap<u64, u64> {
        let mut reference_hashes: IndexMap<Vec<u8>, Vec<u64>> = IndexMap::new();
        for (start, info) in self.reference.functions.iter() {
            reference_hashes.entry(info.shape_hash.clone()).or_default().push(*start);
        }
        let mut candidate_hashes: IndexMap<Vec<u8>, Vec<u64>> = IndexMap::new();
        for (start, info) in self.candidate.functions.iter() {
            candidate_hashes.entry(info.shape_hash.clone()).or_default().push(*start);
        }
        let mut pairs: IndexMap<u64, u64> = IndexMap::new();
        for (hash, starts) in &reference_hashes {
            if let Some(others) = candidate_hashes.get(hash) {
                if starts.len() == 1 && others.len() == 1 {
                    pairs.insert(starts[0], others[0]);
                }
            }
        }
        pairs
    }

    fn propagate_calls(&mut self) {
        let mut pending: Vec<(u64, u64)> = self.pairs.iter().map(|(k, v)| (*k, *v)).collect();
        while !pending.is_empty() {
            let mut discovered: Vec<(u64, u64)> = Vec::new();
            for (reference_start, candidate_start) in pending {
                let reference_calls = self.reference.functions[&reference_start].calls.clone();
                let candidate_calls = self.candidate.functions[&candidate_start].calls.clone();
                if reference_calls.len() != candidate_calls.len() {
                    continue;
                }
                for (callee, other) in reference_calls.iter().zip(candidate_calls.iter()) {
                    if self.pairs.contains_key(callee)
                        || self.owners.contains_key(other)
                        || !self.reference.functions.contains_key(callee)
                        || !self.candidate.functions.contains_key(other)
                    {
                        continue;
                    }
                    let size = self.reference.functions[callee].size as i128;
                    let other_size = self.candidate.functions[other].size as i128;
                    if (size - other_size).abs() <= (size / 4).max(16) {
                        self.pair(*callee, *other);
                        discovered.push((*callee, *other));
                    }
                }
            }
            pending = discovered;
        }
    }

    fn map_data_references(&self) -> IndexMap<u64, u64> {
        let mut votes: IndexMap<u64, IndexMap<u64, usize>> = IndexMap::new();
        for (reference_start, candidate_start) in self.pairs.iter() {
            let reference_refs = &self.reference.functions[reference_start].refs;
            let candidate_refs = &self.candidate.functions[candidate_start].refs;
            if reference_refs.len() == candidate_refs.len() {
                for (reference_target, candidate_target) in
                    reference_refs.iter().zip(candidate_refs.iter())
                {
                    *votes
                        .entry(*reference_target)
                        .or_default()
                        .entry(*candidate_target)
                        .or_insert(0) += 1;
                }
            }
        }
        let mut result: IndexMap<u64, u64> = IndexMap::new();
        for (target, counter) in &votes {
            let best = counter_most_common(counter, Some(1));
            if let Some(((winner, _),)) = best.first().map(|x| (x,)) {
                result.insert(*target, *winner);
            }
        }
        result
    }

    fn gap_candidates(&self, start: u64) -> Vec<u64> {
        let starts = &self.reference.starts;
        let index = starts.partition_point(|&s| s < start);
        let mut below = self.candidate.text.address;
        let mut i = index as i64 - 1;
        while i >= 0 {
            if let Some(&mapped) = self.pairs.get(&starts[i as usize]) {
                below = mapped;
                break;
            }
            i -= 1;
        }
        let mut above = self.candidate.text.address + self.candidate.text.size;
        let mut j = index + 1;
        while j < starts.len() {
            if let Some(&mapped) = self.pairs.get(&starts[j]) {
                above = mapped;
                break;
            }
            j += 1;
        }
        if above <= below {
            return Vec::new();
        }
        let low = self.candidate.starts.partition_point(|&s| s < below);
        let high = self.candidate.starts.partition_point(|&s| s <= above);
        self.candidate.starts[low..high].to_vec()
    }

    fn neighbour_candidates(&self, start: u64) -> IndexSetVec {
        let mut found: IndexSetVec = IndexSetVec::new();
        for callee in self.reference.functions[&start].calls.clone() {
            if let Some(&mapped) = self.pairs.get(&callee) {
                if let Some(callers) = self.candidate.callers.get(&mapped) {
                    for &c in callers {
                        found.insert(c);
                    }
                }
            }
        }
        if let Some(callers) = self.reference.callers.get(&start).cloned() {
            for caller in callers {
                if let Some(&mapped) = self.pairs.get(&caller) {
                    for &target in &self.candidate.functions[&mapped].calls {
                        if self.candidate.functions.contains_key(&target) {
                            found.insert(target);
                        }
                    }
                }
            }
        }
        found
    }

    fn pattern_candidates(&self, start: u64) -> IndexSetVec {
        let refs: Vec<u64> = {
            let mut seen = IndexSetVec::new();
            for &t in &self.reference.functions[&start].refs {
                seen.insert(t);
            }
            seen.items
        };
        let mut distances: IndexMap<i128, usize> = IndexMap::new();
        for target in &refs {
            if let Some(&mapped) = self.data_map.get(target) {
                *distances.entry(mapped as i128 - *target as i128).or_insert(0) += 1;
            }
        }
        let top_distances = counter_most_common(&distances, Some(3));
        let mut votes: IndexMap<u64, usize> = IndexMap::new();
        let mut found_by_rare: IndexSetVec = IndexSetVec::new();
        for target in &refs {
            let mut users: HashSet<u64> = HashSet::new();
            for (distance, _) in &top_distances {
                let shifted = *target as i128 + *distance;
                if shifted < 0 || shifted > u64::MAX as i128 {
                    continue;
                }
                let found = self
                    .candidate
                    .data_users
                    .get(&(shifted as u64))
                    .cloned()
                    .unwrap_or_default();
                for u in &found {
                    users.insert(*u);
                }
                if found.len() <= XREF_FANOUT_LIMIT {
                    for u in &found {
                        found_by_rare.insert(*u);
                    }
                }
            }
            for u in users {
                *votes.entry(u).or_insert(0) += 1;
            }
        }
        let needed = (refs.len() / 2).max(1);
        let mut result = IndexSetVec::new();
        for u in found_by_rare.items {
            if votes.get(&u).copied().unwrap_or(0) >= needed {
                result.insert(u);
            }
        }
        result
    }

    fn graph_score(&self, start: u64, other: u64) -> f64 {
        let reference = &self.reference.functions[&start];
        let candidate = &self.candidate.functions[&other];
        let size_ratio = (reference.size.min(candidate.size) as f64)
            / (reference.size.max(candidate.size) as f64);
        let calls: Vec<u64> = reference
            .calls
            .iter()
            .filter_map(|c| self.pairs.get(c).copied())
            .collect();
        let callers: Vec<u64> = self
            .reference
            .callers
            .get(&start)
            .map(|cs| cs.iter().filter_map(|c| self.pairs.get(c).copied()).collect())
            .unwrap_or_default();
        let data: Vec<u64> = reference
            .refs
            .iter()
            .filter_map(|t| self.data_map.get(t).copied())
            .collect();
        weighted(&[
            (Some(size_ratio), 1.0),
            (
                share(&calls, &candidate.calls.iter().copied().collect()),
                2.0,
            ),
            (
                share(
                    &callers,
                    &self
                        .candidate
                        .callers
                        .get(&other)
                        .map(|v| v.iter().copied().collect())
                        .unwrap_or_default(),
                ),
                2.0,
            ),
            (
                share(&data, &candidate.refs.iter().copied().collect()),
                2.0,
            ),
        ])
    }

    fn full_score(&self, start: u64, other: u64, graph: f64) -> Result<f64> {
        let similarity = sequence_ratio(
            &self.reference.shapes(start)?,
            &self.candidate.shapes(other)?,
        );
        let mut strings: Vec<Vec<u8>> = Vec::new();
        for &r in &self.reference.functions[&start].refs.clone() {
            if let Some(text) = self.reference.string_at(r)? {
                strings.push(text);
            }
        }
        let mut candidate_strings: HashSet<Vec<u8>> = HashSet::new();
        for &r in &self.candidate.functions[&other].refs.clone() {
            if let Some(text) = self.candidate.string_at(r)? {
                candidate_strings.insert(text);
            }
        }
        Ok(weighted(&[
            (Some(similarity), 3.0),
            (share(&strings, &candidate_strings), 2.0),
            (Some(graph), 5.0),
        ]))
    }

    pub fn match_function(
        &mut self,
        name: &str,
        start: u64,
        contract: Option<ContractFn>,
        vtable_slot: Option<u64>,
        slot_decides: bool,
    ) -> Result<u64> {
        if !self.reference.functions.contains_key(&start) {
            return err(format!("reference {name} is not a function start"));
        }
        if let Some(existing) = self.matches.get(name) {
            return Ok(existing.rva);
        }
        let mut candidates: IndexSetVec = IndexSetVec::new();
        for c in self.gap_candidates(start) {
            candidates.insert(c);
        }
        for c in self.neighbour_candidates(start).items {
            candidates.insert(c);
        }
        for c in self.pattern_candidates(start).items {
            candidates.insert(c);
        }
        if let Some(&mapped) = self.pairs.get(&start) {
            candidates.insert(mapped);
        }
        if let Some(slot) = vtable_slot {
            if self.candidate.functions.contains_key(&slot) {
                candidates.insert(slot);
            }
        }
        let size = self.reference.functions[&start].size;
        let filtered: Vec<u64> = candidates
            .items
            .iter()
            .copied()
            .filter(|&other| {
                self.claimed.get(&other).copied().unwrap_or(start) == start
                    && self.candidate.functions.get(&other).map(|f| f.size).unwrap_or(u64::MAX)
                        <= 8 * size + 64
                    && match contract {
                        None => true,
                        Some(f) => f(&self.candidate.image, other),
                    }
            })
            .collect();
        let mut graph: HashMap<u64, f64> = HashMap::new();
        for &other in &filtered {
            graph.insert(other, self.graph_score(start, other));
        }
        let mut shortlist = filtered.clone();
        shortlist.sort_by(|a, b| {
            graph[b]
                .partial_cmp(&graph[a])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        shortlist.truncate(FULL_SCORE_LIMIT);
        if let Some(slot) = vtable_slot {
            if filtered.contains(&slot) && !shortlist.contains(&slot) {
                shortlist.push(slot);
            }
        }
        let mut scored: Vec<(f64, u64)> = Vec::new();
        for &other in &shortlist {
            scored.push((self.full_score(start, other, graph[&other])?, other));
        }
        let mut chosen = choose_candidate(&scored, None);
        let mut decided_by = "score".to_string();
        if chosen.is_none() && vtable_slot.is_some() {
            chosen = choose_candidate(&scored, vtable_slot);
            decided_by = "vtable".to_string();
        }
        if chosen.is_none() && slot_decides {
            if let Some(slot) = vtable_slot {
                if filtered.contains(&slot) {
                    chosen = Some(slot);
                    decided_by = "slot".to_string();
                }
            }
        }
        if chosen.is_none() {
            if let Some(by_data) = self.chosen_by_data(start, &filtered) {
                if near_best(&scored, by_data) {
                    chosen = Some(by_data);
                    decided_by = "data".to_string();
                }
            }
        }
        let chosen = match chosen {
            Some(c) => c,
            None => {
                let mut ranked = scored.clone();
                ranked.sort_by(|a, b| {
                    b.0.partial_cmp(&a.0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| b.1.cmp(&a.1))
                });
                ranked.truncate(2);
                let details: Vec<String> = ranked
                    .iter()
                    .map(|(value, rva)| Ok(format!("{}={value:.2}", format_rva(*rva)?)))
                    .collect::<Result<Vec<_>>>()?;
                return err(format!(
                    "{name} has no clear candidate: {}",
                    details.join(", ")
                ));
            }
        };
        let chosen_score = match scored.iter().find(|(_, o)| *o == chosen) {
            Some((value, _)) => *value,
            None => self.full_score(start, chosen, graph[&chosen])?,
        };
        let runner_up = scored
            .iter()
            .filter(|(_, o)| *o != chosen)
            .map(|(v, _)| *v)
            .fold(0.0f64, f64::max);
        self.matches.insert(
            name.to_string(),
            Match {
                rva: chosen,
                score: chosen_score,
                lead: chosen_score - runner_up,
                decided_by,
            },
        );
        self.claimed.insert(chosen, start);
        self.pair(start, chosen);
        Ok(chosen)
    }

    fn chosen_by_data(&self, start: u64, candidates: &[u64]) -> Option<u64> {
        let mut mapped: IndexSetVec = IndexSetVec::new();
        for &t in &self.reference.functions[&start].refs {
            if let Some(&target) = self.data_map.get(&t) {
                mapped.insert(target);
            }
        }
        if mapped.items.len() < DATA_DECIDES_MIN {
            return None;
        }
        let mut users: Option<HashSet<u64>> = None;
        for address in &mapped.items {
            let found: HashSet<u64> = self
                .candidate
                .data_users
                .get(address)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default();
            users = Some(match users {
                None => found,
                Some(prev) => prev.intersection(&found).copied().collect(),
            });
        }
        let users = users?;
        if users.len() != 1 {
            return None;
        }
        let only = *users.iter().next().unwrap();
        if candidates.contains(&only) {
            Some(only)
        } else {
            None
        }
    }

    fn aligned(
        &mut self,
        name: &str,
        start: u64,
    ) -> Result<(Vec<Instruction>, Vec<Instruction>, IndexMap<usize, usize>)> {
        let other = self.match_function(name, start, None, None, false)?;
        let reference = self.reference.instructions(start)?;
        let candidate = self.candidate.instructions(other)?;
        let mapping = align_instructions(
            &reference.iter().map(|i| i.shape.clone()).collect::<Vec<_>>(),
            &candidate.iter().map(|i| i.shape.clone()).collect::<Vec<_>>(),
        );
        Ok((reference, candidate, mapping))
    }

    pub fn map_instruction(&mut self, name: &str, rva: u64) -> Result<u64> {
        let start = match self.reference.containing(rva) {
            Some(s) => s,
            None => return err(format!("reference {name} is outside every function")),
        };
        let (reference, candidate, mapping) = self.aligned(&format!("{name} function"), start)?;
        let index = reference.iter().position(|item| item.address == rva);
        let index = match index {
            Some(i) if mapping.contains_key(&i) => i,
            _ => return err(format!("{name} instruction has no counterpart")),
        };
        Ok(candidate[mapping[&index]].address)
    }

    pub fn map_data(&mut self, name: &str, function_name: &str, start: u64, target: u64) -> Result<u64> {
        let (reference, candidate, mapping) = self.aligned(function_name, start)?;
        let mut found: IndexSetVec = IndexSetVec::new();
        for (index, item) in reference.iter().enumerate() {
            if !item.rip_targets.contains(&target) {
                continue;
            }
            if !mapping.contains_key(&index) {
                return err(format!("{name} reference instruction has no counterpart"));
            }
            let other = &candidate[mapping[&index]];
            if other.rip_targets.len() != item.rip_targets.len() {
                return err(format!("{name} RIP-relative operand count changed"));
            }
            for (position, &value) in item.rip_targets.iter().enumerate() {
                if value == target {
                    found.insert(other.rip_targets[position]);
                }
            }
        }
        if found.items.len() != 1 {
            return err(format!("{name} has no unique mapped data address"));
        }
        Ok(found.items[0])
    }

    // -- TargetDerivation methods --

    fn check_registry_allocator(
        &mut self,
        reference_registry: u64,
        candidate_registry: u64,
        reference_allocate: u64,
        candidate_allocate: u64,
    ) -> Result<()> {
        for (side, start, allocate, index_is_reference) in [
            ("reference", reference_registry, reference_allocate, true),
            ("candidate", candidate_registry, candidate_allocate, false),
        ] {
            let code = if index_is_reference {
                self.reference.instructions(start)?
            } else {
                self.candidate.instructions(start)?
            };
            if code.len() <= 9 || code[9].shape != "call" || code[9].branch_target != Some(allocate) {
                return err(format!("{side} registry initializer does not call its allocator bridge"));
            }
        }
        Ok(())
    }

    pub fn derive_profile(&mut self, reference_sidecar: &Value) -> Result<(Value, Value)> {
        let reference_profile = object_get(reference_sidecar, "profile").cloned().unwrap_or(Value::Null);
        let anchors = object_get(reference_sidecar, "derivation_anchors").cloned().unwrap_or(Value::Null);
        validate_profile_shape(&reference_profile, &anchors)?;
        check_inputs(&self.reference.image, &self.candidate.image, reference_sidecar)?;
        let mut bridges: Vec<Value> = Vec::new();
        let mut found: IndexMap<String, u64> = IndexMap::new();
        for entry in object_get(&reference_profile, "bridge_entries").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
            let label = object_get(&entry, "label").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let rva = parse_rva(object_get(&entry, "rva").unwrap_or(&Value::Null), &label)?;
            let matched = self.match_function(&label, rva, None, None, false)?;
            found.insert(label.clone(), matched);
            let mut obj = Map::new();
            obj.insert("rva".to_string(), Value::String(format_rva(matched)?));
            obj.insert("kind".to_string(), object_get(&entry, "kind").cloned().unwrap_or(Value::Null));
            obj.insert("label".to_string(), Value::String(label));
            bridges.push(Value::Object(obj));
        }

        let seeds = object_get(&reference_profile, "data_seeds").cloned().unwrap_or(Value::Null);
        let arena_initializer = parse_rva(object_get(&seeds, "arena_initializer").unwrap_or(&Value::Null), "arena initializer")?;
        let thread_initializer = parse_rva(object_get(&seeds, "allocator_thread_initializer").unwrap_or(&Value::Null), "thread initializer")?;
        self.match_function("arena-initializer", arena_initializer, None, None, false)?;
        self.match_function("allocator-thread-initializer", thread_initializer, None, None, false)?;

        let bootstrap = object_get(&reference_profile, "native_pre_jni_bootstrap").cloned().unwrap_or(Value::Null);
        validate_reference_registry_slot(&self.reference.image, &bootstrap)?;
        let registry_parse = object_get(&bootstrap, "registry_initializer").cloned().unwrap_or(Value::Null);
        let registry = self.match_function("registry-initializer", parse_rva(&registry_parse, "registry")?, None, None, false)?;
        let bridges_map = bridge_map(&reference_profile);
        let reference_allocate = parse_rva(
            object_get(bridges_map.get("allocate").unwrap(), "rva").unwrap_or(&Value::Null),
            "reference allocate",
        )?;
        let registry_ref_start = parse_rva(&registry_parse, "registry")?;
        self.check_registry_allocator(registry_ref_start, registry, reference_allocate, found["allocate"])?;
        let registry_slot = derive_registry_slot(&self.candidate.image, registry)?;

        let reference_init = self.reference.image.init_array_relocations()?;
        let candidate_init = self.candidate.image.init_array_relocations()?;
        let begin = LEADING_CONSTRUCTOR_BEGIN;
        let window = leading_constructor_window(candidate_init.len() as i128)?;
        let leading: Vec<u64> = candidate_init[(begin as usize)..(begin as usize + window)].to_vec();
        let anchors_obj = object_get(&anchors, "constructor_rvas").cloned().unwrap_or(Value::Null);
        let anchor_keys: Vec<String> = anchors_obj
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let keys_valid = anchor_keys.len() as u64 == LEADING_CONSTRUCTOR_COUNT
            && anchor_keys.iter().all(|key| {
                if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
                match key.parse::<u64>() {
                    Ok(n) => {
                        n.to_string() == *key
                            && n >= begin
                            && n < begin + LEADING_CONSTRUCTOR_WINDOW
                    }
                    Err(_) => false,
                }
            });
        if !keys_valid {
            return err("reference constructor anchors are invalid");
        }
        let mut reference_index: Vec<u64> = anchor_keys.iter().map(|k| k.parse().unwrap()).collect();
        reference_index.sort_unstable();
        let mut offsets: Vec<usize> = Vec::new();
        for &index in &reference_index {
            let expected = parse_rva(
                object_get(&anchors_obj, &index.to_string()).unwrap_or(&Value::Null),
                &format!("constructor {index}"),
            )?;
            if index as usize >= reference_init.len() || reference_init[index as usize] != expected {
                return err(format!("reference constructor {index} differs from its anchor"));
            }
            let rva = self.match_function(&format!("constructor-{index}"), expected, None, None, false)?;
            if leading.iter().filter(|&&v| v == rva).count() != 1 {
                return err(format!("constructor {index} left the leading constructors"));
            }
            offsets.push(leading.iter().position(|&v| v == rva).unwrap());
        }
        if {
            let mut set = HashSet::new();
            offsets.iter().any(|o| !set.insert(*o))
        } {
            return err("leading constructors do not map one to one");
        }

        let singleton = parse_rva(object_get(&anchors, "jni_singleton_initializer_rva").unwrap_or(&Value::Null), "JNI singleton")?;
        let jni_singleton = self.match_function("jni-singleton-initializer", singleton, None, None, false)?;
        let allocator_anchor = parse_rva(object_get(&anchors, "allocator_object_initializer_rva").unwrap_or(&Value::Null), "allocator anchor")?;
        let empty_anchor = parse_rva(object_get(&anchors, "empty_string_initializer_rva").unwrap_or(&Value::Null), "empty string anchor")?;
        let allocator_function = self.reference.containing(allocator_anchor);
        let empty_function = self.reference.containing(empty_anchor);
        if allocator_function.is_none() || empty_function.is_none() {
            return err("reference anchor is outside every function");
        }
        let allocator_function = allocator_function.unwrap();
        let empty_function = empty_function.unwrap();

        let usable_rva = parse_rva(
            object_get(bridges_map.get("usable-size").unwrap(), "rva").unwrap_or(&Value::Null),
            "usable size",
        )?;
        let allocator_object_slot = self.map_data(
            "allocator object slot",
            "allocator-object-initializer function",
            allocator_function,
            parse_rva(object_get(&seeds, "allocator_object_slot").unwrap_or(&Value::Null), "allocator slot")?,
        )?;
        let empty_string_slot = self.map_data(
            "empty string slot",
            "empty-string-initializer function",
            empty_function,
            parse_rva(object_get(&seeds, "empty_string_slot").unwrap_or(&Value::Null), "empty string slot")?,
        )?;
        let jni_singleton_slot = self.map_data(
            "JNI singleton slot",
            "jni-singleton-initializer",
            singleton,
            parse_rva(object_get(&seeds, "jni_singleton_slot").unwrap_or(&Value::Null), "JNI singleton slot")?,
        )?;
        let arena_guard_slot = self.map_data(
            "arena guard slot",
            "arena-initializer",
            arena_initializer,
            parse_rva(object_get(&seeds, "arena_guard_slot").unwrap_or(&Value::Null), "arena guard slot")?,
        )?;
        let arena_table_slot = self.map_data(
            "arena table slot",
            "usable-size",
            usable_rva,
            parse_rva(object_get(&seeds, "arena_table_slot").unwrap_or(&Value::Null), "arena table slot")?,
        )?;
        let slots = [
            allocator_object_slot,
            empty_string_slot,
            jni_singleton_slot,
            arena_guard_slot,
            arena_table_slot,
        ];
        for slot in slots {
            self.candidate.image.require_writable_rva(slot, 8)?;
        }

        let candidate_count = candidate_init.len() as i128;
        let reference_count = strict_int(object_get(&reference_profile, "init_array_count").unwrap_or(&Value::Null)).unwrap_or(0);
        let boundary = strict_int(object_get(&reference_profile, "native_mimalloc_thread_initializer_after_constructor").unwrap_or(&Value::Null)).unwrap_or(-1);
        if !reference_index.iter().any(|&idx| idx as i128 == boundary) {
            return err("native allocator TLS boundary is no longer verified");
        }
        let boundary_pos = reference_index.iter().position(|&idx| idx as i128 == boundary).unwrap();
        let thread_boundary = begin as i128 + offsets[boundary_pos] as i128;
        let native_ranges = remapped_constructor_ranges(
            object_get(&reference_profile, "native_mimalloc_constructor_run_ranges").unwrap_or(&Value::Null),
            &offsets,
            reference_count,
            candidate_count,
            &reference_index,
            window,
        )?;
        if !native_ranges.iter().any(|item| {
            let (b, e) = range_of(item);
            b <= thread_boundary && thread_boundary < e
        }) {
            return err("native allocator TLS boundary is no longer verified");
        }

        let candidate_build_id = self.candidate.image.build_id.clone();
        let init_array_offset = self.candidate.image.sections[".init_array"].address;
        let arena_match = self.matches["arena-initializer"].rva;
        let thread_match = self.matches["allocator-thread-initializer"].rva;
        let allocate_found = found["allocate"];
        let free_found = found["free"];

        let mut data_seeds_obj = Map::new();
        data_seeds_obj.insert("allocator_object_slot".to_string(), Value::String(format_rva(allocator_object_slot)?));
        data_seeds_obj.insert("empty_string_slot".to_string(), Value::String(format_rva(empty_string_slot)?));
        data_seeds_obj.insert("jni_singleton_slot".to_string(), Value::String(format_rva(jni_singleton_slot)?));
        data_seeds_obj.insert("jni_singleton_bytes".to_string(), object_get(&seeds, "jni_singleton_bytes").cloned().unwrap_or(Value::Null));
        data_seeds_obj.insert("arena_initializer".to_string(), Value::String(format_rva(arena_match)?));
        data_seeds_obj.insert("allocator_thread_initializer".to_string(), Value::String(format_rva(thread_match)?));
        data_seeds_obj.insert("arena_guard_slot".to_string(), Value::String(format_rva(arena_guard_slot)?));
        data_seeds_obj.insert("arena_table_slot".to_string(), Value::String(format_rva(arena_table_slot)?));
        data_seeds_obj.insert("arena_table_slot_count".to_string(), object_get(&seeds, "arena_table_slot_count").cloned().unwrap_or(Value::Null));

        let mut native_allocator_obj = Map::new();
        native_allocator_obj.insert("allocate".to_string(), Value::String(format_rva(allocate_found)?));
        native_allocator_obj.insert("deallocate".to_string(), Value::String(format_rva(free_found)?));

        let constructor_ranges = remapped_constructor_ranges(
            object_get(&reference_profile, "constructor_run_ranges").unwrap_or(&Value::Null),
            &offsets,
            reference_count,
            candidate_count,
            &reference_index,
            window,
        )?;

        let mut bootstrap_obj = Map::new();
        bootstrap_obj.insert("registry_initializer".to_string(), Value::String(format_rva(registry)?));
        bootstrap_obj.insert("registry_slot".to_string(), Value::String(format_rva(registry_slot)?));

        let mut profile_obj = Map::new();
        profile_obj.insert("elf_build_id".to_string(), Value::String(candidate_build_id));
        profile_obj.insert("bridge_entries".to_string(), Value::Array(bridges));
        profile_obj.insert("data_seeds".to_string(), Value::Object(data_seeds_obj));
        profile_obj.insert("native_allocator".to_string(), Value::Object(native_allocator_obj));
        profile_obj.insert("init_array_offset".to_string(), Value::String(format_rva(init_array_offset)?));
        profile_obj.insert("init_array_count".to_string(), Value::from(candidate_count as i64));
        profile_obj.insert("constructor_run_ranges".to_string(), Value::Array(constructor_ranges));
        profile_obj.insert("native_mimalloc_constructor_run_ranges".to_string(), Value::Array(native_ranges));
        profile_obj.insert(
            "native_mimalloc_thread_initializer_after_constructor".to_string(),
            Value::from(thread_boundary as i64),
        );
        profile_obj.insert("native_pre_jni_bootstrap".to_string(), Value::Object(bootstrap_obj));
        profile_obj.insert("default_allocator_strategy".to_string(), Value::String("native_mimalloc".to_string()));
        let profile = Value::Object(profile_obj);

        let allocator_mapped = self.map_instruction("allocator-object-initializer", allocator_anchor)?;
        let empty_mapped = self.map_instruction("empty-string-initializer", empty_anchor)?;
        let mut sorted_offsets = offsets.clone();
        sorted_offsets.sort_unstable();
        let mut constructor_rvas_obj = Map::new();
        for offset in &sorted_offsets {
            constructor_rvas_obj.insert(
                (begin as usize + offset).to_string(),
                Value::String(format_rva(leading[*offset])?),
            );
        }
        let mut derived_obj = Map::new();
        derived_obj.insert("signature_version".to_string(), Value::from(1));
        derived_obj.insert(
            "allocator_object_initializer_rva".to_string(),
            Value::String(format_rva(allocator_mapped)?),
        );
        derived_obj.insert(
            "empty_string_initializer_rva".to_string(),
            Value::String(format_rva(empty_mapped)?),
        );
        derived_obj.insert(
            "jni_singleton_initializer_rva".to_string(),
            Value::String(format_rva(jni_singleton)?),
        );
        derived_obj.insert("constructor_rvas".to_string(), Value::Object(constructor_rvas_obj));
        let derived_anchors = Value::Object(derived_obj);

        validate_profile_shape(&profile, &derived_anchors)?;
        Ok((profile, derived_anchors))
    }

    pub fn derive_runtime_compatibility(&mut self, source: &Value) -> Result<Value> {
        let mut result = Map::new();
        if let Some(fullscreen) = non_null_get(source, "user_game_settings_fullscreen_setter_rva") {
            let reference_setter = parse_rva(fullscreen, "fullscreen setter")?;
            if !has_fullscreen_setter_contract(&self.reference.image, reference_setter) {
                return err("reference fullscreen setter contract changed");
            }
            let setter = self.match_function(
                "fullscreen-setter",
                reference_setter,
                Some(has_fullscreen_setter_contract),
                None,
                false,
            )?;
            result.insert(
                "user_game_settings_fullscreen_setter_rva".to_string(),
                Value::String(format_rva(setter)?),
            );
        }
        if let Some(fmod) = non_null_get(source, "fmod_output_device_bridge") {
            let bridge = self.derive_fmod_bridge(fmod)?;
            result.insert("fmod_output_device_bridge".to_string(), bridge);
        }
        Ok(Value::Object(result))
    }

    fn fmod_contract(layout: i128, field: &str) -> Option<ContractFn> {
        if layout == 2 && field == "select_method_rva" {
            Some(has_fmod_device_lists_select_contract)
        } else {
            None
        }
    }

    fn derive_fmod_bridge(&mut self, source: &Value) -> Result<Value> {
        let layout = validate_fmod_source(source)?;
        let has_input = source.as_object().map(|o| o.contains_key(FMOD_INPUT_FIELDS[0])).unwrap_or(false);
        let slots = fmod_vtable_slots(layout, has_input);
        let vtable = parse_rva(object_get(source, "vtable_rva").unwrap_or(&Value::Null), "FMOD vtable")?;
        let reference_relocations = relative_relocation_map(&self.reference.image)?;
        let mut methods: IndexMap<String, u64> = IndexMap::new();
        let mut unresolved: Vec<String> = Vec::new();
        for (field, slot) in &slots {
            let method_value = object_get(source, field).cloned().unwrap_or(Value::Null);
            let method = parse_rva(&method_value, field)?;
            let expected_at = (vtable as u128) + (*slot as u128) * 8;
            let found_at = if expected_at <= u64::MAX as u128 {
                reference_relocations.get(&(expected_at as u64)).copied()
            } else {
                None
            };
            if found_at != Some(method) {
                return err("reference FMOD vtable does not match its methods");
            }
            match self.match_function(&format!("fmod-{field}"), method, Self::fmod_contract(layout, field), None, false) {
                Ok(rva) => {
                    methods.insert(field.clone(), rva);
                }
                Err(_) => unresolved.push(field.clone()),
            }
        }
        let string_constructor_value = object_get(source, "string_constructor_rva").cloned().unwrap_or(Value::Null);
        let string_constructor = parse_rva(&string_constructor_value, "FMOD string constructor")?;
        if !has_fmod_string_constructor_contract(&self.reference.image, string_constructor) {
            return err("reference FMOD string constructor contract changed");
        }
        let candidate_string_constructor = self.match_function(
            "fmod-string-constructor",
            string_constructor,
            Some(has_fmod_string_constructor_contract),
            None,
            false,
        )?;

        let relocations = relative_relocation_map(&self.candidate.image)?;
        let located = Self::locate_fmod_vtables(&relocations, &methods)?;
        let vtables: BTreeSet<u64> = located.iter().map(|(v, _)| *v).collect();
        if vtables.len() != 1 {
            return err(format!(
                "FMOD output vtable matched {} candidate locations",
                vtables.len()
            ));
        }
        let mut solutions: Vec<(u64, i128, IndexMap<String, u64>, IndexMap<String, u64>)> = Vec::new();
        for (located_vtable, target_layout) in &located {
            let target_slots = fmod_vtable_slots(*target_layout, has_input);
            let mut resolved = methods.clone();
            let attempt = (|| -> Result<()> {
                for field in &unresolved {
                    let method_value = object_get(source, field).cloned().unwrap_or(Value::Null);
                    let method = parse_rva(&method_value, field)?;
                    let slot_rva = {
                        let slot = target_slots[field.as_str()];
                        let at = (*located_vtable as u128) + (slot as u128) * 8;
                        if at <= u64::MAX as u128 {
                            relocations.get(&(at as u64)).copied()
                        } else {
                            None
                        }
                    };
                    let rva = self.match_function(
                        &format!("fmod-{field}"),
                        method,
                        Self::fmod_contract(*target_layout, field),
                        slot_rva,
                        methods.len() >= FMOD_SLOT_DECIDES_MIN,
                    )?;
                    resolved.insert(field.clone(), rva);
                }
                Ok(())
            })();
            if attempt.is_err() {
                continue;
            }
            if Self::locate_fmod_vtables(&relocations, &resolved)? != vec![(*located_vtable, *target_layout)] {
                continue;
            }
            if *target_layout == 2
                && !has_fmod_device_lists_select_contract(
                    &self.candidate.image,
                    resolved["select_method_rva"],
                )
            {
                continue;
            }
            solutions.push((*located_vtable, *target_layout, target_slots, resolved));
        }
        if solutions.len() != 1 {
            return err(format!(
                "FMOD output vtable holds every method in {} layouts",
                solutions.len()
            ));
        }
        let (located_vtable, target_layout, target_slots, methods) = solutions.into_iter().next().unwrap();
        let max_slot = target_slots.values().max().copied().unwrap_or(0);
        self.candidate
            .image
            .require_relro_rva(located_vtable, (max_slot + 1) * 8)?;
        let mut result = Map::new();
        result.insert("vtable_rva".to_string(), Value::String(format_rva(located_vtable)?));
        result.insert(
            "string_constructor_rva".to_string(),
            Value::String(format_rva(candidate_string_constructor)?),
        );
        for (field, rva) in &methods {
            result.insert(field.clone(), Value::String(format_rva(*rva)?));
        }
        if target_layout != 1 {
            result.insert("vtable_layout_version".to_string(), Value::from(target_layout as i64));
        }
        Ok(Value::Object(result))
    }

    fn locate_fmod_vtables(
        relocations: &IndexMap<u64, u64>,
        methods: &IndexMap<String, u64>,
    ) -> Result<Vec<(u64, i128)>> {
        let mut located: Vec<(u64, i128)> = Vec::new();
        for layout in [1i128, 2] {
            let slots = fmod_vtable_slots(layout, true);
            let mut held: IndexMap<u64, u64> = IndexMap::new();
            for (field, rva) in methods.iter() {
                held.insert(slots[field.as_str()], *rva);
            }
            for vtable in Self::vtables_holding(relocations, &held)? {
                located.push((vtable, layout));
            }
        }
        located.sort();
        Ok(located)
    }

    fn vtables_holding(
        relocations: &IndexMap<u64, u64>,
        methods: &IndexMap<u64, u64>,
    ) -> Result<Vec<u64>> {
        if methods.is_empty() {
            return err("no vtable method was matched");
        }
        let (&slot, &method) = methods.iter().next().unwrap();
        let mut out: Vec<u64> = Vec::new();
        for (&offset, &value) in relocations.iter() {
            if value != method {
                continue;
            }
            if (offset as u128) < (slot as u128) * 8 {
                continue;
            }
            let base = offset - slot * 8;
            if base % 8 != 0 {
                continue;
            }
            let all = methods.iter().all(|(&index, &rva)| {
                let at = (base as u128) + (index as u128) * 8;
                at <= u64::MAX as u128 && relocations.get(&(at as u64)).copied() == Some(rva)
            });
            if all {
                out.push(base);
            }
        }
        out.sort_unstable();
        Ok(out)
    }
}

/// Small insertion-ordered set used where Python iterates a set of ints.
pub(crate) struct IndexSetVec {
    pub items: Vec<u64>,
    present: HashSet<u64>,
}
impl IndexSetVec {
    pub fn new() -> Self {
        IndexSetVec { items: Vec::new(), present: HashSet::new() }
    }
    pub fn insert(&mut self, value: u64) -> bool {
        if self.present.insert(value) {
            self.items.push(value);
            true
        } else {
            false
        }
    }
}

fn non_null_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match object_get(value, key) {
        Some(v) if !v.is_null() => Some(v),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rva_parse_and_format() {
        assert_eq!(parse_rva(&json!("0x1234"), "x").unwrap(), 0x1234);
        assert_eq!(format_rva(0x1234).unwrap(), "0x1234");
        assert!(format_rva(0).is_err());
        for bad in ["0x0", "1234", "0X10", "0xAB", "", "0x"] {
            assert!(parse_rva(&json!(bad), "x").is_err(), "{bad}");
        }
        assert!(parse_rva(&json!(16), "x").is_err());
    }

    #[test]
    fn operand_normalization_matches_python_regexes() {
        assert_eq!(normalize_operands("rax, qword ptr [rip + 0x1234]"), "rax, qword ptr [rip]");
        assert_eq!(normalize_operands("rax, qword ptr [rip - 0x10]"), "rax, qword ptr [rip]");
        assert_eq!(normalize_operands("rdi, 0x1000"), "rdi, I");
        assert_eq!(normalize_operands("esi, 4096"), "esi, I");
        assert_eq!(normalize_operands("edx, 0x20"), "edx, 0x20");
        assert_eq!(normalize_operands("xmm1, 0x1000"), "xmm1, I");
        assert_eq!(
            normalize_operands("eax, dword ptr [rbx + 0x1000]"),
            "eax, dword ptr [rbx + I]"
        );
        assert_eq!(normalize_operands("rax, 0x100"), "rax, 0x100");
        assert_eq!(normalize_operands("rcx, 1234567"), "rcx, I");
        assert_eq!(normalize_operands("rcx, 1000"), "rcx, 1000");
    }

    #[test]
    fn decode_function_shapes() {
        let decoder = make_decoder(false).unwrap();
        let code: [u8; 18] = [
            0x55, 0x48, 0x89, 0xe5, 0xe8, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x05, 0x10, 0x00,
            0x00, 0x00, 0x74, 0x05,
        ];
        let insns = decode_function(&decoder, &code, 0x1000);
        assert_eq!(insns.len(), 5);
        assert_eq!(insns[0].shape, "push rbp");
        assert_eq!(insns[1].shape, "mov rbp, rsp");
        assert_eq!(insns[2].shape, "call");
        assert_eq!(insns[2].branch_target, Some(0x1009));
        assert_eq!(insns[3].shape, "mov rax, qword ptr [rip]");
        assert_eq!(insns[3].rip_targets, vec![0x1020]);
        assert_eq!(insns[4].shape, "je out");
        assert_eq!(insns[4].branch_target, Some(0x1017));
    }

    #[test]
    fn sequence_matcher_matches_difflib() {
        let a: Vec<String> = ["a", "b", "a", "c"].iter().map(|s| s.to_string()).collect();
        let b: Vec<String> = ["c", "a", "b", "a", "b"].iter().map(|s| s.to_string()).collect();
        assert_eq!(sequence_matching_blocks(&a, &b), vec![(0, 1, 3), (4, 5, 0)]);
        assert!((sequence_ratio(&a, &b) - 2.0 / 3.0).abs() < 1e-12);
        let align = align_instructions(&a, &b);
        assert_eq!(align.get(&0), Some(&1));
        assert_eq!(align.get(&1), Some(&2));
        assert_eq!(align.get(&2), Some(&3));
        assert_eq!(align.len(), 3);

        let a2: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let b2: Vec<String> = ["b", "c", "x", "d", "a"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            sequence_matching_blocks(&a2, &b2),
            vec![(1, 0, 2), (3, 3, 1), (4, 5, 0)]
        );
        assert_eq!(sequence_ratio(&[], &[]), 1.0);
        assert_eq!(sequence_ratio(&a2, &[]), 0.0);
    }

    #[test]
    fn choose_candidate_and_near_best() {
        assert_eq!(choose_candidate(&[(0.9, 100), (0.6, 200)], None), Some(100));
        assert_eq!(choose_candidate(&[(0.9, 100), (0.75, 200)], None), None);
        assert_eq!(choose_candidate(&[(0.9, 100), (0.85, 200)], Some(200)), Some(200));
        assert_eq!(choose_candidate(&[(0.5, 100)], None), None);
        assert_eq!(choose_candidate(&[(0.8, 100)], None), Some(100));
        assert_eq!(choose_candidate(&[], None), None);
        assert!(near_best(&[(0.9, 100), (0.75, 200)], 200));
        assert!(!near_best(&[(0.9, 100), (0.6, 200)], 200));
    }

    #[test]
    fn shape_hash_vector() {
        let shapes = vec!["a".to_string(), "b".to_string()];
        assert_eq!(hex_encode(&shape_hash(&shapes).unwrap()), "a76de9f2d561975f");
    }

    #[test]
    fn sleb128_and_aps2() {
        let mut reader = Sleb128Reader::new(&[0x7f]);
        assert_eq!(reader.pop().unwrap(), -1);
        let mut reader = Sleb128Reader::new(&[0x80, 0x20]);
        assert_eq!(reader.pop().unwrap(), 4096);
        assert!(reader.at_end());
        // count=1, offset=4096, group_size=1, flags=0, delta=8, info=8
        let encoded: [u8; 11] = [b'A', b'P', b'S', b'2', 0x01, 0x80, 0x20, 0x01, 0x00, 0x08, 0x08];
        // trailing info byte consumed above? stream: after delta(08) info(08) -> done
        let relocs = decode_aps2_relocations(&encoded).unwrap();
        assert_eq!(relocs.len(), 1);
        assert_eq!(relocs[0].offset, 4104);
        assert_eq!(relocs[0].info, 8);
        assert_eq!(relocs[0].addend, 0);
        assert!(decode_aps2_relocations(b"XXXX").is_err());
    }

    #[test]
    fn fmod_slots_and_source_validation() {
        let slots1 = fmod_vtable_slots(1, true);
        assert_eq!(slots1["count_method_rva"], 5);
        assert_eq!(slots1["select_method_rva"], 17);
        assert_eq!(slots1["input_select_method_rva"], 16);
        let slots2 = fmod_vtable_slots(2, false);
        assert_eq!(slots2["current_method_rva"], 8);
        assert_eq!(slots2["select_method_rva"], 19);
        assert_eq!(slots2.len(), 4);

        let valid = json!({
            "vtable_rva": "0x1000", "string_constructor_rva": "0x1000",
            "count_method_rva": "0x1000", "info_method_rva": "0x1000",
            "current_method_rva": "0x1000", "select_method_rva": "0x1000"
        });
        assert_eq!(validate_fmod_source(&valid).unwrap(), 1);
        let mut bad = valid.clone();
        bad["vtable_layout_version"] = json!(true);
        assert_eq!(
            validate_fmod_source(&bad).unwrap_err().0,
            "reference FMOD vtable layout is unsupported"
        );
        let mut bad2 = valid.clone();
        bad2["input_count_method_rva"] = json!("0x2000");
        assert_eq!(
            validate_fmod_source(&bad2).unwrap_err().0,
            "reference FMOD input profile is incomplete"
        );
        let mut bad3 = valid.clone();
        bad3["extra"] = json!(1);
        assert_eq!(
            validate_fmod_source(&bad3).unwrap_err().0,
            "reference FMOD output-device profile is incomplete"
        );
    }

    #[test]
    fn remapped_ranges_example() {
        let ranges = json!([
            {"begin": 3, "end_exclusive": 5},
            {"begin": 7, "end_exclusive": 20}
        ]);
        let out = remapped_constructor_ranges(&ranges, &[1, 0, 3, 2], 20, 22, &[2, 3, 4, 6], 6).unwrap();
        assert_eq!(
            out,
            vec![
                json!({"begin": 2, "end_exclusive": 3}),
                json!({"begin": 5, "end_exclusive": 22})
            ]
        );
        // invalid: overlapping/backwards ranges rejected by validated_ranges
        let bad = json!([
            {"begin": 5, "end_exclusive": 9},
            {"begin": 3, "end_exclusive": 20}
        ]);
        assert!(validated_ranges(&bad, "constructor ranges", 20).is_err());
    }

    #[test]
    fn link_functions_dedups() {
        let mut functions: IndexMap<u64, FunctionInfo> = IndexMap::new();
        functions.insert(
            0x1000,
            FunctionInfo { size: 16, shape_hash: vec![], calls: vec![0x2000, 0x2000, 0x9999], refs: vec![0x5000, 0x5000] },
        );
        functions.insert(
            0x2000,
            FunctionInfo { size: 8, shape_hash: vec![], calls: vec![], refs: vec![0x5000] },
        );
        let (callers, data_users) = link_functions(&functions);
        assert_eq!(callers[&0x2000], vec![0x1000]);
        assert!(!callers.contains_key(&0x9999));
        assert_eq!(data_users[&0x5000], vec![0x1000, 0x2000]);
    }

    #[test]
    fn compare_results_matches_python() {
        let derived = json!({"a": {"b": 1}, "c": [1, 2]});
        let solved = json!({"a": {"b": 2}, "c": [1, 3], "d": "x"});
        assert_eq!(
            compare_results(&derived, &solved, ""),
            vec![
                "a.b: deriver 1, solver 2".to_string(),
                "c[1]: deriver 2, solver 3".to_string(),
                "d: deriver missing, solver x".to_string(),
            ]
        );
        let (status, lines) = check_status(Some(&derived), Some(&derived), None, None);
        assert_eq!(status, 0);
        assert_eq!(lines, vec!["deriver and solver agree on every field".to_string()]);
        let (status2, _) = check_status(None, None, Some("boom"), Some("bad"));
        assert_eq!(status2, 2);
        let (status3, lines3) = check_status(None, None, Some("boom"), None);
        assert_eq!(status3, 1);
        assert_eq!(lines3, vec!["deriver failed: boom".to_string()]);
        assert_eq!(python_repr(&json!("x")), "'x'");
        assert_eq!(python_repr(&json!({"a": 1})), "{'a': 1}");
    }

    #[test]
    fn solver_runtime_source_conversion() {
        let source = json!({
            "user_game_settings_fullscreen_setter_rva": 0x1234,
            "fmod_output_device_bridge": {"vtable_rva": 0x10, "vtable_layout_version": 2}
        });
        assert_eq!(
            solver_runtime_source(&source).unwrap(),
            json!({
                "user_game_settings_fullscreen_setter_rva": "0x1234",
                "fmod_output_device_bridge": {"vtable_rva": "0x10", "vtable_layout_version": 2}
            })
        );
    }

    fn sample_profile() -> (Value, Value) {
        let profile = json!({
            "elf_build_id": "0123456789abcdef0123456789abcdef01234567",
            "bridge_entries": [
                {"rva": "0x1000", "kind": "allocate", "label": "small-allocate"},
                {"rva": "0x1100", "kind": "usable_size", "label": "usable-size"},
                {"rva": "0x1200", "kind": "reallocate", "label": "reallocate"},
                {"rva": "0x1300", "kind": "allocate", "label": "allocate"},
                {"rva": "0x1400", "kind": "aligned_allocate", "label": "aligned-allocate-direct"},
                {"rva": "0x1500", "kind": "free", "label": "free"}
            ],
            "data_seeds": {
                "allocator_object_slot": "0x2000", "empty_string_slot": "0x2008",
                "jni_singleton_slot": "0x2010", "jni_singleton_bytes": 64,
                "arena_initializer": "0x1600", "allocator_thread_initializer": "0x1700",
                "arena_guard_slot": "0x2018", "arena_table_slot": "0x2020",
                "arena_table_slot_count": 4
            },
            "native_allocator": {"allocate": "0x1300", "deallocate": "0x1500"},
            "init_array_offset": "0x3000",
            "init_array_count": 20,
            "constructor_run_ranges": [{"begin": 2, "end_exclusive": 20}],
            "native_mimalloc_constructor_run_ranges": [{"begin": 2, "end_exclusive": 20}],
            "native_mimalloc_thread_initializer_after_constructor": 3,
            "native_pre_jni_bootstrap": {"registry_initializer": "0x1800", "registry_slot": "0x2028"},
            "default_allocator_strategy": "native_mimalloc"
        });
        let anchors = json!({
            "signature_version": 1,
            "allocator_object_initializer_rva": "0x1900",
            "empty_string_initializer_rva": "0x1a00",
            "jni_singleton_initializer_rva": "0x1b00",
            "constructor_rvas": {"2": "0x1c00", "3": "0x1d00", "4": "0x1e00", "6": "0x1f00"}
        });
        (profile, anchors)
    }

    fn fake_index(base: u64, funcs: &[(u64, Vec<u8>)]) -> FunctionIndex {
        let mut data = vec![0u8; 0x10000];
        for (addr, code) in funcs {
            data[*addr as usize..*addr as usize + code.len()].copy_from_slice(code);
        }
        let text = Section {
            index: 1,
            name: ".text".to_string(),
            section_type: 1,
            flags: 6,
            address: base,
            offset: base,
            size: 0x8000,
            link: 0,
            entry_size: 0,
        };
        let mut sections: IndexMap<String, Section> = IndexMap::new();
        sections.insert(".text".to_string(), text.clone());
        let image = ElfImage {
            path: PathBuf::from("fake.so"),
            data,
            file_size: 0x10000,
            sha256: "f".repeat(64),
            sections,
            sections_by_index: vec![text.clone()],
            segments: vec![Segment {
                offset: base,
                virtual_address: base,
                file_size: 0x8000,
                memory_size: 0x8000,
                flags: 5,
            }],
            relro_ranges: vec![],
            build_id: "f".repeat(40),
        };
        let decoder = make_decoder(false).unwrap();
        let mut functions: IndexMap<u64, FunctionInfo> = IndexMap::new();
        for (addr, code) in funcs {
            let insns = decode_function(&decoder, code, *addr);
            let shapes: Vec<String> = insns.iter().map(|i| i.shape.clone()).collect();
            let calls: Vec<u64> = insns
                .iter()
                .filter(|i| {
                    i.branch_target.is_some() && (i.shape == "call" || i.shape.ends_with(" out"))
                })
                .map(|i| i.branch_target.unwrap())
                .collect();
            let refs: Vec<u64> = insns.iter().flat_map(|i| i.rip_targets.clone()).collect();
            functions.insert(
                *addr,
                FunctionInfo {
                    size: code.len() as u64,
                    shape_hash: shape_hash(&shapes).unwrap(),
                    calls,
                    refs,
                },
            );
        }
        let (callers, data_users) = link_functions(&functions);
        let mut starts: Vec<u64> = functions.keys().copied().collect();
        starts.sort_unstable();
        FunctionIndex {
            image,
            decoder,
            text,
            decoded: std::cell::RefCell::new(HashMap::new()),
            functions,
            starts,
            callers,
            data_users,
        }
    }

    fn pad32(mut code: Vec<u8>) -> Vec<u8> {
        while code.len() < 32 {
            code.push(0x90);
        }
        code
    }

    fn call_code(at: u64, target: u64) -> Vec<u8> {
        let mut code = vec![0x55, 0x48, 0x89, 0xe5, 0xe8];
        code.extend_from_slice(&((target as i64 - (at as i64 + 9)) as i32).to_le_bytes());
        code.extend_from_slice(&[0x5d, 0xc3]);
        pad32(code)
    }

    #[test]
    fn solver_matches_by_graph_among_duplicate_shapes() {
        let a_ref = pad32(vec![0xb8, 1, 0, 0, 0, 0xc3]);
        let b_ref = pad32(vec![0xb8, 2, 0, 0, 0, 0x83, 0xc0, 3, 0xc3]);
        let d_ref = call_code(0x1100, 0x1200);
        let reference = fake_index(
            0x1000,
            &[(0x1000, a_ref.clone()), (0x1100, d_ref), (0x1200, b_ref.clone())],
        );
        let d2 = call_code(0x5100, 0x5000);
        let d1 = call_code(0x5200, 0x5300);
        let candidate = fake_index(
            0x5000,
            &[
                (0x5000, a_ref),
                (0x5100, d2),
                (0x5200, d1),
                (0x5300, b_ref),
            ],
        );
        let mut solver = Solver::from_indexes(reference, candidate);
        assert_eq!(solver.pairs.get(&0x1000), Some(&0x5000));
        assert_eq!(solver.pairs.get(&0x1200), Some(&0x5300));
        assert!(!solver.pairs.contains_key(&0x1100));
        let matched = solver.match_function("targetD", 0x1100, None, None, false).unwrap();
        assert_eq!(matched, 0x5200);
        assert_eq!(solver.matches["targetD"].decided_by, "score");
        // pop rbp at offset 9 in both D and D1
        assert_eq!(solver.map_instruction("thing", 0x1109).unwrap(), 0x5209);
    }

    #[test]
    fn cache_path_shape() {
        let p = cache_path(Path::new("/tmp/cache"), "abc123");
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("abc123-"), "{name}");
        assert!(name.ends_with("-capstone5.0.json.gz"), "{name}");
    }

    #[test]
    fn validate_profile_shape_sample() {
        let (profile, anchors) = sample_profile();
        validate_profile_shape(&profile, &anchors).unwrap();
        let mut bad = profile.clone();
        bad["init_array_count"] = json!(0);
        assert_eq!(
            validate_profile_shape(&bad, &anchors).unwrap_err().0,
            "init-array count must be a positive integer"
        );
    }
}
