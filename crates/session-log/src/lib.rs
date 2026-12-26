//! Session log capture: forked tee process mirroring stdout/stderr to
//! a private session file and the terminal, plus the build/hardware
//! header. Rust port of src/runtime/session_log.cc.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const O_NOFOLLOW: i32 = 0o400000;
const O_CLOEXEC: i32 = 0o2000000;
const STDOUT_FILENO: i32 = 1;
const STDERR_FILENO: i32 = 2;
const F_DUPFD_CLOEXEC: i32 = 1030;
const F_SETPIPE_SZ: i32 = 1031;

extern "C" {
    fn localtime_r(timep: *const i64, result: *mut u8) -> *mut u8;
    fn strftime(
        s: *mut c_char,
        max: usize,
        format: *const c_char,
        tm: *const u8,
    ) -> usize;
    fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
    fn pipe2(fds: *mut i32, flags: i32) -> i32;
    fn fork() -> i32;
    fn _exit(status: i32) -> !;
    fn dup2(oldfd: i32, newfd: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buf: *mut u8, count: usize) -> isize;
    fn write(fd: i32, buf: *const u8, count: usize) -> isize;
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    fn fsync(fd: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
    fn signal(signum: i32, handler: usize) -> usize;
    fn getpid() -> i32;
    fn uname(buf: *mut u8) -> i32;
    fn unlink(path: *const c_char) -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x1;
const POLLHUP: i16 = 0x10;
const POLLERR: i16 = 0x8;

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn last_errno_text() -> String {
    errno_text(&std::io::Error::last_os_error())
}

type EnvMap = HashMap<String, String>;

fn env_enabled(env: &EnvMap, name: &str) -> bool {
    match env.get(name) {
        Some(value) => !value.is_empty() && value != "0",
        None => false,
    }
}

fn env_has_non_empty(env: &EnvMap, name: &str) -> bool {
    env.get(name).map(|v| !v.is_empty()).unwrap_or(false)
}

fn local_timestamp(epoch_secs: i64, format: &str) -> String {
    let format_cs = match CString::new(format) {
        Ok(cs) => cs,
        Err(_) => return "unknown".to_string(),
    };
    let mut tm = [0u8; 64];
    let mut output = [0u8; 64];
    unsafe {
        let local = localtime_r(&epoch_secs, tm.as_mut_ptr());
        if local.is_null() {
            return "unknown".to_string();
        }
        let n = strftime(
            output.as_mut_ptr() as *mut c_char,
            output.len(),
            format_cs.as_ptr(),
            tm.as_ptr(),
        );
        if n == 0 {
            return "unknown".to_string();
        }
    }
    String::from_utf8_lossy(&output[..output.iter().position(|b| *b == 0).unwrap_or(0)])
        .to_string()
}

fn iso_local_timestamp(epoch_secs: i64) -> String {
    let mut formatted = local_timestamp(epoch_secs, "%Y-%m-%dT%H:%M:%S%z");
    if formatted.len() >= 5 {
        let offset = formatted.len() - 5;
        let bytes = formatted.as_bytes();
        if (bytes[offset] == b'+' || bytes[offset] == b'-')
            && bytes[offset + 1].is_ascii_digit()
            && bytes[offset + 2].is_ascii_digit()
            && bytes[offset + 3].is_ascii_digit()
            && bytes[offset + 4].is_ascii_digit()
        {
            formatted.insert(formatted.len() - 2, ':');
        }
    }
    formatted
}

fn ensure_private_directory(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|e| {
        format!(
            "cannot create session log directory: {}",
            errno_text(&e)
        )
    })?;
    let metadata = std::fs::symlink_metadata(directory)
        .map_err(|_| "session log directory is invalid or a symlink".to_string())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("session log directory is invalid or a symlink".to_string());
    }
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| {
            format!(
                "cannot make session log directory private: {}",
                errno_text(&e)
            )
        })?;
    Ok(())
}

