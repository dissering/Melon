//! Install-method detection and background-update mode.
//! Rust ports of src/update/melon_install_method.cc (detection logic;
//! the system probe itself stays C++) and background_update_process.cc.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::Path;

pub const KIND_APPIMAGE: i32 = 0;
pub const KIND_ARCH: i32 = 1;
pub const KIND_DEB: i32 = 2;
pub const KIND_RPM: i32 = 3;
pub const KIND_FLATPAK: i32 = 4;
pub const KIND_NIX: i32 = 5;
pub const KIND_SOURCE: i32 = 6;

pub fn install_kind_name(kind: i32) -> &'static str {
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

pub fn os_release_field(text: &str, key: &str) -> String {
    let mut at = 0;
    while at < text.len() {
        let end = text[at..]
            .find('\n')
            .map(|p| at + p)
            .unwrap_or(text.len());
        let line = &text[at..end];
        if line.len() > key.len()
            && line.starts_with(key)
            && line.as_bytes()[key.len()] == b'='
        {
            let mut value = &line[key.len() + 1..];
            if value.len() >= 2
                && (value.starts_with('"') || value.starts_with('\''))
                && value.ends_with(value.chars().next().unwrap())
            {
                value = &value[1..value.len() - 1];
            }
            return value.to_string();
        }
        at = end + 1;
    }
    String::new()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstallMethod {
    pub kind: i32,
    pub appimage: String,
    pub package: String,
    pub distro_version: String,
    pub self_update: bool,
    pub command: String,
    pub reason: String,
}

impl InstallMethod {
    fn not_self_updated(kind: i32, reason: &str, command: &str) -> InstallMethod {
        InstallMethod {
            kind,
            reason: reason.to_string(),
            command: command.to_string(),
            ..Default::default()
        }
    }
}

fn from_package(
    kind: i32,
    package: &str,
    os_id: &str,
    os_version_id: &str,
    has_program: &dyn Fn(&str) -> bool,
) -> InstallMethod {
    let mut method = InstallMethod {
        kind,
        package: package.to_string(),
        ..Default::default()
    };
    if kind == KIND_ARCH {
        // The release .pkg and the AUR source package share the name
        // "melon", so pacman installs always go through the AUR helper.
        for (helper, install) in [
            ("paru", "paru -S "),
            ("yay", "yay -S "),
            ("pikaur", "pikaur -S "),
            ("aura", "aura -A "),
            ("trizen", "trizen -S "),
        ] {
            if has_program(helper) {
                method.reason = format!(
                    "Installed from the AUR as {}; update it with {helper}.",
                    method.package
                );
                method.command = format!("{install}{}", method.package);
                return method;
            }
        }
        method.reason = format!(
            "Installed from the AUR as {}; build the new release with makepkg.",
            method.package
        );
        method.command = format!(
            "git clone https://aur.archlinux.org/{}.git && cd {} && makepkg -si",
            method.package, method.package
        );
        return method;
    }
    if method.package != "melon" {
        method.reason = format!(
            "Installed as {}; update it with your package manager.",
            method.package
        );
        return method;
    }
    if kind == KIND_RPM {
        if os_id != "fedora" {
            method.reason =
                "The release .rpm is built for Fedora; update with your package manager."
                    .to_string();
            return method;
        }
        method.distro_version = os_version_id.to_string();
    }
    if !has_program("pkexec") {
        method.reason =
            "Installing a package needs pkexec, which is not installed.".to_string();
        return method;
    }
    method.self_update = true;
    method
}

pub struct ProbeFacts {
    pub flatpak: bool,
    pub appimage_variable: Option<String>,
    pub appimage_writable: bool,
    pub executable: String,
    pub os_id: String,
    pub os_version_id: String,
    pub programs: Vec<(String, bool)>,
    pub owners: Vec<(String, Option<String>)>,
}

pub fn detect_install_method(probe: &ProbeFacts) -> InstallMethod {
    let has_program = |name: &str| -> bool {
        probe
            .programs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, present)| *present)
            .unwrap_or(false)
    };
    let owner = |manager: &str| -> Option<String> {
        probe
            .owners
            .iter()
            .find(|(n, _)| n == manager)
            .and_then(|(_, o)| o.clone())
    };
    if probe.flatpak {
        return InstallMethod::not_self_updated(
            KIND_FLATPAK,
            "Flatpak installs its own updates.",
            "flatpak update io.github.dissering.Melon",
        );
    }
    if let Some(appimage) = &probe.appimage_variable {
        if !appimage.is_empty() {
            let mut method = InstallMethod {
                kind: KIND_APPIMAGE,
                appimage: appimage.clone(),
                ..Default::default()
            };
            if Path::new(appimage).is_absolute() && probe.appimage_writable {
                method.self_update = true;
            } else {
                method.reason = format!(
                    "Melon cannot replace {appimage}; download the new AppImage instead."
                );
            }
            return method;
        }
    }
    if probe.executable.starts_with("/nix/store/") {
        return InstallMethod::not_self_updated(
            KIND_NIX,
            "Installed with Nix; update it through your Nix configuration.",
            "",
        );
    }
    if probe.executable.starts_with("/usr/") {
        for (manager, kind) in [
            ("pacman", KIND_ARCH),
            ("dpkg", KIND_DEB),
            ("rpm", KIND_RPM),
        ] {
            if !has_program(manager) {
                continue;
            }
            if let Some(owner_package) = owner(manager) {
                return from_package(
                    kind,
                    &owner_package,
                    &probe.os_id,
                    &probe.os_version_id,
                    &has_program,
                );
            }
        }
    }
    InstallMethod::not_self_updated(
        KIND_SOURCE,
        "Built from source; update the checkout and build again.",
        "",
    )
}

