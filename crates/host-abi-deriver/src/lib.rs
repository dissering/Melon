//! HostAbi profile derivation: match normalized x86-64 instruction
//! signatures from an approved reference payload against a candidate
//! payload and emit an exact-Build-ID sidecar + compatibility manifest.
//! Rust port of src/update/host_abi_deriver.cc. libelf parsing is
//! replaced by a native ELF64 parser; disassembly uses the capstone
//! crate (bundled Capstone 5.0, the same major the C++ requires).
//! JSON objects use serde_json's default BTreeMap ordering, matching
//! nlohmann::json's sorted-key dump.

use capstone::arch::x86::X86OperandType;
use capstone::prelude::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MAX_ELF_BYTES: u64 = 512 * 1024 * 1024;
const MAX_JSON_BYTES: u64 = 1024 * 1024;
const MAX_RELOCATIONS: u64 = 4 * 1024 * 1024;
const MAX_INIT_ARRAY_ENTRIES: u64 = 64 * 1024;
const REGISTRY_INITIALIZER_MAX_BYTES: usize = 0x1000;
const ANDROID_RELA_SECTION: u32 = 0x6000_0002;
const RELATIVE_RELOCATION: u32 = 8;
const GROUPED_BY_INFO: i64 = 1;
const GROUPED_BY_OFFSET_DELTA: i64 = 2;
const GROUPED_BY_ADDEND: i64 = 4;
const GROUP_HAS_ADDEND: i64 = 8;

const REQUIRED_EXPORTS: &[&str] = &[
    "JNI_OnLoad",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeGameGlobalInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeUpdateAdapterInit",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2InitWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeStartLuaAppDM",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeAppBridgeV2StartAppWithParams",
    "Java_com_roblox_engine_jni_NativeGLInterface_nativeCallMessagesFromMainThread",
];

const TOOLCHAIN_MARKERS: &[&str] = &[
    "Android (13624864, +pgo, +bolt, +lto, +mlgo, based on r530567e) clang version 19.0.1",
    "Linker: LLD 19.0.1",
];

const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;

fn is_lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn checked_range(offset: u64, size: u64, limit: u64) -> bool {
    offset <= limit && size <= limit - offset
}

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn format_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(data.len() * 2);
    for &byte in data {
        hex.push(HEX[(byte >> 4) as usize & 0xf] as char);
        hex.push(HEX[byte as usize & 0xf] as char);
    }
    hex
}

fn hash_regular_file(path: &Path) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => {
            return Err(format!(
                "cannot open regular file for hashing: {}",
                path.display()
            ))
        }
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() => {}
        _ => {
            return Err(format!(
                "hash input is not a regular file: {}",
                path.display()
            ))
        }
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(format!(
                    "cannot hash regular file: {}",
                    path.display()
                ))
            }
        }
    }
    Ok(format_hex(&hasher.finalize()))
}

fn read_small_regular(path: &Path, maximum: u64) -> Result<String, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err(format!("cannot open JSON input: {}", path.display())),
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(_) => return Err("JSON input is not a bounded regular file".to_string()),
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > maximum {
        return Err("JSON input is not a bounded regular file".to_string());
    }
    let mut contents = vec![0u8; meta.len() as usize];
    let mut offset = 0usize;
    while offset < contents.len() {
        match file.read(&mut contents[offset..]) {
            Ok(0) => return Err("cannot read JSON input".to_string()),
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("cannot read JSON input".to_string()),
        }
    }
    Ok(String::from_utf8_lossy(&contents).to_string())
}

fn read_json(path: &Path) -> Result<Value, String> {
    let contents = read_small_regular(path, MAX_JSON_BYTES)?;
    let document: Value =
        serde_json::from_str(&contents).unwrap_or(Value::Null);
    if !document.is_object() {
        return Err(format!(
            "JSON input must contain one object: {}",
            path.display()
        ));
    }
    Ok(document)
}

extern "C" {
    fn fsync(fd: i32) -> i32;
}

fn write_private(path: &Path, contents: &[u8]) -> Result<(), String> {
    use std::os::unix::io::AsRawFd;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW | O_CLOEXEC)
        .mode(0o600);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(_) => return Err("cannot create derived HostAbi artifact".to_string()),
    };
    let mut offset = 0usize;
    while offset < contents.len() {
        match file.write(&contents[offset..]) {
            Ok(0) => return Err("cannot write derived HostAbi artifact".to_string()),
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("cannot write derived HostAbi artifact".to_string()),
        }
    }
    if unsafe { fsync(file.as_raw_fd()) } != 0 {
        return Err("cannot persist derived HostAbi artifact".to_string());
    }
    Ok(())
}

// nlohmann value(key, default) semantics: default when the key is
// missing or the stored type is not the requested compatible type.
fn json_get<'a>(object: &'a Value, key: &str) -> &'a Value {
    object.get(key).unwrap_or(&Value::Null)
}

fn has_key(object: &Value, key: &str) -> bool {
    object.get(key).is_some()
}

fn json_string(object: &Value, key: &str) -> String {
    object
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn json_u64(object: &Value, key: &str, default: u64) -> u64 {
    match object.get(key) {
        Some(v) => v
            .as_u64()
            .or_else(|| v.as_i64().filter(|i| *i >= 0).map(|i| i as u64))
            .unwrap_or(default),
        None => default,
    }
}

fn json_int_is_one(object: &Value, key: &str) -> bool {
    match object.get(key) {
        Some(v) => v.as_i64() == Some(1) || v.as_u64() == Some(1),
        None => false,
    }
}

fn parse_rva(value: &Value, description: &str) -> Result<u64, String> {
    let Some(encoded) = value.as_str() else {
        return Err(format!("{description} must be a nonzero hex RVA"));
    };
    let digits = encoded.strip_prefix("0x");
    let valid = match digits {
        Some(d) => {
            !d.is_empty()
                && !d.starts_with('0')
                && d.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        None => false,
    };
    if !valid || encoded.len() < 3 {
        return Err(format!(
            "{description} must be a canonical nonzero hex RVA"
        ));
    }
    let digits = digits.unwrap();
    let mut result: u64 = 0;
    for byte in digits.bytes() {
        let v = if byte <= b'9' {
            (byte - b'0') as u64
        } else {
            (byte - b'a' + 10) as u64
        };
        if result > (u64::MAX - v) / 16 {
            return Err(format!("{description} RVA exceeds 64 bits"));
        }
        result = result * 16 + v;
    }
    Ok(result)
}

fn format_rva(value: u64) -> String {
    // Mirrors the C++ helper exactly: zero formats as a bare "0x".
    if value == 0 {
        return "0x".to_string();
    }
    format!("0x{value:x}")
}

fn profile_rva(object: &Value, field: &str) -> Result<u64, String> {
    if !object.is_object() || !has_key(object, field) {
        return Err(format!("reference profile is missing {field}"));
    }
    parse_rva(&object[field], field)
}

fn positive_size(value: &Value, description: &str) -> Result<usize, String> {
    let Some(number) = value.as_u64() else {
        return Err(format!("{description} must be a positive integer"));
    };
    if number == 0 || number > usize::MAX as u64 {
        return Err(format!("{description} is outside native size bounds"));
    }
    Ok(number as usize)
}

// ------------------------------------------------------------------ ELF --

#[derive(Clone, Debug)]
struct Segment {
    offset: u64,
    address: u64,
    file_size: u64,
    memory_size: u64,
    flags: u32,
}

impl Segment {
    fn contains_memory(&self, rva: u64, size: u64) -> bool {
        rva >= self.address && checked_range(rva - self.address, size, self.memory_size)
    }
    fn contains_file(&self, rva: u64, size: u64) -> bool {
        rva >= self.address && checked_range(rva - self.address, size, self.file_size)
    }
}

#[derive(Clone, Debug)]
struct Section {
    index: usize,
    name: String,
    ty: u32,
    flags: u64,
    address: u64,
    offset: u64,
    size: u64,
    link: usize,
    entry_size: u64,
}

fn rd16(data: &[u8], at: u64) -> Option<u16> {
    let s = data.get(at as usize..at as usize + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}
fn rd32(data: &[u8], at: u64) -> Option<u32> {
    let s = data.get(at as usize..at as usize + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn rd64(data: &[u8], at: u64) -> Option<u64> {
    let s = data.get(at as usize..at as usize + 8)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn cstr_inSection(data: &[u8], section_offset: u64, section_size: u64, name_offset: u64) -> Option<String> {
    if name_offset >= section_size {
        return None;
    }
    let start = (section_offset + name_offset) as usize;
    let limit = (section_offset + section_size) as usize;
    let slice = data.get(start..limit)?;
    let end = slice.iter().position(|b| *b == 0)?;
    Some(String::from_utf8_lossy(&slice[..end]).to_string())
}

pub struct ElfImage {
    path: PathBuf,
    bytes: Vec<u8>,
    segments: Vec<Segment>,
    relro_ranges: Vec<(u64, u64)>,
    sections: Vec<Section>,
    by_name: HashMap<String, usize>,
    build_id: String,
    sha256: String,
}

impl ElfImage {
    fn open(path: PathBuf, guest_machine: u16) -> Result<ElfImage, String> {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).custom_flags(O_NOFOLLOW | O_CLOEXEC);
        let mut file = match opts.open(&path) {
            Ok(f) => f,
            Err(_) => {
                return Err(format!(
                    "cannot open ELF input: {}",
                    path.display()
                ))
            }
        };
        let meta = file.metadata().map_err(|_| {
            "ELF input is not a bounded regular file".to_string()
        })?;
        if !meta.is_file() || meta.len() < 64 || meta.len() > MAX_ELF_BYTES {
            return Err("ELF input is not a bounded regular file".to_string());
        }
        let mut bytes = vec![0u8; meta.len() as usize];
        let mut offset = 0usize;
        while offset < bytes.len() {
            match file.read(&mut bytes[offset..]) {
                Ok(0) => break,
                Ok(n) => offset += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    return Err("ELF input is not a bounded regular file".to_string())
                }
            }
        }
        bytes.truncate(offset);
        let file_size = bytes.len() as u64;

        let elf_error = || "candidate must be a little-endian guest-abi ET_DYN ELF".to_string();
        if bytes.len() < 64 || &bytes[0..4] != b"\x7fELF" {
            return Err(elf_error());
        }
        let e_type = rd16(&bytes, 16).ok_or_else(elf_error)?;
        let e_machine = rd16(&bytes, 18).ok_or_else(elf_error)?;
        let e_version = rd32(&bytes, 20).ok_or_else(elf_error)?;
        if bytes[4] != 2 || bytes[5] != 1 || e_type != 3 || e_machine != guest_machine || e_version != 1 {
            return Err(elf_error());
        }
        let e_phoff = rd64(&bytes, 32).ok_or_else(elf_error)?;
        let e_shoff = rd64(&bytes, 40).ok_or_else(elf_error)?;
        let e_phentsize = rd16(&bytes, 54).ok_or_else(elf_error)? as u64;
        let mut e_phnum = rd16(&bytes, 56).ok_or_else(elf_error)? as u64;
        let e_shentsize = rd16(&bytes, 58).ok_or_else(elf_error)? as u64;
        let mut e_shnum = rd16(&bytes, 60).ok_or_else(elf_error)? as u64;
        let mut e_shstrndx = rd16(&bytes, 62).ok_or_else(elf_error)? as usize;

        // Section 0 carries extended counts.
        let read_shdr_raw = |index: u64| -> Option<(u32, u32, u64, u64, u64, u64, u32, u32, u64, u64)> {
            let base = e_shoff.checked_add(index.checked_mul(e_shentsize)?)?;
            Some((
                rd32(&bytes, base)?,
                rd32(&bytes, base + 4)?,
                rd64(&bytes, base + 8)?,
                rd64(&bytes, base + 16)?,
                rd64(&bytes, base + 24)?,
                rd64(&bytes, base + 32)?,
                rd32(&bytes, base + 40)?,
                rd32(&bytes, base + 44)?,
                rd64(&bytes, base + 48)?,
                rd64(&bytes, base + 56)?,
            ))
        };
        if e_shoff != 0 && e_shentsize >= 64 {
            if e_shnum == 0 {
                if let Some((_, _, _, _, _, size0, _, _, _, _)) = read_shdr_raw(0) {
                    e_shnum = size0;
                }
            }
            if e_shstrndx == 0xffff {
                if let Some((_, _, _, _, _, _, _, link0, _, _)) = read_shdr_raw(0) {
                    e_shstrndx = link0 as usize;
                }
            }
            if e_phnum == 0xffff {
                if let Some((_, _, _, _, _, _, _, _, info0, _)) = read_shdr_raw(0) {
                    e_phnum = info0 as u64;
                }
            }
        }
        if e_phnum == 0 {
            return Err("ELF has no program headers".to_string());
        }
        let mut segments: Vec<Segment> = Vec::new();
        let mut relro_ranges: Vec<(u64, u64)> = Vec::new();
        for index in 0..e_phnum {
            let base = match e_phoff
                .checked_add(index.checked_mul(e_phentsize).unwrap_or(u64::MAX))
            {
                Some(b) if e_phentsize >= 56 => b,
                _ => return Err("cannot inspect ELF program header".to_string()),
            };
            let p_type = rd32(&bytes, base)
                .ok_or_else(|| "cannot inspect ELF program header".to_string())?;
            let p_flags = rd32(&bytes, base + 4)
                .ok_or_else(|| "cannot inspect ELF program header".to_string())?;
            let p_offset = rd64(&bytes, base + 8)
                .ok_or_else(|| "cannot inspect ELF program header".to_string())?;
            let p_vaddr = rd64(&bytes, base + 16)
                .ok_or_else(|| "cannot inspect ELF program header".to_string())?;
            let p_filesz = rd64(&bytes, base + 32)
                .ok_or_else(|| "cannot inspect ELF program header".to_string())?;
            let p_memsz = rd64(&bytes, base + 40)
                .ok_or_else(|| "cannot inspect ELF program header".to_string())?;
            if p_type == 0x6474_e552 {
                // PT_GNU_RELRO
                if p_memsz == 0 || p_vaddr > u64::MAX - p_memsz {
                    return Err("ELF PT_GNU_RELRO range is invalid".to_string());
                }
                relro_ranges.push((p_vaddr, p_memsz));
            }
            if p_type != 1 {
                continue;
            }
            if p_filesz > p_memsz || !checked_range(p_offset, p_filesz, file_size) {
                return Err("ELF PT_LOAD exceeds file bounds".to_string());
            }
            segments.push(Segment {
                offset: p_offset,
                address: p_vaddr,
                file_size: p_filesz,
                memory_size: p_memsz,
                flags: p_flags,
            });
        }
        if segments.is_empty() {
            return Err("ELF has no PT_LOAD segments".to_string());
        }
        if e_shoff == 0 || e_shnum == 0 || e_shentsize < 64 {
            return Err("cannot enumerate ELF sections".to_string());
        }
        // Raw section headers first (for the string table).
        let mut raw_sections: Vec<(u32, u32, u64, u64, u64, u64, u32, u32)> = Vec::new();
        for index in 0..e_shnum {
            let Some((name, ty, flags, addr, off, size, link, _info, _align, entsize)) =
                read_shdr_raw(index)
            else {
                return Err("cannot inspect ELF section".to_string());
            };
            let _ = entsize;
            raw_sections.push((name, ty, flags, addr, off, size, link, _info));
            let _ = (flags, addr, _align);
        }
        let shstrtab = raw_sections.get(e_shstrndx).cloned();
        let mut sections: Vec<Section> = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        for (index, (name_off, ty, flags, addr, off, size, link, _info)) in
            raw_sections.iter().enumerate()
        {
            let entsize = read_shdr_raw(index as u64).map(|t| t.9).unwrap_or(0);
            let name = shstrtab.and_then(|(_, _, _, _, soff, ssize, _, _)| {
                cstr_inSection(&bytes, soff, ssize, *name_off as u64)
            });
            let in_bounds = *ty == 8 || checked_range(*off, *size, file_size);
            let Some(name) = name.filter(|_| in_bounds) else {
                return Err("ELF section exceeds file bounds".to_string());
            };
            if !name.is_empty() && by_name.contains_key(&name) {
                return Err(format!("ELF contains duplicate section {name}"));
            }
            if !name.is_empty() {
                by_name.insert(name.clone(), sections.len());
            }
            sections.push(Section {
                index,
                name,
                ty: *ty,
                flags: *flags,
                address: *addr,
                offset: *off,
                size: *size,
                link: *link as usize,
                entry_size: entsize,
            });
        }
        let mut image = ElfImage {
            path: path.clone(),
            bytes,
            segments,
            relro_ranges,
            sections,
            by_name,
            build_id: String::new(),
            sha256: String::new(),
        };
        image.validate_sections()?;
        let identity = read_elf_build_id(&path);
        match identity {
            Ok(id) if is_lower_hex(&id, 40) => image.build_id = id,
            Ok(_) => return Err("ELF Build ID is not 20 bytes".to_string()),
            Err(e) => return Err(e),
        }
        image.sha256 = hash_regular_file(&path)
            .map_err(|e| {
                // HashRegularFile reports through the shared error slot.
                e
            })?;
        Ok(image)
    }

    fn validate_sections(&self) -> Result<(), String> {
        const SHT_PROGBITS: u32 = 1;
        const SHT_SYMTAB: u32 = 2;
        const SHT_STRTAB: u32 = 3;
        const SHT_NOTE: u32 = 7;
        const SHT_DYNSYM: u32 = 11;
        const SHT_INIT_ARRAY: u32 = 14;
        const SHF_WRITE: u64 = 1;
        const SHF_ALLOC: u64 = 2;
        const SHF_EXECINSTR: u64 = 4;
        let bad = || "ELF required section layout is unsupported".to_string();
        let text = self.find_section(".text").ok_or_else(bad)?;
        let init = self.find_section(".init_array").ok_or_else(bad)?;
        let rela = self.find_section(".rela.dyn").ok_or_else(bad)?;
        let dynsym = self.find_section(".dynsym").ok_or_else(bad)?;
        let dynstr = self.find_section(".dynstr").ok_or_else(bad)?;
        let note = self.find_section(".note.gnu.build-id").ok_or_else(bad)?;
        let comment = self.find_section(".comment").ok_or_else(bad)?;
        if text.ty != SHT_PROGBITS
            || (text.flags & (SHF_ALLOC | SHF_EXECINSTR)) != (SHF_ALLOC | SHF_EXECINSTR)
            || (text.flags & SHF_WRITE) != 0
            || init.ty != SHT_INIT_ARRAY
            || (init.flags & (SHF_ALLOC | SHF_WRITE)) != (SHF_ALLOC | SHF_WRITE)
            || (init.flags & SHF_EXECINSTR) != 0
            || init.size == 0
            || init.size % 8 != 0
            || init.size / 8 > MAX_INIT_ARRAY_ENTRIES
            || (init.entry_size != 0 && init.entry_size != 8)
            || rela.ty != ANDROID_RELA_SECTION
            || dynsym.ty != SHT_DYNSYM
            || dynstr.ty != SHT_STRTAB
            || note.ty != SHT_NOTE
            || comment.ty != SHT_PROGBITS
        {
            return Err(bad());
        }
        let _ = SHT_SYMTAB;
        self.require_code(text.address, text.size)?;
        self.require_writable(init.address, init.size)?;
        Ok(())
    }

    fn find_section(&self, name: &str) -> Option<&Section> {
        self.by_name.get(name).map(|i| &self.sections[*i])
    }

    fn bytes(&self, offset: u64, size: u64) -> Result<&[u8], String> {
        if !checked_range(offset, size, self.bytes.len() as u64) {
            return Err("ELF byte range exceeds file bounds".to_string());
        }
        Ok(&self.bytes[offset as usize..(offset + size) as usize])
    }

    fn section_bytes(&self, section: &Section) -> Result<&[u8], String> {
        self.bytes(section.offset, section.size)
    }

    fn segment_for_memory(&self, rva: u64, size: u64) -> Option<&Segment> {
        let mut result: Option<&Segment> = None;
        for segment in &self.segments {
            if !segment.contains_memory(rva, size) {
                continue;
            }
            if result.is_some() {
                return None;
            }
            result = Some(segment);
        }
        result
    }

    fn require_code(&self, rva: u64, size: u64) -> Result<(), String> {
        match self.segment_for_memory(rva, size) {
            Some(seg)
                if seg.contains_file(rva, size)
                    && (seg.flags & (4 | 1)) == (4 | 1)
                    && (seg.flags & 2) == 0 => {}
            _ => {
                return Err(
                    "RVA is not in a read/execute ELF segment".to_string()
                )
            }
        }
        Ok(())
    }

    fn require_writable(&self, rva: u64, size: u64) -> Result<(), String> {
        match self.segment_for_memory(rva, size) {
            Some(seg)
                if (seg.flags & (4 | 2)) == (4 | 2) && (seg.flags & 1) == 0 => {}
            _ => {
                return Err(
                    "RVA is not in a non-executable read/write ELF segment"
                        .to_string(),
                )
            }
        }
        Ok(())
    }

    fn require_relro(&self, rva: u64, size: u64) -> Result<(), String> {
        let mut matches = 0;
        for (begin, length) in &self.relro_ranges {
            if rva >= *begin && checked_range(rva - begin, size, *length) {
                matches += 1;
            }
        }
        if matches != 1 {
            return Err("RVA is not in a unique PT_GNU_RELRO range".to_string());
        }
        Ok(())
    }

    fn offset_for_rva(&self, rva: u64, size: u64) -> Result<u64, String> {
        let mut selected: Option<&Segment> = None;
        for segment in &self.segments {
            if !segment.contains_file(rva, size) {
                continue;
            }
            if selected.is_some() {
                return Err("RVA has no unique file mapping".to_string());
            }
            selected = Some(segment);
        }
        match selected {
            Some(seg) => Ok(seg.offset + rva - seg.address),
            None => Err("RVA has no file mapping".to_string()),
        }
    }

    fn validate_toolchain(&self) -> Result<(), String> {
        let comment = self
            .find_section(".comment")
            .ok_or_else(|| "ELF is missing .comment".to_string())?;
        let bytes = self.section_bytes(comment)?;
        for marker in TOOLCHAIN_MARKERS {
            if !contains_bytes(bytes, marker.as_bytes(), usize::MAX) {
                return Err(
                    "ELF compiler/linker family differs from approved reference"
                        .to_string(),
                );
            }
        }
        Ok(())
    }

    fn has_required_exports(&self) -> Result<(), String> {
        let symbols = self
            .find_section(".dynsym")
            .ok_or_else(|| "ELF dynamic symbols are invalid".to_string())?;
        if symbols.link >= self.sections.len() {
            return Err("ELF dynamic symbols are invalid".to_string());
        }
        let strings = &self.sections[symbols.link];
        if strings.name != ".dynstr" {
            return Err("ELF .dynsym does not reference .dynstr".to_string());
        }
        if symbols.entry_size == 0 {
            return Err("cannot read ELF dynamic symbols".to_string());
        }
        let data = self.section_bytes(symbols)?;
        let count = (symbols.size / symbols.entry_size) as usize;
        let mut exported: BTreeSet<String> = BTreeSet::new();
        for index in 0..count {
            let base = index as u64 * symbols.entry_size;
            if symbols.entry_size < 24 || base as usize + 24 > data.len() {
                return Err("cannot decode ELF dynamic symbol".to_string());
            }
            let st_name = rd32(data, base).unwrap_or(0);
            let st_info = data[base as usize + 4];
            let st_shndx = rd16(data, base + 6).unwrap_or(0);
            if (st_info & 0xf) != 2
                || !matches!(st_info >> 4, 1 | 2)
                || st_shndx == 0
                || st_name == 0
            {
                continue;
            }
            if let Some(name) =
                cstr_inSection(&self.bytes, strings.offset, strings.size, st_name as u64)
            {
                exported.insert(name);
            }
        }
        for required in REQUIRED_EXPORTS {
            if !exported.contains(*required) {
                return Err(format!(
                    "candidate is missing required JNI export: {required}"
                ));
            }
        }
        Ok(())
    }

    fn relative_relocations(&self) -> Result<BTreeMap<u64, u64>, String> {
        let rela = self
            .find_section(".rela.dyn")
            .ok_or_else(|| "ELF relative relocation metadata is unavailable".to_string())?;
        let decoded = decode_aps2(self.section_bytes(rela)?)?;
        let mut result: BTreeMap<u64, u64> = BTreeMap::new();
        for relocation in &decoded {
            if (relocation.info & 0xffff_ffff) != RELATIVE_RELOCATION as u64
                || (relocation.info >> 32) != 0
            {
                continue;
            }
            if result.insert(relocation.offset, relocation.addend).is_some() {
                return Err("ELF contains duplicate relative relocations".to_string());
            }
        }
        Ok(result)
    }

    fn init_array(&self) -> Result<Vec<u64>, String> {
        let init = self
            .find_section(".init_array")
            .ok_or_else(|| "ELF init-array metadata is unavailable".to_string())?;
        let rela = self
            .find_section(".rela.dyn")
            .ok_or_else(|| "ELF init-array metadata is unavailable".to_string())?;
        let decoded = decode_aps2(self.section_bytes(rela)?)?;
        let count = (init.size / 8) as usize;
        let mut selected: Vec<Option<u64>> = vec![None; count];
        for relocation in &decoded {
            if relocation.offset < init.address
                || relocation.offset >= init.address + init.size
            {
                continue;
            }
            if relocation.offset % 8 != 0
                || (relocation.info & 0xffff_ffff) != RELATIVE_RELOCATION as u64
                || (relocation.info >> 32) != 0
            {
                return Err(".init_array contains a non-relative relocation".to_string());
            }
            let index = ((relocation.offset - init.address) / 8) as usize;
            if selected[index].is_some() {
                return Err(".init_array relocation is duplicated".to_string());
            }
            if let Err(e) = self.require_code(relocation.addend, 1) {
                return Err(e);
            }
            selected[index] = Some(relocation.addend);
        }
        let mut result = Vec::with_capacity(count);
        for entry in selected {
            match entry {
                Some(v) => result.push(v),
                None => {
                    return Err(
                        ".init_array is not fully covered by APS2 relocations"
                            .to_string(),
                    )
                }
            }
        }
        Ok(result)
    }
}

fn read_elf_build_id(path: &Path) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("ELF path is empty".to_string());
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).custom_flags(O_CLOEXEC);
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) => {
            return Err(format!(
                "open({}): {}",
                path.display(),
                errno_text(&e)
            ))
        }
    };
    let mut ident = [0u8; 16];
    if file.read_exact_at(&mut ident, 0).is_err() || &ident[0..4] != b"\x7fELF" {
        return Err(format!("{} is not an ELF object", path.display()));
    }
    let mut data = Vec::new();
    if file.read_to_end(&mut data).is_err() {
        return Err(format!("{} is not an ELF object", path.display()));
    }
    if data.len() < 64 {
        return Err(format!("{} is not an ELF object", path.display()));
    }
    let e_shoff = rd64(&data, 40).unwrap_or(0);
    let e_shentsize = rd16(&data, 58).unwrap_or(0) as u64;
    let mut e_shnum = rd16(&data, 60).unwrap_or(0) as u64;
    if e_shoff != 0 && e_shentsize >= 64 && e_shnum == 0 {
        if let Some(size0) = rd64(&data, e_shoff + 32) {
            e_shnum = size0;
        }
    }
    for index in 0..e_shnum {
        let base = match e_shoff.checked_add(index.checked_mul(e_shentsize).unwrap_or(u64::MAX)) {
            Some(b) => b,
            None => break,
        };
        let Some(sh_type) = rd32(&data, base + 4) else { break };
        if sh_type != 7 {
            continue;
        }
        let (Some(sh_offset), Some(sh_size)) = (rd64(&data, base + 24), rd64(&data, base + 32)) else {
            continue;
        };
        if !checked_range(sh_offset, sh_size, data.len() as u64) {
            continue;
        }
        let section = &data[sh_offset as usize..(sh_offset + sh_size) as usize];
        if let Some(id) = find_build_id_in_notes(section) {
            return Ok(id);
        }
    }
    Err(format!("{} has no GNU build ID", path.display()))
}