fn create_session_file(
    sessions: &Path,
    started_at_secs: i64,
) -> Result<(i32, PathBuf), String> {
    let timestamp = local_timestamp(started_at_secs, "%Y-%m-%d_%H-%M-%S");
    for collision in 1..=999 {
        let suffix = if collision == 1 {
            String::new()
        } else {
            format!("-{collision}")
        };
        let candidate = sessions.join(format!("{timestamp}{suffix}.log"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true)
            .create_new(true)
            .custom_flags(O_NOFOLLOW | O_CLOEXEC)
            .mode(0o600);
        match opts.open(&candidate) {
            Ok(file) => {
                use std::os::unix::io::IntoRawFd;
                return Ok((file.into_raw_fd(), candidate));
            }
            Err(e) => {
                if e.raw_os_error() == Some(17) {
                    continue;
                }
                return Err(format!(
                    "cannot create session log: {}",
                    errno_text(&e)
                ));
            }
        }
    }
    Err("too many Melon sessions started in the same second".to_string())
}

fn update_latest_link(logs_root: &Path, session: &Path) -> Result<(), String> {
    let latest = logs_root.join("latest.log");
    let temporary = logs_root.join(format!(".latest.log.{}", unsafe { getpid() }));
    let target = PathBuf::from("sessions").join(session.file_name().unwrap_or_default());
    unsafe {
        unlink(cstring_of(&temporary).as_ptr());
    }
    let linked = std::os::unix::fs::symlink(&target, &temporary)
        .map_err(|_| ())
        .or_else(|_| std::fs::hard_link(session, &temporary).map_err(|e| e));
    if let Err(e) = linked {
        return Err(format!(
            "cannot update latest.log: {}",
            errno_text(&e)
        ));
    }
    std::fs::rename(&temporary, &latest).map_err(|e| {
        let message = format!(
            "cannot replace latest.log: {}",
            errno_text(&e)
        );
        unsafe {
            unlink(cstring_of(&temporary).as_ptr());
        }
        message
    })
}

fn cstring_of(path: &Path) -> CString {
    CString::new(path.as_os_str().as_encoded_bytes()).unwrap_or_default()
}

fn write_all(fd: i32, data: &[u8]) -> bool {
    let mut offset = 0usize;
    while offset < data.len() {
        let written = unsafe { write(fd, data[offset..].as_ptr(), data.len() - offset) };
        if written < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(4) {
                continue;
            }
            return false;
        }
        if written == 0 {
            return false;
        }
        offset += written as usize;
    }
    true
}

// Copies output to the terminal on its own thread. A terminal that stops
// reading (paused, or a pipe nobody drains) must not stop the tee from
// reading the game's pipes, or the game blocks in write() while holding
// the stdio lock and every thread that logs stalls behind it. Past the
// cap, output is dropped from the terminal only; the session log still
// gets all of it.
struct TerminalWriter {
    inner: Arc<TerminalInner>,
}

struct TerminalInner {
    mutex: Mutex<TerminalState>,
    ready: Condvar,
    drained: Condvar,
}

struct TerminalState {
    queue: VecDeque<(i32, Vec<u8>)>,
    queued_bytes: usize,
    dropped_bytes: usize,
    writing: bool,
}

const MAX_QUEUED_BYTES: usize = 1 << 20;

impl TerminalWriter {
    fn new() -> TerminalWriter {
        let inner = Arc::new(TerminalInner {
            mutex: Mutex::new(TerminalState {
                queue: VecDeque::new(),
                queued_bytes: 0,
                dropped_bytes: 0,
                writing: false,
            }),
            ready: Condvar::new(),
            drained: Condvar::new(),
        });
        let thread_inner = inner.clone();
        drop(std::thread::spawn(move || terminal_run(thread_inner)));
        // Dropping the JoinHandle detaches the thread.
        TerminalWriter { inner }
    }

    fn write_chunk(&self, descriptor: i32, bytes: &[u8]) {
        let mut state = self.inner.mutex.lock().unwrap();
        if state.queued_bytes + bytes.len() > MAX_QUEUED_BYTES {
            state.dropped_bytes += bytes.len();
            return;
        }
        state.queue.push_back((descriptor, bytes.to_vec()));
        state.queued_bytes += bytes.len();
        self.inner.ready.notify_one();
    }

    fn drain(&self, timeout: Duration) {
        let state = self.inner.mutex.lock().unwrap();
        let deadline = std::time::Instant::now() + timeout;
        let mut state = state;
        loop {
            if state.queue.is_empty() && !state.writing {
                return;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return;
            }
            let (next, _) = self.inner.drained.wait_timeout(state, remaining).unwrap();
            state = next;
        }
    }
}

fn terminal_send(broken: &mut [i32; 2], descriptor: i32, bytes: &[u8]) {
    if descriptor == broken[0] || descriptor == broken[1] {
        return;
    }
    if !write_all(descriptor, bytes) {
        broken[if broken[0] < 0 { 0 } else { 1 }] = descriptor;
    }
}

fn terminal_run(inner: Arc<TerminalInner>) {
    let mut broken = [-1i32, -1];
    let mut state = inner.mutex.lock().unwrap();
    loop {
        while state.queue.is_empty() {
            state = inner.ready.wait(state).unwrap();
        }
        let (descriptor, bytes) = state.queue.pop_front().unwrap();
        state.queued_bytes -= bytes.len();
        let mut notice: Vec<u8> = Vec::new();
        if state.dropped_bytes != 0 {
            notice = format!(
                "[melon] terminal fell behind; {} bytes were left out here but are in the session log\n",
                state.dropped_bytes
            )
            .into_bytes();
            state.dropped_bytes = 0;
        }
        state.writing = true;
        drop(state);
        if !notice.is_empty() {
            terminal_send(&mut broken, descriptor, &notice);
        }
        terminal_send(&mut broken, descriptor, &bytes);
        let mut guard = inner.mutex.lock().unwrap();
        guard.writing = false;
        if guard.queue.is_empty() {
            inner.drained.notify_all();
        }
        state = guard;
    }
}