// ------------------------------------------------------- background mode --

extern "C" {
    fn setpriority(which: i32, who: u32, prio: i32) -> i32;
    fn prctl(option: i32, arg2: u64, arg3: u64, arg4: u64, arg5: u64) -> i32;
    fn getppid() -> i32;
}

const PRIO_PROCESS: i32 = 0;
const PR_SET_PDEATHSIG: i32 = 1;
const SIGTERM: i64 = 15;

pub fn enter_background_update_mode(parent: i32) -> bool {
    // Without an explicit I/O priority the kernel derives one from the
    // nice value, so this also puts disk reads behind the game's.
    unsafe { setpriority(PRIO_PROCESS, 0, 19) };
    if parent <= 0 {
        return true;
    }
    if unsafe { prctl(PR_SET_PDEATHSIG, SIGTERM as u64, 0, 0, 0) } != 0 {
        return false;
    }
    // The parent may have exited before the death signal was armed.
    let ppid = unsafe { getppid() };
    ppid == parent
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_um_kind_name(kind: i32) -> *const c_char {
    match install_kind_name(kind) {
        "appimage" => b"appimage\0".as_ptr() as *const c_char,
        "arch" => b"arch\0".as_ptr() as *const c_char,
        "deb" => b"deb\0".as_ptr() as *const c_char,
        "rpm" => b"rpm\0".as_ptr() as *const c_char,
        "flatpak" => b"flatpak\0".as_ptr() as *const c_char,
        "nix" => b"nix\0".as_ptr() as *const c_char,
        _ => b"source\0".as_ptr() as *const c_char,
    }
}

#[no_mangle]
pub extern "C" fn melon_um_os_release_field(text: *const c_char, key: *const c_char) -> *mut c_char {
    out_string(&os_release_field(&cstr(text), &cstr(key)))
}

#[no_mangle]
pub extern "C" fn melon_um_detect(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let get_str = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let programs: Vec<(String, bool)> = input
        .get("programs")
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_bool().unwrap_or(false)))
                .collect()
        })
        .unwrap_or_default();
    let owners: Vec<(String, Option<String>)> = input
        .get("owners")
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().map(|s| s.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let probe = ProbeFacts {
        flatpak: input.get("flatpak").and_then(|v| v.as_bool()).unwrap_or(false),
        appimage_variable: input
            .get("appimage_variable")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        appimage_writable: input
            .get("appimage_writable")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        executable: get_str("executable"),
        os_id: get_str("os_id"),
        os_version_id: get_str("os_version_id"),
        programs,
        owners,
    };
    let method = detect_install_method(&probe);
    let doc = serde_json::json!({
        "kind": method.kind,
        "appimage": method.appimage,
        "package": method.package,
        "distro_version": method.distro_version,
        "self_update": method.self_update,
        "command": method.command,
        "reason": method.reason,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_um_background_mode(parent: i32) -> i32 {
    if enter_background_update_mode(parent) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_um_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe() -> ProbeFacts {
        ProbeFacts {
            flatpak: false,
            appimage_variable: None,
            appimage_writable: false,
            executable: "/usr/bin/melon-core".into(),
            os_id: "fedora".into(),
            os_version_id: "45".into(),
            programs: Vec::new(),
            owners: Vec::new(),
        }
    }

    fn with_programs(mut p: ProbeFacts, programs: &[(&str, bool)]) -> ProbeFacts {
        p.programs = programs.iter().map(|(n, v)| (n.to_string(), *v)).collect();
        p
    }

    #[test]
    fn kind_names() {
        assert_eq!(install_kind_name(0), "appimage");
        assert_eq!(install_kind_name(4), "flatpak");
        assert_eq!(install_kind_name(6), "source");
        assert_eq!(install_kind_name(99), "source");
    }

    #[test]
    fn os_release_parsing() {
        let text = "NAME=\"Fedora Linux\"\nID=fedora\nID_LIKE=rhel\nVERSION_ID=\"45\"\nPRETTY_NAME='Fedora 45'\nEMPTY=\nWEIRD=a=b=c\n";
        assert_eq!(os_release_field(text, "ID"), "fedora");
        assert_eq!(os_release_field(text, "VERSION_ID"), "45");
        assert_eq!(os_release_field(text, "PRETTY_NAME"), "Fedora 45");
        assert_eq!(os_release_field(text, "EMPTY"), "");
        assert_eq!(os_release_field(text, "WEIRD"), "a=b=c");
        assert_eq!(os_release_field(text, "MISSING"), "");
        assert_eq!(os_release_field("IDX=x\nID=y\n", "ID"), "y");
    }

    #[test]
    fn detect_flatpak_appimage_nix_source() {
        let mut p = probe();
        p.flatpak = true;
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_FLATPAK);
        assert_eq!(m.command, "flatpak update io.github.dissering.Melon");
        assert!(!m.self_update);

        let mut p = probe();
        p.appimage_variable = Some("/tmp/Melon.AppImage".into());
        p.appimage_writable = true;
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_APPIMAGE);
        assert!(m.self_update);
        p.appimage_writable = false;
        let m = detect_install_method(&p);
        assert!(!m.self_update);
        assert!(m.reason.contains("cannot replace /tmp/Melon.AppImage"), "{}", m.reason);
        // Relative AppImage path never self-updates.
        p.appimage_variable = Some("Melon.AppImage".into());
        p.appimage_writable = true;
        assert!(!detect_install_method(&p).self_update);

        let mut p = probe();
        p.executable = "/nix/store/abc-melon/bin/melon".into();
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_NIX);

        // Outside /usr/ and no managers: source.
        let mut p = probe();
        p.executable = "/home/user/melon/build/melon-core".into();
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_SOURCE);
    }

    #[test]
    fn detect_packages() {
        // dpkg-owned release package with pkexec: self-updates.
        let mut p = with_programs(probe(), &[("dpkg", true), ("pkexec", true)]);
        p.owners = vec![("dpkg".into(), Some("melon".into()))];
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_DEB);
        assert!(m.self_update);
        // Without pkexec: reason, no self-update.
        let p2 = with_programs(probe(), &[("dpkg", true), ("pkexec", false)]);
        let mut p2 = p2;
        p2.owners = vec![("dpkg".into(), Some("melon".into()))];
        let m = detect_install_method(&p2);
        assert!(!m.self_update);
        assert!(m.reason.contains("pkexec"), "{}", m.reason);
        // Foreign package name.
        let mut p = with_programs(probe(), &[("dpkg", true), ("pkexec", true)]);
        p.owners = vec![("dpkg".into(), Some("someone-melons".into()))];
        let m = detect_install_method(&p);
        assert!(!m.self_update);
        assert!(m.reason.contains("Installed as someone-melons"), "{}", m.reason);
        // RPM on a non-Fedora os-release.
        let mut p = with_programs(probe(), &[("rpm", true), ("pkexec", true)]);
        p.os_id = "ubuntu".into();
        p.owners = vec![("rpm".into(), Some("melon".into()))];
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_RPM);
        assert!(m.reason.contains("built for Fedora"), "{}", m.reason);
        // RPM on Fedora: distro version recorded, self-updates.
        let mut p = with_programs(probe(), &[("rpm", true), ("pkexec", true)]);
        p.owners = vec![("rpm".into(), Some("melon".into()))];
        let m = detect_install_method(&p);
        assert!(m.self_update);
        assert_eq!(m.distro_version, "45");
        // Manager present but no owner: falls through to source.
        let p = with_programs(probe(), &[("pacman", true), ("dpkg", true), ("rpm", true)]);
        assert_eq!(detect_install_method(&p).kind, KIND_SOURCE);
    }

    #[test]
    fn detect_arch_helpers() {
        let mut p = with_programs(probe(), &[("pacman", true), ("yay", true), ("paru", true)]);
        p.owners = vec![("pacman".into(), Some("melon".into()))];
        let m = detect_install_method(&p);
        assert_eq!(m.kind, KIND_ARCH);
        assert_eq!(m.command, "paru -S melon"); // paru wins by list order
        assert!(m.reason.contains("update it with paru"), "{}", m.reason);
        // No helper: makepkg fallback.
        let mut p = with_programs(probe(), &[("pacman", true)]);
        p.owners = vec![("pacman".into(), Some("melon".into()))];
        let m = detect_install_method(&p);
        assert_eq!(m.command, "git clone https://aur.archlinux.org/melon.git && cd melon && makepkg -si");
    }

    #[test]
    fn background_mode_basics() {
        assert!(enter_background_update_mode(0));
        assert!(enter_background_update_mode(-3));
        // A pid that is not our parent: prctl succeeds, ppid check fails.
        assert!(!enter_background_update_mode(999999));
    }
}