fn find_build_id_in_notes(section: &[u8]) -> Option<String> {
    let mut cursor = 0usize;
    while cursor + 12 <= section.len() {
        let namesz = u32::from_le_bytes([
            section[cursor],
            section[cursor + 1],
            section[cursor + 2],
            section[cursor + 3],
        ]) as usize;
        let descsz = u32::from_le_bytes([
            section[cursor + 4],
            section[cursor + 5],
            section[cursor + 6],
            section[cursor + 7],
        ]) as usize;
        let note_type = u32::from_le_bytes([
            section[cursor + 8],
            section[cursor + 9],
            section[cursor + 10],
            section[cursor + 11],
        ]);
        let name_start = cursor + 12;
        let desc_start = name_start + ((namesz + 3) & !3);
        let desc_end = desc_start + descsz;
        if desc_end > section.len() {
            return None;
        }
        if note_type == 3 && section.get(name_start..).map(|n| n.starts_with(b"GNU")).unwrap_or(false) && descsz > 0 {
            return Some(format_hex(&section[desc_start..desc_end]));
        }
        cursor = desc_start + ((descsz + 3) & !3);
    }
    None
}

#[derive(Clone, Debug)]
struct Relocation {
    offset: u64,
    info: u64,
    addend: u64,
}

struct SlebReader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> SlebReader<'a> {
    fn pop(&mut self) -> Result<i64, String> {
        let mut value: u64 = 0;
        let mut shift: u32 = 0;
        let mut byte: u8 = 0;
        loop {
            if self.position >= self.bytes.len() || shift >= 70 {
                return Err("invalid or truncated APS2 SLEB128 value".to_string());
            }
            byte = self.bytes[self.position];
            self.position += 1;
            value |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                break;
            }
        }
        if shift < 64 && (byte & 0x40) != 0 {
            value |= u64::MAX << shift;
        }
        Ok(value as i64)
    }
    fn at_end(&self) -> bool {
        self.position == self.bytes.len()
    }
}

