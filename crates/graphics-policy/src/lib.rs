//! Host Vulkan ICD selection and graphics launch policy. Rust port of
//! src/runtime/graphics_launch_policy.cc, including the forked-child
//! Vulkan probe and ICD load resolution (dlopen stays in the child so
//! a crashing driver cannot take the launcher down).

use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::io::Read;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const VULKAN_CLIENT_SETTINGS_OVERRIDES: &str =
    r#"{"FStringGraphicsVulkanShaderMTDenyPattern":"4318:.*"}"#;

const ICD_DIRECTORIES: [&str; 3] = [
    "/usr/share/vulkan/icd.d",
    "/etc/vulkan/icd.d",
    "/usr/local/share/vulkan/icd.d",
];

#[cfg(target_arch = "aarch64")]
const NATIVE_ARCHITECTURE: &str = "aarch64";
#[cfg(not(target_arch = "aarch64"))]
const NATIVE_ARCHITECTURE: &str = "x86_64";

#[cfg(target_arch = "aarch64")]
const FOREIGN_ARCHITECTURES: &[&str] = &[
    "i686", "i586", "i486", "i386", "x86_64", "x86.", "amd64", "armhf", "armv7",
    "ppc64", "riscv64", "s390x", "icd32",
];
#[cfg(not(target_arch = "aarch64"))]
const FOREIGN_ARCHITECTURES: &[&str] = &[
    "i686", "i586", "i486", "i386", "x86.", "aarch64", "arm64", "armhf", "armv7",
    "ppc64", "riscv64", "s390x", "icd32",
];

#[cfg(target_arch = "aarch64")]
const ELF_MACHINE: u16 = 183;
#[cfg(not(target_arch = "aarch64"))]
const ELF_MACHINE: u16 = 62;
const O_CLOEXEC: i32 = 0o2000000;

#[cfg(target_pointer_width = "64")]
const ELF_CLASS: u8 = 2;
#[cfg(not(target_pointer_width = "64"))]
const ELF_CLASS: u8 = 1;

const VENDOR_AMD: u32 = 0x1002;
const VENDOR_NVIDIA: u32 = 0x10de;
const VENDOR_INTEL: u32 = 0x8086;

fn foreign_architecture(name: &str) -> bool {
    FOREIGN_ARCHITECTURES
        .iter()
        .any(|architecture| name.contains(architecture))
}

const BACKEND_ZINK_NAMES: &[&str] = &["zink", "opengl-zink"];
const BACKEND_LAVAPIPE_NAMES: &[&str] =
    &["lavapipe", "vulkan-lavapipe", "software-vulkan"];

/// True for the Mesa Zink backend: OpenGL ES running on Vulkan.
pub fn is_zink_backend(name: &str) -> bool {
    BACKEND_ZINK_NAMES.contains(&name)
}

/// True for the Mesa Lavapipe backend: software Vulkan.
pub fn is_lavapipe_backend(name: &str) -> bool {
    BACKEND_LAVAPIPE_NAMES.contains(&name)
}

/// The software Vulkan (Mesa Lavapipe) ICD manifest, searched in the standard
/// ICD directories.
/// Empty when not installed.
pub fn find_lavapipe_icd_manifest(directories: &[PathBuf]) -> String {
    for directory in directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| {
                name.ends_with(".json")
                    && (name.starts_with("lvp_icd") || name.starts_with("lavapipe"))
                    && !foreign_architecture(name)
            })
            .collect();
        names.sort();
        if let Some(name) = names.into_iter().next() {
            return directory.join(name).display().to_string();
        }
    }
    String::new()
}

fn env_set(name: &str) -> bool {
    std::env::var(name).map(|v| !v.is_empty()).unwrap_or(false)
}

fn env_is_off(name: &str) -> bool {
    match std::env::var(name) {
        Ok(value) => value == "0" || value == "off" || value == "igpu",
        Err(_) => false,
    }
}

fn set_value(name: &str, value: &str) -> Result<(), String> {
    std::env::set_var(name, value);
    Ok(())
}

fn set_default(name: &str, value: &str) -> Result<(), String> {
    if env_set(name) {
        return Ok(());
    }
    set_value(name, value)
}

#[derive(Clone, Debug, Default)]
pub struct HostGpu {
    pub vendor: u32,
    pub kernel_driver: String,
}

fn parse_pci_vendor(raw: &str) -> Option<u32> {
    if raw.is_empty() {
        return None;
    }
    // strtoul base-16 semantics: optional sign, optional 0x prefix
    // (only when a hex digit follows), then hex digits until the first
    // invalid character. Trailing junk is tolerated; overflow saturates
    // and so fails the u16 bound.
    let mut rest = raw;
    let mut negative = false;
    if let Some(stripped) = rest.strip_prefix('+') {
        rest = stripped;
    } else if let Some(stripped) = rest.strip_prefix('-') {
        negative = true;
        rest = stripped;
    }
    if (rest.starts_with("0x") || rest.starts_with("0X"))
        && rest[2..].chars().next().map(|c| c.is_ascii_hexdigit()).unwrap_or(false)
    {
        rest = &rest[2..];
    }
    let mut end = 0usize;
    for (index, ch) in rest.char_indices() {
        if ch.is_ascii_hexdigit() {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let mut parsed = u64::from_str_radix(&rest[..end], 16).ok()?;
    if negative {
        parsed = parsed.wrapping_neg();
    }
    if parsed > 0xffff {
        return None;
    }
    Some(parsed as u32)
}

pub fn detect_host_gpus() -> Vec<HostGpu> {
    let mut gpus = Vec::new();
    for index in 0..16 {
        let device = PathBuf::from(format!("/sys/class/drm/card{index}/device"));
        let Ok(text) = std::fs::read(device.join("vendor")) else {
            continue;
        };
        let raw = String::from_utf8_lossy(&text)
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        let Some(vendor) = parse_pci_vendor(&raw) else {
            continue;
        };
        let kernel_driver = std::fs::read_link(device.join("driver"))
            .ok()
            .and_then(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_string())
            })
            .unwrap_or_default();
        gpus.push(HostGpu {
            vendor,
            kernel_driver,
        });
    }
    gpus
}

fn vendor_name(vendor: u32) -> &'static str {
    match vendor {
        VENDOR_AMD => "AMD",
        VENDOR_NVIDIA => "NVIDIA",
        VENDOR_INTEL => "Intel",
        _ => "unknown",
    }
}