// --------------------------------------------------------- system probe --

extern "C" {
    fn access(path: *const c_char, mode: i32) -> i32;
}

const F_OK: i32 = 0;
const W_OK: i32 = 2;
const X_OK: i32 = 1;

fn access_ok(path: &Path, mode: i32) -> bool {
    match CString::new(path.as_os_str().as_encoded_bytes()) {
        Ok(cs) => {
            let rc = unsafe { access(cs.as_ptr(), mode) };
            rc == 0
        }
        Err(_) => false,
    }
}

/// stdout of `argv`, or None when it fails to run or exits nonzero.
/// Mirrors the C++ Capture: output accumulation stops being appended
/// once 4096 bytes are buffered (in 512-byte reads), then trailing
/// newlines/spaces are trimmed.
pub fn capture_command(argv: &[String]) -> Option<String> {
    if argv.is_empty() {
        return None;
    }
    let output = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut out: Vec<u8> = Vec::new();
    for chunk in output.stdout.chunks(512) {
        if out.len() < 4096 {
            out.extend_from_slice(chunk);
        }
    }
    let mut text = String::from_utf8_lossy(&out).to_string();
    while text.ends_with('\n') || text.ends_with(' ') {
        text.pop();
    }
    Some(text)
}

pub fn package_owner(manager: &str, path: &Path) -> Option<String> {
    let path_string = path.display().to_string();
    let out = match manager {
        "pacman" => capture_command(&[
            "pacman".to_string(),
            "-Qqo".to_string(),
            path_string,
        ]),
        "dpkg" => {
            let captured = capture_command(&[
                "dpkg-query".to_string(),
                "-S".to_string(),
                path_string,
            ])?;
            // "melon: /usr/bin/melon-core"; a diversion or several
            // owners are ambiguous.
            if captured.contains('\n') {
                return None;
            }
            match captured.find(':') {
                Some(at) => Some(captured[..at].to_string()),
                None => Some(captured),
            }
        }
        "rpm" => capture_command(&[
            "rpm".to_string(),
            "-qf".to_string(),
            "--qf".to_string(),
            "%{NAME}".to_string(),
            path_string,
        ]),
        _ => None,
    }?;
    if out.is_empty() || out.contains(' ') || out.contains('\n') {
        return None;
    }
    Some(out)
}