fn decode_aps2(encoded: &[u8]) -> Result<Vec<Relocation>, String> {
    if encoded.len() < 4 || &encoded[0..4] != b"APS2" {
        return Err(".rela.dyn does not use APS2 encoding".to_string());
    }
    let mut reader = SlebReader {
        bytes: &encoded[4..],
        position: 0,
    };
    let invalid_header = || "APS2 relocation header is invalid".to_string();
    let count_value = match reader.pop() {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let first_offset = match reader.pop() {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    if count_value < 0 || count_value as u64 > MAX_RELOCATIONS || first_offset < 0 {
        return Err(invalid_header());
    }
    let count = count_value as usize;
    let mut relocation_offset: i64 = first_offset;
    let mut relocation_info: i64 = 0;
    let mut relocation_addend: i64 = 0;
    let mut result: Vec<Relocation> = Vec::with_capacity(count);
    while result.len() < count {
        let group_size = reader.pop()?;
        let flags = reader.pop()?;
        if group_size <= 0
            || group_size as u64 > (count - result.len()) as u64
            || flags < 0
            || (flags & !0x0f) != 0
        {
            return Err("APS2 relocation group is invalid".to_string());
        }
        let mut offset_delta: i64 = 0;
        if flags & GROUPED_BY_OFFSET_DELTA != 0 {
            offset_delta = reader.pop()?;
        }
        if flags & GROUPED_BY_INFO != 0 {
            relocation_info = reader.pop()?;
        }
        let addend_mode = flags & (GROUP_HAS_ADDEND | GROUPED_BY_ADDEND);
        if addend_mode == (GROUP_HAS_ADDEND | GROUPED_BY_ADDEND) {
            relocation_addend += reader.pop()?;
        } else if addend_mode != GROUP_HAS_ADDEND {
            relocation_addend = 0;
        }
        for _ in 0..group_size {
            if flags & GROUPED_BY_OFFSET_DELTA != 0 {
                relocation_offset += offset_delta;
            } else {
                relocation_offset += reader.pop()?;
            }
            if flags & GROUPED_BY_INFO == 0 {
                relocation_info = reader.pop()?;
            }
            if addend_mode == GROUP_HAS_ADDEND {
                relocation_addend += reader.pop()?;
            }
            if relocation_offset < 0 || relocation_info < 0 || relocation_addend < 0 {
                return Err("APS2 relocation exceeds unsigned bounds".to_string());
            }
            result.push(Relocation {
                offset: relocation_offset as u64,
                info: relocation_info as u64,
                addend: relocation_addend as u64,
            });
        }
    }
    if !reader.at_end() {
        return Err("APS2 relocation stream contains trailing bytes".to_string());
    }
    Ok(result)
}


fn contains_bytes(haystack: &[u8], needle: &[u8], limit: usize) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hay = if haystack.len() > limit {
        &haystack[..limit]
    } else {
        haystack
    };
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------- disassembly --

#[derive(Clone, Debug, PartialEq)]
enum OperandType {
    Register,
    Immediate,
    Memory,
}

#[derive(Clone, Debug)]
struct Operand {
    ty: OperandType,
    register_name: String,
    segment_name: String,
    base_name: String,
    index_name: String,
    scale: i32,
    value: i64,
    size: u8,
    rip_relative: bool,
}

#[derive(Clone, Debug)]
struct Instruction {
    address: u64,
    size: u16,
    mnemonic: String,
    operands: Vec<Operand>,
    immediate_offset: u8,
    immediate_size: u8,
    displacement_offset: u8,
    displacement_size: u8,
    control_flow: bool,
    returns: bool,
}

struct Disassembler {
    cs: Capstone,
}

const GRP_JUMP: u8 = 1;
const GRP_CALL: u8 = 2;
const GRP_RET: u8 = 3;

impl Disassembler {
    fn open() -> Result<Disassembler, String> {
        let (major, _minor) = Capstone::lib_version();
        if major != 5 {
            return Err("native Capstone major version 5 is required".to_string());
        }
        let cs = Capstone::new()
            .x86()
            .mode(arch::x86::ArchMode::Mode64)
            .detail(true)
            .build()
            .map_err(|_| "native Capstone major version 5 is required".to_string())?;
        Ok(Disassembler { cs })
    }

    fn decode(
        &self,
        image: &ElfImage,
        rva: u64,
        count: usize,
        maximum_bytes: usize,
    ) -> Result<Vec<Instruction>, String> {
        if count == 0 || count > 256 {
            return Err("signature instruction count is invalid".to_string());
        }
        image.require_code(rva, 1)?;
        let offset = image.offset_for_rva(rva, 1)?;
        let available = (maximum_bytes as u64).min(image.bytes.len() as u64 - offset) as usize;
        let code = image.bytes(offset, available as u64)?;
        let decoded = match self.cs.disasm_all(code, rva) {
            Ok(d) => d,
            Err(_) => {
                return Err("cannot decode normalized instruction signature".to_string())
            }
        };
        if decoded.len() < count {
            return Err("cannot decode normalized instruction signature".to_string());
        }
        let mut result: Vec<Instruction> = Vec::with_capacity(count);
        let mut expected_address = rva;
        for source in decoded.iter().take(count) {
            if source.address() != expected_address || source.len() == 0 {
                return Err("instruction signature is not contiguous".to_string());
            }
            let detail = match self.cs.insn_detail(source) {
                Ok(d) => d,
                Err(_) => {
                    return Err("instruction signature is not contiguous".to_string())
                }
            };
            let mut target = Instruction {
                address: source.address(),
                size: source.len() as u16,
                mnemonic: source.mnemonic().unwrap_or("").to_string(),
                operands: Vec::new(),
                immediate_offset: 0,
                immediate_size: 0,
                displacement_offset: 0,
                displacement_size: 0,
                control_flow: detail
                    .groups()
                    .iter()
                    .any(|g| g.0 == GRP_CALL || g.0 == GRP_JUMP),
                returns: detail.groups().iter().any(|g| g.0 == GRP_RET),
            };
            let x86 = detail.arch_detail();
            let Some(x86) = x86.x86() else {
                return Err("instruction signature is not contiguous".to_string());
            };
            let encoding = x86.encoding();
            if let Some(span) = encoding.imm {
                target.immediate_offset = span.offset;
                target.immediate_size = span.size;
            }
            if let Some(span) = encoding.disp {
                target.displacement_offset = span.offset;
                target.displacement_size = span.size;
            }
            for op in x86.operands() {
                let mut operand = Operand {
                    ty: OperandType::Register,
                    register_name: String::new(),
                    segment_name: String::new(),
                    base_name: String::new(),
                    index_name: String::new(),
                    scale: 0,
                    value: 0,
                    size: op.size,
                    rip_relative: false,
                };
                match op.op_type {
                    X86OperandType::Reg(reg) => {
                        operand.ty = OperandType::Register;
                        operand.register_name =
                            self.cs.reg_name(reg).unwrap_or_default();
                    }
                    X86OperandType::Imm(value) => {
                        operand.ty = OperandType::Immediate;
                        operand.value = value;
                    }
                    X86OperandType::Mem(mem) => {
                        operand.ty = OperandType::Memory;
                        operand.segment_name =
                            self.cs.reg_name(mem.segment()).unwrap_or_default();
                        operand.base_name =
                            self.cs.reg_name(mem.base()).unwrap_or_default();
                        operand.index_name =
                            self.cs.reg_name(mem.index()).unwrap_or_default();
                        operand.scale = mem.scale();
                        operand.value = mem.disp();
                        operand.rip_relative = mem.base().0 == 41; // X86_REG_RIP
                    }
                    _ => {
                        return Err(
                            "signature contains an unsupported x86 operand"
                                .to_string(),
                        )
                    }
                }
                target.operands.push(operand);
            }
            expected_address += source.len() as u64;
            result.push(target);
        }
        image.require_code(rva, expected_address - rva)?;
        Ok(result)
    }
}

#[derive(Clone, Debug)]
struct SignatureSpec {
    name: String,
    reference_rva: u64,
    instruction_count: usize,
    registry_size_may_change: bool,
    minimum_anchor_bytes: usize,
    registry_size_indices: [usize; 2],
    renamed_register_indices: Vec<usize>,
    field_offsets_may_change: bool,
}

impl SignatureSpec {
    fn new(name: &str, reference_rva: u64, instruction_count: usize) -> SignatureSpec {
        SignatureSpec {
            name: name.to_string(),
            reference_rva,
            instruction_count,
            registry_size_may_change: false,
            minimum_anchor_bytes: 6,
            registry_size_indices: [8, 12],
            renamed_register_indices: Vec::new(),
            field_offsets_may_change: false,
        }
    }
    fn with_registry(
        name: &str,
        reference_rva: u64,
        instruction_count: usize,
        minimum_anchor_bytes: usize,
        registry_size_indices: [usize; 2],
    ) -> SignatureSpec {
        SignatureSpec {
            name: name.to_string(),
            reference_rva,
            instruction_count,
            registry_size_may_change: true,
            minimum_anchor_bytes,
            registry_size_indices,
            renamed_register_indices: Vec::new(),
            field_offsets_may_change: false,
        }
    }
}

#[derive(Clone, Debug)]
struct SignatureMatch {
    rva: u64,
    reference: Vec<Instruction>,
    candidate: Vec<Instruction>,
}

impl Default for SignatureMatch {
    fn default() -> Self {
        SignatureMatch {
            rva: 0,
            reference: Vec::new(),
            candidate: Vec::new(),
        }
    }
}

fn register_family(name: &str) -> String {
    if name.len() >= 2 && name.as_bytes()[0] == b'r' && name.as_bytes()[1].is_ascii_digit() {
        let mut end = name.len();
        while end > 0 && !name.as_bytes()[end - 1].is_ascii_digit() {
            end -= 1;
        }
        return name[..end].to_string();
    }
    for family in ["ax", "bx", "cx", "dx", "si", "di", "bp", "sp"] {
        if name == family
            || (name.len() == 3
                && &name[1..] == family
                && (name.starts_with('e') || name.starts_with('r')))
        {
            return format!("r{family}");
        }
    }
    name.to_string()
}

#[derive(Default)]
struct RegisterRenames {
    forward: BTreeMap<String, String>,
    backward: BTreeMap<String, String>,
}

impl RegisterRenames {
    fn accept(&mut self, reference: &str, candidate: &str) -> bool {
        let left = register_family(reference);
        let right = register_family(candidate);
        let forward_ok = match self.forward.get(&left) {
            Some(v) => v == &right,
            None => {
                self.forward.insert(left.clone(), right.clone());
                true
            }
        };
        let backward_ok = match self.backward.get(&right) {
            Some(v) => v == &left,
            None => {
                self.backward.insert(right.clone(), left.clone());
                true
            }
        };
        forward_ok && backward_ok
    }
}

fn same_semantic_operand(
    left: &Operand,
    right: &Operand,
    control_flow: bool,
    wildcard_size: bool,
    renames: Option<&mut RegisterRenames>,
    any_field_offset: bool,
) -> bool {
    if left.ty != right.ty || left.size != right.size {
        return false;
    }
    match left.ty {
        OperandType::Register => {
            if let Some(renames) = renames {
                return renames.accept(&left.register_name, &right.register_name);
            }
            left.register_name == right.register_name
        }
        OperandType::Immediate => {
            control_flow || wildcard_size || left.value == right.value
        }
        OperandType::Memory => {
            left.segment_name == right.segment_name
                && left.base_name == right.base_name
                && left.index_name == right.index_name
                && left.scale == right.scale
                && left.rip_relative == right.rip_relative
                && (left.rip_relative || any_field_offset || left.value == right.value)
        }
    }
}

fn validate_semantics(
    reference: &[Instruction],
    candidate: &[Instruction],
    spec: &SignatureSpec,
) -> Result<(), String> {
    if reference.len() != candidate.len() {
        return Err("normalized signature instruction count changed".to_string());
    }
    let mut renames = RegisterRenames::default();
    for (index, (left, right)) in reference.iter().zip(candidate.iter()).enumerate() {
        let wildcard = spec.registry_size_may_change
            && (index == spec.registry_size_indices[0]
                || index == spec.registry_size_indices[1]);
        let renamed = spec.renamed_register_indices.contains(&index);
        if left.mnemonic != right.mnemonic || left.operands.len() != right.operands.len() {
            return Err(format!(
                "normalized instruction semantics changed at index {index}"
            ));
        }
        for (l_op, r_op) in left.operands.iter().zip(right.operands.iter()) {
            let ok = same_semantic_operand(
                l_op,
                r_op,
                left.control_flow,
                wildcard,
                if renamed { Some(&mut renames) } else { None },
                spec.field_offsets_may_change,
            );
            if !ok {
                return Err(format!(
                    "normalized instruction operand changed at index {index}"
                ));
            }
        }
    }
    if spec.registry_size_may_change {
        let mut sizes = [0i64; 2];
        for (output, index) in spec.registry_size_indices.iter().enumerate() {
            if *index >= candidate.len() {
                return Err(
                    "registry initializer size index is outside its signature"
                        .to_string(),
                );
            }
            let instruction = &candidate[*index];
            if instruction.operands.len() != 2
                || instruction.operands[1].ty != OperandType::Immediate
            {
                return Err("registry initializer size operands changed".to_string());
            }
            sizes[output] = instruction.operands[1].value;
        }
        if sizes[0] != sizes[1]
            || !(0x100..=0x1000).contains(&sizes[0])
            || sizes[0] % 8 != 0
        {
            return Err(
                "registry initializer object size is inconsistent".to_string()
            );
        }
    }
    Ok(())
}

fn find_signature_matches(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
    allow_multiple_candidates: bool,
) -> Result<Vec<SignatureMatch>, String> {
    let reference_instructions =
        disassembler.decode(reference, spec.reference_rva, spec.instruction_count, 4096)?;
    let last = reference_instructions.last().unwrap();
    let signature_size = last.address + last.size as u64 - spec.reference_rva;
    let reference_offset = reference.offset_for_rva(spec.reference_rva, signature_size)?;
    let encoded = reference.bytes(reference_offset, signature_size)?.to_vec();
    let mut mask = vec![true; encoded.len()];
    for instruction in &reference_instructions {
        let base = (instruction.address - spec.reference_rva) as usize;
        for (offset, size) in [
            (
                instruction.immediate_offset as usize,
                instruction.immediate_size as usize,
            ),
            (
                instruction.displacement_offset as usize,
                instruction.displacement_size as usize,
            ),
        ] {
            if size == 0 {
                continue;
            }
            if offset == 0 || offset + size > instruction.size as usize {
                return Err(
                    "Capstone returned an invalid operand encoding range".to_string()
                );
            }
            for index in offset..offset + size {
                mask[base + index] = false;
            }
        }
    }
    let mut anchor_offset = 0usize;
    let mut anchor_size = 0usize;
    let mut run_start = 0usize;
    let mut running = false;
    for index in 0..=mask.len() {
        let enabled = index < mask.len() && mask[index];
        if enabled && !running {
            run_start = index;
            running = true;
        } else if !enabled && running {
            if index - run_start > anchor_size {
                anchor_offset = run_start;
                anchor_size = index - run_start;
            }
            running = false;
        }
    }
    if anchor_size < spec.minimum_anchor_bytes {
        return Err("normalized signature has no selective fixed anchor".to_string());
    }
    let text = candidate
        .find_section(".text")
        .ok_or_else(|| "candidate has no .text section".to_string())?;
    let candidate_text = candidate.section_bytes(text)?.to_vec();
    let anchor = &encoded[anchor_offset..anchor_offset + anchor_size];
    let mut matches: Vec<usize> = Vec::new();
    if anchor.len() <= candidate_text.len() && !anchor.is_empty() {
        let mut search_from = 0usize;
        while search_from + anchor.len() <= candidate_text.len() {
            let found = candidate_text[search_from..]
                .windows(anchor.len())
                .position(|w| w == anchor)
                .map(|p| p + search_from);
            let Some(anchor_position) = found else { break };
            if anchor_position >= anchor_offset {
                let signature_offset = anchor_position - anchor_offset;
                if checked_range(
                    signature_offset as u64,
                    encoded.len() as u64,
                    candidate_text.len() as u64,
                ) {
                    let same = (0..encoded.len()).all(|i| {
                        !mask[i]
                            || candidate_text[signature_offset + i] == encoded[i]
                    });
                    if same {
                        matches.push(signature_offset);
                    }
                }
            }
            search_from = anchor_position + 1;
        }
    }
    if matches.is_empty() {
        return Err(format!(
            "signature {} matched 0 candidate locations",
            spec.name
        ));
    }
    if !allow_multiple_candidates && matches.len() != 1 {
        return Err(format!(
            "signature {} matched {} candidate locations",
            spec.name,
            matches.len()
        ));
    }
    let mut semantic_matches: Vec<SignatureMatch> = Vec::new();
    let mut first_semantic_error = String::new();
    for match_offset in &matches {
        let match_rva = text.address + *match_offset as u64;
        let outcome = disassembler
            .decode(candidate, match_rva, spec.instruction_count, 4096)
            .and_then(|candidate_instructions| {
                validate_semantics(
                    &reference_instructions,
                    &candidate_instructions,
                    spec,
                )?;
                Ok(candidate_instructions)
            });
        match outcome {
            Ok(candidate_instructions) => {
                semantic_matches.push(SignatureMatch {
                    rva: match_rva,
                    reference: reference_instructions.clone(),
                    candidate: candidate_instructions,
                });
            }
            Err(e) => {
                if first_semantic_error.is_empty() {
                    first_semantic_error = e;
                }
            }
        }
    }
    if semantic_matches.is_empty() && matches.len() == 1 && !first_semantic_error.is_empty() {
        return Err(first_semantic_error);
    }
    Ok(semantic_matches)
}

fn find_signature_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
) -> Result<SignatureMatch, String> {
    let matches =
        find_signature_matches(reference, candidate, disassembler, spec, false)?;
    if matches.len() != 1 {
        return Err(format!(
            "signature {} matched {} candidate locations",
            spec.name,
            matches.len()
        ));
    }
    Ok(matches.into_iter().next().unwrap())
}

fn find_unique_semantic_signature_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
) -> Result<SignatureMatch, String> {
    let matches =
        find_signature_matches(reference, candidate, disassembler, spec, true)?;
    if matches.len() != 1 {
        return Err(format!(
            "signature {} matched {} semantic candidate locations",
            spec.name,
            matches.len()
        ));
    }
    Ok(matches.into_iter().next().unwrap())
}

// ------------------------------------------------------- runtime anchors --

#[derive(Clone, Debug, PartialEq)]
struct FmodRuntimeAnchors {
    vtable: u64,
    string_constructor: u64,
    count_method: u64,
    info_method: u64,
    current_method: u64,
    select_method: u64,
    layout_version: i64,
    input_methods: [u64; 4],
}

impl Default for FmodRuntimeAnchors {
    fn default() -> Self {
        FmodRuntimeAnchors {
            vtable: 0,
            string_constructor: 0,
            count_method: 0,
            info_method: 0,
            current_method: 0,
            select_method: 0,
            layout_version: 1,
            input_methods: [0; 4],
        }
    }
}

impl FmodRuntimeAnchors {
    fn input_indexes(&self) -> [usize; 4] {
        if self.layout_version == 2 {
            [9, 10, 12, 18]
        } else {
            [8, 9, 10, 16]
        }
    }
    fn current_index(&self) -> usize {
        if self.layout_version == 2 { 8 } else { 7 }
    }
    fn select_index(&self) -> usize {
        if self.layout_version == 2 { 19 } else { 17 }
    }
}

#[derive(Default)]
struct RuntimeCompatibilityAnchors {
    fullscreen_setter: Option<u64>,
    fmod: Option<FmodRuntimeAnchors>,
}