fn run_tee_process(
    stdout_reader: i32,
    stderr_reader: i32,
    log_descriptor: i32,
    original_stdout: i32,
    original_stderr: i32,
) {
    const SIG_IGN: usize = 1;
    for sig in [13, 2, 15, 1] {
        unsafe { signal(sig, SIG_IGN) };
    }
    let terminal = TerminalWriter::new();
    let mut readers = [stdout_reader, stderr_reader];
    let outputs = [original_stdout, original_stderr];
    let mut active = [true, true];
    let mut log_active = true;
    let mut buffer = vec![0u8; 32768];
    while active[0] || active[1] {
        let mut descriptors = [
            PollFd {
                fd: if active[0] { readers[0] } else { -1 },
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: if active[1] { readers[1] } else { -1 },
                events: POLLIN,
                revents: 0,
            },
        ];
        let result = unsafe { poll(descriptors.as_mut_ptr(), 2, -1) };
        if result < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(4) {
                continue;
            }
            break;
        }
        for index in 0..2 {
            if !active[index] || (descriptors[index].revents & (POLLIN | POLLHUP | POLLERR)) == 0 {
                continue;
            }
            let bytes = unsafe {
                read(
                    readers[index],
                    buffer.as_mut_ptr(),
                    buffer.len(),
                )
            };
            if bytes > 0 {
                let slice = &buffer[..bytes as usize];
                if log_active && !write_all(log_descriptor, slice) {
                    log_active = false;
                }
                terminal.write_chunk(outputs[index], slice);
            } else if bytes == 0
                || std::io::Error::last_os_error().raw_os_error() != Some(4)
            {
                unsafe { close(readers[index]) };
                readers[index] = -1;
                active[index] = false;
            }
        }
    }
    if log_active {
        unsafe { fsync(log_descriptor) };
    }
    unsafe { close(log_descriptor) };
    terminal.drain(Duration::from_secs(1));
}

// ------------------------------------------------------------- detection --

fn trim(value: &str) -> String {
    let trimmed = value.trim_matches(|c: char| c.is_whitespace());
    trimmed
        .chars()
        .map(|c| {
            if c == '"' || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn read_first_line(path: &Path) -> Option<String> {
    let text = std::fs::read(path).ok()?;
    let first = String::from_utf8_lossy(&text)
        .lines()
        .next()?
        .to_string();
    let trimmed = trim(&first);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn read_key(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read(path).ok()?;
    for line in String::from_utf8_lossy(&text).lines() {
        let Some(separator) = line.find('=') else {
            continue;
        };
        if &line[..separator] != key {
            continue;
        }
        let value = trim(&line[separator + 1..]);
        if !value.is_empty() {
            return Some(value);
        }
    }
    None
}

fn cpu_model() -> String {
    let Ok(text) = std::fs::read("/proc/cpuinfo") else {
        return read_first_line(Path::new("/sys/devices/soc0/machine"))
            .unwrap_or_else(|| "unknown".to_string());
    };
    let mut fallback = String::new();
    for line in String::from_utf8_lossy(&text).lines() {
        let Some(separator) = line.find(':') else {
            continue;
        };
        let key = trim(&line[..separator]);
        let value = trim(&line[separator + 1..]);
        if value.is_empty() {
            continue;
        }
        if key == "model name" {
            return value;
        }
        if fallback.is_empty() && (key == "Hardware" || key == "Processor") {
            fallback = value;
        }
    }
    if !fallback.is_empty() {
        return fallback;
    }
    read_first_line(Path::new("/sys/devices/soc0/machine"))
        .unwrap_or_else(|| "unknown".to_string())
}

fn total_memory() -> String {
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return "unknown".to_string();
    };
    let mut tokens = text.split_whitespace();
    while let Some(key) = tokens.next() {
        if key == "MemTotal:" {
            return match tokens.next().and_then(|n| n.parse::<u64>().ok()) {
                Some(kibibytes) => format!("{}MiB", (kibibytes + 512) / 1024),
                None => "unknown".to_string(),
            };
        }
    }
    "unknown".to_string()
}

fn hex_id(value: Option<String>) -> String {
    let Some(mut result) = value else {
        return String::new();
    };
    result = trim(&result);
    if result.len() > 2 && result.starts_with("0x") || result.len() > 2 && result.starts_with("0X") {
        result.drain(..2);
    }
    result = result.to_ascii_lowercase();
    if result.len() != 4
        || !result.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return String::new();
    }
    result
}

#[derive(Default)]
struct PciName {
    vendor: String,
    device: String,
}

fn find_pci_name(vendor_id: &str, device_id: &str) -> PciName {
    const DATABASES: [&str; 3] = [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ];
    for database in DATABASES {
        let Ok(text) = std::fs::read_to_string(database) else {
            continue;
        };
        let mut result = PciName::default();
        let mut matching_vendor = false;
        'lines: for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !line.starts_with('\t') {
                if matching_vendor {
                    break 'lines;
                }
                if line.len() >= 6
                    && line[..4.min(line.len())] == *vendor_id
                    && line.as_bytes()[4] == b' '
                    && line.as_bytes()[5] == b' '
                {
                    matching_vendor = true;
                    result.vendor = trim(&line[6..]);
                }
                continue;
            }
            if !matching_vendor || line.len() < 7 || line.as_bytes()[1] == b'\t' {
                continue;
            }
            if &line[1..5] == device_id && &line[5..7] == "  " {
                result.device = trim(&line[7..]);
                return result;
            }
        }
        if !result.vendor.is_empty() {
            return result;
        }
    }
    PciName::default()
}