pub fn on_path(program: &str) -> bool {
    let dirs = match std::env::var("PATH") {
        Ok(p) if !p.is_empty() => p,
        _ => "/usr/local/bin:/usr/bin:/bin".to_string(),
    };
    for dir in dirs.split(':') {
        if dir.is_empty() {
            continue;
        }
        if access_ok(&Path::new(dir).join(program), X_OK) {
            return true;
        }
    }
    false
}

pub fn has_program(program: &str) -> bool {
    on_path(if program == "dpkg" { "dpkg-query" } else { program })
}

pub fn writable_regular_file(file: &Path) -> bool {
    match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => {}
        _ => return false,
    }
    let parent = file.parent().unwrap_or_else(|| Path::new(""));
    access_ok(parent, W_OK) && access_ok(file, W_OK)
}

fn lexically_normal(path: &str) -> String {
    let absolute = path.starts_with('/');
    let trailing_slash = path.len() > 1 && path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                match parts.last() {
                    Some(last) if *last != ".." => {
                        parts.pop();
                    }
                    _ if !absolute => parts.push(".."),
                    _ => {}
                }
            }
            other => parts.push(other),
        }
    }
    let mut result = String::new();
    if absolute {
        result.push('/');
    }
    result.push_str(&parts.join("/"));
    if trailing_slash && !result.ends_with('/') {
        result.push('/');
    }
    if result.is_empty() {
        result.push('.');
    }
    result
}