fn load_runtime_compatibility_anchors(
    paths: &[PathBuf],
    reference_build_id: &str,
) -> Result<RuntimeCompatibilityAnchors, String> {
    let mut result = RuntimeCompatibilityAnchors::default();
    for path in paths {
        let document = read_json(path)?;
        if !json_int_is_one(&document, "schema_version")
            || !document
                .get("profiles")
                .map(|p| p.is_array())
                .unwrap_or(false)
        {
            return Err(
                "reference compatibility manifest schema is unsupported".to_string()
            );
        }
        let profiles = document["profiles"].as_array().unwrap();
        for profile in profiles {
            if !profile.is_object() || json_string(profile, "elf_build_id") != reference_build_id {
                continue;
            }
            if has_key(profile, "user_game_settings_fullscreen_setter_rva") {
                let value = parse_rva(
                    &profile["user_game_settings_fullscreen_setter_rva"],
                    "reference fullscreen setter",
                )?;
                if let Some(existing) = result.fullscreen_setter {
                    if existing != value {
                        return Err(
                            "reference compatibility manifests disagree on fullscreen setter"
                                .to_string(),
                        );
                    }
                }
                result.fullscreen_setter = Some(value);
            }
            if !has_key(profile, "fmod_output_device_bridge") {
                continue;
            }
            let bridge = &profile["fmod_output_device_bridge"];
            const FIELDS: [&str; 6] = [
                "vtable_rva",
                "string_constructor_rva",
                "count_method_rva",
                "info_method_rva",
                "current_method_rva",
                "select_method_rva",
            ];
            const INPUT_FIELDS: [&str; 4] = [
                "input_count_method_rva",
                "input_info_method_rva",
                "input_current_method_rva",
                "input_select_method_rva",
            ];
            let has_input = bridge
                .as_object()
                .map(|o| o.contains_key(INPUT_FIELDS[0]))
                .unwrap_or(false);
            let has_layout = bridge
                .as_object()
                .map(|o| o.contains_key("vtable_layout_version"))
                .unwrap_or(false);
            let bridge_size = bridge.as_object().map(|o| o.len()).unwrap_or(0);
            let allow_bridges = profile
                .get("allow_host_abi_bridges")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !bridge.is_object()
                || bridge_size != FIELDS.len() + (has_layout as usize) + (has_input as usize) * 4
                || !allow_bridges
            {
                return Err(
                    "reference FMOD output-device profile is incomplete".to_string()
                );
            }
            let mut values = [0u64; 6];
            for (index, field) in FIELDS.iter().enumerate() {
                if !has_key(bridge, *field) {
                    return Err(
                        "reference FMOD output-device profile is incomplete".to_string()
                    );
                }
                values[index] = parse_rva(&bridge[*field], field)?;
            }
            let mut layout: i64 = 1;
            if has_layout {
                let value = &bridge["vtable_layout_version"];
                let parsed = value.as_i64().or_else(|| value.as_u64().map(|u| u as i64));
                match parsed {
                    Some(1) | Some(2) if value.is_i64() || value.is_u64() => {
                        layout = parsed.unwrap();
                    }
                    _ => {
                        return Err(
                            "reference FMOD vtable layout is unsupported".to_string()
                        )
                    }
                }
            }
            let mut discovered = FmodRuntimeAnchors {
                vtable: values[0],
                string_constructor: values[1],
                count_method: values[2],
                info_method: values[3],
                current_method: values[4],
                select_method: values[5],
                layout_version: layout,
                input_methods: [0; 4],
            };
            if has_input {
                for (i, field) in INPUT_FIELDS.iter().enumerate() {
                    if !has_key(bridge, *field) {
                        return Err(
                            "reference FMOD input profile is incomplete".to_string()
                        );
                    }
                    discovered.input_methods[i] = parse_rva(&bridge[*field], field)?;
                }
            }
            if let Some(previous) = &mut result.fmod {
                if previous.input_methods[0] == 0 {
                    previous.input_methods = discovered.input_methods;
                }
                if discovered.input_methods[0] == 0 {
                    discovered.input_methods = previous.input_methods;
                }
            }
            if let Some(previous) = &result.fmod {
                if *previous != discovered {
                    return Err(
                        "reference compatibility manifests disagree on FMOD anchors"
                            .to_string(),
                    );
                }
            }
            result.fmod = Some(discovered);
        }
    }
    Ok(result)
}

fn has_fullscreen_setter_contract(image: &ElfImage, rva: u64) -> bool {
    const CONTRACT_BYTES: u64 = 96;
    if image.require_code(rva, CONTRACT_BYTES).is_err() {
        return false;
    }
    let Ok(offset) = image.offset_for_rva(rva, CONTRACT_BYTES) else {
        return false;
    };
    let Ok(code) = image.bytes(offset, CONTRACT_BYTES) else {
        return false;
    };
    if code.len() < 4 || &code[0..4] != b"\x55\x48\x89\xe5" {
        return false;
    }
    if !contains_bytes(code, b"\x89\xf3", 24) {
        return false;
    }
    (contains_bytes(code, b"\x38\x98\x59\x01\x00\x00", usize::MAX)
        && contains_bytes(code, b"\x88\x98\x59\x01\x00\x00", usize::MAX))
        || (contains_bytes(code, b"\x38\x98\x61\x01\x00\x00", usize::MAX)
            && contains_bytes(code, b"\x88\x98\x61\x01\x00\x00", usize::MAX))
}

fn has_fmod_string_constructor_contract(image: &ElfImage, rva: u64) -> bool {
    const EXPECTED: &[u8] = b"\x55\x48\x89\xe5\x41\x57\x41\x56\x41\x54\x53\x48\x89\xd3\x49\x89\xf6\x49\x89\xff\x48\x83\xfa\x16";
    if image.require_code(rva, EXPECTED.len() as u64).is_err() {
        return false;
    }
    let Ok(offset) = image.offset_for_rva(rva, EXPECTED.len() as u64) else {
        return false;
    };
    image.bytes(offset, EXPECTED.len() as u64) == Ok(EXPECTED)
}

const FMOD_SELECT_CONTRACT: &[u8] = &[
    0x55,0x48,0x89,0xe5,0x41,0x57,0x41,0x56,0x41,0x54,0x53,0x48,0x83,0xec,0x50,0x41,0x89,0xf7,0x49,0x89,0xfe,0x4c,0x8b,0x25,0x00,0x00,0x00,0x00,0x49,0x8b,0x04,0x24,0x48,0x89,0x45,0xd8,0x80,0x3d,0x00,0x00,0x00,0x00,0x00,0x74,0x25,0x49,0x8b,0x04,0x24,0x48,0x3b,0x45,0xd8,0x0f,0x85,0x00,0x00,0x00,0x00,0x4c,0x89,0xf7,0x44,0x89,0xfe,0x48,0x83,0xc4,0x50,0x5b,0x41,0x5c,0x41,0x5e,0x41,0x5f,0x5d,0xe9,0x00,0x00,0x00,0x00,0x49,0x8b,0x06,0x4c,0x89,0xf7,0xff,0x50,0x28,0x44,0x39,0xf8,0x0f,0x8e,0x00,0x00,0x00,0x00,0x31,0xdb,0x45,0x85,0xff,0x41,0x0f,0x4f,0xdf,0x49,0x8b,0x7e,0x28,0x89,0xde,0xe8,0x00,0x00,0x00,0x00,
];
const FMOD_SELECT_TWO_FLAG_CONTRACT: &[u8] = &[
    0x55,0x48,0x89,0xe5,0x41,0x57,0x41,0x56,0x41,0x54,0x53,0x48,0x83,0xec,0x50,0x41,0x89,0xf7,0x49,0x89,0xfe,0x4c,0x8b,0x25,0x00,0x00,0x00,0x00,0x49,0x8b,0x04,0x24,0x48,0x89,0x45,0xd8,0x48,0x8d,0x05,0x00,0x00,0x00,0x00,0x8a,0x00,0x48,0x8d,0x0d,0x00,0x00,0x00,0x00,0x0a,0x01,0x74,0x25,0x49,0x8b,0x04,0x24,0x48,0x3b,0x45,0xd8,0x0f,0x85,0x00,0x00,0x00,0x00,0x4c,0x89,0xf7,0x44,0x89,0xfe,0x48,0x83,0xc4,0x50,0x5b,0x41,0x5c,0x41,0x5e,0x41,0x5f,0x5d,0xe9,0x00,0x00,0x00,0x00,0x49,0x8b,0x06,0x4c,0x89,0xf7,0xff,0x50,0x28,0x44,0x39,0xf8,0x0f,0x8e,0x00,0x00,0x00,0x00,0x31,0xdb,0x45,0x85,0xff,0x41,0x0f,0x4f,0xdf,0x49,0x8b,0x7e,0x28,0x89,0xde,0xe8,0x00,0x00,0x00,0x00,
];

fn matches_fmod_select_contract(code: &[u8], contract: &[u8], relocations: &[usize]) -> bool {
    if code.len() < contract.len() {
        return false;
    }
    for (index, byte) in contract.iter().enumerate() {
        let relocated = relocations
            .iter()
            .any(|start| index >= *start && index < start + 4);
        if !relocated && code[index] != *byte {
            return false;
        }
    }
    true
}

fn has_fmod_select_contract_bytes(code: &[u8]) -> bool {
    matches_fmod_select_contract(code, FMOD_SELECT_CONTRACT, &[24, 38, 55, 78, 96, 116])
        || matches_fmod_select_contract(
            code,
            FMOD_SELECT_TWO_FLAG_CONTRACT,
            &[24, 39, 48, 66, 89, 107, 127],
        )
}