fn pci_vendor_fallback(vendor_id: &str) -> String {
    match vendor_id {
        "1002" => "AMD".to_string(),
        "10de" => "NVIDIA".to_string(),
        "8086" => "Intel".to_string(),
        "13b5" => "Arm".to_string(),
        "5143" => "Qualcomm".to_string(),
        "14e4" => "Broadcom".to_string(),
        "1af4" => "Virtio".to_string(),
        "15ad" => "VMware".to_string(),
        other => format!("PCI {other}"),
    }
}

fn device_node_name(name: &str, prefix: &str) -> bool {
    name.len() > prefix.len()
        && name.starts_with(prefix)
        && name[prefix.len()..].bytes().all(|b| b.is_ascii_digit())
}

#[derive(Default)]
struct GraphicsHardware {
    devices: String,
    drivers: String,
}

fn detect_graphics_hardware() -> GraphicsHardware {
    let mut render_nodes: Vec<PathBuf> = Vec::new();
    let mut card_nodes: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if device_node_name(&name, "renderD") {
                render_nodes.push(entry.path());
            } else if device_node_name(&name, "card") {
                card_nodes.push(entry.path());
            }
        }
    }
    let mut nodes = if render_nodes.is_empty() {
        card_nodes
    } else {
        render_nodes
    };
    nodes.sort();
    let mut seen: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut drivers: Vec<String> = Vec::new();
    for node in nodes {
        let Ok(device) = std::fs::canonicalize(node.join("device")) else {
            continue;
        };
        let identity = device.display().to_string();
        if seen.contains(&identity) {
            continue;
        }
        seen.push(identity);
        let mut driver = std::fs::read_link(device.join("driver"))
            .ok()
            .and_then(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_string())
            })
            .unwrap_or_default();
        if driver.is_empty() {
            driver = read_key(&device.join("uevent"), "DRIVER")
                .unwrap_or_else(|| "unknown".to_string());
        }
        let vendor_id = hex_id(read_first_line(&device.join("vendor")));
        let device_id = hex_id(read_first_line(&device.join("device")));
        let mut name =
            read_first_line(&device.join("product_name")).unwrap_or_default();
        if name.is_empty() && !vendor_id.is_empty() && !device_id.is_empty() {
            let pci = find_pci_name(&vendor_id, &device_id);
            let vendor = if pci.vendor.is_empty() {
                pci_vendor_fallback(&vendor_id)
            } else {
                pci.vendor
            };
            name = if pci.device.is_empty() {
                format!("{vendor} device {device_id}")
            } else {
                format!("{vendor} {}", pci.device)
            };
        }
        if name.is_empty() {
            name = driver.clone();
        }
        names.push(trim(&name));
        drivers.push(trim(&driver));
    }
    if names.is_empty() {
        return GraphicsHardware {
            devices: "unknown".to_string(),
            drivers: "unknown".to_string(),
        };
    }
    GraphicsHardware {
        devices: names.join("; "),
        drivers: drivers.join("; "),
    }
}

fn executable_path() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

fn is_within(child: &Path, parent: &Path) -> bool {
    // Lexical containment, mirroring std::filesystem::lexically_relative.
    let child_parts: Vec<String> = child
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let parent_parts: Vec<String> = parent
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    child_parts.len() >= parent_parts.len()
        && child_parts[..parent_parts.len()] == parent_parts[..]
}

fn display_path(path: &Path, home: &Path) -> String {
    if path.as_os_str().is_empty() {
        return "unknown".to_string();
    }
    if is_within(path, home) {
        let relative = path.strip_prefix(home).unwrap_or(path);
        return format!("~/{}", relative.display());
    }
    path.display().to_string()
}