#[derive(Clone, Debug, Default)]
pub struct SystemProbeData {
    pub executable: String,
    pub appimage_variable: Option<String>,
    pub flatpak: bool,
    pub os_id: String,
    pub os_version_id: String,
}

pub fn system_probe_data() -> SystemProbeData {
    let executable = std::fs::read_link("/proc/self/exe")
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    // APPIMAGE passes on to every child, so it names this copy only
    // while the updater runs from the AppImage's own mount.
    let appimage = std::env::var("APPIMAGE").ok();
    let appdir = std::env::var("APPDIR").unwrap_or_default();
    let mut mount = if appdir.is_empty() {
        String::new()
    } else {
        lexically_normal(&appdir)
    };
    if !mount.is_empty() && !mount.ends_with('/') {
        mount.push('/');
    }
    let appimage_variable = match &appimage {
        Some(value) if mount.len() > 1 && executable.starts_with(&mount) => {
            Some(value.clone())
        }
        _ => None,
    };
    let flatpak = access_ok(Path::new("/.flatpak-info"), F_OK)
        || std::env::var("FLATPAK_ID")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
    let os_release = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    SystemProbeData {
        executable,
        appimage_variable,
        flatpak,
        os_id: os_release_field(&os_release, "ID"),
        os_version_id: os_release_field(&os_release, "VERSION_ID"),
    }
}

