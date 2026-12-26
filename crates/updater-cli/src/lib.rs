
use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::{Path, PathBuf};

pub const DEFAULT_COMPATIBILITY_MANIFEST: &str = "config/roblox_compatibility.json";
pub const DEFAULT_SIGNING_TRUST_MANIFEST: &str =
    "config/roblox_signing_certificates.json";

#[derive(Clone, Debug, Default)]
pub struct UpdatePaths {
    pub config_file: PathBuf,
    pub data_root: PathBuf,
    pub cache_root: PathBuf,
    pub state_root: PathBuf,
    pub compatibility_manifest: PathBuf,
    pub signing_trust_manifest: PathBuf,
    pub runtime_binary: PathBuf,
    pub runtime_launcher: PathBuf,
}

impl UpdatePaths {
    fn to_json(&self) -> Value {
        json!({
            "config_file": self.config_file.display().to_string(),
            "data_root": self.data_root.display().to_string(),
            "cache_root": self.cache_root.display().to_string(),
            "state_root": self.state_root.display().to_string(),
            "compatibility_manifest": self.compatibility_manifest.display().to_string(),
            "signing_trust_manifest": self.signing_trust_manifest.display().to_string(),
            "runtime_binary": self.runtime_binary.display().to_string(),
            "runtime_launcher": self.runtime_launcher.display().to_string(),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct UpdateRequest {
    pub startup_preflight: bool,
    pub install_waiting: bool,
    pub check_latest: bool,
    pub run_canary: bool,
    pub download_only: bool,
    pub force_run_latest: bool,
    pub target_version_name: String,
    pub target_version_code: u64,
    pub canary_graphics_backend: i32,
    pub progress_fd: i32,
}

#[derive(Clone, Debug, Default)]
pub struct UpdateOutcome {
    pub error: String,
    pub message: String,
    pub outdated: bool,
    pub payload_id: String,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ManifestIdentity {
    pub package_name: String,
    pub version_name: String,
    pub split_name: String,
    pub version_code: u64,
    pub error: String,
}

#[derive(Clone, Debug, Default)]
pub struct SupportedProfile {
    pub version_name: String,
    pub version_code: u64,
    pub elf_build_id: String,
}

#[derive(Clone, Debug, Default)]
pub struct MelonStatusInfo {
    pub to_json: String,
    pub newer: bool,
    pub can_install: bool,
    pub latest: Option<String>,
    pub method_kind: String,
}

pub trait Ops {
    fn github_check_latest(&self) -> (String, u64, String);
    fn store_status(&self, paths: &UpdatePaths) -> Result<String, String>;
    fn store_verify_current(&self, paths: &UpdatePaths) -> Result<String, String>;
    fn store_rollback(&self, paths: &UpdatePaths) -> Result<String, String>;
    fn verify_apk_signature(&self, path: &Path) -> Result<Vec<String>, String>;
    fn read_zip_entry(&self, path: &Path, entry: &str, maximum: usize) -> Result<Vec<u8>, String>;
    fn parse_manifest(&self, bytes: &[u8]) -> ManifestIdentity;
    fn load_catalog(&self, path: &Path) -> Result<Vec<SupportedProfile>, String>;
    fn prepare_payload(
        &self,
        archives: &[PathBuf],
        expected_version_name: &str,
        expected_version_code: u64,
        expected_build_id: &str,
        trust_manifest: &Path,
        workspace: &Path,
        source: &str,
    ) -> Result<String, String>;
    fn derive_host_abi(
        &self,
        output_directory: &Path,
        reference_library: &Path,
        reference_profile: &Path,
        candidate_payload_directory: &Path,
        reference_compatibility_manifests: &[PathBuf],
    ) -> Result<(String, String), String>;
    fn load_update_config(&self, path: &Path) -> Result<String, String>;
    fn run_update(&self, paths: &UpdatePaths, request: &UpdateRequest) -> UpdateOutcome;
    fn parse_canary_backend(&self, name: &str) -> Option<i32>;
    fn enter_background(&self, parent_pid: i32) -> bool;
    fn melon_check(
        &self,
        paths: &UpdatePaths,
        force: bool,
        offline: bool,
    ) -> Result<MelonStatusInfo, String>;
    fn melon_cleanup(&self, paths: &UpdatePaths);
    fn melon_install(&self, paths: &UpdatePaths, progress_fd: i32) -> Result<String, String>;
}

fn environment(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn xdg_root(variable: &str, fallback_suffix: &str) -> PathBuf {
    if let Some(configured) = environment(variable) {
        let path = PathBuf::from(&configured);
        if path.is_absolute() {
            return path;
        }
    }
    let home = environment("HOME").unwrap_or_else(|| "/root".to_string());
    PathBuf::from(home).join(fallback_suffix)
}

fn executable_path() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

fn installed_metadata_entry(name: &str, directory_entry: bool) -> PathBuf {
    let executable = executable_path();
    if executable.as_os_str().is_empty() {
        return PathBuf::new();
    }
    let directory = executable.parent().unwrap_or(Path::new(""));
    let parent = directory.parent().unwrap_or(Path::new(""));
    let file_name = |p: &Path| {
        p.file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    let private_binary = file_name(directory) == "melon"
        && matches!(file_name(parent).as_str(), "lib" | "lib64" | "libexec");
    let prefix = if private_binary {
        parent.parent().unwrap_or(Path::new(""))
    } else {
        parent
    };
    for metadata in [
        prefix.join("share/melon/metadata"),
        prefix.join("metadata"),
    ] {
        let candidate = metadata.join(name);
        let exists = if directory_entry {
            candidate.is_dir()
        } else {
            candidate.is_file()
        };
        if exists {
            return candidate;
        }
    }
    PathBuf::new()
}

fn locate_runtime(updater: &Path) -> (PathBuf, PathBuf) {
    let directory = updater.parent().unwrap_or(Path::new(""));
    let mut launcher = directory.join("melon-core");
    let file_name = |p: &Path| {
        p.file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    let parent = directory.parent().unwrap_or(Path::new(""));
    if file_name(directory) == "melon"
        && matches!(file_name(parent).as_str(), "lib" | "lib64" | "libexec")
    {
        let public_runtime = parent.parent().unwrap_or(Path::new("")).join("bin/melon-core");
        if public_runtime.is_file() {
            launcher = public_runtime;
        }
    }
    let beside = directory.join("melon-core");
    let binary = if beside.is_file() {
        beside
    } else {
        launcher.clone()
    };
    (launcher, binary)
}

pub fn resolve_paths() -> UpdatePaths {
    let mut paths = UpdatePaths::default();
    paths.config_file = environment("MELON_CONFIG_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            xdg_root("XDG_CONFIG_HOME", ".config").join("melon/config.yaml")
        });
    paths.data_root = environment("MELON_DATA_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| xdg_root("XDG_DATA_HOME", ".local/share").join("melon"));
    paths.cache_root = environment("MELON_CACHE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| xdg_root("XDG_CACHE_HOME", ".cache").join("melon"));
    paths.state_root = environment("MELON_STATE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| xdg_root("XDG_STATE_HOME", ".local/state").join("melon"));
    let installed_compatibility = installed_metadata_entry("roblox_compatibility.json", false);
    let installed_trust =
        installed_metadata_entry("roblox_signing_certificates.json", false);
    paths.compatibility_manifest = environment("MELON_UPDATE_COMPATIBILITY_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if installed_compatibility.as_os_str().is_empty() {
                PathBuf::from(DEFAULT_COMPATIBILITY_MANIFEST)
            } else {
                installed_compatibility
            }
        });
    paths.signing_trust_manifest =
        environment("MELON_UPDATE_SIGNING_TRUST_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if installed_trust.as_os_str().is_empty() {
                    PathBuf::from(DEFAULT_SIGNING_TRUST_MANIFEST)
                } else {
                    installed_trust
                }
            });
    let (launcher, binary) = locate_runtime(&executable_path());
    let canary_bin = environment("MELON_UPDATE_CANARY_BIN");
    paths.runtime_launcher = canary_bin
        .clone()
        .map(PathBuf::from)
        .unwrap_or(launcher);
    paths.runtime_binary = environment("MELON_UPDATE_RUNTIME_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| match &canary_bin {
            Some(bin) => PathBuf::from(bin),
            None => binary,
        });
    paths
}

fn progress_descriptor() -> i32 {
    let Some(value) = environment("MELON_UPDATE_PROGRESS_FD") else {
        return -1;
    };
    if value.starts_with('+') {
        return -1;
    }
    match value.parse::<i64>() {
        Ok(descriptor) if descriptor >= 0 && descriptor == value.parse::<i64>().unwrap_or(-1) => {
            if descriptor > i32::MAX as i64 {
                -1
            } else {
                descriptor as i32
            }
        }
        _ => -1,
    }
}

const USAGE: &str = "\
Usage: melon_updater COMMAND [OPTIONS]

Commands:
  update [--startup-preflight [--install-waiting]] [--no-latest-check] [--skip-canary] [--download-only]
         [--target-version NAME --target-version-code CODE]
  check-latest
  verify-current
  verify-apk APK
  prepare-apks OUTPUT APK [APK...]
  derive-host-abi OUTPUT REF_LIB REF_PROFILE CANDIDATE_DIR [REF_COMPAT...]
  status
  rollback
  melon status [--force] [--offline]
  melon install
  melon auto
";

#[derive(Default)]
struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Output {
    fn error_line(&mut self, code: i32, message: &str) {
        self.code = code;
        self.stderr.push_str(&format!("[native-updater] {message}\n"));
    }
    fn usage(&mut self) {
        self.code = 2;
        self.stderr.push_str(USAGE);
    }
}

fn melon_command(args: &[String], paths: &UpdatePaths, ops: &dyn Ops) -> Output {
    let mut out = Output::default();
    if args.len() < 2 {
        out.usage();
        return out;
    }
    let action = args[1].as_str();
    if action == "status" {
        let mut force = false;
        let mut offline = false;
        for option in &args[2..] {
            match option.as_str() {
                "--force" => force = true,
                "--offline" => offline = true,
                other => {
                    out.stderr
                        .push_str(&format!("[native-updater] unknown option: {other}\n"));
                    out.code = 2;
                    return out;
                }
            }
        }
        match ops.melon_check(paths, force, offline) {
            Ok(status) => {
                out.stdout.push_str(&status.to_json);
                out.stdout.push('\n');
            }
            Err(error) => out.error_line(1, &error),
        }
        return out;
    }
    if action == "auto" && args.len() == 2 {
        ops.melon_cleanup(paths);
        let config = ops.load_update_config(&paths.config_file);
        let melon_mode = match &config {
            Ok(mode) => mode.clone(),
            Err(_) => {
                return out;
            }
        };
        if melon_mode == "off" {
            return out;
        }
        let status = match ops.melon_check(paths, false, false) {
            Ok(s) => s,
            Err(error) => {
                out.stderr.push_str(&format!(
                    "[native-updater] warning: Melon check: {error}\n"
                ));
                return out;
            }
        };
        if !status.newer {
            return out;
        }
        if melon_mode != "auto"
            || !status.can_install
            || status.method_kind != "appimage"
        {
            out.stderr.push_str(&format!(
                "[native-updater] Melon {} is out\n",
                status.latest.as_deref().unwrap_or("")
            ));
            return out;
        }
        match ops.melon_install(paths, -1) {
            Ok(message) => {
                out.stderr.push_str(&format!("[native-updater] {message}\n"));
            }
            Err(error) => {
                out.stderr.push_str(&format!(
                    "[native-updater] warning: Melon update: {error}\n"
                ));
            }
        }
        return out;
    }
    if action == "install" && args.len() == 2 {
        return match ops.melon_install(paths, progress_descriptor()) {
            Ok(message) => {
                out.stderr.push_str(&format!("[native-updater] {message}\n"));
                out
            }
            Err(error) => {
                out.error_line(1, &error);
                out
            }
        };
    }
    out.usage();
    out
}

const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;

pub fn run_cli(args: &[String], ops: &dyn Ops) -> (i32, String, String) {
    let mut out = Output::default();
    if args.is_empty() {
        out.usage();
        return (out.code, out.stdout, out.stderr);
    }
    let paths = resolve_paths();
    let command = args[0].as_str();
    if command == "melon" {
        let out = melon_command(args, &paths, ops);
        return (out.code, out.stdout, out.stderr);
    }
    if command == "check-latest" {
        if args.len() != 1 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        let (version_name, version_code, error) = ops.github_check_latest();
        if error.is_empty() && !version_name.is_empty() && version_code > 0 {
            out.stdout.push_str(&format!("{version_name} {version_code}\n"));
        } else {
            out.error_line(1, &error);
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command == "status" {
        if args.len() != 1 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        match ops.store_status(&paths) {
            Ok(status) => out.stdout.push_str(&status),
            Err(error) => out.error_line(1, &error),
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command == "verify-current" {
        if args.len() != 1 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        match ops.store_verify_current(&paths) {
            Ok(payload_id) => out.stdout.push_str(&format!("{payload_id}\n")),
            Err(error) => out.error_line(1, &error),
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command == "verify-apk" {
        if args.len() != 2 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        let apk = Path::new(&args[1]);
        let certificates = match ops.verify_apk_signature(apk) {
            Ok(certs) => certs,
            Err(error) => {
                out.error_line(1, &error);
                return (out.code, out.stdout, out.stderr);
            }
        };
        let encoded_manifest = match ops.read_zip_entry(apk, "AndroidManifest.xml", MAX_MANIFEST_BYTES) {
            Ok(bytes) => bytes,
            Err(error) => {
                out.error_line(1, &error);
                return (out.code, out.stdout, out.stderr);
            }
        };
        let identity = ops.parse_manifest(&encoded_manifest);
        if !identity.error.is_empty() {
            out.error_line(1, &identity.error);
            return (out.code, out.stdout, out.stderr);
        }
        out.stdout.push_str(&format!(
            "{} {} {} {}\n",
            identity.package_name,
            identity.version_name,
            identity.version_code,
            if identity.split_name.is_empty() {
                "base"
            } else {
                &identity.split_name
            }
        ));
        for certificate in &certificates {
            out.stdout.push_str(certificate);
            out.stdout.push('\n');
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command == "prepare-apks" {
        if args.len() < 3 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        let archives: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
        let encoded_manifest = match ops.read_zip_entry(
            &archives[0],
            "AndroidManifest.xml",
            MAX_MANIFEST_BYTES,
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                out.error_line(1, &error);
                return (out.code, out.stdout, out.stderr);
            }
        };
        let identity = ops.parse_manifest(&encoded_manifest);
        let catalog = ops.load_catalog(&paths.compatibility_manifest);
        if !identity.error.is_empty() {
            out.error_line(1, &identity.error);
            return (out.code, out.stdout, out.stderr);
        }
        let profiles = match catalog {
            Ok(p) => p,
            Err(error) => {
                out.error_line(1, &error);
                return (out.code, out.stdout, out.stderr);
            }
        };
        let profile = profiles.iter().find(|p| {
            p.version_name == identity.version_name
                && (identity.version_code == 0
                    || p.version_code == identity.version_code)
        });
        let Some(profile) = profile else {
            out.error_line(1, "APK is not exact-supported");
            return (out.code, out.stdout, out.stderr);
        };
        match ops.prepare_payload(
            &archives,
            &profile.version_name,
            profile.version_code,
            &profile.elf_build_id,
            &paths.signing_trust_manifest,
            Path::new(&args[1]),
            "native-local-import",
        ) {
            Ok(directory) => out.stdout.push_str(&format!("{directory}\n")),
            Err(error) => out.error_line(1, &error),
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command == "rollback" {
        if args.len() != 1 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        match ops.store_rollback(&paths) {
            Ok(payload_id) => out.stdout.push_str(&format!("{payload_id}\n")),
            Err(error) => out.error_line(1, &error),
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command == "derive-host-abi" {
        if args.len() < 5 {
            out.code = 2;
            return (out.code, out.stdout, out.stderr);
        }
        let manifests: Vec<PathBuf> = args[5..].iter().map(PathBuf::from).collect();
        match ops.derive_host_abi(
            Path::new(&args[1]),
            Path::new(&args[2]),
            Path::new(&args[3]),
            Path::new(&args[4]),
            &manifests,
        ) {
            Ok((profile, manifest)) => {
                out.stdout.push_str(&format!("{profile}\n{manifest}\n"));
            }
            Err(error) => out.error_line(1, &error),
        }
        return (out.code, out.stdout, out.stderr);
    }
    if command != "update" {
        out.usage();
        return (out.code, out.stdout, out.stderr);
    }
    let mut request = UpdateRequest {
        check_latest: true,
        run_canary: true,
        canary_graphics_backend: 0,
        progress_fd: progress_descriptor(),
        ..Default::default()
    };
    let graphics_backend =
        environment("MELON_GRAPHICS_BACKEND").unwrap_or_else(|| "direct-vulkan".to_string());
    match ops.parse_canary_backend(&graphics_backend) {
        Some(backend) => request.canary_graphics_backend = backend,
        None => {
            out.error_line(
                2,
                &format!("unsupported graphics backend: {graphics_backend}"),
            );
            return (out.code, out.stdout, out.stderr);
        }
    }
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--startup-preflight" => request.startup_preflight = true,
            "--install-waiting" => request.install_waiting = true,
            "--no-latest-check" => request.check_latest = false,
            "--download-only" => request.download_only = true,
            "--skip-canary" => request.run_canary = false,
            "--force-run-latest" => request.force_run_latest = true,
            "--target-version" => {
                index += 1;
                if index >= args.len() {
                    out.stderr
                        .push_str("[native-updater] --target-version requires a version name\n");
                    out.code = 2;
                    return (out.code, out.stdout, out.stderr);
                }
                request.target_version_name = args[index].clone();
            }
            "--target-version-code" => {
                index += 1;
                match args.get(index).and_then(|v| v.parse::<u64>().ok()) {
                    Some(code) if code > 0 => request.target_version_code = code,
                    _ => {
                        out.stderr.push_str(
                            "[native-updater] --target-version-code requires a positive version code\n",
                        );
                        out.code = 2;
                        return (out.code, out.stdout, out.stderr);
                    }
                }
            }
            other => {
                out.stderr
                    .push_str(&format!("[native-updater] unknown option: {other}\n"));
                out.code = 2;
                return (out.code, out.stdout, out.stderr);
            }
        }
        index += 1;
    }
    if request.target_version_name.is_empty() != (request.target_version_code == 0) {
        out.stderr.push_str(
            "[native-updater] --target-version and --target-version-code must be used together\n",
        );
        out.code = 2;
        return (out.code, out.stdout, out.stderr);
    }
    if request.force_run_latest
        && (request.startup_preflight
            || request.download_only
            || !request.check_latest
            || !request.run_canary
            || request.target_version_code != 0)
    {
        out.stderr.push_str(
            "[native-updater] --force-run-latest cannot be combined with --startup-preflight, --download-only, --no-latest-check, --skip-canary, or --target-version\n",
        );
        out.code = 2;
        return (out.code, out.stdout, out.stderr);
    }
    if request.download_only {
        let parent: i32 = environment("MELON_UPDATE_PARENT_PID")
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(0);
        if !ops.enter_background(parent) {
            return (0, out.stdout, out.stderr);
        }
    }
    if request.force_run_latest {
        out.stderr.push_str(
            "[native-updater] WARNING: latest Roblox will run once without approval and will not become the active payload\n",
        );
    }
    let updated = ops.run_update(&paths, &request);
    for warning in &updated.warnings {
        out.stderr
            .push_str(&format!("[native-updater] warning: {warning}\n"));
    }
    if !updated.error.is_empty() {
        out.error_line(1, &updated.error);
        return (out.code, out.stdout, out.stderr);
    }
    if !updated.message.is_empty() {
        out.stderr.push_str(&format!("[native-updater] {}\n", updated.message));
    }
    if updated.outdated {
        out.stderr.push_str(
            "[native-updater] warning: the active Roblox payload is out of date and joining an experience can be refused\n",
        );
    }
    if !updated.payload_id.is_empty() {
        out.stdout.push_str(&format!("{}\n", updated.payload_id));
    }
    (out.code, out.stdout, out.stderr)
}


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

pub type CliOpFn = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    *mut std::ffi::c_void,
) -> *mut c_char;

struct CallbackOps {
    op: CliOpFn,
    ctx: *mut std::ffi::c_void,
    version: String,
    public_key_pem: String,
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
    fn melon_env(&self, input: &mut Value) {
        if let Some(obj) = input.as_object_mut() {
            obj.insert(
                "version".to_string(),
                Value::String(self.version.clone()),
            );
            obj.insert(
                "public_key_pem".to_string(),
                Value::String(self.public_key_pem.clone()),
            );
        }
    }
}

fn str_field(doc: &Value, key: &str) -> String {
    doc.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

impl Ops for CallbackOps {
    fn github_check_latest(&self) -> (String, u64, String) {
        let doc = self.call("github_check_latest", &json!({}));
        (
            str_field(&doc, "version_name"),
            doc.get("version_code").and_then(|v| v.as_u64()).unwrap_or(0),
            str_field(&doc, "error"),
        )
    }
    fn store_status(&self, paths: &UpdatePaths) -> Result<String, String> {
        let doc = self.call("store_status", &json!({"paths": paths.to_json()}));
        let error = str_field(&doc, "error");
        if error.is_empty() {
            Ok(str_field(&doc, "json"))
        } else {
            Err(error)
        }
    }
    fn store_verify_current(&self, paths: &UpdatePaths) -> Result<String, String> {
        let doc = self.call(
            "store_verify_current",
            &json!({"paths": paths.to_json()}),
        );
        let error = str_field(&doc, "error");
        if error.is_empty() {
            Ok(str_field(&doc, "payload_id"))
        } else {
            Err(error)
        }
    }
    fn store_rollback(&self, paths: &UpdatePaths) -> Result<String, String> {
        let doc = self.call("store_rollback", &json!({"paths": paths.to_json()}));
        let error = str_field(&doc, "error");
        if error.is_empty() {
            Ok(str_field(&doc, "payload_id"))
        } else {
            Err(error)
        }
    }
    fn verify_apk_signature(&self, path: &Path) -> Result<Vec<String>, String> {
        let doc = self.call(
            "verify_apk_signature",
            &json!({"path": path.display().to_string()}),
        );
        let error = str_field(&doc, "error");
        if !error.is_empty() {
            return Err(error);
        }
        Ok(doc
            .get("certificates")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default())
    }
    fn read_zip_entry(&self, path: &Path, entry: &str, maximum: usize) -> Result<Vec<u8>, String> {
        let doc = self.call(
            "read_zip_entry",
            &json!({
                "path": path.display().to_string(),
                "entry": entry,
                "maximum": maximum,
            }),
        );
        let error = str_field(&doc, "error");
        if !error.is_empty() {
            return Err(error);
        }
        Ok(b64_decode(&str_field(&doc, "bytes_b64")))
    }
    fn parse_manifest(&self, bytes: &[u8]) -> ManifestIdentity {
        let doc = self.call(
            "parse_manifest",
            &json!({"bytes_b64": b64_encode(bytes)}),
        );
        ManifestIdentity {
            package_name: str_field(&doc, "package_name"),
            version_name: str_field(&doc, "version_name"),
            split_name: str_field(&doc, "split_name"),
            version_code: doc
                .get("version_code")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            error: str_field(&doc, "error"),
        }
    }
    fn load_catalog(&self, path: &Path) -> Result<Vec<SupportedProfile>, String> {
        let doc = self.call(
            "load_catalog",
            &json!({"path": path.display().to_string()}),
        );
        let error = str_field(&doc, "error");
        if !error.is_empty() {
            return Err(error);
        }
        Ok(doc
            .get("profiles")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .map(|p| SupportedProfile {
                        version_name: str_field(p, "version_name"),
                        version_code: p
                            .get("version_code")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0),
                        elf_build_id: str_field(p, "elf_build_id"),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    fn prepare_payload(
        &self,
        archives: &[PathBuf],
        expected_version_name: &str,
        expected_version_code: u64,
        expected_build_id: &str,
        trust_manifest: &Path,
        workspace: &Path,
        source: &str,
    ) -> Result<String, String> {
        let doc = self.call(
            "prepare_payload",
            &json!({
                "archives": archives.iter().map(|a| a.display().to_string()).collect::<Vec<_>>(),
                "expected": {
                    "version_name": expected_version_name,
                    "version_code": expected_version_code,
                    "exact_build_id": expected_build_id,
                },
                "trust_manifest": trust_manifest.display().to_string(),
                "workspace": workspace.display().to_string(),
                "source": source,
            }),
        );
        let error = str_field(&doc, "error");
        if error.is_empty() {
            Ok(str_field(&doc, "directory"))
        } else {
            Err(error)
        }
    }
    fn derive_host_abi(
        &self,
        output_directory: &Path,
        reference_library: &Path,
        reference_profile: &Path,
        candidate_payload_directory: &Path,
        reference_compatibility_manifests: &[PathBuf],
    ) -> Result<(String, String), String> {
        let doc = self.call(
            "derive_host_abi",
            &json!({
                "output_directory": output_directory.display().to_string(),
                "reference_library": reference_library.display().to_string(),
                "reference_profile": reference_profile.display().to_string(),
                "candidate_payload_directory": candidate_payload_directory.display().to_string(),
                "reference_compatibility_manifests": reference_compatibility_manifests.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            }),
        );
        let error = str_field(&doc, "error");
        if error.is_empty() {
            Ok((
                str_field(&doc, "profile"),
                str_field(&doc, "compatibility_manifest"),
            ))
        } else {
            Err(error)
        }
    }
    fn load_update_config(&self, path: &Path) -> Result<String, String> {
        let doc = self.call(
            "load_update_config",
            &json!({"path": path.display().to_string()}),
        );
        let error = str_field(&doc, "error");
        if error.is_empty() {
            Ok(str_field(&doc, "melon"))
        } else {
            Err(error)
        }
    }
    fn run_update(&self, paths: &UpdatePaths, request: &UpdateRequest) -> UpdateOutcome {
        let doc = self.call(
            "run_update",
            &json!({
                "paths": paths.to_json(),
                "request": {
                    "startup_preflight": request.startup_preflight,
                    "install_waiting": request.install_waiting,
                    "check_latest": request.check_latest,
                    "run_canary": request.run_canary,
                    "download_only": request.download_only,
                    "force_run_latest": request.force_run_latest,
                    "target_version_name": request.target_version_name,
                    "target_version_code": request.target_version_code,
                    "canary_graphics_backend": request.canary_graphics_backend,
                    "progress_fd": request.progress_fd,
                },
            }),
        );
        UpdateOutcome {
            error: str_field(&doc, "error"),
            message: str_field(&doc, "message"),
            outdated: doc
                .get("outdated")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            payload_id: str_field(&doc, "payload_id"),
            warnings: doc
                .get("warnings")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|i| i.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
    fn parse_canary_backend(&self, name: &str) -> Option<i32> {
        let doc = self.call("parse_canary_backend", &json!({"name": name}));
        doc.get("value").and_then(|v| v.as_i64()).map(|v| v as i32)
    }
    fn enter_background(&self, parent_pid: i32) -> bool {
        let doc = self.call(
            "enter_background",
            &json!({"parent_pid": parent_pid}),
        );
        doc.get("entered").and_then(|v| v.as_bool()).unwrap_or(false)
    }
    fn melon_check(
        &self,
        paths: &UpdatePaths,
        force: bool,
        offline: bool,
    ) -> Result<MelonStatusInfo, String> {
        let mut input = json!({
            "paths": paths.to_json(),
            "force": force,
            "offline": offline,
        });
        self.melon_env(&mut input);
        let doc = self.call("melon_check", &input);
        let error = str_field(&doc, "error");
        if !error.is_empty() {
            return Err(error);
        }
        let status = doc.get("status").cloned().unwrap_or(Value::Null);
        Ok(MelonStatusInfo {
            to_json: str_field(&status, "to_json"),
            newer: status
                .get("newer")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            can_install: status
                .get("can_install")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            latest: status
                .get("latest")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            method_kind: str_field(&status, "method_kind"),
        })
    }
    fn melon_cleanup(&self, paths: &UpdatePaths) {
        let mut input = json!({"paths": paths.to_json()});
        self.melon_env(&mut input);
        let _ = self.call("melon_cleanup", &input);
    }
    fn melon_install(
        &self,
        paths: &UpdatePaths,
        progress_fd: i32,
    ) -> Result<String, String> {
        let mut input = json!({
            "paths": paths.to_json(),
            "progress_fd": progress_fd,
        });
        self.melon_env(&mut input);
        let doc = self.call("melon_install", &input);
        if doc.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            Ok(str_field(&doc, "message"))
        } else {
            Err(str_field(&doc, "error"))
        }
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

#[no_mangle]
pub extern "C" fn melon_cli_run(
    input_json: *const c_char,
    op_addr: usize,
    op_ctx: *mut std::ffi::c_void,
) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(Value::Null);
    let args: Vec<String> = input
        .get("args")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let op: CliOpFn = if op_addr == 0 {
        unsafe extern "C" fn noop(
            _op: *const c_char,
            _input: *const c_char,
            _ctx: *mut std::ffi::c_void,
        ) -> *mut c_char {
            std::ptr::null_mut()
        }
        noop
    } else {
        unsafe { std::mem::transmute_copy(&op_addr) }
    };
    let ops = CallbackOps {
        op,
        ctx: op_ctx,
        version: str_field(&input, "version"),
        public_key_pem: str_field(&input, "public_key_pem"),
    };
    let (code, stdout, stderr) = run_cli(&args, &ops);
    let doc = json!({
        "exit_code": code,
        "stdout": stdout,
        "stderr": stderr,
    });
    out_string(&doc.to_string())
}

#[no_mangle]
pub extern "C" fn melon_cli_free_string(p: *mut c_char) {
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
    use std::sync::Mutex;

    static GRAPHICS_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Default)]
    struct FakeOps {
        calls: RefCell<Vec<String>>,
        latest: (String, u64, String),
        sig_error: String,
        manifest: ManifestIdentity,
        catalog: Vec<SupportedProfile>,
        backend: RefCell<Option<i32>>,
        last_request: RefCell<Option<UpdateRequest>>,
        update_outcome: RefCell<UpdateOutcome>,
        melon_status: RefCell<Option<MelonStatusInfo>>,
        config_mode: String,
    }

    impl FakeOps {
        fn record(&self, name: &str) {
            self.calls.borrow_mut().push(name.to_string());
        }
    }

    impl Ops for FakeOps {
        fn github_check_latest(&self) -> (String, u64, String) {
            self.record("github_check_latest");
            self.latest.clone()
        }
        fn store_status(&self, _paths: &UpdatePaths) -> Result<String, String> {
            self.record("store_status");
            Ok("{\"ok\":true}".to_string())
        }
        fn store_verify_current(&self, _paths: &UpdatePaths) -> Result<String, String> {
            self.record("store_verify_current");
            Ok("25104-abc".to_string())
        }
        fn store_rollback(&self, _paths: &UpdatePaths) -> Result<String, String> {
            self.record("store_rollback");
            Ok("25100-def".to_string())
        }
        fn verify_apk_signature(&self, _path: &Path) -> Result<Vec<String>, String> {
            self.record("verify_apk_signature");
            if self.sig_error.is_empty() {
                Ok(vec!["certsha".to_string()])
            } else {
                Err(self.sig_error.clone())
            }
        }
        fn read_zip_entry(
            &self,
            _path: &Path,
            _entry: &str,
            _maximum: usize,
        ) -> Result<Vec<u8>, String> {
            self.record("read_zip_entry");
            Ok(b"manifest-bytes".to_vec())
        }
        fn parse_manifest(&self, _bytes: &[u8]) -> ManifestIdentity {
            self.record("parse_manifest");
            self.manifest.clone()
        }
        fn load_catalog(&self, _path: &Path) -> Result<Vec<SupportedProfile>, String> {
            self.record("load_catalog");
            Ok(self.catalog.clone())
        }
        fn prepare_payload(
            &self,
            _archives: &[PathBuf],
            _expected_version_name: &str,
            _expected_version_code: u64,
            _expected_build_id: &str,
            _trust_manifest: &Path,
            _workspace: &Path,
            _source: &str,
        ) -> Result<String, String> {
            self.record("prepare_payload");
            Ok("/work/prepared".to_string())
        }
        fn derive_host_abi(
            &self,
            _output_directory: &Path,
            _reference_library: &Path,
            _reference_profile: &Path,
            _candidate_payload_directory: &Path,
            _reference_compatibility_manifests: &[PathBuf],
        ) -> Result<(String, String), String> {
            self.record("derive_host_abi");
            Ok(("/out/host_abi_profile.json".to_string(), "/out/compatibility.json".to_string()))
        }
        fn load_update_config(&self, _path: &Path) -> Result<String, String> {
            self.record("load_update_config");
            Ok(self.config_mode.clone())
        }
        fn run_update(
            &self,
            _paths: &UpdatePaths,
            request: &UpdateRequest,
        ) -> UpdateOutcome {
            self.record("run_update");
            *self.last_request.borrow_mut() = Some(request.clone());
            self.update_outcome.borrow().clone()
        }
        fn parse_canary_backend(&self, name: &str) -> Option<i32> {
            self.record("parse_canary_backend");
            if name == "direct-vulkan" {
                Some(0)
            } else {
                None
            }
        }
        fn enter_background(&self, _parent_pid: i32) -> bool {
            self.record("enter_background");
            false
        }
        fn melon_check(
            &self,
            _paths: &UpdatePaths,
            _force: bool,
            _offline: bool,
        ) -> Result<MelonStatusInfo, String> {
            self.record("melon_check");
            Ok(self.melon_status.borrow().clone().unwrap())
        }
        fn melon_cleanup(&self, _paths: &UpdatePaths) {
            self.record("melon_cleanup");
        }
        fn melon_install(
            &self,
            _paths: &UpdatePaths,
            _progress_fd: i32,
        ) -> Result<String, String> {
            self.record("melon_install");
            Ok("Installed".to_string())
        }
    }

    fn run(args: &[&str], ops: &FakeOps) -> (i32, String, String) {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        run_cli(&owned, ops)
    }

    #[test]
    fn usage_and_check_latest() {
        let ops = FakeOps::default();
        let (code, _, stderr) = run(&[], &ops);
        assert_eq!(code, 2);
        assert!(stderr.starts_with("Usage: melon_updater"));

        let mut ops = FakeOps::default();
        ops.latest = ("2.750.2046".to_string(), 25104, String::new());
        let (code, stdout, _) = run(&["check-latest"], &ops);
        assert_eq!(code, 0);
        assert_eq!(stdout, "2.750.2046 25104\n");

        let mut ops = FakeOps::default();
        ops.latest = (String::new(), 0, "boom".to_string());
        let (code, _, stderr) = run(&["check-latest"], &ops);
        assert_eq!(code, 1);
        assert_eq!(stderr, "[native-updater] boom\n");

        let (code, _, _) = run(&["check-latest", "extra"], &ops);
        assert_eq!(code, 2);
        let (code, _, _) = run(&["frobnicate"], &ops);
        assert_eq!(code, 2);
    }

    #[test]
    fn update_target_version_parsing() {
        let _guard = GRAPHICS_ENV_LOCK.lock().unwrap();
        let ops = FakeOps::default();
        let (code, _, stderr) = run(
            &["update", "--target-version", "2.749.1427", "--target-version-code", "24086"],
            &ops,
        );
        assert_eq!(code, 0, "{stderr}");
        let last = ops.last_request.borrow().clone().unwrap();
        assert_eq!(last.target_version_name, "2.749.1427");
        assert_eq!(last.target_version_code, 24086);

        let (code, _, stderr) = run(&["update", "--target-version", "2.749.1427"], &ops);
        assert_eq!(code, 2);
        assert!(stderr.contains("must be used together"), "{stderr}");

        let (code, _, stderr) = run(&["update", "--target-version-code", "abc"], &ops);
        assert_eq!(code, 2);
        assert!(stderr.contains("positive version code"), "{stderr}");

        let (code, _, stderr) = run(
            &["update", "--force-run-latest", "--target-version", "2.749.1427", "--target-version-code", "24086"],
            &ops,
        );
        assert_eq!(code, 2);
        assert!(stderr.contains("cannot be combined"), "{stderr}");
    }

    #[test]
    fn verify_apk_ordering() {
        let mut ops = FakeOps::default();
        ops.sig_error = "bad sig".to_string();
        let (code, _, stderr) = run(&["verify-apk", "x.apk"], &ops);
        assert_eq!(code, 1);
        assert_eq!(stderr, "[native-updater] bad sig\n");
        assert_eq!(
            ops.calls.borrow().clone(),
            vec!["verify_apk_signature".to_string()]
        );

        let mut ops = FakeOps::default();
        ops.manifest = ManifestIdentity {
            package_name: "com.roblox.client".to_string(),
            version_name: "2.750.2046".to_string(),
            split_name: String::new(),
            version_code: 25104,
            error: String::new(),
        };
        let (code, stdout, _) = run(&["verify-apk", "x.apk"], &ops);
        assert_eq!(code, 0);
        assert_eq!(stdout, "com.roblox.client 2.750.2046 25104 base\ncertsha\n");
    }

    #[test]
    fn prepare_apks_profile_matching() {
        let mut ops = FakeOps::default();
        ops.manifest = ManifestIdentity {
            package_name: "com.roblox.client".to_string(),
            version_name: "2.750.2046".to_string(),
            split_name: String::new(),
            version_code: 25104,
            error: String::new(),
        };
        ops.catalog = vec![SupportedProfile {
            version_name: "2.750.2046".to_string(),
            version_code: 999,
            elf_build_id: "ab".repeat(20),
        }];
        let (code, _, stderr) = run(&["prepare-apks", "/work", "base.apk"], &ops);
        assert_eq!(code, 1);
        assert_eq!(stderr, "[native-updater] APK is not exact-supported\n");

        ops.catalog = vec![SupportedProfile {
            version_name: "2.750.2046".to_string(),
            version_code: 25104,
            elf_build_id: "ab".repeat(20),
        }];
        let (code, stdout, _) = run(&["prepare-apks", "/work", "base.apk"], &ops);
        assert_eq!(code, 0);
        assert_eq!(stdout, "/work/prepared\n");
    }

    #[test]
    fn update_option_parsing() {
        let _guard = GRAPHICS_ENV_LOCK.lock().unwrap();
        let ops = FakeOps::default();
        let (code, _, stderr) = run(&["update", "--bogus"], &ops);
        assert_eq!(code, 2);
        assert!(stderr.contains("unknown option: --bogus"));
        let (code, _, stderr) = run(&["update", "--force-run-latest", "--skip-canary"], &ops);
        assert_eq!(code, 2);
        assert!(stderr.contains("--force-run-latest cannot be combined"));
        std::env::set_var("MELON_GRAPHICS_BACKEND", "bogus-backend");
        let (code, _, stderr) = run(&["update"], &ops);
        std::env::remove_var("MELON_GRAPHICS_BACKEND");
        assert_eq!(code, 2);
        assert!(stderr.contains("unsupported graphics backend: bogus-backend"));
    }

    #[test]
    fn progress_descriptor_parsing() {
        std::env::set_var("MELON_UPDATE_PROGRESS_FD", "7");
        assert_eq!(progress_descriptor(), 7);
        std::env::set_var("MELON_UPDATE_PROGRESS_FD", "+7");
        assert_eq!(progress_descriptor(), -1);
        std::env::set_var("MELON_UPDATE_PROGRESS_FD", "-3");
        assert_eq!(progress_descriptor(), -1);
        std::env::set_var("MELON_UPDATE_PROGRESS_FD", "7x");
        assert_eq!(progress_descriptor(), -1);
        std::env::remove_var("MELON_UPDATE_PROGRESS_FD");
        assert_eq!(progress_descriptor(), -1);
    }

    #[test]
    fn melon_auto_flow() {
        let mut ops = FakeOps::default();
        ops.config_mode = "off".to_string();
        *ops.melon_status.borrow_mut() = Some(MelonStatusInfo {
            to_json: "{}".to_string(),
            newer: true,
            can_install: true,
            latest: Some("2.0.0".to_string()),
            method_kind: "appimage".to_string(),
        });
        let (code, _, _) = run(&["melon", "auto"], &ops);
        assert_eq!(code, 0);
        assert!(!ops.calls.borrow().iter().any(|c| c == "melon_check"));

        ops.config_mode = "auto".to_string();
        let (code, _, stderr) = run(&["melon", "auto"], &ops);
        assert_eq!(code, 0);
        assert!(ops.calls.borrow().iter().any(|c| c == "melon_install"));
        assert!(stderr.contains("Installed"));
    }

    #[test]
    fn resolve_paths_env() {
        std::env::set_var("MELON_DATA_ROOT", "/tmp/melon-cli-test-data");
        std::env::set_var("XDG_CONFIG_HOME", "/tmp/melon-cli-test-config");
        let paths = resolve_paths();
        assert_eq!(paths.data_root, PathBuf::from("/tmp/melon-cli-test-data"));
        assert_eq!(
            paths.config_file,
            PathBuf::from("/tmp/melon-cli-test-config/melon/config.yaml")
        );
        std::env::remove_var("MELON_DATA_ROOT");
        std::env::remove_var("XDG_CONFIG_HOME");
    }
}