fn vulkan_icds_for(gpu: &HostGpu) -> Vec<&'static str> {
    let driver = gpu.kernel_driver.as_str();
    match gpu.vendor {
        VENDOR_NVIDIA => {
            if driver == "nvidia" {
                vec!["nvidia_icd"]
            } else if driver == "nouveau" {
                vec!["nouveau_icd"]
            } else if driver.is_empty() {
                vec!["nvidia_icd", "nouveau_icd"]
            } else {
                Vec::new()
            }
        }
        VENDOR_AMD => {
            if driver == "amdgpu" || driver.is_empty() {
                vec!["radeon_icd", "amd_icd", "amd_pro_icd"]
            } else {
                Vec::new()
            }
        }
        VENDOR_INTEL => {
            if driver == "i915" || driver == "xe" || driver.is_empty() {
                vec!["intel_icd", "intel_hasvk_icd"]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn skip_reason(gpu: &HostGpu, icds: &[&str]) -> String {
    let mut reason = format!("{} card", vendor_name(gpu.vendor));
    if !gpu.kernel_driver.is_empty() {
        reason.push_str(&format!(
            " on the \"{}\" kernel driver",
            gpu.kernel_driver
        ));
    }
    if icds.is_empty() {
        return format!("{reason} has no Vulkan support");
    }
    let mut message = format!("{reason} has no installed Vulkan driver (looked for");
    for icd in icds {
        message.push_str(&format!(" {icd}"));
    }
    message.push(')');
    message
}

// Match Mesa ANV: 75% of RAM when the machine has more than 4GiB, else 50%.
fn anv_sys_mem_limit_percent() -> &'static str {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return "50";
    };
    let mut tokens = text.split_whitespace();
    while let (Some(key), Some(kb), Some(_unit)) =
        (tokens.next(), tokens.next(), tokens.next())
    {
        if key == "MemTotal:" {
            return match kb.parse::<u64>() {
                Ok(kibibytes) if kibibytes > 4 * 1024 * 1024 => "75",
                Ok(_) => "50",
                Err(_) => return "50",
            };
        }
    }
    "50"
}

#[derive(Clone, Debug, Default)]
pub struct IcdSelection {
    pub manifest: String,
    pub vendor: u32,
    pub skipped: Vec<String>,
}

pub fn select_host_vulkan_icd(
    gpus: &[HostGpu],
    directories: &[PathBuf],
    prefer_discrete: bool,
) -> IcdSelection {
    const DISCRETE_FIRST: [u32; 3] = [VENDOR_NVIDIA, VENDOR_AMD, VENDOR_INTEL];
    const INTEGRATED_FIRST: [u32; 3] = [VENDOR_INTEL, VENDOR_NVIDIA, VENDOR_AMD];
    let order: &[u32; 3] = if prefer_discrete {
        &DISCRETE_FIRST
    } else {
        &INTEGRATED_FIRST
    };
    let mut selection = IcdSelection::default();
    for vendor in order {
        // ANV and hasvk each claim only their own Intel generations.
        let pin_every_driver = *vendor == VENDOR_INTEL;
        for gpu in gpus.iter().filter(|g| g.vendor == *vendor) {
            let icds = vulkan_icds_for(gpu);
            for icd in &icds {
                let manifest = select_vulkan_icd_manifest(directories, icd);
                if manifest.is_empty() {
                    continue;
                }
                if !selection.manifest.is_empty() {
                    selection.manifest.push(':');
                }
                selection.manifest.push_str(&manifest);
                if !pin_every_driver {
                    break;
                }
            }
            if !selection.manifest.is_empty() {
                selection.vendor = *vendor;
                return selection;
            }
            selection.skipped.push(skip_reason(gpu, &icds));
        }
    }
    selection
}

pub fn select_vulkan_icd_manifest(directories: &[PathBuf], vendor: &str) -> String {
    if vendor.is_empty() {
        return String::new();
    }
    for directory in directories {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        let mut names: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let is_file = entry
                .metadata()
                .map(|m| m.is_file())
                .unwrap_or(false);
            if !is_file {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.contains(".json")
                || !name.contains(vendor)
                || foreign_architecture(&name)
            {
                continue;
            }
            names.push(name);
        }
        names.sort();
        let mut generic = String::new();
        for name in &names {
            let path = directory.join(name);
            if access_ok(&path, 4) == false {
                continue;
            }
            if name.contains(NATIVE_ARCHITECTURE) {
                return path.display().to_string();
            }
            if generic.is_empty() {
                generic = path.display().to_string();
            }
        }
        if !generic.is_empty() {
            return generic;
        }
    }
    String::new()
}

extern "C" {
    fn access(path: *const c_char, mode: i32) -> i32;
}

fn access_ok(path: &Path, mode: i32) -> bool {
    match CString::new(path.as_os_str().as_encoded_bytes()) {
        Ok(cs) => {
            let rc = unsafe { access(cs.as_ptr(), mode) };
            rc == 0
        }
        Err(_) => false,
    }
}

pub fn vulkan_icd_directories(
    xdg_data_home: Option<&str>,
    xdg_data_dirs: Option<&str>,
    home: Option<&str>,
) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = Vec::new();
    fn add(directories: &mut Vec<PathBuf>, data_dir: &Path) {
        if !data_dir.is_absolute() {
            return;
        }
        let directory = data_dir.join("vulkan/icd.d");
        if !directories.contains(&directory) {
            directories.push(directory);
        }
    }
    for directory in ICD_DIRECTORIES {
        directories.push(PathBuf::from(directory));
    }
    match xdg_data_home {
        Some(value) if !value.is_empty() => add(&mut directories, Path::new(value)),
        _ => {
            if let Some(home) = home {
                if !home.is_empty() {
                    add(&mut directories, &Path::new(home).join(".local/share"));
                }
            }
        }
    }
    let data_dirs = match xdg_data_dirs {
        Some(value) if !value.is_empty() => value.to_string(),
        _ => "/usr/local/share:/usr/share".to_string(),
    };
    let mut rest: &str = &data_dirs;
    loop {
        match rest.find(':') {
            Some(colon) => {
                add(&mut directories, Path::new(&rest[..colon]));
                rest = &rest[colon + 1..];
            }
            None => {
                add(&mut directories, Path::new(rest));
                break;
            }
        }
    }
    add(&mut directories, Path::new("/run/opengl-driver/share"));
    directories
}

fn add_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

fn glob_match(pattern: &str, name: &str) -> bool {
    // Wildcard match supporting '*' and '?', byte-wise (ASCII patterns
    // and filenames in ld.so.conf.d practice).
    fn inner(p: &[u8], n: &[u8]) -> bool {
        if p.is_empty() {
            return n.is_empty();
        }
        match p[0] {
            b'*' => {
                for skip in 0..=n.len() {
                    if inner(&p[1..], &n[skip..]) {
                        return true;
                    }
                }
                false
            }
            b'?' => !n.is_empty() && inner(&p[1..], &n[1..]),
            byte => !n.is_empty() && n[0] == byte && inner(&p[1..], &n[1..]),
        }
    }
    inner(pattern.as_bytes(), name.as_bytes())
}

fn glob_paths(pattern: &Path) -> Vec<PathBuf> {
    // Component-wise glob expansion, sorted like glob(3).
    let pattern_str = pattern.display().to_string();
    let absolute = pattern_str.starts_with('/');
    let components: Vec<&str> = pattern_str.split('/').collect();
    fn walk(base: PathBuf, components: &[&str], out: &mut Vec<PathBuf>) {
        if components.is_empty() {
            out.push(base);
            return;
        }
        let component = components[0];
        if component.contains('*') || component.contains('?') {
            let Ok(entries) = std::fs::read_dir(&base) else {
                return;
            };
            let mut names: Vec<String> = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|name| glob_match(component, name))
                .collect();
            names.sort();
            for name in names {
                walk(base.join(name), &components[1..], out);
            }
        } else {
            walk(base.join(component), &components[1..], out);
        }
    }
    let mut results = Vec::new();
    let start = if absolute {
        PathBuf::from("/")
    } else {
        PathBuf::from(".")
    };
    walk(
        start,
        &components[if absolute { 1 } else { 0 }..],
        &mut results,
    );
    results.sort();
    results
}