pub fn system_probe_facts() -> ProbeFacts {
    let data = system_probe_data();
    let appimage_present = data
        .appimage_variable
        .as_deref()
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let mut programs: Vec<(String, bool)> = Vec::new();
    for name in [
        "pacman", "dpkg", "rpm", "paru", "yay", "pikaur", "aura", "trizen",
        "pkexec",
    ] {
        programs.push((name.to_string(), has_program(name)));
    }
    let mut owners: Vec<(String, Option<String>)> = Vec::new();
    for manager in ["pacman", "dpkg", "rpm"] {
        if has_program(manager) {
            owners.push((
                manager.to_string(),
                package_owner(manager, Path::new(&data.executable)),
            ));
        }
    }
    ProbeFacts {
        flatpak: data.flatpak,
        appimage_writable: appimage_present
            && data
                .appimage_variable
                .as_deref()
                .map(|v| writable_regular_file(Path::new(v)))
                .unwrap_or(false),
        appimage_variable: data.appimage_variable,
        executable: data.executable,
        os_id: data.os_id,
        os_version_id: data.os_version_id,
        programs,
        owners,
    }
}

#[no_mangle]
pub extern "C" fn melon_um_detect_system() -> *mut c_char {
    let method = detect_install_method(&system_probe_facts());
    let doc = serde_json::json!({
        "kind": method.kind,
        "appimage": method.appimage,
        "package": method.package,
        "distro_version": method.distro_version,
        "self_update": method.self_update,
        "command": method.command,
        "reason": method.reason,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_um_system_probe() -> *mut c_char {
    let data = system_probe_data();
    let doc = serde_json::json!({
        "executable": data.executable,
        "appimage_variable": data.appimage_variable,
        "flatpak": data.flatpak,
        "os_id": data.os_id,
        "os_version_id": data.os_version_id,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_um_owner(
    manager: *const c_char,
    path: *const c_char,
) -> *mut c_char {
    match package_owner(&cstr(manager), Path::new(&cstr(path))) {
        Some(owner) => out_string(&owner),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn melon_um_on_path(program: *const c_char) -> i32 {
    if has_program(&cstr(program)) {
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn melon_um_writable_regular(path: *const c_char) -> i32 {
    if writable_regular_file(Path::new(&cstr(path))) {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod system_probe_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn capture_trims_and_checks_exit() {
        assert_eq!(
            capture_command(&["echo".to_string(), "hi there".to_string()]),
            Some("hi there".to_string())
        );
        assert_eq!(capture_command(&["false".to_string()]), None);
        assert_eq!(
            capture_command(&["/nonexistent/melon-probe".to_string()]),
            None
        );
        assert_eq!(capture_command(&[]), None);
    }

    #[test]
    fn on_path_and_writable_checks() {
        let dir = std::env::temp_dir()
            .join(format!("melon-um-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let prog = dir.join("probe-program");
        std::fs::write(&prog, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let previous = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", dir.display().to_string());
        assert!(on_path("probe-program"));
        assert!(!on_path("probe-program-missing"));
        std::env::set_var("PATH", &previous);
        assert!(writable_regular_file(&prog));
        assert!(!writable_regular_file(&dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_probe_smoke() {
        let data = system_probe_data();
        assert!(!data.executable.is_empty());
        let facts = system_probe_facts();
        assert_eq!(facts.executable, data.executable);
        // dpkg-query mapping: has_program("dpkg") tracks dpkg-query.
        assert_eq!(has_program("dpkg"), on_path("dpkg-query"));
        let method = detect_install_method(&facts);
        assert!((0..=6).contains(&method.kind));
    }

    #[test]
    fn lexical_normal_cases() {
        assert_eq!(lexically_normal("/tmp/.mount/AppRun"), "/tmp/.mount/AppRun");
        assert_eq!(lexically_normal("/a/./b/../c"), "/a/c");
        assert_eq!(lexically_normal("a/b"), "a/b");
    }
}
