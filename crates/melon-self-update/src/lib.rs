//! Melon self-update: check GitHub for a newer release and install it
//! after verifying the signed SHA256SUMS and the downloaded file.
//! Rust port of src/update/melon_self_update.cc. HTTP transfers,
//! release parsing, Ed25519 verification, version comparison, and
//! state files arrive through the Ops callbacks (the C++ wrappers are
//! backed by the http-download and melon-release Rust crates).

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/dissering/Melon/releases/latest";
pub const RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/dissering/Melon/releases/download/";
pub const SUMS_ASSET: &str = "SHA256SUMS";
pub const SUMS_SIGNATURE_ASSET: &str = "SHA256SUMS.sig";
pub const CHECK_INTERVAL_SECS: i64 = 6 * 3600;

const MAX_ASSET_BYTES: usize = 1 << 30;
const MAX_SUMS_BYTES: usize = 64 * 1024;
const DOWNLOAD_HOSTS: [&str; 3] = [
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];

pub const KIND_APPIMAGE: i32 = 0;
pub const KIND_ARCH: i32 = 1;
pub const KIND_DEB: i32 = 2;
pub const KIND_RPM: i32 = 3;
pub const KIND_FLATPAK: i32 = 4;
pub const KIND_NIX: i32 = 5;
pub const KIND_SOURCE: i32 = 6;

pub fn kind_name(kind: i32) -> &'static str {
    match kind {
        KIND_APPIMAGE => "appimage",
        KIND_ARCH => "arch",
        KIND_DEB => "deb",
        KIND_RPM => "rpm",
        KIND_FLATPAK => "flatpak",
        KIND_NIX => "nix",
        _ => "source",
    }
}

pub fn kind_from_name(name: &str) -> i32 {
    match name {
        "appimage" => KIND_APPIMAGE,
        "arch" => KIND_ARCH,
        "deb" => KIND_DEB,
        "rpm" => KIND_RPM,
        "flatpak" => KIND_FLATPAK,
        "nix" => KIND_NIX,
        _ => KIND_SOURCE,
    }
}

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

extern "C" {
    fn send(fd: i32, buf: *const u8, len: usize, flags: i32) -> isize;
    fn flock(fd: i32, op: i32) -> i32;
    fn fsync(fd: i32) -> i32;
}

const MSG_NOSIGNAL: i32 = 0x4000;

fn say(descriptor: i32, message: &str) {
    if descriptor < 0 {
        return;
    }
    let packet = format!("P{message}");
    unsafe {
        send(descriptor, packet.as_ptr(), packet.len(), MSG_NOSIGNAL);
    }
}

#[derive(Clone, Debug, Default)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<String>,
    pub allowed_hosts: Vec<String>,
    pub ca_bundle: String,
    pub maximum_bytes: usize,
    pub connect_timeout_ms: i64,
    pub transfer_timeout_ms: i64,
    pub low_speed_bytes_per_second: i64,
    pub low_speed_seconds: i64,
    pub maximum_attempts: i32,
    pub retry_delay_ms: i64,
    pub maximum_redirects: i32,
    pub progress_label: String,
}

