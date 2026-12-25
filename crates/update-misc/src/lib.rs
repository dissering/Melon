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