fn has_fmod_device_lists_select_contract(image: &ElfImage, rva: u64) -> bool {
    let max_size = FMOD_SELECT_CONTRACT.len().max(FMOD_SELECT_TWO_FLAG_CONTRACT.len());
    for size in [max_size, FMOD_SELECT_CONTRACT.len()] {
        if image.require_code(rva, size as u64).is_err() {
            continue;
        }
        let Ok(offset) = image.offset_for_rva(rva, size as u64) else {
            continue;
        };
        return image
            .bytes(offset, size as u64)
            .map(|code| has_fmod_select_contract_bytes(code))
            .unwrap_or(false);
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn derive_runtime_compatibility(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    source: &RuntimeCompatibilityAnchors,
) -> Result<Value, String> {
    let mut result = Map::new();
    if let Some(fullscreen) = source.fullscreen_setter {
        if !has_fullscreen_setter_contract(reference, fullscreen) {
            return Err("reference fullscreen setter contract changed".to_string());
        }
        let mut spec = SignatureSpec::new("fullscreen-setter", fullscreen, 32);
        spec.minimum_anchor_bytes = 3;
        let setter = find_unique_semantic_signature_match(
            reference,
            candidate,
            disassembler,
            &spec,
        )?;
        if !has_fullscreen_setter_contract(candidate, setter.rva) {
            return Err("candidate fullscreen setter contract changed".to_string());
        }
        result.insert(
            "user_game_settings_fullscreen_setter_rva".to_string(),
            Value::String(format_rva(setter.rva)),
        );
    }
    let Some(old) = &source.fmod else {
        return Ok(Value::Object(result));
    };

    const COUNT_INDEX: u64 = 5;
    const INFO_INDEX: u64 = 6;
    reference.require_relro(old.vtable, (old.select_index() as u64 + 1) * 8)?;
    let reference_relocations = reference.relative_relocations()?;
    for (index, method) in [
        (COUNT_INDEX, old.count_method),
        (INFO_INDEX, old.info_method),
        (old.current_index() as u64, old.current_method),
        (old.select_index() as u64, old.select_method),
    ] {
        let matched = reference_relocations.get(&(old.vtable + index * 8));
        let ok = matched == Some(&method)
            && reference.require_code(method, 1).is_ok();
        if !ok {
            // C++ preserves a RequireCode error when one was reported.
            if let Err(e) = reference.require_code(method, 1) {
                if matched == Some(&method) {
                    return Err(e);
                }
            }
            return Err("reference FMOD vtable does not match its methods".to_string());
        }
    }
    if !has_fmod_string_constructor_contract(reference, old.string_constructor) {
        return Err("reference FMOD string constructor contract changed".to_string());
    }

    let mut fmod_error = String::new();
    let bridge: Option<Value> = (|| {
        let mut spec = SignatureSpec::new(
            "fmod-string-constructor",
            old.string_constructor,
            32,
        );
        spec.minimum_anchor_bytes = 3;
        let string_constructor = match find_unique_semantic_signature_match(
            reference,
            candidate,
            disassembler,
            &spec,
        ) {
            Ok(m) => m,
            Err(e) => {
                fmod_error = e;
                return None;
            }
        };
        let mut info_spec =
            SignatureSpec::new("fmod-output-info", old.info_method, 18);
        info_spec.minimum_anchor_bytes = 3;
        let (info_method, info_error) = match find_unique_semantic_signature_match(
            reference,
            candidate,
            disassembler,
            &info_spec,
        ) {
            Ok(m) => (Some(m), String::new()),
            Err(e) => (None, e),
        };
        let mut select_spec =
            SignatureSpec::new("fmod-output-select", old.select_method, 18);
        select_spec.minimum_anchor_bytes = 3;
        let select_method = find_unique_semantic_signature_match(
            reference,
            candidate,
            disassembler,
            &select_spec,
        )
        .ok();
        let mut count_spec =
            SignatureSpec::new("fmod-output-count", old.count_method, 24);
        count_spec.minimum_anchor_bytes = 3;
        let count_matches = match find_signature_matches(
            reference,
            candidate,
            disassembler,
            &count_spec,
            true,
        ) {
            Ok(m) => m,
            Err(e) => {
                fmod_error = e;
                return None;
            }
        };
        let mut current_spec = SignatureSpec::new(
            "fmod-output-current",
            old.current_method,
            24,
        );
        current_spec.minimum_anchor_bytes = 3;
        let current_matches = match find_signature_matches(
            reference,
            candidate,
            disassembler,
            &current_spec,
            true,
        ) {
            Ok(m) => m,
            Err(e) => {
                fmod_error = e;
                return None;
            }
        };
        let count_candidates: BTreeSet<u64> =
            count_matches.iter().map(|m| m.rva).collect();
        let current_candidates: BTreeSet<u64> =
            current_matches.iter().map(|m| m.rva).collect();
        if count_candidates.is_empty() || current_candidates.is_empty() {
            fmod_error =
                "FMOD count/current method signatures have no candidates".to_string();
            return None;
        }
        let relocations = match candidate.relative_relocations() {
            Ok(r) => r,
            Err(e) => {
                fmod_error = e;
                return None;
            }
        };
        let mut candidates: Vec<FmodRuntimeAnchors> = Vec::new();
        for (offset, addend) in &relocations {
            let vtable = if let Some(info) = &info_method {
                if *addend != info.rva || *offset < INFO_INDEX * 8 {
                    continue;
                }
                offset - INFO_INDEX * 8
            } else {
                if !count_candidates.contains(addend) || *offset < COUNT_INDEX * 8 {
                    continue;
                }
                offset - COUNT_INDEX * 8
            };
            let info = relocations.get(&(vtable + INFO_INDEX * 8));
            let Some(info) = info else { continue };
            if candidate.require_code(*info, 1).is_err() {
                continue;
            }
            let count = relocations.get(&(vtable + COUNT_INDEX * 8));
            for layout in [1i64, 2] {
                let mut derived = FmodRuntimeAnchors::default();
                derived.layout_version = layout;
                let current =
                    relocations.get(&(vtable + derived.current_index() as u64 * 8));
                let select =
                    relocations.get(&(vtable + derived.select_index() as u64 * 8));
                let (Some(count), Some(current), Some(select)) =
                    (count, current, select)
                else {
                    continue;
                };
                if vtable % 8 != 0
                    || !count_candidates.contains(count)
                    || !current_candidates.contains(current)
                    || *count == *current
                    || candidate
                        .require_relro(
                            vtable,
                            (derived.select_index() as u64 + 1) * 8,
                        )
                        .is_err()
                {
                    continue;
                }
                if layout == 1 {
                    if old.layout_version != 1 {
                        continue;
                    }
                    let Some(select_match) = &select_method else {
                        continue;
                    };
                    if *select != select_match.rva {
                        continue;
                    }
                } else if !has_fmod_device_lists_select_contract(candidate, *select) {
                    continue;
                }
                candidates.push(FmodRuntimeAnchors {
                    vtable,
                    string_constructor: string_constructor.rva,
                    count_method: *count,
                    info_method: *info,
                    current_method: *current,
                    select_method: *select,
                    layout_version: layout,
                    input_methods: [0; 4],
                });
            }
        }
        if candidates.len() != 1 {
            fmod_error = format!(
                "FMOD output vtable matched {} candidate locations",
                candidates.len()
            );
            if info_method.is_none() {
                fmod_error.push_str(&format!(" ({info_error})"));
            }
            return None;
        }
        let derived = &candidates[0];
        if !has_fmod_string_constructor_contract(
            candidate,
            derived.string_constructor,
        ) {
            fmod_error =
                "candidate FMOD string constructor contract changed".to_string();
            return None;
        }
        let mut bridge_json = json!({
            "vtable_rva": format_rva(derived.vtable),
            "string_constructor_rva": format_rva(derived.string_constructor),
            "count_method_rva": format_rva(derived.count_method),
            "info_method_rva": format_rva(derived.info_method),
            "current_method_rva": format_rva(derived.current_method),
            "select_method_rva": format_rva(derived.select_method),
        });
        if old.input_methods[0] != 0 {
            const FIELDS: [&str; 4] = [
                "input_count_method_rva",
                "input_info_method_rva",
                "input_current_method_rva",
                "input_select_method_rva",
            ];
            const LENGTHS: [usize; 4] = [4, 16, 12, 16];
            let old_slots = old.input_indexes();
            let new_slots = derived.input_indexes();
            for i in 0..4 {
                let old_method =
                    reference_relocations.get(&(old.vtable + old_slots[i] as u64 * 8));
                let new_method =
                    relocations.get(&(derived.vtable + new_slots[i] as u64 * 8));
                let (Some(old_method), Some(new_method)) =
                    (old_method, new_method)
                else {
                    fmod_error =
                        "FMOD input vtable does not match its methods".to_string();
                    return None;
                };
                if *old_method != old.input_methods[i] {
                    fmod_error =
                        "FMOD input vtable does not match its methods".to_string();
                    return None;
                }
                let mut spec =
                    SignatureSpec::new(FIELDS[i], old.input_methods[i], LENGTHS[i]);
                spec.field_offsets_may_change = true;
                let decoded = disassembler
                    .decode(reference, old.input_methods[i], LENGTHS[i], 4096)
                    .and_then(|old_body| {
                        let new_body = disassembler.decode(
                            candidate,
                            *new_method,
                            LENGTHS[i],
                            4096,
                        )?;
                        validate_semantics(&old_body, &new_body, &spec)?;
                        Ok(())
                    });
                if let Err(e) = decoded {
                    fmod_error = format!(
                        "candidate FMOD input contract changed: {}: {e}",
                        FIELDS[i]
                    );
                    return None;
                }
                bridge_json[FIELDS[i]] = Value::String(format_rva(*new_method));
            }
        }
        if derived.layout_version != 1 {
            bridge_json["vtable_layout_version"] =
                Value::from(derived.layout_version);
        }
        Some(bridge_json)
    })();
    match bridge {
        Some(bridge_json) => {
            result.insert(
                "fmod_output_device_bridge".to_string(),
                bridge_json,
            );
        }
        None => {
            eprint!("[native-updater] FMOD output-device bridge omitted: {fmod_error}\n");
        }
    }
    Ok(Value::Object(result))
}

// ---------------------------------------------------- registry + constructors --

fn find_registry_function_entry(
    image: &ElfImage,
    disassembler: &Disassembler,
    body_rva: u64,
    reference_prologue: &[Instruction],
) -> Result<u64, String> {
    const PROLOGUE_COUNT: usize = 8;
    const MAX_PROLOGUE_BYTES: u64 = 64;
    if reference_prologue.len() != PROLOGUE_COUNT || body_rva < MAX_PROLOGUE_BYTES {
        return Err("reference registry prologue shape is invalid".to_string());
    }
    let mut entries: Vec<u64> = Vec::new();
    let mut rva = body_rva - MAX_PROLOGUE_BYTES;
    while rva < body_rva {
        if let Ok(candidate) = disassembler.decode(
            image,
            rva,
            PROLOGUE_COUNT,
            (body_rva - rva) as usize,
        ) {
            if candidate.last().map(|i| i.address + i.size as u64) == Some(body_rva) {
                let mut same = true;
                for (index, (left, right)) in
                    reference_prologue.iter().zip(candidate.iter()).enumerate()
                {
                    if left.mnemonic != right.mnemonic
                        || left.operands.len() != right.operands.len()
                    {
                        same = false;
                        break;
                    }
                    for (l_op, r_op) in
                        left.operands.iter().zip(right.operands.iter())
                    {
                        if !same_semantic_operand(
                            l_op,
                            r_op,
                            left.control_flow,
                            index == 7,
                            None,
                            false,
                        ) {
                            same = false;
                            break;
                        }
                    }
                    if !same {
                        break;
                    }
                }
                let frame = candidate.last().unwrap();
                if same
                    && frame.mnemonic == "sub"
                    && frame.operands.len() == 2
                    && frame.operands[0].ty == OperandType::Register
                    && frame.operands[0].register_name == "rsp"
                    && frame.operands[1].ty == OperandType::Immediate
                    && (0x20..=0x400).contains(&frame.operands[1].value)
                    && frame.operands[1].value % 8 == 0
                {
                    entries.push(rva);
                }
            }
        }
        rva += 1;
    }
    if entries.len() != 1 {
        return Err(
            "registry initializer body has no unique bounded prologue".to_string()
        );
    }
    Ok(entries[0])
}

fn find_renamed_registry_body_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    reference_body: &[Instruction],
    minimum_anchor_bytes: usize,
) -> Result<SignatureMatch, String> {
    const CLEAR_INDEX: usize = 4;
    const CLEAR_COUNT: usize = 4;
    let clear_spec = SignatureSpec::with_registry(
        "registry-initializer-clear",
        reference_body[CLEAR_INDEX].address,
        CLEAR_COUNT,
        minimum_anchor_bytes,
        [0, 0],
    );
    let clear_matches = find_signature_matches(
        reference,
        candidate,
        disassembler,
        &clear_spec,
        true,
    )?;
    let mut body_spec = SignatureSpec::with_registry(
        "registry-initializer-body",
        reference_body[0].address,
        reference_body.len(),
        minimum_anchor_bytes,
        [0, 4],
    );
    body_spec.renamed_register_indices = vec![3, 8, 9, 10];
    let lead = reference_body[CLEAR_INDEX].address - reference_body[0].address;
    let mut found: Vec<SignatureMatch> = Vec::new();
    for clear in &clear_matches {
        if clear.rva < lead {
            continue;
        }
        if let Ok(body) =
            disassembler.decode(candidate, clear.rva - lead, reference_body.len(), 4096)
        {
            if body[CLEAR_INDEX].address == clear.rva
                && validate_semantics(reference_body, &body, &body_spec).is_ok()
            {
                found.push(SignatureMatch {
                    rva: clear.rva - lead,
                    reference: reference_body.to_vec(),
                    candidate: body,
                });
            }
        }
    }
    if found.len() != 1 {
        return Err(format!(
            "signature registry-initializer-body matched {} candidate locations with renamed registers",
            found.len()
        ));
    }
    Ok(found.into_iter().next().unwrap())
}

fn find_registry_signature_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
) -> Result<SignatureMatch, String> {
    const BODY_INDEX: usize = 8;
    const BODY_COUNT: usize = 11;
    let reference_full = disassembler.decode(
        reference,
        spec.reference_rva,
        spec.instruction_count,
        4096,
    )?;
    if reference_full.len() < BODY_INDEX + BODY_COUNT {
        return Err("reference registry signature is incomplete".to_string());
    }
    let body_spec = SignatureSpec::with_registry(
        "registry-initializer-body",
        reference_full[BODY_INDEX].address,
        BODY_COUNT,
        spec.minimum_anchor_bytes,
        [0, 4],
    );
    let body_match = match find_signature_match(
        reference,
        candidate,
        disassembler,
        &body_spec,
    ) {
        Ok(m) => m,
        Err(_) => find_renamed_registry_body_match(
            reference,
            candidate,
            disassembler,
            &reference_full[BODY_INDEX..BODY_INDEX + BODY_COUNT],
            spec.minimum_anchor_bytes,
        )?,
    };
    let reference_prologue = &reference_full[..BODY_INDEX];
    let candidate_entry = find_registry_function_entry(
        candidate,
        disassembler,
        body_match.rva,
        reference_prologue,
    )?;
    let candidate_full = disassembler.decode(
        candidate,
        candidate_entry,
        spec.instruction_count,
        4096,
    )?;
    if candidate_full[BODY_INDEX].address != body_match.rva {
        return Err("candidate registry signature is incomplete".to_string());
    }
    Ok(SignatureMatch {
        rva: candidate_entry,
        reference: reference_full,
        candidate: candidate_full,
    })
}

fn direct_call_target(instruction: &Instruction, description: &str) -> Result<u64, String> {
    if instruction.mnemonic != "call"
        || instruction.operands.len() != 1
        || instruction.operands[0].ty != OperandType::Immediate
        || instruction.operands[0].value < 0
    {
        return Err(format!("{description} is not one direct call"));
    }
    Ok(instruction.operands[0].value as u64)
}

fn direct_jump_target(instruction: &Instruction, description: &str) -> Result<u64, String> {
    if instruction.mnemonic != "jmp"
        || instruction.operands.len() != 1
        || instruction.operands[0].ty != OperandType::Immediate
        || instruction.operands[0].value < 0
    {
        return Err(format!("{description} is not one direct jump"));
    }
    Ok(instruction.operands[0].value as u64)
}

fn find_constructor_boundary_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
    candidate_entries: &[u64],
) -> Result<SignatureMatch, String> {
    let reference_wrapper =
        disassembler.decode(reference, spec.reference_rva, 1, 16)?;
    let reference_target =
        direct_jump_target(&reference_wrapper[0], "reference constructor boundary")?;
    let target_spec =
        SignatureSpec::new(&format!("{}-target", spec.name), reference_target, spec.instruction_count);
    let target_match =
        find_signature_match(reference, candidate, disassembler, &target_spec)?;
    let mut found: Option<SignatureMatch> = None;
    for candidate_entry in candidate_entries {
        let Ok(candidate_wrapper) =
            disassembler.decode(candidate, *candidate_entry, 1, 16)
        else {
            continue;
        };
        let Ok(candidate_target) = direct_jump_target(
            &candidate_wrapper[0],
            "candidate constructor boundary",
        ) else {
            continue;
        };
        if candidate_target != target_match.rva {
            continue;
        }
        if found.is_some() {
            found = None;
            break;
        }
        found = Some(SignatureMatch {
            rva: *candidate_entry,
            reference: reference_wrapper.clone(),
            candidate: candidate_wrapper,
        });
    }
    match found {
        Some(m) => Ok(m),
        None => Err(format!(
            "{} no longer targets its verified boundary",
            spec.name
        )),
    }
}

fn rip_targets(instruction: &Instruction) -> Vec<u64> {
    let mut result = Vec::new();
    for operand in &instruction.operands {
        if operand.ty == OperandType::Memory && operand.rip_relative {
            result.push(
                (instruction.address + instruction.size as u64)
                    .wrapping_add(operand.value as u64),
            );
        }
    }
    result
}

fn is_register_operand(operand: &Operand, name: &str) -> bool {
    operand.ty == OperandType::Register && operand.register_name == name
}

fn jni_singleton_publication(
    image: &ElfImage,
    disassembler: &Disassembler,
    entry: u64,
) -> Result<Vec<Instruction>, String> {
    for frame in [0usize, 2] {
        let Ok(decoded) = disassembler.decode(image, entry, frame + 3, 64) else {
            continue;
        };
        if frame != 0 {
            let push = &decoded[0];
            let link = &decoded[1];
            if push.mnemonic != "push"
                || push.operands.len() != 1
                || !is_register_operand(&push.operands[0], "rbp")
                || link.mnemonic != "mov"
                || link.operands.len() != 2
                || !is_register_operand(&link.operands[0], "rbp")
                || !is_register_operand(&link.operands[1], "rsp")
            {
                continue;
            }
        }
        let load = &decoded[frame];
        let exchange = &decoded[frame + 1];
        let store = &decoded[frame + 2];
        let object = rip_targets(load);
        let slot = rip_targets(exchange);
        let stored = rip_targets(store);
        if load.mnemonic != "lea"
            || load.operands.len() != 2
            || !is_register_operand(&load.operands[0], "rax")
            || exchange.mnemonic != "xchg"
            || exchange.operands.len() != 2
            || exchange.operands[0].size != 8
            || !is_register_operand(&exchange.operands[1], "rax")
            || store.mnemonic != "mov"
            || store.operands.len() != 2
            || store.operands[0].size != 8
            || !is_register_operand(&store.operands[1], "rax")
            || object.len() != 1
            || slot.len() != 1
            || stored.len() != 1
            || object[0] != stored[0]
            || (object[0] != slot[0] + 8 && object[0] + 0x38 != slot[0])
        {
            continue;
        }
        return Ok(decoded[frame..].to_vec());
    }
    Err(format!(
        "JNI singleton initializer at {} does not publish its singleton",
        format_rva(entry)
    ))
}

fn find_jni_singleton_match(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
    candidate_entries: &[u64],
) -> Result<SignatureMatch, String> {
    match find_signature_match(reference, candidate, disassembler, spec) {
        Ok(m) => return Ok(m),
        Err(_) => {}
    }
    let reference_publication =
        jni_singleton_publication(reference, disassembler, spec.reference_rva)?;
    let mut publication_spec = SignatureSpec::new(
        "jni-singleton-publication",
        reference_publication[0].address,
        reference_publication.len(),
    );
    publication_spec.minimum_anchor_bytes = 3;
    let found = find_signature_match(
        reference,
        candidate,
        disassembler,
        &publication_spec,
    )?;
    for entry in candidate_entries {
        if let Ok(publication) =
            jni_singleton_publication(candidate, disassembler, *entry)
        {
            if publication[0].address == found.rva {
                return Ok(SignatureMatch {
                    rva: *entry,
                    reference: reference_publication,
                    candidate: publication,
                });
            }
        }
    }
    Err("JNI singleton initializer is not a leading constructor".to_string())
}

const LEADING_BEGIN: usize = 2;
const LEADING_COUNT: usize = 4;
const LEADING_WINDOW: usize = LEADING_COUNT + 2;

struct LeadingConstructors {
    reference_index: [usize; LEADING_COUNT],
    reference_end: usize,
    candidate_offset: [usize; LEADING_COUNT],
    candidate_entry: [u64; LEADING_COUNT],
    window: usize,
    jni_singleton: SignatureMatch,
}

fn match_leading_constructors(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    constructor_anchors: &Value,
    jni_spec: &SignatureSpec,
    reference_init: &[u64],
    candidate_init: &[u64],
) -> Result<LeadingConstructors, String> {
    const MOVED: &str = "constructor moved outside verified init-array boundary";
    let end = LEADING_BEGIN + LEADING_COUNT;
    if reference_init.len() < end || candidate_init.len() < end {
        return Err("init-array shape is not derivable".to_string());
    }
    let window = LEADING_WINDOW.min(candidate_init.len() - LEADING_BEGIN - 1);
    if window < LEADING_COUNT {
        return Err("init-array shape is not derivable".to_string());
    }
    let candidate_entries: Vec<u64> =
        candidate_init[LEADING_BEGIN..LEADING_BEGIN + window].to_vec();
    let Some(anchors) = constructor_anchors.as_object() else {
        return Err("constructor anchors are invalid".to_string());
    };
    if anchors.len() != LEADING_COUNT {
        return Err("constructor anchors are invalid".to_string());
    }
    let mut anchor_indexes: BTreeSet<usize> = BTreeSet::new();
    for key in anchors.keys() {
        let parsed = key.parse::<usize>();
        let index = match parsed {
            Ok(v) if v.to_string() == *key => v,
            _ => return Err(MOVED.to_string()),
        };
        if index < LEADING_BEGIN
            || index >= LEADING_BEGIN + LEADING_WINDOW
            || index >= reference_init.len()
        {
            return Err(MOVED.to_string());
        }
        anchor_indexes.insert(index);
    }
    let reference_index: [usize; LEADING_COUNT] = {
        let mut arr = [0usize; LEADING_COUNT];
        for (i, v) in anchor_indexes.iter().enumerate() {
            if i < LEADING_COUNT {
                arr[i] = *v;
            }
        }
        arr
    };
    let reference_end = reference_index[LEADING_COUNT - 1] + 1;
    if reference_init.len() <= reference_end {
        return Err("init-array shape is not derivable".to_string());
    }
    let mut result = LeadingConstructors {
        reference_index,
        reference_end,
        candidate_offset: [0; LEADING_COUNT],
        candidate_entry: [0; LEADING_COUNT],
        window,
        jni_singleton: SignatureMatch::default(),
    };
    let mut taken = vec![false; window];
    let mut found_jni = false;
    for offset in 0..LEADING_COUNT {
        let index = result.reference_index[offset];
        let reference_entry = reference_init[index];
        let name = format!("constructor-{index}");
        let anchor_value = anchors.get(&index.to_string()).cloned().unwrap_or(Value::Null);
        let anchor = parse_rva(&anchor_value, &name)?;
        if anchor != reference_entry {
            return Err(MOVED.to_string());
        }
        let match_result: SignatureMatch;
        if reference_entry == jni_spec.reference_rva {
            match_result = find_jni_singleton_match(
                reference,
                candidate,
                disassembler,
                jni_spec,
                &candidate_entries,
            )?;
            result.jni_singleton = match_result.clone();
            found_jni = true;
        } else {
            let first = disassembler.decode(reference, reference_entry, 1, 16)?;
            let spec = SignatureSpec::new(&name, reference_entry, 24);
            match_result = if first[0].mnemonic == "jmp" {
                find_constructor_boundary_match(
                    reference,
                    candidate,
                    disassembler,
                    &spec,
                    &candidate_entries,
                )?
            } else {
                find_signature_match(reference, candidate, disassembler, &spec)?
            };
        }
        let Some(candidate_offset) =
            candidate_entries.iter().position(|e| *e == match_result.rva)
        else {
            return Err(MOVED.to_string());
        };
        if taken[candidate_offset] {
            return Err(MOVED.to_string());
        }
        taken[candidate_offset] = true;
        result.candidate_offset[offset] = candidate_offset;
        result.candidate_entry[offset] = match_result.rva;
    }
    if !found_jni {
        return Err("JNI singleton initializer is not a leading constructor".to_string());
    }
    Ok(result)
}