fn package_kind(env: &EnvMap, executable: &Path) -> &'static str {
    if env_has_non_empty(env, "FLATPAK_ID") {
        return "flatpak";
    }
    if env_has_non_empty(env, "APPIMAGE") {
        return "appimage";
    }
    if env_has_non_empty(env, "APPDIR") {
        return "portable";
    }
    let path = executable.display().to_string();
    if path.starts_with("/usr/") || path.starts_with("/opt/") || path.starts_with("/app/") {
        return "system-install";
    }
    "local-build"
}

fn display_server(env: &EnvMap) -> &'static str {
    if env_has_non_empty(env, "WAYLAND_DISPLAY") {
        "wayland"
    } else if env_has_non_empty(env, "DISPLAY") {
        "x11"
    } else {
        "none"
    }
}

// ---------------------------------------------------------------- session --

#[derive(Clone, Debug, Default)]
pub struct BuildInformation {
    pub version: String,
    pub revision: String,
    pub git_commit: String,
    pub git_dirty: String,
    pub build_type: String,
    pub compiler: String,
    pub target: String,
}

impl BuildInformation {
    fn from_json(value: &Value) -> BuildInformation {
        let get = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        BuildInformation {
            version: get("version"),
            revision: get("revision"),
            git_commit: get("git_commit"),
            git_dirty: get("git_dirty"),
            build_type: get("build_type"),
            compiler: get("compiler"),
            target: get("target"),
        }
    }
    fn to_json(&self) -> Value {
        json!({
            "version": self.version,
            "revision": self.revision,
            "git_commit": self.git_commit,
            "git_dirty": self.git_dirty,
            "build_type": self.build_type,
            "compiler": self.compiler,
            "target": self.target,
        })
    }
}

pub fn format_build_version(build: &BuildInformation) -> String {
    let mut text = build.version.clone();
    if build.revision != "unknown" && build.revision != "0" {
        text.push_str(&format!(" r{}", build.revision));
    }
    if build.git_commit != "unknown" {
        let short = &build.git_commit[..build.git_commit.len().min(7)];
        // The version string already carries the commit (0.7.3+g5bb3147).
        if text.ends_with(&format!("+g{short}")) {
            if build.git_dirty == "true" {
                text.push_str(" (modified)");
            }
        } else {
            text.push_str(&format!(" ({short})"));
            if build.git_dirty == "true" {
                text.truncate(text.len() - 1);
                text.push_str(", modified)");
            }
        }
    }
    text
}

#[derive(Default)]
pub struct SessionLogState {
    pub attempted: bool,
    pub active: bool,
    pub original_stdout: i32,
    pub original_stderr: i32,
    pub logger_pid: i32,
    pub started_at_secs: i64,
    pub path: PathBuf,
    pub latest_path: PathBuf,
    pub error: String,
    pub warning: String,
}

impl SessionLogState {
    pub fn new() -> SessionLogState {
        SessionLogState {
            original_stdout: -1,
            original_stderr: -1,
            logger_pid: -1,
            ..Default::default()
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "attempted": self.attempted,
            "active": self.active,
            "path": self.path.display().to_string(),
            "latest_path": self.latest_path.display().to_string(),
            "error": self.error,
            "warning": self.warning,
            "original_stdout": self.original_stdout,
            "original_stderr": self.original_stderr,
            "logger_pid": self.logger_pid,
            "started_at_secs": self.started_at_secs,
        })
    }
}

fn close_quietly(fd: i32) {
    if fd >= 0 {
        unsafe { close(fd) };
    }
}