// ldconfig's format: directories split by whitespace, commas or colons;
// `include` globs are relative to the including file.
fn read_ld_so_conf(file: &Path, depth: usize, directories: &mut Vec<PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    for raw_line in text.lines() {
        let without_comment = match raw_line.find('#') {
            Some(at) => &raw_line[..at],
            None => raw_line,
        };
        let cleaned: String = without_comment
            .chars()
            .map(|c| {
                if c == ',' || c == ':' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        let mut words = cleaned.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        if first == "hwcap" {
            continue;
        }
        if first != "include" {
            if first.starts_with('/') {
                add_unique(directories, PathBuf::from(first));
            }
            for word in words {
                if word.starts_with('/') {
                    add_unique(directories, PathBuf::from(word));
                }
            }
            continue;
        }
        for word in words {
            let pattern = if word.starts_with('/') {
                PathBuf::from(word)
            } else {
                file.parent().unwrap_or(Path::new("")).join(word)
            };
            for matched in glob_paths(&pattern) {
                read_ld_so_conf(&matched, depth + 1, directories);
            }
        }
    }
}

pub fn host_library_directories(ld_so_conf: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    read_ld_so_conf(ld_so_conf, 0, &mut directories);
    #[cfg(target_arch = "aarch64")]
    const HOST_DIRS: [&str; 6] = [
        "/lib64",
        "/usr/lib64",
        "/lib/aarch64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/lib",
        "/usr/lib",
    ];
    #[cfg(not(target_arch = "aarch64"))]
    const HOST_DIRS: [&str; 6] = [
        "/lib64",
        "/usr/lib64",
        "/lib/x86_64-linux-gnu",
        "/usr/lib/x86_64-linux-gnu",
        "/lib",
        "/usr/lib",
    ];
    for directory in HOST_DIRS {
        add_unique(&mut directories, PathBuf::from(directory));
    }
    directories
}

fn elf_matches_this_build(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 20];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    header[0] == 0x7f
        && &header[1..4] == b"ELF"
        && header[4] == ELF_CLASS
        && header[5] == 1
        && machine == ELF_MACHINE
}

fn find_host_library(name: &str, directories: &[PathBuf]) -> String {
    for directory in directories {
        let path = directory.join(name);
        if path.is_file() && elf_matches_this_build(&path) {
            return path.display().to_string();
        }
    }
    String::new()
}

// glibc reports "<soname>: cannot open shared object file: ..." for a
// DT_NEEDED entry no search path holds.
fn missing_library(error: &str) -> String {
    match error.find(": cannot open shared object file") {
        Some(end) if !error[..end].contains('/') => error[..end].to_string(),
        _ => String::new(),
    }
}

pub fn icd_manifest_library(manifest: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(manifest) else {
        return String::new();
    };
    let document: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !document.is_object() {
        return String::new();
    }
    let Some(library) = document
        .get("ICD")
        .and_then(|icd| icd.get("library_path"))
        .and_then(|p| p.as_str())
    else {
        return String::new();
    };
    let library = library.to_string();
    if library.is_empty() || library.starts_with('/') || !library.contains('/') {
        return library;
    }
    manifest
        .parent()
        .unwrap_or(Path::new(""))
        .join(&library)
        .display()
        .to_string()
}

// --------------------------------------------------------- child helpers --

extern "C" {
    fn fork() -> i32;
    fn _exit(status: i32) -> !;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn open(path: *const c_char, flags: i32, ...) -> i32;
    fn dup2(oldfd: i32, newfd: i32) -> i32;
    fn pipe2(fds: *mut i32, flags: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
    fn dlopen(filename: *const c_char, flag: i32) -> *mut std::ffi::c_void;
    fn dlsym(handle: *mut std::ffi::c_void, symbol: *const c_char) -> *mut std::ffi::c_void;
    fn dlerror() -> *mut c_char;
}

// False when the child overran the deadline or waitpid failed; the
// child is then killed and reaped, never left behind.
fn wait_for_child(child: i32, status: &mut i32) -> bool {
    const WNOHANG: i32 = 1;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut waited: i32 = 0;
    loop {
        waited = unsafe { waitpid(child, status, WNOHANG) };
        if waited < 0 && std::io::Error::last_os_error().raw_os_error() == Some(4) {
            continue;
        }
        if waited != 0 || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if waited > 0 {
        return true;
    }
    unsafe { kill(child, 9) };
    while unsafe { waitpid(child, status, 0) } < 0
        && std::io::Error::last_os_error().raw_os_error() == Some(4)
    {
    }
    false
}

fn wifexited(status: i32) -> bool {
    status & 0x7f == 0
}
fn wexitstatus(status: i32) -> i32 {
    (status >> 8) & 0xff
}

fn silence_child_output() {
    let null_fd = unsafe {
        open(
            c"/dev/null".as_ptr(),
            0o1 | O_CLOEXEC,
            0,
        )
    };
    if null_fd >= 0 {
        unsafe {
            dup2(null_fd, 1);
            dup2(null_fd, 2);
        }
    }
}

const RTLD_NOW: i32 = 2;
const RTLD_LOCAL: i32 = 0;

fn dlopen_cstr(path: &str) -> *mut std::ffi::c_void {
    match CString::new(path) {
        Ok(cs) => unsafe { dlopen(cs.as_ptr(), RTLD_NOW | RTLD_LOCAL) },
        Err(_) => std::ptr::null_mut(),
    }
}

fn dlerror_string() -> String {
    let raw = unsafe { dlerror() };
    if raw.is_null() {
        return "dlopen failed".to_string();
    }
    unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string()
}

const K_RESOLVE_LOADS: i32 = 20;
const K_RESOLVE_FAILS: i32 = 21;

// Runs in the forked child. Writes "L" and the preloads, or "F" and the
// dlerror text, one per line.
fn resolve_in_child(library: &str, directories: &[PathBuf], output: i32) -> i32 {
    let mut pending: Vec<String> = vec![library.to_string()];
    let mut preloads: Vec<String> = Vec::new();
    let mut looked_up: Vec<String> = Vec::new();
    let mut failure = "too many missing libraries".to_string();
    for _step in 0..64 {
        if pending.is_empty() {
            break;
        }
        let target = pending.last().unwrap().clone();
        if !dlopen_cstr(&target).is_null() {
            pending.pop();
            if !pending.is_empty() {
                preloads.push(target);
            }
            continue;
        }
        failure = dlerror_string();
        let missing = missing_library(&failure);
        if missing.is_empty() || looked_up.contains(&missing) {
            break;
        }
        looked_up.push(missing.clone());
        let found = find_host_library(&missing, directories);
        if found.is_empty() {
            break;
        }
        pending.push(found);
    }
    let mut message = if pending.is_empty() {
        String::from("L\n")
    } else {
        format!("F\n{failure}\n")
    };
    if pending.is_empty() {
        for preload in &preloads {
            message.push_str(preload);
            message.push('\n');
        }
    }
    let mut written = 0usize;
    while written < message.len() {
        let count = unsafe {
            libc_write(
                output,
                message[written..].as_ptr(),
                message.len() - written,
            )
        };
        if count < 0 && std::io::Error::last_os_error().raw_os_error() == Some(4) {
            continue;
        }
        if count <= 0 {
            break;
        }
        written += count as usize;
    }
    if pending.is_empty() {
        K_RESOLVE_LOADS
    } else {
        K_RESOLVE_FAILS
    }
}

extern "C" {
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
}

unsafe fn libc_write(fd: i32, buf: *const u8, count: usize) -> isize {
    unsafe { write(fd, buf, count) }
}

pub const LOAD_LOADS: i32 = 0;
pub const LOAD_FAILS: i32 = 1;
pub const LOAD_UNKNOWN: i32 = 2;

#[derive(Clone, Debug, Default)]
pub struct IcdLoad {
    pub outcome: i32,
    pub preloads: Vec<String>,
    pub error: String,
}


#[repr(C)]
struct AddrinfoHints {
    ai_flags: i32,
    ai_family: i32,
    ai_socktype: i32,
    ai_protocol: i32,
    ai_addrlen: u32,
    ai_addr: *mut std::ffi::c_void,
    ai_canonname: *mut c_char,
    ai_next: *mut std::ffi::c_void,
}

extern "C" {
    fn getaddrinfo(
        node: *const c_char,
        service: *const c_char,
        hints: *const AddrinfoHints,
        res: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn freeaddrinfo(res: *mut std::ffi::c_void);
}

/// Loads the NSS modules (files/dns/myhostname) serially on this thread.
///
/// libcurl's threaded resolver dlopens NSS modules from its worker
/// threads during the first DNS lookup; if such a thread is cancelled
/// by a concurrent curl_multi_cleanup while holding glibc's loader
/// lock, the lock stays locked by a dead thread and every later
/// dlopen deadlocks the process at startup. Loading the modules here,
/// before any resolver threads or forks exist, removes the race.
extern "C" {
    fn gethostname(name: *mut c_char, len: usize) -> i32;
}

fn preload_query(name: &str, hints: &AddrinfoHints) {
    let Ok(cs) = CString::new(name) else { return };
    let mut res: *mut std::ffi::c_void = std::ptr::null_mut();
    let rc = unsafe { getaddrinfo(cs.as_ptr(), std::ptr::null(), hints, &mut res) };
    if rc == 0 && !res.is_null() {
        unsafe { freeaddrinfo(res) };
    }
}

pub fn preload_nss_modules() {
    let hints = AddrinfoHints {
        ai_flags: 0,
        ai_family: 0,
        ai_socktype: 0,
        ai_protocol: 0,
        ai_addrlen: 0,
        ai_addr: std::ptr::null_mut(),
        ai_canonname: std::ptr::null_mut(),
        ai_next: std::ptr::null_mut(),
    };
    // "localhost" resolves from /etc/hosts and never reaches the later
    // NSS modules; the machine hostname reaches myhostname, and a
    // guaranteed miss reaches dns.
    let mut host_buf = [0u8; 256];
    if unsafe { gethostname(host_buf.as_mut_ptr() as *mut c_char, host_buf.len()) } == 0 {
        if let Ok(hostname) = std::ffi::CStr::from_bytes_until_nul(&host_buf) {
            preload_query(&hostname.to_string_lossy(), &hints);
        }
    }
    preload_query("melon-nss-preload.invalid", &hints);
}

pub fn resolve_host_icd_library(library: &str, directories: &[PathBuf]) -> IcdLoad {
    let mut load = IcdLoad {
        outcome: LOAD_UNKNOWN,
        ..Default::default()
    };
    let mut pipe_fds = [-1i32, -1];
    if unsafe { pipe2(pipe_fds.as_mut_ptr(), O_CLOEXEC) } != 0 {
        return load;
    }
    preload_nss_modules();
    let child = unsafe { fork() };
    if child < 0 {
        unsafe {
            close(pipe_fds[0]);
            close(pipe_fds[1]);
        }
        return load;
    }
    if child == 0 {
        unsafe { close(pipe_fds[0]) };
        silence_child_output();
        let code = resolve_in_child(library, directories, pipe_fds[1]);
        unsafe { _exit(code) };
    }
    unsafe { close(pipe_fds[1]) };
    let mut status: i32 = 0;
    let exited = wait_for_child(child, &mut status);
    // Non-blocking: a process the driver spawned may still hold the
    // write end.
    unsafe { fcntl(pipe_fds[0], 4, 0o4000) };
    let mut output: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count =
            unsafe { read(pipe_fds[0], buffer.as_mut_ptr(), buffer.len()) };
        if count < 0 && std::io::Error::last_os_error().raw_os_error() == Some(4) {
            continue;
        }
        if count <= 0 {
            break;
        }
        output.extend_from_slice(&buffer[..count as usize]);
    }
    unsafe { close(pipe_fds[0]) };
    if !exited || !wifexited(status) {
        return load;
    }
    let text = String::from_utf8_lossy(&output).to_string();
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    if wexitstatus(status) == K_RESOLVE_LOADS && first == "L" {
        load.outcome = LOAD_LOADS;
        for line in lines {
            if !line.is_empty() {
                load.preloads.push(line.to_string());
            }
        }
    } else if wexitstatus(status) == K_RESOLVE_FAILS && first == "F" {
        load.outcome = LOAD_FAILS;
        load.error = lines.next().unwrap_or("").to_string();
    }
    load
}

extern "C" {
    fn close(fd: i32) -> i32;
}

const K_PROBE_HARDWARE: i32 = 10;
const K_PROBE_SOFTWARE: i32 = 11;
const K_PROBE_NONE: i32 = 12;

#[repr(C)]
struct VkApplicationInfo {
    s_type: i32,
    p_next: *const std::ffi::c_void,
    p_application_name: *const c_char,
    application_version: u32,
    p_engine_name: *const c_char,
    engine_version: u32,
    api_version: u32,
}

#[repr(C)]
struct VkInstanceCreateInfo {
    s_type: i32,
    p_next: *const std::ffi::c_void,
    flags: u32,
    p_application_info: *const VkApplicationInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
}

type VkGetInstanceProcAddrFn =
    unsafe extern "C" fn(*mut std::ffi::c_void, *const c_char) -> *mut std::ffi::c_void;
type VkCreateInstanceFn = unsafe extern "C" fn(
    *const VkInstanceCreateInfo,
    *const std::ffi::c_void,
    *mut *mut std::ffi::c_void,
) -> i32;
type VkEnumerateFn =
    unsafe extern "C" fn(*mut std::ffi::c_void, *mut u32, *mut *mut std::ffi::c_void) -> i32;
type VkGetPropertiesFn = unsafe extern "C" fn(*mut std::ffi::c_void, *mut u8);

// Runs in the forked child. Never destroys the instance: the child
// exits straight away, and some drivers crash on teardown.
fn probe_in_child() -> i32 {
    let loader = dlopen_cstr("libvulkan.so.1");
    if loader.is_null() {
        return K_PROBE_NONE;
    }
    let get_instance_proc_raw =
        unsafe { dlsym(loader, c"vkGetInstanceProcAddr".as_ptr()) };
    if get_instance_proc_raw.is_null() {
        return K_PROBE_NONE;
    }
    let get_instance_proc: VkGetInstanceProcAddrFn =
        unsafe { std::mem::transmute(get_instance_proc_raw) };
    let create_instance_raw =
        unsafe { get_instance_proc(std::ptr::null_mut(), c"vkCreateInstance".as_ptr()) };
    if create_instance_raw.is_null() {
        return K_PROBE_NONE;
    }
    let create_instance: VkCreateInstanceFn =
        unsafe { std::mem::transmute(create_instance_raw) };
    let application = VkApplicationInfo {
        s_type: 0,
        p_next: std::ptr::null(),
        p_application_name: std::ptr::null(),
        application_version: 0,
        p_engine_name: std::ptr::null(),
        engine_version: 0,
        api_version: 1 << 22,
    };
    let create_info = VkInstanceCreateInfo {
        s_type: 1,
        p_next: std::ptr::null(),
        flags: 0,
        p_application_info: &application,
        enabled_layer_count: 0,
        pp_enabled_layer_names: std::ptr::null(),
        enabled_extension_count: 0,
        pp_enabled_extension_names: std::ptr::null(),
    };
    let mut instance: *mut std::ffi::c_void = std::ptr::null_mut();
    let created = unsafe {
        create_instance(
            &create_info,
            std::ptr::null(),
            &mut instance,
        )
    };
    if created != 0 || instance.is_null() {
        return K_PROBE_NONE;
    }
    let enumerate_raw = unsafe {
        get_instance_proc(instance, c"vkEnumeratePhysicalDevices".as_ptr())
    };
    let properties_raw = unsafe {
        get_instance_proc(instance, c"vkGetPhysicalDeviceProperties".as_ptr())
    };
    if enumerate_raw.is_null() || properties_raw.is_null() {
        return K_PROBE_NONE;
    }
    let enumerate: VkEnumerateFn = unsafe { std::mem::transmute(enumerate_raw) };
    let properties: VkGetPropertiesFn = unsafe { std::mem::transmute(properties_raw) };
    let mut count: u32 = 0;
    if unsafe { enumerate(instance, &mut count, std::ptr::null_mut()) } != 0
        || count == 0
    {
        return K_PROBE_NONE;
    }
    let mut devices = vec![std::ptr::null_mut::<std::ffi::c_void>(); count as usize];
    if unsafe {
        enumerate(
            instance,
            &mut count,
            devices.as_mut_ptr(),
        )
    } != 0
    {
        return K_PROBE_NONE;
    }
    for device in &devices {
        let mut props = [0u8; 1024];
        unsafe { properties(*device, props.as_mut_ptr()) };
        let device_type = u32::from_le_bytes([props[16], props[17], props[18], props[19]]);
        if device_type != 4 {
            return K_PROBE_HARDWARE;
        }
    }
    K_PROBE_SOFTWARE
}

pub const DEVICES_HARDWARE: i32 = 0;
pub const DEVICES_SOFTWARE_ONLY: i32 = 1;
pub const DEVICES_NONE: i32 = 2;
pub const DEVICES_UNKNOWN: i32 = 3;

fn devices_name(devices: i32) -> &'static str {
    match devices {
        DEVICES_HARDWARE => "hardware",
        DEVICES_SOFTWARE_ONLY => "software only",
        DEVICES_NONE => "none",
        _ => "unknown",
    }
}

pub fn probe_host_vulkan_devices() -> i32 {
    preload_nss_modules();
    let child = unsafe { fork() };
    if child < 0 {
        return DEVICES_UNKNOWN;
    }
    if child == 0 {
        silence_child_output();
        let code = probe_in_child();
        unsafe { _exit(code) };
    }
    let mut status: i32 = 0;
    if !wait_for_child(child, &mut status) || !wifexited(status) {
        return DEVICES_UNKNOWN;
    }
    match wexitstatus(status) {
        K_PROBE_HARDWARE => DEVICES_HARDWARE,
        K_PROBE_SOFTWARE => DEVICES_SOFTWARE_ONLY,
        K_PROBE_NONE => DEVICES_NONE,
        _ => DEVICES_UNKNOWN,
    }
}

pub fn load_pinned_host_icds(manifests: &str) -> bool {
    // The host's own ld.so finds every dependency through ld.so.cache;
    // only the AppImage's bundled linker misses directories such as
    // Gentoo's /usr/lib/llvm/<N>/lib64.
    if !env_set("SHARUN_DIR") {
        return true;
    }
    let started = Instant::now();
    let directories = host_library_directories(Path::new("/etc/ld.so.conf"));
    let mut any_loads = false;
    let mut rest: &str = manifests;
    while !rest.is_empty() {
        let (manifest, next) = match rest.find(':') {
            Some(colon) => (&rest[..colon], &rest[colon + 1..]),
            None => (rest, ""),
        };
        rest = next;
        let library = icd_manifest_library(Path::new(manifest));
        if library.is_empty() {
            any_loads = true; // Unreadable here; leave it to the loader.
            continue;
        }
        let load = resolve_host_icd_library(&library, &directories);
        if load.outcome == LOAD_UNKNOWN {
            eprint!("  [runtime] vulkan: could not check {library}\n");
            any_loads = true;
            continue;
        }
        if load.outcome == LOAD_FAILS {
            eprint!(
                "  [runtime] vulkan: {} cannot load: {}\n",
                library, load.error
            );
            continue;
        }
        let mut preloaded = true;
        for preload in &load.preloads {
            if dlopen_cstr(preload).is_null() {
                let reason = dlerror_string();
                eprint!(
                    "  [runtime] vulkan: cannot load host {}: {}\n",
                    preload,
                    if reason == "dlopen failed" {
                        String::new()
                    } else {
                        reason
                    }
                );
                preloaded = false;
                break;
            }
            eprint!("  [runtime] vulkan: loaded host {preload} for {library}\n");
        }
        any_loads = any_loads || preloaded;
    }
    eprint!(
        "  [runtime] vulkan: host driver check {} ms\n",
        started.elapsed().as_millis()
    );
    any_loads
}

// ---------------------------------------------------------------- policy --

#[derive(Clone, Debug)]
pub struct PolicyConfig {
    pub backend_name: String,
    pub backend_unknown: bool,
    pub is_vulkan: bool,
    pub vsync_mode: String,
    pub frame_rate_unlimited: bool,
    pub probe_enabled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PolicyOutcome {
    pub ok: bool,
    pub error: String,
    pub switch_to_opengl: bool,
}

fn is_strict_opengl_name(name: &str) -> bool {
    name == "opengl" || name == "gles" || is_zink_backend(name)
}

fn unthrottled_presentation(config: &PolicyConfig) -> bool {
    config.vsync_mode == "off" || config.vsync_mode == "0" || config.frame_rate_unlimited
}

struct IcdPolicy {
    vendor: u32,
    user_pinned: bool,
}

fn apply_vulkan_icd_policy(
    gpus: &[HostGpu],
    policy: &mut IcdPolicy,
) -> Result<(), String> {
    // A user-pinned driver list is used as given, lavapipe included.
    if env_set("VK_DRIVER_FILES") || env_set("VK_ICD_FILENAMES") {
        policy.user_pinned = true;
        return Ok(());
    }
    // The loader matches comma-separated globs against the manifest file
    // name; old loaders ignore this variable.
    set_default("VK_LOADER_DRIVERS_DISABLE", "*lvp_icd*,*dzn_icd*")?;
    let prefer_discrete =
        !env_is_off("DRI_PRIME") && !env_is_off("__NV_PRIME_RENDER_OFFLOAD");
    let directories = vulkan_icd_directories(
        std::env::var("XDG_DATA_HOME").ok().as_deref(),
        std::env::var("XDG_DATA_DIRS").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    );
    let selection = select_host_vulkan_icd(gpus, &directories, prefer_discrete);
    for reason in &selection.skipped {
        eprint!("  [runtime] vulkan: {reason}\n");
    }
    if selection.manifest.is_empty() {
        return Ok(());
    }
    // Pinning a driver that cannot load leaves the loader with nothing,
    // and skips the probe that would otherwise fall back to OpenGL.
    if !load_pinned_host_icds(&selection.manifest) {
        eprint!(
            "  [runtime] vulkan: not pinning {}; it cannot load\n",
            selection.manifest
        );
        return Ok(());
    }
    eprint!("  [runtime] vulkan ICD={}\n", selection.manifest);
    policy.vendor = selection.vendor;
    set_default("VK_DRIVER_FILES", &selection.manifest)?;
    set_default("VK_ICD_FILENAMES", &selection.manifest)?;
    Ok(())
}

pub fn apply_policy(config: &PolicyConfig) -> PolicyOutcome {
    let fail = |error: String| PolicyOutcome {
        ok: false,
        error,
        switch_to_opengl: false,
    };
    if config.backend_unknown {
        return fail("cannot apply an unknown graphics backend".to_string());
    }
    if is_zink_backend(&config.backend_name) {
        // Mesa's loader picks Zink (OpenGL ES on Vulkan) instead of the
        // native Gallium driver.
        if let Err(error) = set_value("MESA_LOADER_DRIVER_OVERRIDE", "zink")
            .and_then(|()| set_value("GALLIUM_DRIVER", "zink"))
        {
            return fail(error);
        }
    }
    let direct_vulkan = config.is_vulkan;
    if let Err(error) = set_value("MELON_GRAPHICS_BACKEND", &config.backend_name)
        .and_then(|()| {
            set_value(
                "MELON_PRELOAD_VULKAN_SHIM",
                if direct_vulkan { "1" } else { "0" },
            )
        })
        .and_then(|()| set_default("MELON_REQUIRE_REAL_GRAPHICS", "1"))
    {
        return fail(error);
    }
    if is_strict_opengl_name(&config.backend_name) {
        if let Err(error) = set_value("MELON_DISABLE_AUTO_ANGLE_FALLBACK", "1")
            .and_then(|()| set_value("MELON_SOFTWARE_WINDOW_FALLBACK", "0"))
        {
            return fail(error);
        }
    }
    if !direct_vulkan {
        return PolicyOutcome {
            ok: true,
            ..Default::default()
        };
    }
    if is_lavapipe_backend(&config.backend_name) {
        // Pin the software Vulkan ICD.
        // VK_DRIVER_FILES also marks the ICD as user-picked, so the
        // hardware GPU policy below leaves it alone.
        let directories: Vec<PathBuf> =
            ICD_DIRECTORIES.iter().map(PathBuf::from).collect();
        let manifest = find_lavapipe_icd_manifest(&directories);
        if manifest.is_empty() {
            return fail(
                "software Vulkan (Mesa Lavapipe) is not installed".to_string(),
            );
        }
        if let Err(error) = set_value("VK_DRIVER_FILES", &manifest)
            .and_then(|()| set_value("VK_ICD_FILENAMES", &manifest))
        {
            return fail(error);
        }
        eprint!("  [runtime] vulkan: software Vulkan (Lavapipe) ICD={manifest}\n");
    }
    let gpus = detect_host_gpus();
    let mut icd = IcdPolicy {
        vendor: 0,
        user_pinned: false,
    };
    if let Err(error) = apply_vulkan_icd_policy(&gpus, &mut icd) {
        return fail(error);
    }
    if icd.vendor == 0 && !icd.user_pinned && config.probe_enabled {
        let probe_started = Instant::now();
        let devices = probe_host_vulkan_devices();
        eprint!(
            "  [runtime] vulkan devices={} (probe {} ms)\n",
            devices_name(devices),
            probe_started.elapsed().as_millis()
        );
        if devices == DEVICES_NONE || devices == DEVICES_SOFTWARE_ONLY {
            eprint!(
                "  [runtime] vulkan: no hardware Vulkan device; using the OpenGL backend (set VK_DRIVER_FILES to force Vulkan)\n"
            );
            return PolicyOutcome {
                ok: true,
                switch_to_opengl: true,
                ..Default::default()
            };
        }
    }
    let intel = icd.vendor == VENDOR_INTEL
        || (icd.vendor == 0 && gpus.iter().any(|g| g.vendor == VENDOR_INTEL));
    // Mesa's device-select layer is what honours DRI_PRIME and orders an
    // iGPU+dGPU pair on one Mesa ICD; keep it for a pinned AMD or Intel ICD.
    let mesa_pinned = icd.vendor == VENDOR_AMD || icd.vendor == VENDOR_INTEL;
    let result = set_default(
        "MELON_CLIENT_SETTINGS_OVERRIDES_JSON",
        VULKAN_CLIENT_SETTINGS_OVERRIDES,
    )
    .and_then(|()| {
        if intel {
            set_default("ANV_SYS_MEM_LIMIT", anv_sys_mem_limit_percent())
        } else {
            Ok(())
        }
    })
    .and_then(|()| {
        set_default(
            "MESA_VK_WSI_PRESENT_MODE",
            if unthrottled_presentation(config) {
                "immediate"
            } else {
                "mailbox"
            },
        )
    })
    .and_then(|()| {
        if intel {
            set_default("MESA_VK_ENABLE_SUBMIT_THREAD", "1")
        } else {
            Ok(())
        }
    })
    .and_then(|()| {
        if mesa_pinned {
            Ok(())
        } else {
            set_default("NODEVICE_SELECT", "1")
        }
    });
    match result {
        Ok(()) => PolicyOutcome {
            ok: true,
            ..Default::default()
        },
        Err(error) => fail(error),
    }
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

fn paths_from_json(value: Option<&Value>) -> Vec<PathBuf> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(PathBuf::from))
                .collect()
        })
        .unwrap_or_default()
}