fn direct_calls_before_return(
    image: &ElfImage,
    disassembler: &Disassembler,
    entry: u64,
) -> Result<Vec<u64>, String> {
    const MAX_INSTRUCTIONS: usize = 64;
    let mut targets: Vec<u64> = Vec::new();
    let mut address = entry;
    for count in 0..MAX_INSTRUCTIONS {
        let decoded = disassembler.decode(image, address, 1, 16)?;
        let instruction = &decoded[0];
        if instruction.returns {
            break;
        }
        if count == 0 {
            if let Ok(body) = direct_jump_target(instruction, "") {
                address = body;
                continue;
            }
        }
        if let Ok(target) = direct_call_target(instruction, "") {
            targets.push(target);
        }
        address += instruction.size as u64;
    }
    Ok(targets)
}

fn constant_operations(
    instructions: &[Instruction],
) -> BTreeMap<(String, i64), usize> {
    let mut operations: BTreeMap<(String, i64), usize> = BTreeMap::new();
    for instruction in instructions {
        if !matches!(
            instruction.mnemonic.as_str(),
            "cmp" | "and" | "shr" | "shl" | "sar"
        ) {
            continue;
        }
        if instruction.operands.len() == 2
            && instruction.operands[1].ty == OperandType::Immediate
        {
            *operations
                .entry((instruction.mnemonic.clone(), instruction.operands[1].value))
                .or_insert(0) += 1;
        }
    }
    operations
}

fn find_leading_constructor_callee(
    reference: &ElfImage,
    candidate: &ElfImage,
    disassembler: &Disassembler,
    spec: &SignatureSpec,
    reference_init: &[u64],
    leading: &LeadingConstructors,
) -> Result<SignatureMatch, String> {
    let mut scan_error = String::new();
    for offset in 0..LEADING_COUNT {
        let index = leading.reference_index[offset];
        let reference_calls = match direct_calls_before_return(
            reference,
            disassembler,
            reference_init[index],
        ) {
            Ok(c) => c,
            Err(e) => {
                if scan_error.is_empty() {
                    scan_error = format!(
                        "reference constructor {index} does not decode: {e}"
                    );
                }
                continue;
            }
        };
        let Some(called_position) =
            reference_calls.iter().position(|t| *t == spec.reference_rva)
        else {
            continue;
        };
        let candidate_calls = direct_calls_before_return(
            candidate,
            disassembler,
            leading.candidate_entry[offset],
        )
        .map_err(|e| {
            format!(
                "signature {} caller does not decode in the candidate: {e}",
                spec.name
            )
        })?;
        if candidate_calls.len() != reference_calls.len() {
            return Err(format!(
                "signature {} caller made a different number of calls",
                spec.name
            ));
        }
        let rva = candidate_calls[called_position];
        let reference_code = disassembler.decode(
            reference,
            spec.reference_rva,
            spec.instruction_count,
            4096,
        )?;
        let candidate_code =
            disassembler.decode(candidate, rva, spec.instruction_count, 4096)?;
        let candidate_reach = disassembler.decode(
            candidate,
            rva,
            spec.instruction_count + 16,
            4096,
        )?;
        let mut missing = constant_operations(&reference_code);
        let has_constants = !missing.is_empty();
        for (operation, count) in constant_operations(&candidate_reach) {
            if let Some(present) = missing.get_mut(&operation) {
                *present = present.saturating_sub(count);
                if *present == 0 {
                    missing.remove(&operation);
                }
            }
        }
        if !has_constants || !missing.is_empty() {
            return Err(format!(
                "signature {} caller's call does not keep the wrapper's constants",
                spec.name
            ));
        }
        return Ok(SignatureMatch {
            rva,
            reference: reference_code,
            candidate: candidate_code,
        });
    }
    let mut error = format!(
        "signature {} is not called by a leading constructor",
        spec.name
    );
    if !scan_error.is_empty() {
        error.push_str(&format!(" ({scan_error})"));
    }
    Err(error)
}

fn mapped_rip_target(
    matched: &SignatureMatch,
    reference_target: u64,
    description: &str,
) -> Result<u64, String> {
    let mut candidates: BTreeSet<u64> = BTreeSet::new();
    for (reference_insn, candidate_insn) in
        matched.reference.iter().zip(matched.candidate.iter())
    {
        let reference_targets = rip_targets(reference_insn);
        let candidate_targets = rip_targets(candidate_insn);
        if reference_targets.len() != candidate_targets.len() {
            return Err(format!(
                "{description} RIP-relative operand count changed"
            ));
        }
        for (r_target, c_target) in
            reference_targets.iter().zip(candidate_targets.iter())
        {
            if *r_target == reference_target {
                candidates.insert(*c_target);
            }
        }
    }
    if candidates.len() != 1 {
        return Err(format!("{description} has no unique mapped RIP target"));
    }
    Ok(*candidates.iter().next().unwrap())
}

fn derive_registry_slot(
    image: &ElfImage,
    disassembler: &Disassembler,
    initializer: u64,
) -> Result<u64, String> {
    let instructions = disassembler.decode(
        image,
        initializer,
        256,
        REGISTRY_INITIALIZER_MAX_BYTES,
    )?;
    let mut stores: Vec<u64> = Vec::new();
    let mut found_return = false;
    for instruction in &instructions {
        if instruction.mnemonic == "mov"
            && instruction.operands.len() == 2
            && instruction.operands[0].ty == OperandType::Memory
            && instruction.operands[0].rip_relative
            && instruction.operands[0].size == 8
            && instruction.operands[1].ty == OperandType::Register
            && instruction.operands[1].register_name == "rbx"
        {
            stores.push(
                (instruction.address + instruction.size as u64)
                    .wrapping_add(instruction.operands[0].value as u64),
            );
        }
        if instruction.returns {
            found_return = true;
            break;
        }
    }
    if !found_return || stores.len() != 1 || stores[0] % 8 != 0 {
        return Err(
            "pre-JNI registry initializer does not publish one slot".to_string()
        );
    }
    image.require_writable(stores[0], 8)?;
    Ok(stores[0])
}

fn remap_constructor_ranges(
    ranges: &Value,
    leading: &LeadingConstructors,
    reference_count: usize,
    candidate_count: usize,
) -> Result<Value, String> {
    let Some(ranges) = ranges.as_array() else {
        return Err("constructor ranges are missing".to_string());
    };
    if ranges.is_empty() {
        return Err("constructor ranges are missing".to_string());
    }
    let leading_end = leading.reference_end;
    let candidate_leading_end = LEADING_BEGIN + leading.window;
    let mut runs = vec![true; leading.window];
    for offset in leading.candidate_offset {
        runs[offset] = false;
    }
    let fit_error = || "constructor range cannot fit candidate init-array".to_string();
    let mut previous_end = 0usize;
    let mut tail_begin = usize::MAX;
    let mut tail_end = 0usize;
    for range in ranges {
        let valid = range.is_object()
            && has_key(range, "begin")
            && has_key(range, "end_exclusive")
            && range["begin"].is_u64()
            && range["end_exclusive"].is_u64();
        if !valid {
            return Err("constructor range is invalid".to_string());
        }
        let begin = range["begin"].as_u64().unwrap() as usize;
        let end = range["end_exclusive"].as_u64().unwrap() as usize;
        if begin >= end
            || begin < previous_end
            || end > reference_count
            || begin < LEADING_BEGIN
        {
            return Err(fit_error());
        }
        for offset in 0..LEADING_COUNT {
            let index = leading.reference_index[offset];
            if index >= begin && index < end {
                runs[leading.candidate_offset[offset]] = true;
            }
        }
        previous_end = end;
        tail_begin = begin;
        tail_end = end;
    }
    if tail_begin > leading_end
        || tail_end != reference_count
        || reference_count <= leading_end
        || candidate_count <= candidate_leading_end
    {
        return Err(fit_error());
    }
    let mut result: Vec<Value> = Vec::new();
    let mut run_begin = usize::MAX;
    for offset in 0..leading.window {
        let index = LEADING_BEGIN + offset;
        if runs[offset] {
            if run_begin == usize::MAX {
                run_begin = index;
            }
        } else if run_begin != usize::MAX {
            result.push(json!({"begin": run_begin, "end_exclusive": index}));
            run_begin = usize::MAX;
        }
    }
    result.push(json!({
        "begin": if run_begin == usize::MAX { candidate_leading_end } else { run_begin },
        "end_exclusive": candidate_count,
    }));
    Ok(Value::Array(result))
}

// ------------------------------------------------------------- documents --

fn signature_specs(sidecar: &Value) -> Result<Vec<SignatureSpec>, String> {
    let profile = &sidecar["profile"];
    let anchors = &sidecar["derivation_anchors"];
    let shape_ok = profile.is_object()
        && anchors.is_object()
        && profile
            .get("bridge_entries")
            .map(|v| v.is_array())
            .unwrap_or(false)
        && profile
            .get("data_seeds")
            .map(|v| v.is_object())
            .unwrap_or(false)
        && profile
            .get("native_pre_jni_bootstrap")
            .map(|v| v.is_object())
            .unwrap_or(false)
        && anchors
            .get("constructor_rvas")
            .map(|v| v.is_object())
            .unwrap_or(false);
    if !shape_ok {
        return Err("reference HostAbi sidecar shape is incomplete".to_string());
    }
    let mut bridges: BTreeMap<String, u64> = BTreeMap::new();
    for entry in profile["bridge_entries"].as_array().unwrap() {
        if !entry.is_object()
            || !has_key(entry, "label")
            || !entry["label"].is_string()
            || !has_key(entry, "rva")
        {
            return Err("reference HostAbi bridge is incomplete".to_string());
        }
        let label = entry["label"].as_str().unwrap().to_string();
        let rva = parse_rva(&entry["rva"], "reference bridge")?;
        if bridges.insert(label, rva).is_some() {
            return Err("reference HostAbi bridge is duplicated".to_string());
        }
    }
    let bridge = |label: &str| -> Result<u64, String> {
        bridges
            .get(label)
            .copied()
            .ok_or_else(|| format!("reference HostAbi bridge is missing: {label}"))
    };
    let seeds = &profile["data_seeds"];
    let bootstrap = &profile["native_pre_jni_bootstrap"];
    let mut result: Vec<SignatureSpec> = Vec::new();
    for (label, count) in [
        ("small-allocate", 24usize),
        ("usable-size", 18),
        ("reallocate", 24),
        ("allocate", 24),
        ("aligned-allocate-direct", 24),
        ("free", 24),
    ] {
        result.push(SignatureSpec::new(label, bridge(label)?, count));
    }
    let mut add = |name: &str,
                   encoded: &Value,
                   count: usize,
                   registry: bool,
                   minimum: usize|
     -> Result<(), String> {
        let rva = parse_rva(encoded, name)?;
        let mut spec = SignatureSpec::new(name, rva, count);
        spec.registry_size_may_change = registry;
        spec.minimum_anchor_bytes = minimum;
        result.push(spec);
        Ok(())
    };
    add(
        "arena-initializer",
        &seeds["arena_initializer"],
        24,
        false,
        6,
    )?;
    add(
        "allocator-thread-initializer",
        &seeds["allocator_thread_initializer"],
        19,
        false,
        6,
    )?;
    add(
        "registry-initializer",
        &bootstrap["registry_initializer"],
        20,
        true,
        6,
    )?;
    add(
        "allocator-object-initializer",
        &anchors["allocator_object_initializer_rva"],
        19,
        false,
        6,
    )?;
    add(
        "empty-string-initializer",
        &anchors["empty_string_initializer_rva"],
        23,
        false,
        6,
    )?;
    add(
        "jni-singleton-initializer",
        &anchors["jni_singleton_initializer_rva"],
        11,
        false,
        6,
    )?;
    Ok(result)
}

fn validate_reference_identity(
    sidecar: &Value,
    reference: &ElfImage,
) -> Result<(), String> {
    let identity_error = || "reference ELF bytes do not match exact HostAbi sidecar".to_string();
    if !json_int_is_one(sidecar, "schema_version")
        || json_string(sidecar, "elf_build_id") != reference.build_id
        || json_string(sidecar, "payload_sha256") != reference.sha256
        || !sidecar.get("profile").map(|p| p.is_object()).unwrap_or(false)
        || json_string(&sidecar["profile"], "elf_build_id") != reference.build_id
        || !sidecar
            .get("derivation_anchors")
            .map(|p| p.is_object())
            .unwrap_or(false)
        || !json_int_is_one(&sidecar["derivation_anchors"], "signature_version")
    {
        return Err(identity_error());
    }
    let payload_id = json_string(sidecar, "payload_id");
    if payload_id.is_empty()
        || json_string(sidecar, "payload_path") != format!("payloads/{payload_id}")
        || payload_id.len() <= 41
        || &payload_id[payload_id.len() - 40..] != reference.build_id
    {
        return Err(
            "reference HostAbi sidecar payload identity is inconsistent".to_string()
        );
    }
    Ok(())
}

fn load_candidate_metadata(
    root: &Path,
    candidate: &ElfImage,
    guest_abi: &str,
) -> Result<Value, String> {
    let metadata = read_json(&root.join("roblox_payload.json"))?;
    let version_name = json_string(&metadata, "version_name");
    let version_code = json_u64(&metadata, "version_code", 0);
    let hashes = metadata.get("sha256");
    let ok = json_int_is_one(&metadata, "schema_version")
        && json_string(&metadata, "package") == "com.roblox.client"
        && json_string(&metadata, "abi") == guest_abi
        && !version_name.is_empty()
        && version_code != 0
        && json_string(&metadata, "elf_build_id") == candidate.build_id
        && hashes.map(|h| h.is_object()).unwrap_or(false)
        && json_string(hashes.unwrap(), "libroblox") == candidate.sha256;
    if !ok {
        return Err("payload metadata does not match candidate ELF bytes".to_string());
    }
    let payload_id = format!("{}-{}", version_code, candidate.build_id);
    if root.file_name().map(|n| n.to_string_lossy().to_string()) != Some(payload_id) {
        return Err(
            "candidate ELF parent is not the canonical payload ID".to_string()
        );
    }
    Ok(metadata)
}