fn reap_logger(child: i32) {
    const WNOHANG: i32 = 1;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let reaped = unsafe { waitpid(child, std::ptr::null_mut(), WNOHANG) };
        if reaped == child || (reaped < 0 && std::io::Error::last_os_error().raw_os_error() != Some(4)) {
            return;
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    unsafe { kill(child, 9) };
    while unsafe { waitpid(child, std::ptr::null_mut(), 0) } < 0 {
        if std::io::Error::last_os_error().raw_os_error() != Some(4) {
            break;
        }
    }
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

pub fn start_session(
    state: &mut SessionLogState,
    env: &EnvMap,
    logs_root: &Path,
    started_at_secs: i64,
) {
    state.started_at_secs = started_at_secs;
    if env_enabled(env, "MELON_DISABLE_SESSION_LOG")
        || env_enabled(env, "MELON_ISOLATED_CANARY")
    {
        return;
    }
    state.attempted = true;
    preload_nss_modules();

    let sessions = logs_root.join("sessions");
    if let Err(error) = ensure_private_directory(logs_root) {
        state.error = error;
        return;
    }
    if let Err(error) = ensure_private_directory(&sessions) {
        state.error = error;
        return;
    }
    let (log_descriptor, session_path) = match create_session_file(&sessions, started_at_secs) {
        Ok(v) => v,
        Err(error) => {
            state.error = error;
            return;
        }
    };
    state.path = session_path;
    state.latest_path = logs_root.join("latest.log");

    let mut stdout_pipe = [-1i32, -1];
    let mut stderr_pipe = [-1i32, -1];
    let original_stdout = unsafe { fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 3) };
    let original_stderr = unsafe { fcntl(STDERR_FILENO, F_DUPFD_CLOEXEC, 3) };
    let pipes_ok = original_stdout >= 0
        && original_stderr >= 0
        && unsafe { pipe2(stdout_pipe.as_mut_ptr(), O_CLOEXEC) } == 0
        && unsafe { pipe2(stderr_pipe.as_mut_ptr(), O_CLOEXEC) } == 0;
    if !pipes_ok {
        let message = format!(
            "cannot prepare session log streams: {}",
            last_errno_text()
        );
        for fd in [stdout_pipe[0], stdout_pipe[1], stderr_pipe[0], stderr_pipe[1], original_stdout, original_stderr] {
            close_quietly(fd);
        }
        unsafe { close(log_descriptor) };
        let _ = std::fs::remove_file(&state.path);
        state.error = message;
        return;
    }
    state.original_stdout = original_stdout;
    state.original_stderr = original_stderr;
    // 64 KiB pipes block every logging thread while the writer waits on
    // disk. Best effort: the kernel may refuse past the user's quota.
    unsafe {
        fcntl(stdout_pipe[1], F_SETPIPE_SZ, 1 << 20);
        fcntl(stderr_pipe[1], F_SETPIPE_SZ, 1 << 20);
    }

    let child = unsafe { fork() };
    if child < 0 {
        let message = format!(
            "cannot start session log writer: {}",
            last_errno_text()
        );
        for fd in [stdout_pipe[0], stdout_pipe[1], stderr_pipe[0], stderr_pipe[1], original_stdout, original_stderr] {
            close_quietly(fd);
        }
        state.original_stdout = -1;
        state.original_stderr = -1;
        unsafe { close(log_descriptor) };
        let _ = std::fs::remove_file(&state.path);
        state.error = message;
        return;
    }
    if child == 0 {
        unsafe { close(stdout_pipe[1]) };
        unsafe { close(stderr_pipe[1]) };
        run_tee_process(
            stdout_pipe[0],
            stderr_pipe[0],
            log_descriptor,
            original_stdout,
            original_stderr,
        );
        unsafe { _exit(0) };
    }

    unsafe { close(stdout_pipe[0]) };
    unsafe { close(stderr_pipe[0]) };
    unsafe { close(log_descriptor) };
    let mut redirect_error: i32 = 0;
    let stdout_redirected = unsafe { dup2(stdout_pipe[1], STDOUT_FILENO) } == STDOUT_FILENO;
    if !stdout_redirected {
        redirect_error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    }
    let stderr_redirected = unsafe { dup2(stderr_pipe[1], STDERR_FILENO) } == STDERR_FILENO;
    if !stderr_redirected && redirect_error == 0 {
        redirect_error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    }
    unsafe { close(stdout_pipe[1]) };
    unsafe { close(stderr_pipe[1]) };
    if !stdout_redirected || !stderr_redirected {
        if stdout_redirected {
            unsafe { dup2(original_stdout, STDOUT_FILENO) };
        }
        if stderr_redirected {
            unsafe { dup2(original_stderr, STDERR_FILENO) };
        }
        close_quietly(original_stdout);
        close_quietly(original_stderr);
        state.original_stdout = -1;
        state.original_stderr = -1;
        while unsafe { waitpid(child, std::ptr::null_mut(), 0) } < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(4)
        {
        }
        let message = std::io::Error::from_raw_os_error(redirect_error).to_string();
        let message = match message.rfind(" (os error ") {
            Some(at) => message[..at].to_string(),
            None => message,
        };
        state.error = format!("cannot activate session log streams: {message}");
        let _ = std::fs::remove_file(&state.path);
        return;
    }

    state.logger_pid = child;
    state.active = true;
    if let Err(warning) = update_latest_link(logs_root, &state.path) {
        state.warning = warning;
    }
}

pub fn stop_session(state: &mut SessionLogState) {
    if !state.active {
        return;
    }
    unsafe {
        dup2(state.original_stdout, STDOUT_FILENO);
        dup2(state.original_stderr, STDERR_FILENO);
    }
    close_quietly(state.original_stdout);
    close_quietly(state.original_stderr);
    state.original_stdout = -1;
    state.original_stderr = -1;
    reap_logger(state.logger_pid);
    state.logger_pid = -1;
    state.active = false;
}

fn uname_field(offset: usize, buf: &[u8]) -> String {
    let slice = &buf[offset..offset + 65];
    let end = slice.iter().position(|b| *b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).to_string()
}

pub fn session_header(
    state: &SessionLogState,
    env: &EnvMap,
    home: &Path,
    config_file: &Path,
    graphics_backend: &str,
    build: &BuildInformation,
) -> String {
    let executable = executable_path();
    let mut system_buf = [0u8; 390];
    let has_system = unsafe { uname(system_buf.as_mut_ptr()) } == 0;
    let graphics = detect_graphics_hardware();
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);

    let mut output = format!(
        "[melon] version={} commit={}",
        build.version, build.git_commit
    );
    if build.git_dirty == "true" {
        output.push_str(" dirty=true");
    } else if build.git_dirty == "unknown" {
        output.push_str(" dirty=unknown");
    }
    output.push_str(&format!(
        " build={} compiler=\"{}\"\n",
        build.build_type, build.compiler
    ));
    output.push_str(&format!(
        "[melon] started={} package={} target={}",
        iso_local_timestamp(state.started_at_secs),
        package_kind(env, &executable),
        build.target
    ));
    if has_system {
        output.push_str(&format!(
            " host=\"{} {} {}\"",
            uname_field(0, &system_buf),
            uname_field(130, &system_buf),
            uname_field(260, &system_buf)
        ));
    }
    output.push_str(&format!(" pid={}\n", unsafe { getpid() }));
    output.push_str(&format!(
        "[melon] cpu=\"{}\" threads={}",
        cpu_model(),
        if threads == 0 {
            "unknown".to_string()
        } else {
            threads.to_string()
        }
    ));
    output.push_str(&format!(
        " ram={} gpu=\"{}\" gpu_driver=\"{}\" display={} graphics={}\n",
        total_memory(),
        graphics.devices,
        graphics.drivers,
        display_server(env),
        if graphics_backend.is_empty() {
            "unknown"
        } else {
            graphics_backend
        }
    ));
    output.push_str(&format!(
        "[melon] executable={} config={}\n",
        display_path(&executable, home),
        display_path(config_file, home)
    ));
    output.push_str(&format!(
        "[melon] log={}\n",
        display_path(&state.path, home)
    ));
    if !state.warning.is_empty() {
        output.push_str(&format!("[melon] warning={}\n", state.warning));
    }
    output
}