impl HttpRequest {
    fn small(url: &str, limit: usize) -> HttpRequest {
        HttpRequest {
            url: url.to_string(),
            allowed_hosts: DOWNLOAD_HOSTS.iter().map(|s| s.to_string()).collect(),
            maximum_bytes: limit,
            connect_timeout_ms: 5000,
            transfer_timeout_ms: 20000,
            low_speed_bytes_per_second: 1024,
            low_speed_seconds: 60,
            maximum_attempts: 2,
            retry_delay_ms: 2000,
            maximum_redirects: 5,
            progress_label: "Roblox".to_string(),
            ..Default::default()
        }
    }
    fn to_json(&self) -> Value {
        json!({
            "url": self.url,
            "headers": self.headers,
            "allowed_hosts": self.allowed_hosts,
            "ca_bundle": self.ca_bundle,
            "maximum_bytes": self.maximum_bytes,
            "connect_timeout_ms": self.connect_timeout_ms,
            "transfer_timeout_ms": self.transfer_timeout_ms,
            "low_speed_bytes_per_second": self.low_speed_bytes_per_second,
            "low_speed_seconds": self.low_speed_seconds,
            "maximum_attempts": self.maximum_attempts,
            "retry_delay_ms": self.retry_delay_ms,
            "maximum_redirects": self.maximum_redirects,
            "progress_label": self.progress_label,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct FetchOutcome {
    pub bytes: Vec<u8>,
    pub error: String,
}

#[derive(Clone, Debug, Default)]
pub struct DownloadOutcome {
    pub bytes_written: u64,
    pub sha256: String,
    pub error: String,
}

#[derive(Clone, Debug, Default)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default)]
pub struct MelonRelease {
    pub version: String,
    pub page: String,
    pub assets: Vec<ReleaseAsset>,
}

impl MelonRelease {
    fn find(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

#[derive(Clone, Debug, Default)]
pub struct InstallMethod {
    pub kind: i32,
    pub appimage: PathBuf,
    pub package: String,
    pub distro_version: String,
    pub self_update: bool,
    pub command: String,
    pub reason: String,
}

impl InstallMethod {
    fn to_json(&self) -> Value {
        json!({
            "kind": kind_name(self.kind),
            "appimage": self.appimage.display().to_string(),
            "package": self.package,
            "distro_version": self.distro_version,
            "self_update": self.self_update,
            "command": self.command,
            "reason": self.reason,
        })
    }
    fn from_json(value: &Value) -> InstallMethod {
        let get_str = |k: &str| {
            value
                .get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        InstallMethod {
            kind: kind_from_name(&get_str("kind")),
            appimage: PathBuf::from(get_str("appimage")),
            package: get_str("package"),
            distro_version: get_str("distro_version"),
            self_update: value
                .get("self_update")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            command: get_str("command"),
            reason: get_str("reason"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub data_root: PathBuf,
    pub cache_root: PathBuf,
    pub running_version: String,
    pub public_key_pem: String,
    pub method: InstallMethod,
}

/// Operations provided by the C++ wrapper (backed by the existing
/// Rust http-download / melon-release / update-state crates).
pub trait Ops {
    fn fetch(&self, request: &HttpRequest) -> FetchOutcome;
    fn download(&self, request: &HttpRequest, destination: &Path, progress_fd: i32) -> DownloadOutcome;
    fn run(&self, argv: &[String]) -> i32;
    fn now(&self) -> i64;
    fn parse_latest(&self, body: &[u8]) -> Result<MelonRelease, String>;
    fn parse_sums(&self, text: &[u8]) -> Result<BTreeMap<String, String>, String>;
    fn verify_ed25519(&self, message: &[u8], signature: &[u8], pem: &str) -> Result<(), String>;
    fn asset_name(&self, method: &InstallMethod, version: &str) -> Option<String>;
    fn compare_versions(&self, a: &str, b: &str) -> Option<i64>;
    fn read_state(&self, path: &Path) -> Value;
    fn write_state(&self, path: &Path, document: &Value);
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

fn sha256_file(file: &Path) -> Option<String> {
    let mut handle = std::fs::File::open(file).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match handle.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(format_hex(&hasher.finalize()))
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    let mut input = std::fs::File::open(from).map_err(|e| {
        format!("cannot read {}: {}", from.display(), errno_text(&e))
    })?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .custom_flags(0o2000000)
        .mode(0o600);
    let mut output = match opts.open(to) {
        Ok(f) => f,
        Err(e) => {
            return Err(format!(
                "cannot create {}: {}",
                to.display(),
                errno_text(&e)
            ))
        }
    };
    let mut buffer = vec![0u8; 64 * 1024];
    let result = (|| -> Result<(), String> {
        loop {
            match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    output.write_all(&buffer[..n]).map_err(|e| {
                        format!("cannot write {}: {}", to.display(), errno_text(&e))
                    })?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(format!(
                        "cannot read {}: {}",
                        from.display(),
                        errno_text(&e)
                    ))
                }
            }
        }
        if unsafe { fsync(output.as_raw_fd()) } != 0 {
            return Err(format!(
                "cannot sync {}: {}",
                to.display(),
                errno_text(&std::io::Error::last_os_error())
            ));
        }
        Ok(())
    })();
    drop(output);
    drop(input);
    if let Err(e) = result {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    Ok(())
}

fn sync_directory(directory: &Path) {
    if let Ok(dir) = std::fs::File::open(directory) {
        let _ = dir.sync_all();
    }
}

fn lock_exclusive_within(fd: i32, wait_ms: u64, what: &str) -> Result<(), String> {
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut announced = false;
    loop {
        let rc = unsafe { flock(fd, LOCK_EX | LOCK_NB) };
        if rc == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(4) {
            continue;
        }
        if e.raw_os_error() != Some(11) && e.raw_os_error() != Some(35) {
            return Err(format!("cannot lock {what}: {}", errno_text(&e)));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "another Melon held the {what} for {} s",
                wait_ms / 1000
            ));
        }
        if !announced {
            announced = true;
            eprint!("  [update] waiting for another Melon to release the {what}\n");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn store_root(env: &Environment) -> PathBuf {
    env.data_root.join("self-update")
}

fn string_field(object: &Value, key: &str) -> String {
    object
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn fetch_latest(
    env: &Environment,
    ops: &dyn Ops,
) -> Result<MelonRelease, String> {
    let mut request = HttpRequest::small(LATEST_RELEASE_URL, 512 * 1024);
    request.allowed_hosts = vec!["api.github.com".to_string()];
    request.headers = vec!["Accept: application/vnd.github+json".to_string()];
    let reply = ops.fetch(&request);
    if !reply.error.is_empty() {
        return Err(format!("cannot reach GitHub: {}", reply.error));
    }
    let release = ops.parse_latest(&reply.bytes)?;
    let mut assets = Vec::new();
    for asset in &release.assets {
        assets.push(Value::String(asset.name.clone()));
    }
    let _ = std::fs::create_dir_all(store_root(env));
    ops.write_state(
        &store_root(env).join("latest.json"),
        &json!({
            "checked_at": ops.now(),
            "version": release.version,
            "page": release.page,
            "assets": assets,
        }),
    );
    Ok(release)
}

fn compare_or_zero(ops: &dyn Ops, a: &str, b: &str) -> i64 {
    ops.compare_versions(a, b).unwrap_or(0)
}

fn pending_version(env: &Environment, ops: &dyn Ops) -> String {
    let installed = ops.read_state(&store_root(env).join("installed.json"));
    if !installed.is_object()
        || string_field(&installed, "kind") != kind_name(env.method.kind)
        || string_field(&installed, "appimage")
            != env.method.appimage.display().to_string()
    {
        return String::new();
    }
    let version = string_field(&installed, "version");
    if compare_or_zero(ops, &version, &env.running_version) > 0 {
        version
    } else {
        String::new()
    }
}

struct Verified {
    asset: String,
    sha256: String,
    file_url: String,
    file_size: u64,
}

fn verify_release(
    env: &Environment,
    ops: &dyn Ops,
    release: &MelonRelease,
) -> Result<Verified, String> {
    let name = ops.asset_name(&env.method, &release.version);
    let asset = name.as_deref().and_then(|n| release.find(n));
    let Some(asset) = asset else {
        return Err(format!(
            "Melon {} has no download for this install",
            release.version
        ));
    };
    let Some(sums) = release.find(SUMS_ASSET) else {
        return Err(format!("Melon {} is not signed", release.version));
    };
    let Some(signature) = release.find(SUMS_SIGNATURE_ASSET) else {
        return Err(format!("Melon {} is not signed", release.version));
    };
    let sums_text = ops.fetch(&HttpRequest::small(&sums.url, MAX_SUMS_BYTES));
    if !sums_text.error.is_empty() {
        return Err(format!(
            "cannot download SHA256SUMS: {}",
            sums_text.error
        ));
    }
    let signature_bytes =
        ops.fetch(&HttpRequest::small(&signature.url, 1024));
    if !signature_bytes.error.is_empty() {
        return Err(format!(
            "cannot download SHA256SUMS.sig: {}",
            signature_bytes.error
        ));
    }
    // The tag is signed with the sums: the AppImage's name never
    // changes, so an old release's signed files could otherwise be
    // republished as a new one.
    let mut message = format!("melon v{}\n", release.version).into_bytes();
    message.extend_from_slice(&sums_text.bytes);
    ops.verify_ed25519(&message, &signature_bytes.bytes, &env.public_key_pem)?;
    let table = ops.parse_sums(&sums_text.bytes)?;
    let asset_name = name.unwrap();
    let Some(entry) = table.get(&asset_name) else {
        return Err(format!(
            "the signed SHA256SUMS does not list {asset_name}"
        ));
    };
    Ok(Verified {
        asset: asset_name,
        sha256: entry.clone(),
        file_url: asset.url.clone(),
        file_size: asset.size,
    })
}

fn incoming_prefix(target: &Path) -> String {
    let filename = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    format!(".{filename}.new-")
}

fn remove_incoming_copies(target: &Path) {
    let prefix = incoming_prefix(target);
    let Some(parent) = target.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn install_appimage(
    env: &Environment,
    ops: &dyn Ops,
    file: &Path,
    sha256: &str,
) -> Result<(), String> {
    let _ = ops;
    let target = env.method.appimage.clone();
    let previous = PathBuf::from(format!("{}.previous", target.display()));
    let incoming = target.parent().map(|p| p.to_path_buf()).unwrap_or_default().join(
        format!("{}{}", incoming_prefix(&target), std::process::id()),
    );
    remove_incoming_copies(&target);
    copy_file(file, &incoming)?;
    if let Err(e) = std::fs::set_permissions(
        &incoming,
        std::fs::Permissions::from_mode(0o755),
    ) {
        let _ = std::fs::remove_file(&incoming);
        return Err(format!(
            "cannot make {} executable: {}",
            incoming.display(),
            errno_text(&e)
        ));
    }
    if sha256_file(&incoming).as_deref() != Some(sha256) {
        let _ = std::fs::remove_file(&incoming);
        return Err(format!(
            "{} does not match the signed SHA256SUMS",
            incoming.display()
        ));
    }
    let _ = std::fs::remove_file(&previous);
    if let Err(e) = std::fs::hard_link(&target, &previous) {
        eprint!(
            "[native-updater] warning: cannot keep {}: {}\n",
            previous.display(),
            errno_text(&e)
        );
    }
    if let Err(e) = std::fs::rename(&incoming, &target) {
        let _ = std::fs::remove_file(&incoming);
        return Err(format!(
            "cannot replace {}: {}",
            target.display(),
            errno_text(&e)
        ));
    }
    sync_directory(target.parent().unwrap_or(Path::new("")));
    Ok(())
}

fn pkexec_failure(status: i32) -> String {
    match status {
        126 => "the administrator prompt was dismissed".to_string(),
        127 => {
            "the administrator password was not accepted, or no authentication agent is running"
                .to_string()
        }
        s if s < 0 => "the package manager could not be started".to_string(),
        s => format!("the package manager exited with status {s}"),
    }
}

fn install_package(
    env: &Environment,
    ops: &dyn Ops,
    file: &Path,
) -> Result<(), String> {
    let mut argv: Vec<String> = vec!["pkexec".to_string()];
    match env.method.kind {
        KIND_DEB => argv.extend(["apt-get", "install", "-y"].map(String::from)),
        KIND_RPM => argv.extend(["dnf", "install", "-y"].map(String::from)),
        _ => return Err("Melon cannot install this kind of update".to_string()),
    }
    argv.push(file.display().to_string());
    let status = ops.run(&argv);
    if status != 0 {
        return Err(pkexec_failure(status));
    }
    Ok(())
}

// ------------------------------------------------------------------ API --

#[derive(Clone, Debug, Default)]
pub struct MelonStatus {
    pub installed: String,
    pub latest: Option<String>,
    pub installed_pending: String,
    pub page: String,
    pub method: InstallMethod,
    pub checked_at: i64,
    pub newer: bool,
    pub can_install: bool,
    pub note: String,
}

impl MelonStatus {
    pub fn to_json(&self) -> String {
        json!({
            "installed": self.installed,
            "latest": self.latest,
            "installed_pending": self.installed_pending,
            "page": self.page,
            "kind": kind_name(self.method.kind),
            "package": self.method.package,
            "checked_at": self.checked_at,
            "newer": self.newer,
            "can_install": self.can_install,
            "command": self.method.command,
            "note": self.note,
        })
        .to_string()
    }
    fn to_value(&self) -> Value {
        json!({
            "installed": self.installed,
            "latest": self.latest,
            "installed_pending": self.installed_pending,
            "page": self.page,
            "kind": kind_name(self.method.kind),
            "package": self.method.package,
            "checked_at": self.checked_at,
            "newer": self.newer,
            "can_install": self.can_install,
            "command": self.method.command,
            "note": self.note,
            "method": self.method.to_json(),
        })
    }
    fn from_value(value: &Value) -> MelonStatus {
        let get_str = |k: &str| string_field(value, k);
        MelonStatus {
            installed: get_str("installed"),
            latest: value
                .get("latest")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            installed_pending: get_str("installed_pending"),
            page: get_str("page"),
            method: value
                .get("method")
                .map(InstallMethod::from_json)
                .unwrap_or_default(),
            checked_at: value
                .get("checked_at")
                .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|u| u as i64)))
                .unwrap_or(0),
            newer: value.get("newer").and_then(|v| v.as_bool()).unwrap_or(false),
            can_install: value
                .get("can_install")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            note: get_str("note"),
        }
    }
}

pub fn check_melon_release(
    env: &Environment,
    ops: &dyn Ops,
    force: bool,
    offline: bool,
) -> Result<MelonStatus, String> {
    let mut status = MelonStatus::default();
    status.installed = env.running_version.clone();
    status.installed_pending = pending_version(env, ops);
    status.method = env.method.clone();
    let mut assets: Vec<String> = Vec::new();
    let last = ops.read_state(&store_root(env).join("latest.json"));
    let checked: i64 = if last.is_object() {
        match last.get("checked_at") {
            Some(v) if v.is_i64() || v.is_u64() => v
                .as_i64()
                .or_else(|| v.as_u64().map(|u| u as i64))
                .unwrap_or(0),
            _ => 0,
        }
    } else {
        0
    };
    let age = ops.now() - checked;
    let stale =
        !last.is_object() || age < 0 || age >= CHECK_INTERVAL_SECS;
    let mut release: Option<MelonRelease> = None;
    if !offline && (force || stale) {
        match fetch_latest(env, ops) {
            Ok(r) => release = Some(r),
            Err(e) => {
                if force || !last.is_object() {
                    return Err(e);
                }
            }
        }
    }
    if let Some(release) = &release {
        status.latest = Some(release.version.clone());
        status.page = release.page.clone();
        status.checked_at = ops.now();
        for asset in &release.assets {
            assets.push(asset.name.clone());
        }
    } else if last.is_object() {
        let version = string_field(&last, "version");
        if !version.is_empty() {
            status.latest = Some(version);
        }
        status.page = string_field(&last, "page");
        status.checked_at = checked;
        if let Some(names) = last.get("assets").and_then(|v| v.as_array()) {
            for name in names {
                if let Some(s) = name.as_str() {
                    assets.push(s.to_string());
                }
            }
        }
    }
    let effective = if status.installed_pending.is_empty() {
        env.running_version.clone()
    } else {
        status.installed_pending.clone()
    };
    status.newer = status
        .latest
        .as_deref()
        .map(|latest| compare_or_zero(ops, latest, &effective) > 0)
        .unwrap_or(false);
    if !env.method.self_update {
        status.note = env.method.reason.clone();
        // The release's own deb or Fedora rpm on a machine without pkexec.
        let asset = if status.newer && env.method.package == "melon" {
            status
                .latest
                .as_deref()
                .and_then(|v| ops.asset_name(&status.method, v))
        } else {
            None
        };
        if let Some(asset) = &asset {
            if assets.iter().any(|a| a == asset) {
                let url = format!(
                    "{RELEASE_DOWNLOAD_PREFIX}v{}/{}",
                    status.latest.as_deref().unwrap_or(""),
                    asset
                );
                if env.method.kind == KIND_DEB {
                    status.method.command =
                        format!("curl -LO {url} && sudo apt install ./{asset}");
                } else if env.method.kind == KIND_RPM {
                    status.method.command = format!("sudo dnf install {url}");
                }
            }
        }
    } else if env.public_key_pem.is_empty() {
        status.note =
            "This build has no release key, so it cannot check a download.".to_string();
    } else if status.newer {
        let listed = |name: &str| assets.iter().any(|a| a == name);
        let asset = status
            .latest
            .as_deref()
            .and_then(|v| ops.asset_name(&status.method, v));
        status.can_install = asset.is_some()
            && listed(asset.as_deref().unwrap())
            && listed(SUMS_ASSET)
            && listed(SUMS_SIGNATURE_ASSET);
        if !status.can_install {
            status.note = if asset.is_some() && listed(asset.as_deref().unwrap()) {
                "It is not signed, so it cannot be installed.".to_string()
            } else {
                "It has no download for this install.".to_string()
            };
        }
    }
    Ok(status)
}

pub fn clean_up_interrupted_install(env: &Environment) {
    if env.method.kind != KIND_APPIMAGE || env.method.appimage.as_os_str().is_empty() {
        return;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let lock = match opts.open(store_root(env).join(".install.lock")) {
        Ok(f) => f,
        Err(_) => return,
    };
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        remove_incoming_copies(&env.method.appimage);
    }
}

pub fn install_melon_release(
    env: &Environment,
    ops: &dyn Ops,
    progress_fd: i32,
) -> Result<String, String> {
    if !env.method.self_update {
        return Err(env.method.reason.clone());
    }
    if env.public_key_pem.is_empty() {
        return Err(
            "this build has no release key, so it cannot check a download".to_string(),
        );
    }
    // The launch-time pass and the Settings button can both get here.
    let _ = std::fs::create_dir_all(store_root(env));
    let mut lock_opts = std::fs::OpenOptions::new();
    lock_opts
        .write(true)
        .create(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let lock = match lock_opts.open(store_root(env).join(".install.lock")) {
        Ok(f) => f,
        Err(_) => return Err("cannot open the Melon update lock".to_string()),
    };
    lock_exclusive_within(lock.as_raw_fd(), 600_000, "Melon update lock")?;

    say(progress_fd, "Checking for a new Melon...");
    let release = fetch_latest(env, ops)?;
    let pending = pending_version(env, ops);
    let effective = if pending.is_empty() {
        env.running_version.clone()
    } else {
        pending.clone()
    };
    if compare_or_zero(ops, &release.version, &effective) <= 0 {
        return Ok(if pending.is_empty() {
            format!("Melon {effective} is the newest release")
        } else {
            format!("Melon {pending} is installed; restart Melon to use it")
        });
    }
    let verified = verify_release(env, ops, &release)?;

    let mut request = HttpRequest {
        url: verified.file_url.clone(),
        allowed_hosts: DOWNLOAD_HOSTS.iter().map(|s| s.to_string()).collect(),
        maximum_bytes: MAX_ASSET_BYTES,
        connect_timeout_ms: 10000,
        transfer_timeout_ms: 0,
        low_speed_bytes_per_second: 1024,
        low_speed_seconds: 60,
        maximum_attempts: 3,
        retry_delay_ms: 2000,
        maximum_redirects: 5,
        progress_label: format!("Melon {}", release.version),
        ..Default::default()
    };
    request.ca_bundle = String::new();
    let directory = env
        .cache_root
        .join("melon")
        .join(&release.version);
    let _ = std::fs::create_dir_all(&directory);
    let file = directory.join(&verified.asset);
    let discard = |env: &Environment| {
        let _ = std::fs::remove_dir_all(env.cache_root.join("melon"));
    };
    let download = ops.download(&request, &file, progress_fd);
    if !download.error.is_empty() {
        discard(env);
        return Err(format!(
            "cannot download {}: {}",
            verified.asset, download.error
        ));
    }
    if download.sha256 != verified.sha256 || download.bytes_written != verified.file_size {
        discard(env);
        return Err(format!(
            "{} does not match the signed SHA256SUMS",
            verified.asset
        ));
    }

    say(progress_fd, &format!("Installing Melon {}...", release.version));
    let installed = if env.method.kind == KIND_APPIMAGE {
        install_appimage(env, ops, &file, &verified.sha256)
    } else {
        install_package(env, ops, &file)
    };
    discard(env);
    installed?;
    ops.write_state(
        &store_root(env).join("installed.json"),
        &json!({
            "version": release.version,
            "kind": kind_name(env.method.kind),
            "appimage": env.method.appimage.display().to_string(),
            "installed_at": ops.now(),
        }),
    );
    Ok(format!(
        "Installed Melon {}; it starts the next time Melon opens",
        release.version
    ))
}

// ------------------------------------------------------------------- FFI --

fn b64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 0xf) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode(text: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            b'=' => Some(0),
            _ => None,
        }
    }
    let bytes: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let mut n: u32 = 0;
        for &b in chunk {
            n = (n << 6) | val(b).unwrap_or(0);
        }
        if chunk.len() < 4 {
            n <<= 6 * (4 - chunk.len());
        }
        let padding = chunk.iter().filter(|&&b| b == b'=').count();
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        for _ in 0..padding {
            out.pop();
        }
    }
    out
}

pub type MsuOpFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;

struct CallbackOps {
    op: MsuOpFn,
    ctx: *mut std::ffi::c_void,
}

impl CallbackOps {
    fn call(&self, op_name: &str, input: &Value) -> Value {
        let op_cs = CString::new(op_name).unwrap_or_default();
        let input_cs = CString::new(input.to_string()).unwrap_or_default();
        let raw = unsafe { (self.op)(op_cs.as_ptr(), input_cs.as_ptr(), self.ctx) };
        if raw.is_null() {
            return Value::Null;
        }
        let text = unsafe { CStr::from_ptr(raw) }.to_string_lossy().to_string();
        unsafe {
            let _ = CString::from_raw(raw);
        }
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
}

fn request_from_json(value: &Value) -> HttpRequest {
    let get_str = |k: &str| {
        value
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let get_list = |k: &str| -> Vec<String> {
        value
            .get(k)
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let get_long = |k: &str, default: i64| {
        value.get(k).and_then(|v| v.as_i64()).unwrap_or(default)
    };
    HttpRequest {
        url: get_str("url"),
        headers: get_list("headers"),
        allowed_hosts: get_list("allowed_hosts"),
        ca_bundle: get_str("ca_bundle"),
        maximum_bytes: value
            .get("maximum_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize,
        connect_timeout_ms: get_long("connect_timeout_ms", 10000),
        transfer_timeout_ms: get_long("transfer_timeout_ms", 120000),
        low_speed_bytes_per_second: get_long("low_speed_bytes_per_second", 1024),
        low_speed_seconds: get_long("low_speed_seconds", 60),
        maximum_attempts: get_long("maximum_attempts", 3) as i32,
        retry_delay_ms: get_long("retry_delay_ms", 2000),
        maximum_redirects: get_long("maximum_redirects", 5) as i32,
        progress_label: {
            let label = get_str("progress_label");
            if label.is_empty() {
                "Roblox".to_string()
            } else {
                label
            }
        },
    }
}

impl Ops for CallbackOps {
    fn fetch(&self, request: &HttpRequest) -> FetchOutcome {
        let doc = self.call("fetch", &json!({"request": request.to_json()}));
        FetchOutcome {
            bytes: b64_decode(doc.get("bytes_b64").and_then(|v| v.as_str()).unwrap_or("")),
            error: doc
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        }
    }
    fn download(&self, request: &HttpRequest, destination: &Path, progress_fd: i32) -> DownloadOutcome {
        let doc = self.call(
            "download",
            &json!({
                "request": request.to_json(),
                "destination": destination.display().to_string(),
                "progress_fd": progress_fd,
            }),
        );
        DownloadOutcome {
            bytes_written: doc.get("bytes_written").and_then(|v| v.as_u64()).unwrap_or(0),
            sha256: doc.get("sha256").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            error: doc.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        }
    }
    fn run(&self, argv: &[String]) -> i32 {
        let doc = self.call("run", &json!({"argv": argv}));
        doc.get("status").and_then(|v| v.as_i64()).unwrap_or(-1) as i32
    }
    fn now(&self) -> i64 {
        let doc = self.call("now", &json!({}));
        doc.get("now").and_then(|v| v.as_i64()).unwrap_or(0)
    }
    fn parse_latest(&self, body: &[u8]) -> Result<MelonRelease, String> {
        let doc = self.call(
            "parse_latest",
            &json!({"body_b64": b64_encode(body)}),
        );
        let error = doc
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !error.is_empty() {
            return Err(error);
        }
        let assets = doc
            .get("assets")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .map(|a| ReleaseAsset {
                        name: a.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        url: a.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        size: a.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(MelonRelease {
            version: doc.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            page: doc.get("page").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            assets,
        })
    }
    fn parse_sums(&self, text: &[u8]) -> Result<BTreeMap<String, String>, String> {
        let doc = self.call("parse_sums", &json!({"text_b64": b64_encode(text)}));
        let error = doc
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !error.is_empty() {
            return Err(error);
        }
        let mut entries = BTreeMap::new();
        if let Some(obj) = doc.get("entries").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    entries.insert(k.clone(), s.to_string());
                }
            }
        }
        Ok(entries)
    }
    fn verify_ed25519(&self, message: &[u8], signature: &[u8], pem: &str) -> Result<(), String> {
        let doc = self.call(
            "verify_ed25519",
            &json!({
                "message_b64": b64_encode(message),
                "signature_b64": b64_encode(signature),
                "pem": pem,
            }),
        );
        if doc.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            Ok(())
        } else {
            Err(doc
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string())
        }
    }
    fn asset_name(&self, method: &InstallMethod, version: &str) -> Option<String> {
        let doc = self.call(
            "asset_name",
            &json!({"method": method.to_json(), "version": version}),
        );
        doc.get("name").and_then(|v| v.as_str()).map(|s| s.to_string())
    }
    fn compare_versions(&self, a: &str, b: &str) -> Option<i64> {
        let doc = self.call("compare", &json!({"a": a, "b": b}));
        doc.get("value").and_then(|v| v.as_i64())
    }
    fn read_state(&self, path: &Path) -> Value {
        let doc = self.call(
            "read_state",
            &json!({"path": path.display().to_string()}),
        );
        doc.get("document").cloned().unwrap_or(Value::Null)
    }
    fn write_state(&self, path: &Path, document: &Value) {
        let _ = self.call(
            "write_state",
            &json!({"path": path.display().to_string(), "document": document}),
        );
    }
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

fn env_from_json(input: &Value) -> Environment {
    let get_str = |k: &str| {
        input
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    Environment {
        data_root: PathBuf::from(get_str("data_root")),
        cache_root: PathBuf::from(get_str("cache_root")),
        running_version: get_str("running_version"),
        public_key_pem: get_str("public_key_pem"),
        method: input
            .get("method")
            .map(InstallMethod::from_json)
            .unwrap_or_default(),
    }
}

fn op_from_addr(addr: usize, ctx: *mut std::ffi::c_void) -> CallbackOps {
    let op: MsuOpFn = if addr == 0 {
        // SAFETY: never called with a null op in wrapper-provided calls;
        // fall back to a no-op returning null JSON semantics.
        unsafe extern "C" fn noop(
            _op: *const c_char,
            _input: *const c_char,
            _ctx: *mut std::ffi::c_void,
        ) -> *mut c_char {
            std::ptr::null_mut()
        }
        noop
    } else {
        unsafe { std::mem::transmute_copy(&addr) }
    };
    CallbackOps { op, ctx }
}

#[no_mangle]
pub extern "C" fn melon_msu_check(
    input_json: *const c_char,
    op_addr: usize,
    op_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let env = env_from_json(&input);
    let ops = op_from_addr(op_addr, op_ctx);
    let force = input.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let offline = input
        .get("offline")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let doc = match check_melon_release(&env, &ops, force, offline) {
        Ok(status) => json!({"error": "", "status": status.to_value()}),
        Err(e) => json!({"error": e, "status": Value::Null}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_msu_cleanup(
    input_json: *const c_char,
    op_addr: usize,
    op_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let env = env_from_json(&input);
    let _ops = op_from_addr(op_addr, op_ctx);
    clean_up_interrupted_install(&env);
    out_string("{}")
}

#[no_mangle]
pub extern "C" fn melon_msu_install(
    input_json: *const c_char,
    op_addr: usize,
    op_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let env = env_from_json(&input);
    let ops = op_from_addr(op_addr, op_ctx);
    let progress_fd = input
        .get("progress_fd")
        .and_then(|v| v.as_i64())
        .unwrap_or(-1) as i32;
    let doc = match install_melon_release(&env, &ops, progress_fd) {
        Ok(message) => json!({"ok": true, "message": message, "error": ""}),
        Err(e) => json!({"ok": false, "message": "", "error": e}),
    };
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_msu_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeOps {
        now: i64,
        fetch_error: String,
        release_body: Vec<u8>,
        state: RefCell<BTreeMap<PathBuf, Value>>,
        run_status: i32,
        run_argv: RefCell<Vec<String>>,
        download_bytes: Vec<u8>,
        verify_ok: bool,
        fetch_calls: RefCell<usize>,
    }

    impl FakeOps {
        fn new() -> FakeOps {
            FakeOps {
                now: 1_700_000_000,
                fetch_error: String::new(),
                release_body: Vec::new(),
                state: RefCell::new(BTreeMap::new()),
                run_status: 0,
                run_argv: RefCell::new(Vec::new()),
                download_bytes: b"fake-appimage".to_vec(),
                verify_ok: true,
                fetch_calls: RefCell::new(0),
            }
        }
        fn release_body(version: &str, assets: &[&str]) -> Vec<u8> {
            let assets: Vec<Value> = assets
                .iter()
                .map(|name| {
                    json!({
                        "name": name,
                        "url": format!("https://example.invalid/{name}"),
                        "size": 13,
                    })
                })
                .collect();
            json!({
                "version": version,
                "page": format!("https://example.invalid/releases/v{version}"),
                "assets": assets,
            })
            .to_string()
            .into_bytes()
        }
    }

    fn compare_dotted(a: &str, b: &str) -> Option<i64> {
        let parse = |s: &str| -> Option<Vec<i64>> {
            s.trim_start_matches('v')
                .split('.')
                .map(|p| p.parse::<i64>().ok())
                .collect()
        };
        let (av, bv) = (parse(a)?, parse(b)?);
        for i in 0..av.len().max(bv.len()) {
            let (x, y) = (
                av.get(i).copied().unwrap_or(0),
                bv.get(i).copied().unwrap_or(0),
            );
            if x != y {
                return Some(if x > y { 1 } else { -1 });
            }
        }
        Some(0)
    }

    impl Ops for FakeOps {
        fn fetch(&self, request: &HttpRequest) -> FetchOutcome {
            *self.fetch_calls.borrow_mut() += 1;
            if request.url.contains("releases/latest") {
                if !self.fetch_error.is_empty() {
                    return FetchOutcome {
                        bytes: Vec::new(),
                        error: self.fetch_error.clone(),
                    };
                }
                return FetchOutcome {
                    bytes: self.release_body.clone(),
                    error: String::new(),
                };
            }
            if request.url.contains("SHA256SUMS.sig") {
                return FetchOutcome {
                    bytes: b"fake-signature".to_vec(),
                    error: String::new(),
                };
            }
            if request.url.contains("SHA256SUMS") {
                return FetchOutcome {
                    bytes: b"fake sums".to_vec(),
                    error: String::new(),
                };
            }
            FetchOutcome {
                bytes: b"data".to_vec(),
                error: String::new(),
            }
        }
        fn download(
            &self,
            _request: &HttpRequest,
            destination: &Path,
            _progress_fd: i32,
        ) -> DownloadOutcome {
            std::fs::write(destination, &self.download_bytes).unwrap();
            DownloadOutcome {
                bytes_written: self.download_bytes.len() as u64,
                sha256: format_hex(&Sha256::digest(&self.download_bytes)),
                error: String::new(),
            }
        }
        fn run(&self, argv: &[String]) -> i32 {
            *self.run_argv.borrow_mut() = argv.to_vec();
            self.run_status
        }
        fn now(&self) -> i64 {
            self.now
        }
        fn parse_latest(&self, body: &[u8]) -> Result<MelonRelease, String> {
            let doc: Value =
                serde_json::from_slice(body).map_err(|e| e.to_string())?;
            let assets = doc["assets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| ReleaseAsset {
                    name: a["name"].as_str().unwrap().to_string(),
                    url: a["url"].as_str().unwrap().to_string(),
                    size: a["size"].as_u64().unwrap(),
                })
                .collect();
            Ok(MelonRelease {
                version: doc["version"].as_str().unwrap().to_string(),
                page: doc["page"].as_str().unwrap().to_string(),
                assets,
            })
        }
        fn parse_sums(&self, _text: &[u8]) -> Result<BTreeMap<String, String>, String> {
            let mut map = BTreeMap::new();
            map.insert(
                "Melon-2.0.0-x86_64.AppImage".to_string(),
                format_hex(&Sha256::digest(b"fake-appimage")),
            );
            Ok(map)
        }
        fn verify_ed25519(
            &self,
            _message: &[u8],
            _signature: &[u8],
            _pem: &str,
        ) -> Result<(), String> {
            if self.verify_ok {
                Ok(())
            } else {
                Err("signature invalid".to_string())
            }
        }
        fn asset_name(&self, method: &InstallMethod, version: &str) -> Option<String> {
            match method.kind {
                KIND_APPIMAGE => Some(format!("Melon-{version}-x86_64.AppImage")),
                KIND_DEB => Some(format!("Melon-{version}-x86_64.deb")),
                KIND_RPM => Some(format!("Melon-{version}-x86_64.rpm")),
                _ => None,
            }
        }
        fn compare_versions(&self, a: &str, b: &str) -> Option<i64> {
            compare_dotted(a, b)
        }
        fn read_state(&self, path: &Path) -> Value {
            self.state
                .borrow()
                .get(path)
                .cloned()
                .unwrap_or(Value::Null)
        }
        fn write_state(&self, path: &Path, document: &Value) {
            self.state
                .borrow_mut()
                .insert(path.to_path_buf(), document.clone());
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("melon-msu-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn appimage_env(root: &Path) -> Environment {
        Environment {
            data_root: root.join("data"),
            cache_root: root.join("cache"),
            running_version: "1.0.0".to_string(),
            public_key_pem: "-----BEGIN PUBLIC KEY-----\nfake\n-----END PUBLIC KEY-----\n".to_string(),
            method: InstallMethod {
                kind: KIND_APPIMAGE,
                appimage: root.join("Melon.AppImage"),
                self_update: true,
                ..Default::default()
            },
        }
    }

    #[test]
    fn check_fresh_and_can_install() {
        let root = temp_root("fresh");
        let env = appimage_env(&root);
        let mut ops = FakeOps::new();
        ops.release_body = FakeOps::release_body(
            "2.0.0",
            &[
                "Melon-2.0.0-x86_64.AppImage",
                "SHA256SUMS",
                "SHA256SUMS.sig",
            ],
        );
        let status = check_melon_release(&env, &ops, false, false).unwrap();
        assert_eq!(status.installed, "1.0.0");
        assert_eq!(status.latest.as_deref(), Some("2.0.0"));
        assert!(status.newer);
        assert!(status.can_install);
        assert_eq!(status.checked_at, 1_700_000_000);
        assert_eq!(status.to_json().contains("\"newer\":true"), true);
        // latest.json was recorded for later offline checks.
        let recorded = ops.read_state(&store_root(&env).join("latest.json"));
        assert_eq!(recorded["version"], "2.0.0");
    }

    #[test]
    fn check_offline_and_stale_fallback() {
        let root = temp_root("offline");
        let env = appimage_env(&root);
        let mut ops = FakeOps::new();
        ops.write_state(
            &store_root(&env).join("latest.json"),
            &json!({
                "checked_at": 1_700_000_000 - 3600,
                "version": "2.0.0",
                "page": "https://example.invalid/v2",
                "assets": ["Melon-2.0.0-x86_64.AppImage", "SHA256SUMS", "SHA256SUMS.sig"],
            }),
        );
        // Offline: no fetch at all.
        let status = check_melon_release(&env, &ops, false, true).unwrap();
        assert_eq!(*ops.fetch_calls.borrow(), 0);
        assert_eq!(status.latest.as_deref(), Some("2.0.0"));
        assert!(status.can_install);
        // Future checked_at (clock went backwards before it) counts stale:
        // offline still answers from cache; online would refetch.
        ops.fetch_error = "boom".to_string();
        ops.write_state(
            &store_root(&env).join("latest.json"),
            &json!({
                "checked_at": 1_700_000_000 - 100 * 3600,
                "version": "2.0.0",
                "page": "p",
                "assets": [],
            }),
        );
        // Stale + fetch failure without force falls back to the cache.
        let status = check_melon_release(&env, &ops, false, false).unwrap();
        assert_eq!(status.latest.as_deref(), Some("2.0.0"));
        // Forced + fetch failure is an error.
        let err = check_melon_release(&env, &ops, true, false).unwrap_err();
        assert_eq!(err, "cannot reach GitHub: boom");
    }

    #[test]
    fn check_without_self_update_suggests_command() {
        let root = temp_root("deb");
        let mut env = appimage_env(&root);
        env.method = InstallMethod {
            kind: KIND_DEB,
            package: "melon".to_string(),
            self_update: false,
            reason: "managed by apt".to_string(),
            ..Default::default()
        };
        let mut ops = FakeOps::new();
        ops.release_body =
            FakeOps::release_body("2.0.0", &["Melon-2.0.0-x86_64.deb"]);
        let status = check_melon_release(&env, &ops, false, false).unwrap();
        assert_eq!(status.note, "managed by apt");
        assert!(!status.can_install);
        assert_eq!(
            status.method.command,
            "curl -LO https://github.com/dissering/Melon/releases/download/v2.0.0/Melon-2.0.0-x86_64.deb && sudo apt install ./Melon-2.0.0-x86_64.deb"
        );
    }

    #[test]
    fn install_appimage_happy_path() {
        let root = temp_root("install");
        let env = appimage_env(&root);
        std::fs::write(&env.method.appimage, b"old-binary").unwrap();
        let mut ops = FakeOps::new();
        ops.release_body = FakeOps::release_body(
            "2.0.0",
            &[
                "Melon-2.0.0-x86_64.AppImage",
                "SHA256SUMS",
                "SHA256SUMS.sig",
            ],
        );
        let message = install_melon_release(&env, &ops, -1).unwrap();
        assert_eq!(
            message,
            "Installed Melon 2.0.0; it starts the next time Melon opens"
        );
        assert_eq!(
            std::fs::read(&env.method.appimage).unwrap(),
            b"fake-appimage"
        );
        let mode = std::fs::metadata(&env.method.appimage)
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0);
        // The previous build is kept beside the target.
        let previous = PathBuf::from(format!(
            "{}.previous",
            env.method.appimage.display()
        ));
        assert_eq!(std::fs::read(&previous).unwrap(), b"old-binary");
        // Cache discarded, installed state recorded.
        assert!(!env.cache_root.join("melon").exists());
        let installed = ops.read_state(&store_root(&env).join("installed.json"));
        assert_eq!(installed["version"], "2.0.0");
        assert_eq!(installed["kind"], "appimage");
    }

    #[test]
    fn install_rejections() {
        let root = temp_root("reject");
        // No release key.
        let mut env = appimage_env(&root);
        env.public_key_pem = String::new();
        let mut ops = FakeOps::new();
        let err = install_melon_release(&env, &ops, -1).unwrap_err();
        assert_eq!(
            err,
            "this build has no release key, so it cannot check a download"
        );
        // Unsigned release (no SHA256SUMS assets).
        let env = appimage_env(&root);
        let mut ops = FakeOps::new();
        ops.release_body =
            FakeOps::release_body("2.0.0", &["Melon-2.0.0-x86_64.AppImage"]);
        let err = install_melon_release(&env, &ops, -1).unwrap_err();
        assert_eq!(err, "Melon 2.0.0 is not signed");
        // Already newest.
        let env = Environment {
            running_version: "2.0.0".to_string(),
            ..appimage_env(&root)
        };
        let mut ops = FakeOps::new();
        ops.release_body =
            FakeOps::release_body("2.0.0", &["Melon-2.0.0-x86_64.AppImage"]);
        let message = install_melon_release(&env, &ops, -1).unwrap();
        assert_eq!(message, "Melon 2.0.0 is the newest release");
    }

    #[test]
    fn pending_version_wins_over_running() {
        let root = temp_root("pending");
        let env = appimage_env(&root);
        let mut ops = FakeOps::new();
        ops.write_state(
            &store_root(&env).join("installed.json"),
            &json!({
                "version": "9.9.9",
                "kind": "appimage",
                "appimage": env.method.appimage.display().to_string(),
                "installed_at": 1,
            }),
        );
        ops.release_body = FakeOps::release_body(
            "2.0.0",
            &["Melon-2.0.0-x86_64.AppImage", "SHA256SUMS", "SHA256SUMS.sig"],
        );
        let status = check_melon_release(&env, &ops, false, false).unwrap();
        assert_eq!(status.installed_pending, "9.9.9");
        assert!(!status.newer);
    }
}