fn derive_documents(
    reference: &ElfImage,
    candidate: &ElfImage,
    sidecar: &Value,
    metadata: &Value,
    runtime_source: &RuntimeCompatibilityAnchors,
) -> Result<(Value, Value), String> {
    if reference.build_id == candidate.build_id
        || reference.sha256 == candidate.sha256
    {
        return Err("reference and candidate are the same Roblox build".to_string());
    }
    validate_reference_identity(sidecar, reference)?;
    reference.validate_toolchain()?;
    candidate.validate_toolchain()?;
    candidate.has_required_exports()?;
    let disassembler = Disassembler::open()?;
    let specs = signature_specs(sidecar)?;
    let reference_profile = &sidecar["profile"];
    let reference_init = reference.init_array()?;
    let candidate_init = candidate.init_array()?;
    let reference_count = positive_size(
        &reference_profile["init_array_count"],
        "reference init-array count",
    )?;
    if reference_init.len() != reference_count || candidate_init.len() < 8 {
        return Err("init-array shape is not derivable".to_string());
    }
    let mut matches: BTreeMap<String, SignatureMatch> = BTreeMap::new();
    let mut allocate_matches: Vec<SignatureMatch> = Vec::new();
    let mut called_by_leading: Vec<SignatureSpec> = Vec::new();
    let mut leading: Option<LeadingConstructors> = None;
    for spec in &specs {
        if spec.name == "jni-singleton-initializer" {
            let matched = match_leading_constructors(
                reference,
                candidate,
                &disassembler,
                &sidecar["derivation_anchors"]["constructor_rvas"],
                spec,
                &reference_init,
                &candidate_init,
            )?;
            matches.insert(spec.name.clone(), matched.jni_singleton.clone());
            leading = Some(matched);
            continue;
        }
        if spec.name == "allocate" {
            allocate_matches = find_signature_matches(
                reference,
                candidate,
                &disassembler,
                spec,
                true,
            )?;
            continue;
        }
        let outcome: Result<SignatureMatch, String> = if spec.name == "registry-initializer"
        {
            find_registry_signature_match(reference, candidate, &disassembler, spec)
        } else {
            find_signature_match(reference, candidate, &disassembler, spec)
        };
        let matched = match outcome {
            Ok(m) => m,
            Err(e) => {
                if (spec.name == "small-allocate" || spec.name == "free")
                    && e == format!(
                        "signature {} matched 0 candidate locations",
                        spec.name
                    )
                {
                    called_by_leading.push(spec.clone());
                    continue;
                }
                return Err(e);
            }
        };
        matches.insert(spec.name.clone(), matched);
    }
    for spec in &called_by_leading {
        let matched = find_leading_constructor_callee(
            reference,
            candidate,
            &disassembler,
            spec,
            &reference_init,
            leading.as_ref().unwrap(),
        )?;
        matches.insert(spec.name.clone(), matched);
    }
    let registry_match = matches.get("registry-initializer").unwrap();
    if allocate_matches.is_empty()
        || registry_match.reference.len() <= 9
        || registry_match.candidate.len() <= 9
    {
        return Err("allocator signatures are incomplete".to_string());
    }
    let reference_allocate = direct_call_target(
        &registry_match.reference[9],
        "reference registry allocator call",
    )?;
    if reference_allocate != allocate_matches[0].reference[0].address {
        return Err(
            "reference registry initializer does not call its allocator bridge"
                .to_string(),
        );
    }
    let candidate_allocate = direct_call_target(
        &registry_match.candidate[9],
        "candidate registry allocator call",
    )?;
    let selected: Vec<&SignatureMatch> = allocate_matches
        .iter()
        .filter(|m| m.rva == candidate_allocate)
        .collect();
    if selected.len() != 1 {
        return Err(
            "signature allocate candidates do not identify exactly one registry allocator call"
                .to_string(),
        );
    }
    matches.insert("allocate".to_string(), selected[0].clone());
    let singleton = matches["jni-singleton-initializer"].clone();

    let mut candidate_bridges: Vec<Value> = Vec::new();
    let mut bridge_rvas: BTreeMap<String, u64> = BTreeMap::new();
    for entry in reference_profile["bridge_entries"].as_array().unwrap() {
        let label = json_string(entry, "label");
        let rva = matches.get(&label).map(|m| m.rva).unwrap_or(0);
        candidate_bridges.push(json!({
            "rva": format_rva(rva),
            "kind": json_string(entry, "kind"),
            "label": label,
        }));
        bridge_rvas.insert(label, rva);
    }

    let seeds = &reference_profile["data_seeds"];
    let mapped = |match_name: &str,
                  field: &str|
     -> Result<u64, String> {
        let old_target = profile_rva(seeds, field)?;
        mapped_rip_target(&matches[match_name], old_target, field)
    };
    let allocator_slot = mapped("allocator-object-initializer", "allocator_object_slot")?;
    let empty_slot = mapped("empty-string-initializer", "empty_string_slot")?;
    let jni_slot = mapped("jni-singleton-initializer", "jni_singleton_slot")?;
    let arena_guard = mapped("arena-initializer", "arena_guard_slot")?;
    let arena_table = mapped("usable-size", "arena_table_slot")?;
    for slot in [allocator_slot, empty_slot, jni_slot, arena_guard, arena_table] {
        candidate.require_writable(slot, 8)?;
    }

    let old_bootstrap = &reference_profile["native_pre_jni_bootstrap"];
    let old_registry_initializer =
        profile_rva(old_bootstrap, "registry_initializer")?;
    let old_registry_slot = profile_rva(old_bootstrap, "registry_slot")?;
    let verified_old_slot =
        derive_registry_slot(reference, &disassembler, old_registry_initializer)?;
    if verified_old_slot != old_registry_slot {
        return Err("reference registry slot does not match ELF".to_string());
    }
    let registry_initializer = matches["registry-initializer"].rva;
    let registry_slot =
        derive_registry_slot(candidate, &disassembler, registry_initializer)?;
    let registry_call = &matches["registry-initializer"].candidate[9];
    if registry_call.operands.len() != 1
        || registry_call.operands[0].ty != OperandType::Immediate
        || registry_call.operands[0].value as u64 != bridge_rvas["allocate"]
    {
        return Err("registry initializer no longer calls native allocator".to_string());
    }

    let leading = leading.as_ref().unwrap();
    let constructor_ranges = remap_constructor_ranges(
        &reference_profile["constructor_run_ranges"],
        leading,
        reference_count,
        candidate_init.len(),
    )?;
    let native_ranges = remap_constructor_ranges(
        &reference_profile["native_mimalloc_constructor_run_ranges"],
        leading,
        reference_count,
        candidate_init.len(),
    )?;
    let reference_thread_boundary = json_u64(
        reference_profile,
        "native_mimalloc_thread_initializer_after_constructor",
        usize::MAX as u64,
    ) as usize;
    let boundary_position = leading
        .reference_index
        .iter()
        .position(|i| *i == reference_thread_boundary)
        .ok_or_else(|| {
            "native allocator TLS boundary is no longer verified".to_string()
        })?;
    let thread_boundary =
        LEADING_BEGIN + leading.candidate_offset[boundary_position];
    let singleton_bytes = positive_size(
        &seeds["jni_singleton_bytes"],
        "JNI singleton size",
    )?;
    let arena_slots =
        positive_size(&seeds["arena_table_slot_count"], "arena table slot count")?;
    let init_section = candidate
        .find_section(".init_array")
        .ok_or_else(|| "candidate init-array section is unavailable".to_string())?;

    let profile = json!({
        "elf_build_id": candidate.build_id,
        "bridge_entries": candidate_bridges,
        "data_seeds": {
            "allocator_object_slot": format_rva(allocator_slot),
            "empty_string_slot": format_rva(empty_slot),
            "jni_singleton_slot": format_rva(jni_slot),
            "jni_singleton_bytes": singleton_bytes,
            "arena_initializer": format_rva(matches["arena-initializer"].rva),
            "allocator_thread_initializer": format_rva(matches["allocator-thread-initializer"].rva),
            "arena_guard_slot": format_rva(arena_guard),
            "arena_table_slot": format_rva(arena_table),
            "arena_table_slot_count": arena_slots,
        },
        "native_allocator": {
            "allocate": format_rva(bridge_rvas["allocate"]),
            "deallocate": format_rva(bridge_rvas["free"]),
        },
        "init_array_offset": format_rva(init_section.address),
        "init_array_count": candidate_init.len(),
        "constructor_run_ranges": constructor_ranges,
        "native_mimalloc_constructor_run_ranges": native_ranges,
        "native_mimalloc_thread_initializer_after_constructor": thread_boundary,
        "native_pre_jni_bootstrap": {
            "registry_initializer": format_rva(registry_initializer),
            "registry_slot": format_rva(registry_slot),
        },
        "default_allocator_strategy": "native_mimalloc",
    });
    let mut anchors = json!({
        "signature_version": 1,
        "allocator_object_initializer_rva": format_rva(matches["allocator-object-initializer"].rva),
        "empty_string_initializer_rva": format_rva(matches["empty-string-initializer"].rva),
        "jni_singleton_initializer_rva": format_rva(singleton.rva),
    });
    let mut constructor_anchors = Map::new();
    for offset in 0..LEADING_COUNT {
        constructor_anchors.insert(
            (LEADING_BEGIN + leading.candidate_offset[offset]).to_string(),
            Value::String(format_rva(leading.candidate_entry[offset])),
        );
    }
    anchors["constructor_rvas"] = Value::Object(constructor_anchors);
    let version_code = json_u64(metadata, "version_code", 0);
    let payload_id = format!("{}-{}", version_code, candidate.build_id);
    let runtime_compatibility = derive_runtime_compatibility(
        reference,
        candidate,
        &disassembler,
        runtime_source,
    )?;
    let derived = json!({
        "schema_version": 1,
        "elf_build_id": candidate.build_id,
        "payload_sha256": candidate.sha256,
        "payload_id": payload_id,
        "payload_path": format!("payloads/{payload_id}"),
        "reference": {
            "elf_build_id": reference.build_id,
            "payload_sha256": reference.sha256,
        },
        "profile": profile,
        "derivation_anchors": anchors,
    });
    let mut compatibility_profile = json!({
        "version_name": metadata["version_name"].clone(),
        "version_code": version_code,
        "elf_build_id": candidate.build_id,
        "status": "experimental",
        "default_allowed": true,
        "allow_legacy_binary_patches": false,
        "allow_host_abi_bridges": true,
        "allow_host_constructor_replay": true,
        "reason": "Machine-derived exact-Build-ID profile for isolated probation only; normal activation requires two successful no-recovery Tier C canaries.",
    });
    if let Value::Object(extra) = runtime_compatibility {
        for (field, value) in extra {
            compatibility_profile[field] = value;
        }
    }
    let compatibility = json!({
        "schema_version": 1,
        "profiles": [compatibility_profile],
    });
    Ok((derived, compatibility))
}

fn add_fallback_fmod_bridge(
    library: &Path,
    manifests: &[PathBuf],
    candidate: &ElfImage,
    compatibility: &mut Value,
    guest_machine: u16,
) {
    let Ok(fallback) = ElfImage::open(library.to_path_buf(), guest_machine) else {
        return;
    };
    if fallback.build_id == candidate.build_id
        || fallback.validate_toolchain().is_err()
    {
        return;
    }
    let Ok(anchors) =
        load_runtime_compatibility_anchors(manifests, &fallback.build_id)
    else {
        return;
    };
    if anchors.fmod.is_none() {
        return;
    }
    let Ok(disassembler) = Disassembler::open() else {
        return;
    };
    let source = RuntimeCompatibilityAnchors {
        fullscreen_setter: None,
        fmod: anchors.fmod.clone(),
    };
    let Ok(derived) = derive_runtime_compatibility(
        &fallback,
        candidate,
        &disassembler,
        &source,
    ) else {
        return;
    };
    if let Some(bridge) = derived.get("fmod_output_device_bridge") {
        compatibility["profiles"][0]["fmod_output_device_bridge"] = bridge.clone();
    }
}

// ------------------------------------------------------------------- API --

#[derive(Clone, Debug, Default)]
pub struct HostAbiDerivationOutcome {
    pub profile: String,
    pub compatibility_manifest: String,
    pub error: String,
}

#[derive(Clone, Debug, Default)]
pub struct HostAbiSidecarIdentityOutcome {
    pub elf_build_id: String,
    pub payload_id: String,
    pub error: String,
}

pub fn read_host_abi_sidecar_identity(sidecar: &Path) -> HostAbiSidecarIdentityOutcome {
    let mut result = HostAbiSidecarIdentityOutcome::default();
    let document = match read_json(sidecar) {
        Ok(d) => d,
        Err(e) => {
            result.error = e;
            return result;
        }
    };
    if !json_int_is_one(&document, "schema_version") {
        result.error = format!(
            "HostAbi sidecar has an unsupported schema: {}",
            sidecar.display()
        );
        return result;
    }
    let build_id: String = json_string(&document, "elf_build_id")
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let payload_id = json_string(&document, "payload_id");
    if build_id.len() != 40
        || payload_id.len() <= 41
        || &payload_id[payload_id.len() - 40..] != build_id
        || json_string(&document, "payload_path") != format!("payloads/{payload_id}")
    {
        result.error = format!(
            "HostAbi sidecar identity is inconsistent: {}",
            sidecar.display()
        );
        return result;
    }
    result.elf_build_id = build_id;
    result.payload_id = payload_id;
    result
}

pub fn derive_host_abi_profile(
    reference_library: &Path,
    reference_profile: &Path,
    reference_compatibility_manifests: &[PathBuf],
    runtime_fallback_library: &Path,
    candidate_payload_directory: &Path,
    output_directory: &Path,
    guest_machine: u16,
    guest_abi: &str,
) -> HostAbiDerivationOutcome {
    let mut result = HostAbiDerivationOutcome::default();
    let fail = |result: &mut HostAbiDerivationOutcome, error: String| {
        result.error = error;
        result.clone()
    };
    if std::fs::create_dir_all(output_directory).is_err()
        || std::fs::read_dir(output_directory)
            .map(|mut d| d.next().is_some())
            .unwrap_or(true)
    {
        return fail(
            &mut result,
            "HostAbi derivation output directory must be empty".to_string(),
        );
    }
    let reference = match ElfImage::open(reference_library.to_path_buf(), guest_machine) {
        Ok(i) => i,
        Err(e) => return fail(&mut result, e),
    };
    let candidate = match ElfImage::open(
        candidate_payload_directory.join("libroblox.so"),
        guest_machine,
    ) {
        Ok(i) => i,
        Err(e) => return fail(&mut result, e),
    };
    let sidecar = match read_json(reference_profile) {
        Ok(d) => d,
        Err(e) => return fail(&mut result, e),
    };
    let metadata = match load_candidate_metadata(
        candidate_payload_directory,
        &candidate,
        guest_abi,
    ) {
        Ok(m) => m,
        Err(e) => return fail(&mut result, e),
    };
    let runtime_source = match load_runtime_compatibility_anchors(
        reference_compatibility_manifests,
        &reference.build_id,
    ) {
        Ok(a) => a,
        Err(e) => return fail(&mut result, e),
    };
    let (profile_doc, mut compatibility_doc) = match derive_documents(
        &reference,
        &candidate,
        &sidecar,
        &metadata,
        &runtime_source,
    ) {
        Ok(d) => d,
        Err(e) => return fail(&mut result, e),
    };
    // Without it the build loses the output device menu and plays sound only
    // through the fallback path, so probation must not pass it.
    let has_bridge = compatibility_doc["profiles"][0]
        .as_object()
        .map(|p| p.contains_key("fmod_output_device_bridge"))
        .unwrap_or(false);
    if runtime_source.fmod.is_some() && !has_bridge {
        return fail(
            &mut result,
            "the FMOD output-device bridge could not be derived".to_string(),
        );
    }
    let mut compatibility_doc = compatibility_doc;
    if runtime_source.fmod.is_none() && !runtime_fallback_library.as_os_str().is_empty() {
        add_fallback_fmod_bridge(
            runtime_fallback_library,
            reference_compatibility_manifests,
            &candidate,
            &mut compatibility_doc,
            guest_machine,
        );
    }
    result.profile = output_directory
        .join("host_abi_profile.json")
        .display()
        .to_string();
    result.compatibility_manifest = output_directory
        .join("compatibility.json")
        .display()
        .to_string();
    let mut profile_text =
        serde_json::to_string_pretty(&profile_doc).unwrap_or_default();
    profile_text.push('\n');
    let mut compatibility_text =
        serde_json::to_string_pretty(&compatibility_doc).unwrap_or_default();
    compatibility_text.push('\n');
    if let Err(e) =
        write_private(Path::new(&result.profile), profile_text.as_bytes())
    {
        result.error = e;
        return result;
    }
    if let Err(e) =
        write_private(Path::new(&result.compatibility_manifest), compatibility_text.as_bytes())
    {
        result.error = e;
        return result;
    }
    result
}