fn paths_to_json(paths: &[PathBuf]) -> Value {
    Value::Array(
        paths
            .iter()
            .map(|p| Value::String(p.display().to_string()))
            .collect(),
    )
}

#[no_mangle]
pub extern "C" fn melon_glp_select_manifest(
    directories_json: *const c_char,
    vendor: *const c_char,
) -> *mut c_char {
    let dirs: Vec<PathBuf> =
        serde_json::from_str(&cstr(directories_json)).unwrap_or_default();
    out_string(&select_vulkan_icd_manifest(&dirs, &cstr(vendor)))
}

#[no_mangle]
pub extern "C" fn melon_glp_icd_directories(
    xdg_data_home: *const c_char,
    xdg_data_dirs: *const c_char,
    home: *const c_char,
) -> *mut c_char {
    let get = |p: *const c_char| -> Option<String> {
        if p.is_null() {
            None
        } else {
            Some(cstr(p))
        }
    };
    let dirs = vulkan_icd_directories(
        get(xdg_data_home).as_deref(),
        get(xdg_data_dirs).as_deref(),
        get(home).as_deref(),
    );
    out_string(&paths_to_json(&dirs).to_string())
}

#[no_mangle]
pub extern "C" fn melon_glp_select_host_icd(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let gpus: Vec<HostGpu> = input
        .get("gpus")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .map(|g| HostGpu {
                    vendor: g
                        .get("vendor")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u32,
                    kernel_driver: g
                        .get("kernel_driver")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let directories = paths_from_json(input.get("directories"));
    let prefer = input
        .get("prefer_discrete")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let selection = select_host_vulkan_icd(&gpus, &directories, prefer);
    out_string(
        &json!({
            "manifest": selection.manifest,
            "vendor": selection.vendor,
            "skipped": selection.skipped,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_glp_probe_devices() -> i32 {
    probe_host_vulkan_devices()
}

#[no_mangle]
pub extern "C" fn melon_glp_detect_gpus() -> *mut c_char {
    let gpus = detect_host_gpus();
    out_string(
        &Value::Array(
            gpus.iter()
                .map(|g| {
                    json!({
                        "vendor": g.vendor,
                        "kernel_driver": g.kernel_driver,
                    })
                })
                .collect(),
        )
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_glp_host_library_directories(
    ld_so_conf: *const c_char,
) -> *mut c_char {
    out_string(
        &paths_to_json(&host_library_directories(Path::new(&cstr(ld_so_conf))))
            .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_glp_icd_manifest_library(manifest: *const c_char) -> *mut c_char {
    out_string(&icd_manifest_library(Path::new(&cstr(manifest))))
}

#[no_mangle]
pub extern "C" fn melon_glp_resolve_icd_library(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let library = input
        .get("library")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let directories = paths_from_json(input.get("directories"));
    let load = resolve_host_icd_library(&library, &directories);
    out_string(
        &json!({
            "outcome": load.outcome,
            "preloads": load.preloads,
            "error": load.error,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_glp_load_pinned_icds(manifests: *const c_char) -> i32 {
    if load_pinned_host_icds(&cstr(manifests)) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn melon_glp_apply_policy(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let config = PolicyConfig {
        backend_name: input
            .get("backend_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        backend_unknown: input
            .get("backend_unknown")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        is_vulkan: input
            .get("is_vulkan")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        vsync_mode: input
            .get("vsync_mode")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        frame_rate_unlimited: input
            .get("frame_rate_unlimited")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        probe_enabled: input
            .get("probe_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    };
    let outcome = apply_policy(&config);
    out_string(
        &json!({
            "ok": outcome.ok,
            "error": outcome.error,
            "switch_to_opengl": outcome.switch_to_opengl,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_glp_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("melon-glp-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_manifest(dir: &Path, name: &str) {
        std::fs::write(
            dir.join(name),
            format!(r#"{{"ICD":{{"library_path":"lib{name}.so"}}}}"#),
        )
        .unwrap();
    }

    #[test]
    fn manifest_selection_rules() {
        let dir = temp_dir("manifest");
        write_manifest(&dir, "nvidia_icd.json");
        write_manifest(&dir, "nvidia_icd.x86_64.json");
        write_manifest(&dir, "nvidia_icd.i686.json");
        write_manifest(&dir, "other.json");
        // Native-arch manifest wins over the generic one.
        let chosen = select_vulkan_icd_manifest(&[dir.clone()], "nvidia_icd");
        assert!(chosen.ends_with("nvidia_icd.x86_64.json"), "{chosen}");
        // Foreign-arch-only directory yields nothing for that vendor.
        let dir2 = temp_dir("manifest2");
        write_manifest(&dir2, "nvidia_icd.i686.json");
        assert_eq!(select_vulkan_icd_manifest(&[dir2], "nvidia_icd"), "");
        assert_eq!(select_vulkan_icd_manifest(&[dir], ""), "");
    }

    #[test]
    fn host_selection_ordering() {
        let dir = temp_dir("select");
        write_manifest(&dir, "nvidia_icd.json");
        write_manifest(&dir, "radeon_icd.json");
        write_manifest(&dir, "intel_icd.json");
        write_manifest(&dir, "intel_hasvk_icd.json");
        let gpus = vec![
            HostGpu { vendor: VENDOR_INTEL, kernel_driver: "i915".to_string() },
            HostGpu { vendor: VENDOR_AMD, kernel_driver: "amdgpu".to_string() },
            HostGpu { vendor: VENDOR_NVIDIA, kernel_driver: "nvidia".to_string() },
        ];
        let discrete = select_host_vulkan_icd(&gpus, &[dir.clone()], true);
        assert_eq!(discrete.vendor, VENDOR_NVIDIA);
        assert!(discrete.manifest.ends_with("nvidia_icd.json"));
        let integrated = select_host_vulkan_icd(&gpus, &[dir.clone()], false);
        assert_eq!(integrated.vendor, VENDOR_INTEL);
        // Intel pins both ANV and hasvk, colon-separated.
        assert!(integrated.manifest.contains("intel_icd.json"), "{}", integrated.manifest);
        assert!(integrated.manifest.contains("intel_hasvk_icd.json"), "{}", integrated.manifest);
        // Radeon-bound AMD has no Vulkan support and is reported skipped.
        let gpus = vec![HostGpu {
            vendor: VENDOR_AMD,
            kernel_driver: "radeon".to_string(),
        }];
        let none = select_host_vulkan_icd(&gpus, &[dir], true);
        assert!(none.manifest.is_empty());
        assert_eq!(none.skipped.len(), 1);
        assert!(none.skipped[0].contains("has no Vulkan support"), "{}", none.skipped[0]);
    }

    #[test]
    fn directories_and_manifest_library() {
        let dirs = vulkan_icd_directories(Some("/home/u/.local/share"), None, Some("/home/u"));
        assert!(dirs[0].ends_with("/usr/share/vulkan/icd.d"));
        assert!(dirs.iter().any(|d| d.ends_with("/home/u/.local/share/vulkan/icd.d")));
        assert!(dirs.iter().any(|d| d.ends_with("/run/opengl-driver/share/vulkan/icd.d")));
        let rel = vulkan_icd_directories(Some("relative/path"), None, None);
        assert!(!rel.iter().any(|d| d.to_string_lossy().contains("relative/path")));

        let dir = temp_dir("libpath");
        let manifest = dir.join("x_icd.json");
        std::fs::write(
            &manifest,
            r#"{"ICD":{"library_path":"libfoo.so"}}"#,
        )
        .unwrap();
        // A bare soname (no slash) is returned as-is.
        assert_eq!(icd_manifest_library(&manifest), "libfoo.so");
        std::fs::write(
            &manifest,
            r#"{"ICD":{"library_path":"sub/libfoo.so"}}"#,
        )
        .unwrap();
        assert_eq!(
            icd_manifest_library(&manifest),
            dir.join("sub/libfoo.so").display().to_string()
        );
        std::fs::write(
            &manifest,
            r#"{"ICD":{"library_path":"/usr/lib/libfoo.so"}}"#,
        )
        .unwrap();
        assert_eq!(icd_manifest_library(&manifest), "/usr/lib/libfoo.so");
        std::fs::write(&manifest, "not json").unwrap();
        assert_eq!(icd_manifest_library(&manifest), "");
    }

    #[test]
    fn ld_so_conf_parsing() {
        let dir = temp_dir("ldconf");
        std::fs::create_dir_all(dir.join("conf.d")).unwrap();
        std::fs::write(
            dir.join("conf.d/a.conf"),
            "/opt/vendor/lib\n/lib64\n# comment\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("main.conf"),
            format!("include {}/conf.d/*.conf\n/usr/lib64,extra:stuff\n", dir.display()),
        )
        .unwrap();
        let dirs = host_library_directories(&dir.join("main.conf"));
        assert!(dirs.contains(&PathBuf::from("/opt/vendor/lib")), "{dirs:?}");
        assert!(dirs.contains(&PathBuf::from("/lib64")));
        assert!(dirs.contains(&PathBuf::from("/usr/lib64")));
        // Second /lib64 from defaults is deduped.
        assert_eq!(dirs.iter().filter(|d| *d == &PathBuf::from("/lib64")).count(), 1);
    }

    #[test]
    fn pci_vendor_strtoul_semantics() {
        assert_eq!(parse_pci_vendor("0x1002"), Some(0x1002));
        assert_eq!(parse_pci_vendor("1002"), Some(0x1002));
        assert_eq!(parse_pci_vendor("0X10DE"), Some(0x10de));
        assert_eq!(parse_pci_vendor("0x"), Some(0));
        assert_eq!(parse_pci_vendor("0xZZZ"), Some(0));
        assert_eq!(parse_pci_vendor("xyz"), None);
        assert_eq!(parse_pci_vendor(""), None);
        assert_eq!(parse_pci_vendor("0x12345"), None);
        assert_eq!(parse_pci_vendor("-1"), None);
        assert_eq!(parse_pci_vendor("+8086"), Some(0x8086));
    }

    #[test]
    fn missing_library_parsing() {
        assert_eq!(
            missing_library("libfoo.so: cannot open shared object file: No such file"),
            "libfoo.so"
        );
        assert_eq!(
            missing_library("/abs/libfoo.so: cannot open shared object file"),
            ""
        );
        assert_eq!(missing_library("other error"), "");
    }

    #[test]
    fn lavapipe_manifest_discovery() {
        let dir = temp_dir("lavapipe");
        write_manifest(&dir, "lvp_icd.i686.json");
        write_manifest(&dir, "lvp_icd.x86_64.json");
        let found = find_lavapipe_icd_manifest(&[dir]);
        assert!(found.ends_with("lvp_icd.x86_64.json")
                    || found.ends_with("lvp_icd.i686.json"),
                "{found}");
        let empty = temp_dir("lavapipe-empty");
        assert_eq!(find_lavapipe_icd_manifest(&[empty]), "");
        assert!(is_zink_backend("zink"));
        assert!(is_zink_backend("opengl-zink"));
        assert!(!is_zink_backend("opengl"));
        assert!(is_lavapipe_backend("lavapipe"));
        assert!(is_lavapipe_backend("software-vulkan"));
        assert!(!is_lavapipe_backend("direct-vulkan"));
    }

    #[test]
    fn apply_policy_zink_env() {
        for key in [
            "MELON_GRAPHICS_BACKEND",
            "MELON_PRELOAD_VULKAN_SHIM",
            "MELON_REQUIRE_REAL_GRAPHICS",
            "MELON_DISABLE_AUTO_ANGLE_FALLBACK",
            "MELON_SOFTWARE_WINDOW_FALLBACK",
            "MESA_LOADER_DRIVER_OVERRIDE",
            "GALLIUM_DRIVER",
        ] {
            std::env::remove_var(key);
        }
        let config = PolicyConfig {
            backend_name: "zink".to_string(),
            backend_unknown: false,
            is_vulkan: false,
            vsync_mode: "auto".to_string(),
            frame_rate_unlimited: false,
            probe_enabled: true,
        };
        let outcome = apply_policy(&config);
        assert!(outcome.ok, "{}", outcome.error);
        assert!(!outcome.switch_to_opengl);
        assert_eq!(std::env::var("MELON_GRAPHICS_BACKEND").unwrap(), "zink");
        assert_eq!(std::env::var("MESA_LOADER_DRIVER_OVERRIDE").unwrap(), "zink");
        assert_eq!(std::env::var("GALLIUM_DRIVER").unwrap(), "zink");
        assert_eq!(std::env::var("MELON_PRELOAD_VULKAN_SHIM").unwrap(), "0");
        assert_eq!(std::env::var("MELON_DISABLE_AUTO_ANGLE_FALLBACK").unwrap(), "1");
        for key in [
            "MELON_GRAPHICS_BACKEND",
            "MELON_PRELOAD_VULKAN_SHIM",
            "MESA_LOADER_DRIVER_OVERRIDE",
            "GALLIUM_DRIVER",
        ] {
            std::env::remove_var(key);
        }
    }

    #[test]
    fn apply_policy_opengl_env() {
        for key in [
            "MELON_GRAPHICS_BACKEND",
            "MELON_PRELOAD_VULKAN_SHIM",
            "MELON_REQUIRE_REAL_GRAPHICS",
            "MELON_DISABLE_AUTO_ANGLE_FALLBACK",
            "MELON_SOFTWARE_WINDOW_FALLBACK",
        ] {
            std::env::remove_var(key);
        }
        let config = PolicyConfig {
            backend_name: "opengl".to_string(),
            backend_unknown: false,
            is_vulkan: false,
            vsync_mode: "auto".to_string(),
            frame_rate_unlimited: false,
            probe_enabled: true,
        };
        let outcome = apply_policy(&config);
        assert!(outcome.ok, "{}", outcome.error);
        assert!(!outcome.switch_to_opengl);
        assert_eq!(std::env::var("MELON_GRAPHICS_BACKEND").unwrap(), "opengl");
        assert_eq!(std::env::var("MELON_PRELOAD_VULKAN_SHIM").unwrap(), "0");
        assert_eq!(std::env::var("MELON_REQUIRE_REAL_GRAPHICS").unwrap(), "1");
        assert_eq!(std::env::var("MELON_DISABLE_AUTO_ANGLE_FALLBACK").unwrap(), "1");
        assert_eq!(std::env::var("MELON_SOFTWARE_WINDOW_FALLBACK").unwrap(), "0");
        for key in ["MELON_GRAPHICS_BACKEND", "MELON_PRELOAD_VULKAN_SHIM"] {
            std::env::remove_var(key);
        }
    }

    #[test]
    fn probe_and_resolve_smoke() {
        // On this host libvulkan may or may not exist; the probe must
        // return a valid enum either way and never hang.
        let devices = probe_host_vulkan_devices();
        assert!((0..=3).contains(&devices));
        let load = resolve_host_icd_library("libdefinitely-missing-melon.so", &[]);
        assert_eq!(load.outcome, LOAD_FAILS);
    }
}