pub fn read_latest_session_log(logs_root: &Path) -> Result<String, String> {
    let latest = logs_root.join("latest.log");
    match std::fs::read(&latest) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err("No log yet. Start Melon once, then copy it.".to_string())
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::IsADirectory
                || latest.is_dir()
            {
                Err(format!("Cannot read {}", latest.display()))
            } else {
                Err(format!(
                    "Cannot read {}: {}",
                    latest.display(),
                    errno_text(&e)
                ))
            }
        }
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

fn env_map(input: &Value) -> EnvMap {
    let mut map = HashMap::new();
    if let Some(obj) = input.get("env").and_then(|v| v.as_object()) {
        for (key, value) in obj {
            if let Some(s) = value.as_str() {
                map.insert(key.clone(), s.to_string());
            }
        }
    }
    map
}

#[no_mangle]
pub extern "C" fn melon_slog_create() -> *mut SessionLogState {
    Box::into_raw(Box::new(SessionLogState::new()))
}

#[no_mangle]
pub extern "C" fn melon_slog_start(
    handle: *mut SessionLogState,
    input_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() || input_json.is_null() {
        return out_string("{}");
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let env = env_map(&input);
    let logs_root = PathBuf::from(
        input
            .get("logs_root")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let started_at = input
        .get("started_at_secs")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let state = unsafe { &mut *handle };
    start_session(state, &env, &logs_root, started_at);
    out_string(&state.to_json().to_string())
}

#[no_mangle]
pub extern "C" fn melon_slog_stop(handle: *mut SessionLogState) {
    if !handle.is_null() {
        stop_session(unsafe { &mut *handle });
    }
}

#[no_mangle]
pub extern "C" fn melon_slog_destroy(handle: *mut SessionLogState) {
    if !handle.is_null() {
        let mut state = unsafe { Box::from_raw(handle) };
        stop_session(&mut state);
        drop(state);
    }
}

#[no_mangle]
pub extern "C" fn melon_slog_header(
    handle: *mut SessionLogState,
    input_json: *const c_char,
) -> *mut c_char {
    if handle.is_null() || input_json.is_null() {
        return out_string("");
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let env = env_map(&input);
    let home = PathBuf::from(
        input.get("home").and_then(|v| v.as_str()).unwrap_or(""),
    );
    let config_file = PathBuf::from(
        input
            .get("config_file")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let graphics_backend = input
        .get("graphics_backend")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let build = BuildInformation::from_json(
        input.get("build").unwrap_or(&Value::Null),
    );
    let state = unsafe { &*handle };
    out_string(&session_header(
        state,
        &env,
        &home,
        &config_file,
        graphics_backend,
        &build,
    ))
}

#[no_mangle]
pub extern "C" fn melon_slog_format_build_version(
    build_json: *const c_char,
) -> *mut c_char {
    if build_json.is_null() {
        return out_string("");
    }
    let input: Value =
        serde_json::from_str(&cstr(build_json)).unwrap_or(Value::Null);
    out_string(&format_build_version(&BuildInformation::from_json(&input)))
}

#[no_mangle]
pub extern "C" fn melon_slog_read_latest(logs_root: *const c_char) -> *mut c_char {
    if logs_root.is_null() {
        return out_string("{}");
    }
    let doc = match read_latest_session_log(Path::new(&cstr(logs_root))) {
        Ok(text) => json!({"ok": true, "text": text, "error": ""}),
        Err(error) => json!({"ok": false, "text": "", "error": error}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_slog_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(version: &str, revision: &str, commit: &str, dirty: &str) -> BuildInformation {
        BuildInformation {
            version: version.to_string(),
            revision: revision.to_string(),
            git_commit: commit.to_string(),
            git_dirty: dirty.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn format_version_cases() {
        assert_eq!(
            format_build_version(&build("0.4.0", "54", "8bb1521deadbeef", "false")),
            "0.4.0 r54 (8bb1521)"
        );
        assert_eq!(
            format_build_version(&build("0.4.0", "unknown", "8bb1521", "true")),
            "0.4.0 (8bb1521, modified)"
        );
        assert_eq!(
            format_build_version(&build("1.0.0", "0", "unknown", "unknown")),
            "1.0.0"
        );
        assert_eq!(
            format_build_version(&build("0.7.3+g5bb3147", "unknown", "5bb31472e1ad", "false")),
            "0.7.3+g5bb3147"
        );
        assert_eq!(
            format_build_version(&build("0.7.3+g5bb3147", "unknown", "5bb31472e1ad", "true")),
            "0.7.3+g5bb3147 (modified)"
        );
    }

    #[test]
    fn trim_and_hex_id() {
        assert_eq!(trim("  a \"b\"\tc  "), "a  b  c");
        assert_eq!(hex_id(Some("0X1002".to_string())), "1002");
        assert_eq!(hex_id(Some(" 10de ".to_string())), "10de");
        assert_eq!(hex_id(Some("xyz".to_string())), "");
        assert_eq!(hex_id(None), "");
    }

    #[test]
    fn timestamps_shape() {
        let iso = iso_local_timestamp(1_700_000_000);
        assert!(iso.len() >= 24, "{iso}");
        assert_eq!(&iso[10..11], "T");
        let stamp = local_timestamp(0, "%Y-%m-%d_%H-%M-%S");
        assert_eq!(stamp.len(), 19, "{stamp}");
    }

    #[test]
    fn header_contains_fields() {
        let root = std::env::temp_dir()
            .join(format!("melon-slog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        let mut state = SessionLogState::new();
        state.started_at_secs = 1_700_000_000;
        state.path = root.join("sessions").join("s.log");
        let env: EnvMap = HashMap::from([(
            "WAYLAND_DISPLAY".to_string(),
            "wayland-1".to_string(),
        )]);
        let header = session_header(
            &state,
            &env,
            &root,
            &root.join("config.yaml"),
            "direct-vulkan",
            &build("0.7.3", "54", "abc1234dead", "true"),
        );
        assert!(header.contains("[melon] version=0.7.3 commit=abc1234dead dirty=true"), "{header}");
        assert!(header.contains("display=wayland"), "{header}");
        assert!(header.contains("graphics=direct-vulkan"), "{header}");
        assert!(header.contains(&format!("log=sessions/s.log").replace("log=", "log=~/")), "{header}");
        assert!(header.contains("executable="), "{header}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disabled_start_is_inactive() {
        let mut state = SessionLogState::new();
        let env: EnvMap = HashMap::from([(
            "MELON_DISABLE_SESSION_LOG".to_string(),
            "1".to_string(),
        )]);
        start_session(&mut state, &env, Path::new("/tmp/melon-slog-disabled"), 42);
        assert!(!state.attempted);
        assert!(!state.active);
        assert_eq!(state.started_at_secs, 42);
    }

    #[test]
    fn read_latest_missing_and_ok() {
        let root = std::env::temp_dir()
            .join(format!("melon-slog-latest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let err = read_latest_session_log(&root).unwrap_err();
        assert_eq!(err, "No log yet. Start Melon once, then copy it.");
        std::fs::write(root.join("latest.log"), b"hello log").unwrap();
        assert_eq!(read_latest_session_log(&root).unwrap(), "hello log");
        let _ = std::fs::remove_dir_all(&root);
    }
}