// ------------------------------------------------------------------- FFI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_had_derive(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let get_path = |k: &str| PathBuf::from(json_string(&input, k));
    let manifests: Vec<PathBuf> = input
        .get("reference_compatibility_manifests")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(PathBuf::from))
                .collect()
        })
        .unwrap_or_default();
    let outcome = derive_host_abi_profile(
        &get_path("reference_library"),
        &get_path("reference_profile"),
        &manifests,
        &get_path("runtime_fallback_library"),
        &get_path("candidate_payload_directory"),
        &get_path("output_directory"),
        json_u64(&input, "guest_machine", 62) as u16,
        &json_string(&input, "guest_abi"),
    );
    let doc = json!({
        "error": outcome.error,
        "profile": outcome.profile,
        "compatibility_manifest": outcome.compatibility_manifest,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_had_read_identity(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let outcome =
        read_host_abi_sidecar_identity(Path::new(&json_string(&input, "sidecar")));
    let doc = json!({
        "error": outcome.error,
        "elf_build_id": outcome.elf_build_id,
        "payload_id": outcome.payload_id,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_had_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleb(mut value: i64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (value as u8) & 0x7f;
            value >>= 7;
            let sign_bit = byte & 0x40 != 0;
            if (value == 0 && !sign_bit) || (value == -1 && sign_bit) {
                out.push(byte);
                break;
            }
            byte |= 0x80;
            out.push(byte);
        }
        out
    }

    fn aps2(relocs: &[(u64, u64, u64)]) -> Vec<u8> {
        let mut out = b"APS2".to_vec();
        out.extend(sleb(relocs.len() as i64));
        out.extend(sleb(relocs.first().map(|r| r.0 as i64).unwrap_or(0)));
        let mut prev_offset = relocs.first().map(|r| r.0 as i64).unwrap_or(0);
        let mut prev_addend: i64 = 0;
        for (offset, info, addend) in relocs {
            out.extend(sleb(1));
            out.extend(sleb(8)); // GROUP_HAS_ADDEND only
            out.extend(sleb(*offset as i64 - prev_offset));
            out.extend(sleb(*info as i64));
            out.extend(sleb(*addend as i64 - prev_addend));
            prev_offset = *offset as i64;
            prev_addend = *addend as i64;
        }
        out
    }

    struct ElfOptions {
        machine: u16,
        exports: Vec<String>,
        build_id_byte: u8,
        markers: bool,
        code: Vec<u8>,
        init_entries: Vec<u64>,
    }

    const TEXT_VADDR: u64 = 0x10000;
    const TEXT_OFFSET: u64 = 0x1000;
    const INIT_VADDR: u64 = 0x20000;
    const INIT_OFFSET: u64 = 0x2000;

    fn build_elf(opts: &ElfOptions) -> Vec<u8> {
        let mut dynstr: Vec<u8> = vec![0];
        let mut name_offsets: Vec<u32> = Vec::new();
        for name in &opts.exports {
            name_offsets.push(dynstr.len() as u32);
            dynstr.extend_from_slice(name.as_bytes());
            dynstr.push(0);
        }
        let mut dynsym: Vec<u8> = vec![0u8; 24];
        for off in &name_offsets {
            let mut sym = vec![0u8; 24];
            sym[0..4].copy_from_slice(&off.to_le_bytes());
            sym[4] = 0x12; // GLOBAL FUNC
            sym[6..8].copy_from_slice(&1u16.to_le_bytes());
            dynsym.extend_from_slice(&sym);
        }
        let mut note = Vec::new();
        note.extend_from_slice(&4u32.to_le_bytes());
        note.extend_from_slice(&20u32.to_le_bytes());
        note.extend_from_slice(&3u32.to_le_bytes());
        note.extend_from_slice(b"GNU\0");
        note.extend_from_slice(&[opts.build_id_byte; 20]);
        let comment: &[u8] = if opts.markers {
            b"Android (13624864, +pgo, +bolt, +lto, +mlgo, based on r530567e) clang version 19.0.1\0Linker: LLD 19.0.1\0"
        } else {
            b"GCC: (GNU) 13.0\0"
        };
        let relocs: Vec<(u64, u64, u64)> = opts
            .init_entries
            .iter()
            .enumerate()
            .map(|(i, entry)| (INIT_VADDR + i as u64 * 8, 8, *entry))
            .collect();
        let rela = aps2(&relocs);
        let mut init_bytes: Vec<u8> = Vec::new();
        for entry in &opts.init_entries {
            init_bytes.extend_from_slice(&entry.to_le_bytes());
        }
        let shstrtab =
            b"\0.text\0.init_array\0.rela.dyn\0.dynsym\0.dynstr\0.note.gnu.build-id\0.comment\0.shstrtab\0";
        let name_at = |needle: &str| -> u32 {
            shstrtab
                .windows(needle.len())
                .position(|w| w == needle.as_bytes())
                .unwrap() as u32
        };
        // Layout: ehdr+phdrs at 0, .text @TEXT_OFFSET, init @INIT_OFFSET,
        // rela @0x2100, dynsym @0x2200, dynstr @0x2300, note @0x2600,
        // comment @0x2700, shstrtab @0x2800, shdrs @0x2900.
        let ehsize = 64usize;
        let phnum = 2usize;
        let phentsize = 56usize;
        let text_off = TEXT_OFFSET as usize;
        let header_end = ehsize + phnum * phentsize;
        assert!(header_end <= text_off);
        let mut out = vec![0u8; 0x3000];
        out[0..4].copy_from_slice(b"\x7fELF");
        out[4] = 2;
        out[5] = 1;
        out[6] = 1;
        out[16..18].copy_from_slice(&3u16.to_le_bytes());
        out[18..20].copy_from_slice(&opts.machine.to_le_bytes());
        out[20..24].copy_from_slice(&1u32.to_le_bytes());
        out[32..40].copy_from_slice(&(ehsize as u64).to_le_bytes());
        let shoff = 0x2900u64;
        out[40..48].copy_from_slice(&shoff.to_le_bytes());
        out[52..54].copy_from_slice(&64u16.to_le_bytes());
        out[54..56].copy_from_slice(&(phentsize as u16).to_le_bytes());
        out[56..58].copy_from_slice(&(phnum as u16).to_le_bytes());
        out[58..60].copy_from_slice(&64u16.to_le_bytes());
        out[60..62].copy_from_slice(&9u16.to_le_bytes());
        out[62..64].copy_from_slice(&8u16.to_le_bytes());
        let mut ph = |index: usize, ty: u32, flags: u32, offset: u64, vaddr: u64, filesz: u64, memsz: u64| {
            let base = ehsize + index * phentsize;
            out[base..base + 4].copy_from_slice(&ty.to_le_bytes());
            out[base + 4..base + 8].copy_from_slice(&flags.to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&offset.to_le_bytes());
            out[base + 16..base + 24].copy_from_slice(&vaddr.to_le_bytes());
            out[base + 24..base + 32].copy_from_slice(&vaddr.to_le_bytes());
            out[base + 32..base + 40].copy_from_slice(&filesz.to_le_bytes());
            out[base + 40..base + 48].copy_from_slice(&memsz.to_le_bytes());
        };
        // RX LOAD covering .text; RW LOAD covering .init_array.
        ph(0, 1, 5, TEXT_OFFSET, TEXT_VADDR, opts.code.len() as u64, opts.code.len() as u64);
        ph(1, 1, 6, INIT_OFFSET, INIT_VADDR, 0x800, 0x800);
        out[text_off..text_off + opts.code.len()].copy_from_slice(&opts.code);
        out[INIT_OFFSET as usize..INIT_OFFSET as usize + init_bytes.len()]
            .copy_from_slice(&init_bytes);
        out[0x2100..0x2100 + rela.len()].copy_from_slice(&rela);
        out[0x2200..0x2200 + dynsym.len()].copy_from_slice(&dynsym);
        out[0x2300..0x2300 + dynstr.len()].copy_from_slice(&dynstr);
        out[0x2600..0x2600 + note.len()].copy_from_slice(&note);
        out[0x2700..0x2700 + comment.len()].copy_from_slice(comment);
        out[0x2800..0x2800 + shstrtab.len()].copy_from_slice(shstrtab);
        let mut sh = |index: usize,
                  name: u32,
                  ty: u32,
                  flags: u64,
                  addr: u64,
                  offset: u64,
                  size: u64,
                  link: u32,
                  entsize: u64| {
            let base = shoff as usize + index * 64;
            out[base..base + 4].copy_from_slice(&name.to_le_bytes());
            out[base + 4..base + 8].copy_from_slice(&ty.to_le_bytes());
            out[base + 8..base + 16].copy_from_slice(&flags.to_le_bytes());
            out[base + 16..base + 24].copy_from_slice(&addr.to_le_bytes());
            out[base + 24..base + 32].copy_from_slice(&offset.to_le_bytes());
            out[base + 32..base + 40].copy_from_slice(&size.to_le_bytes());
            out[base + 40..base + 44].copy_from_slice(&link.to_le_bytes());
            out[base + 56..base + 64].copy_from_slice(&entsize.to_le_bytes());
        };
        sh(0, 0, 0, 0, 0, 0, 0, 0, 0);
        sh(1, name_at(".text"), 1, 6, TEXT_VADDR, TEXT_OFFSET, opts.code.len() as u64, 0, 0);
        sh(2, name_at(".init_array"), 14, 3, INIT_VADDR, INIT_OFFSET, init_bytes.len() as u64, 0, 8);
        sh(3, name_at(".rela.dyn"), 0x60000002, 0, 0, 0x2100, rela.len() as u64, 0, 0);
        sh(4, name_at(".dynsym"), 11, 0, 0, 0x2200, dynsym.len() as u64, 5, 24);
        sh(5, name_at(".dynstr"), 3, 0, 0, 0x2300, dynstr.len() as u64, 0, 0);
        sh(6, name_at(".note.gnu.build-id"), 7, 0, 0, 0x2600, note.len() as u64, 0, 0);
        sh(7, name_at(".comment"), 1, 0, 0, 0x2700, comment.len() as u64, 0, 0);
        sh(8, name_at(".shstrtab"), 3, 0, 0, 0x2800, shstrtab.len() as u64, 0, 0);
        out.truncate(0x2900 + 9 * 64);
        out
    }

    fn default_opts() -> ElfOptions {
        ElfOptions {
            machine: 62,
            exports: REQUIRED_EXPORTS.iter().map(|s| s.to_string()).collect(),
            build_id_byte: 0xab,
            markers: true,
            // push rbp; mov rbp,rsp; sub rsp,0x20; mov rax,[rip+0x10]; pop rbp; ret
            code: vec![
                0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0x05, 0x10,
                0x00, 0x00, 0x00, 0x5d, 0xc3,
            ],
            init_entries: vec![TEXT_VADDR, TEXT_VADDR + 4],
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("melon-had-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_elf(dir: &Path, opts: &ElfOptions) -> PathBuf {
        let path = dir.join("libroblox.so");
        std::fs::write(&path, build_elf(opts)).unwrap();
        path
    }

    #[test]
    fn rva_parse_and_format() {
        assert_eq!(parse_rva(&json!("0x5c8908e"), "x").unwrap(), 0x5c8908e);
        assert_eq!(format_rva(0x5c8908e), "0x5c8908e");
        assert_eq!(format_rva(0), "0x");
        for bad in ["0x0", "5c8908e", "0X10", "0xAB", "0x", "0x00ab"] {
            assert!(parse_rva(&json!(bad), "x").is_err(), "{bad}");
        }
        assert_eq!(
            parse_rva(&json!(42), "x").unwrap_err(),
            "x must be a nonzero hex RVA"
        );
        assert_eq!(
            parse_rva(&json!("0xfffffffffffffffff"), "x").unwrap_err(),
            "x RVA exceeds 64 bits"
        );
    }

    #[test]
    fn register_families() {
        let cases = [
            ("rax", "rax"), ("eax", "rax"), ("ax", "rax"), ("r8d", "r8"),
            ("r15b", "r15"), ("r8", "r8"), ("rbp", "rbp"), ("ebp", "rbp"),
            ("bp", "rbp"), ("esp", "rsp"), ("sp", "rsp"), ("edi", "rdi"),
            ("sil", "sil"), ("rip", "rip"), ("xmm0", "xmm0"),
        ];
        for (input, expected) in cases {
            assert_eq!(register_family(input), expected, "{input}");
        }
    }

    #[test]
    fn aps2_roundtrip() {
        let encoded = aps2(&[(0x20000, 8, 0x10000), (0x20008, 8, 0x10004), (0x20040, 9, 0x10010)]);
        let decoded = decode_aps2(&encoded).unwrap();
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[1].offset, 0x20008);
        assert_eq!(decoded[1].addend, 0x10004);
        assert_eq!(decoded[2].info, 9);
        assert_eq!(
            decode_aps2(b"NOPE").unwrap_err(),
            ".rela.dyn does not use APS2 encoding"
        );
        let truncated = &encoded[..encoded.len() - 2];
        assert!(decode_aps2(truncated).is_err());
    }

    #[test]
    fn elf_open_and_validations() {
        let dir = temp_root("open");
        let opts = default_opts();
        let path = write_elf(&dir, &opts);
        let image = ElfImage::open(path.clone(), 62).unwrap();
        assert_eq!(image.build_id, "ab".repeat(20));
        assert_eq!(image.sha256.len(), 64);
        image.validate_toolchain().unwrap();
        image.has_required_exports().unwrap();
        assert_eq!(image.init_array().unwrap(), vec![TEXT_VADDR, TEXT_VADDR + 4]);
        // Wrong machine.
        let mut opts2 = default_opts();
        opts2.machine = 183;
        let wrong = write_elf(&dir, &opts2);
        std::fs::rename(&wrong, dir.join("wrong.so")).unwrap();
        assert_eq!(
            ElfImage::open(dir.join("wrong.so"), 62).err().unwrap(),
            "candidate must be a little-endian guest-abi ET_DYN ELF"
        );
        // Toolchain markers absent.
        let mut opts3 = default_opts();
        opts3.markers = false;
        let plain = dir.join("plain.so");
        std::fs::write(&plain, build_elf(&opts3)).unwrap();
        let image3 = ElfImage::open(plain, 62).unwrap();
        assert_eq!(
            image3.validate_toolchain().unwrap_err(),
            "ELF compiler/linker family differs from approved reference"
        );
        // Missing export.
        let mut opts4 = default_opts();
        opts4.exports.retain(|e| e != "JNI_OnLoad");
        let missing = dir.join("missing.so");
        std::fs::write(&missing, build_elf(&opts4)).unwrap();
        let image4 = ElfImage::open(missing, 62).unwrap();
        assert_eq!(
            image4.has_required_exports().unwrap_err(),
            "candidate is missing required JNI export: JNI_OnLoad"
        );
    }

    #[test]
    fn disassembler_decodes() {
        let dir = temp_root("disasm");
        let opts = default_opts();
        let path = write_elf(&dir, &opts);
        let image = ElfImage::open(path, 62).unwrap();
        let disassembler = Disassembler::open().unwrap();
        let decoded = disassembler.decode(&image, TEXT_VADDR, 6, 64).unwrap();
        let names: Vec<&str> = decoded.iter().map(|i| i.mnemonic.as_str()).collect();
        assert_eq!(names, ["push", "mov", "sub", "mov", "pop", "ret"]);
        assert!(decoded[5].returns);
        assert_eq!(decoded[2].operands[1].value, 0x20);
        let mem = &decoded[3].operands[1];
        assert!(mem.rip_relative);
        assert_eq!(mem.value, 0x10);
        assert!(disassembler.decode(&image, TEXT_VADDR, 0, 64).is_err());
        assert!(disassembler.decode(&image, 0x99999, 1, 64).is_err());
    }

    #[test]
    fn derive_guards() {
        let dir = temp_root("derive");
        let opts = default_opts();
        let bytes = build_elf(&opts);
        let build_id = "ab".repeat(20);
        let payload_dir = dir.join(format!("7-{build_id}"));
        std::fs::create_dir_all(&payload_dir).unwrap();
        std::fs::write(payload_dir.join("libroblox.so"), &bytes).unwrap();
        let sha = hash_regular_file(&payload_dir.join("libroblox.so")).unwrap();
        std::fs::write(
            payload_dir.join("roblox_payload.json"),
            json!({
                "schema_version": 1,
                "package": "com.roblox.client",
                "abi": "x86_64",
                "version_name": "2.7",
                "version_code": 7,
                "elf_build_id": build_id,
                "sha256": {"libroblox": sha},
            })
            .to_string(),
        )
        .unwrap();
        // Non-empty output directory is rejected first.
        let busy = dir.join("busy-out");
        std::fs::create_dir_all(&busy).unwrap();
        std::fs::write(busy.join("stale.txt"), b"x").unwrap();
        let outcome = derive_host_abi_profile(
            &payload_dir.join("libroblox.so"),
            &dir.join("sidecar.json"),
            &[],
            Path::new(""),
            &payload_dir,
            &busy,
            62,
            "x86_64",
        );
        assert_eq!(outcome.error, "HostAbi derivation output directory must be empty");
        // Same reference/candidate build is rejected by DeriveDocuments.
        std::fs::write(dir.join("sidecar.json"), "{}").unwrap();
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let outcome = derive_host_abi_profile(
            &payload_dir.join("libroblox.so"),
            &dir.join("sidecar.json"),
            &[],
            Path::new(""),
            &payload_dir,
            &out,
            62,
            "x86_64",
        );
        assert_eq!(outcome.error, "reference and candidate are the same Roblox build");
    }

    #[test]
    fn sidecar_identity() {
        let dir = temp_root("identity");
        let build = "ab".repeat(20);
        let path = dir.join("sidecar.json");
        std::fs::write(
            &path,
            json!({
                "schema_version": 1,
                "elf_build_id": build.to_uppercase(),
                "payload_id": format!("7-{build}"),
                "payload_path": format!("payloads/7-{build}"),
            })
            .to_string(),
        )
        .unwrap();
        let outcome = read_host_abi_sidecar_identity(&path);
        assert!(outcome.error.is_empty(), "{}", outcome.error);
        assert_eq!(outcome.elf_build_id, build);
        assert_eq!(outcome.payload_id, format!("7-{build}"));
        // Inconsistent payload path.
        std::fs::write(
            &path,
            json!({
                "schema_version": 1,
                "elf_build_id": build,
                "payload_id": format!("7-{build}"),
                "payload_path": "payloads/elsewhere",
            })
            .to_string(),
        )
        .unwrap();
        let outcome = read_host_abi_sidecar_identity(&path);
        assert!(outcome
            .error
            .starts_with("HostAbi sidecar identity is inconsistent:"));
    }
}
