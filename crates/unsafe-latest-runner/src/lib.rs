//! One-shot unsafe-latest launch: validate the runtime/payload files,
//! build the child's environment (inherited entries minus the ones we
//! override, plus our own), spawn the runtime windowed, and report its
//! exit. Rust port of src/update/unsafe_latest_runner.cc. Spawning uses
//! std::process::Command (fork+exec) in place of posix_spawn; exit and
//! signal reporting mirrors the C++ waitpid decoding.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const OVERRIDDEN_VARIABLES: &[&[u8]] = &[
    b"ROBLOX_LIB_PATH",
    b"MELON_ASSET_ROOT",
    b"MELON_ASSET_PATH",
    b"MELON_COMPATIBILITY_MANIFEST",
    b"MELON_HOST_ABI_PROFILE_FILE",
    b"MELON_HOST_ABI_CANARY",
    b"MELON_ALLOW_CANDIDATE_HOST_ABI",
    b"MELON_HOST_ABI_APPROVAL_RECEIPT",
    b"MELON_SKIP_UPDATE_CHECK",
    b"MELON_UNSAFE_LATEST",
];

fn is_regular_real(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn is_executable_regular(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    is_regular_real(path)
        && std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

fn is_environment_entry(entry: &[u8], name: &[u8]) -> bool {
    entry.len() > name.len() && entry[name.len()] == b'=' && &entry[..name.len()] == name
}

fn is_overridden(entry: &[u8]) -> bool {
    OVERRIDDEN_VARIABLES
        .iter()
        .any(|name| is_environment_entry(entry, name))
}

fn current_environment() -> Vec<Vec<u8>> {
    std::env::vars_os()
        .map(|(k, v)| {
            let mut entry = k.as_os_str().as_bytes().to_vec();
            entry.push(b'=');
            entry.extend_from_slice(v.as_os_str().as_bytes());
            entry
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct RunOptions {
    pub runtime_binary: PathBuf,
    pub payload_directory: PathBuf,
    pub compatibility_manifest: PathBuf,
    pub host_abi_profile: PathBuf,
    /// Empty means inherit the process environment (as in the C++).
    pub inherited_environment: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunResult {
    pub exit_code: i32,
    pub error: String,
}

impl Default for RunResult {
    fn default() -> Self {
        RunResult { exit_code: -1, error: String::new() }
    }
}

fn errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

fn build_environment(options: &RunOptions) -> Vec<(Vec<u8>, Vec<u8>)> {
    let inherited: Vec<Vec<u8>> = if options.inherited_environment.is_empty() {
        current_environment()
    } else {
        options
            .inherited_environment
            .iter()
            .map(|e| e.as_bytes().to_vec())
            .collect()
    };
    let mut result: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for entry in inherited {
        if entry.contains(&0) || is_overridden(&entry) {
            continue;
        }
        match entry.iter().position(|b| *b == b'=') {
            Some(at) => result.push((entry[..at].to_vec(), entry[at + 1..].to_vec())),
            None => result.push((entry.clone(), Vec::new())),
        }
    }
    let add = |result: &mut Vec<(Vec<u8>, Vec<u8>)>, name: &[u8], value: &Path| {
        result.push((
            name.to_vec(),
            value.as_os_str().as_bytes().to_vec(),
        ));
    };
    add(&mut result, b"ROBLOX_LIB_PATH", &options.payload_directory.join("libroblox.so"));
    add(&mut result, b"MELON_ASSET_ROOT", &options.payload_directory.join("assets"));
    add(
        &mut result,
        b"MELON_ASSET_PATH",
        &options.payload_directory.join("assets/content"),
    );
    add(
        &mut result,
        b"MELON_COMPATIBILITY_MANIFEST",
        &options.compatibility_manifest,
    );
    result.push((b"MELON_SKIP_UPDATE_CHECK".to_vec(), b"1".to_vec()));
    result.push((b"MELON_UNSAFE_LATEST".to_vec(), b"1".to_vec()));
    if !options.host_abi_profile.as_os_str().is_empty() {
        add(
            &mut result,
            b"MELON_HOST_ABI_PROFILE_FILE",
            &options.host_abi_profile,
        );
        result.push((b"MELON_HOST_ABI_CANARY".to_vec(), b"1".to_vec()));
        result.push((
            b"MELON_ALLOW_CANDIDATE_HOST_ABI".to_vec(),
            b"1".to_vec(),
        ));
    }
    result
}

pub fn run_unsafe_latest_candidate(options: &RunOptions) -> RunResult {
    let mut result = RunResult::default();
    if !is_executable_regular(&options.runtime_binary) {
        result.error = "unsafe latest runtime is not an executable regular file".to_string();
        return result;
    }
    if !is_regular_real(&options.payload_directory.join("libroblox.so")) {
        result.error = "unsafe latest payload library is not a regular file".to_string();
        return result;
    }
    if !is_regular_real(&options.compatibility_manifest) {
        result.error =
            "unsafe latest compatibility manifest is not a regular file".to_string();
        return result;
    }
    if !options.host_abi_profile.as_os_str().is_empty()
        && !is_regular_real(&options.host_abi_profile)
    {
        result.error = "unsafe latest HostAbi profile is not a regular file".to_string();
        return result;
    }

    let environment = build_environment(options);
    let mut command = Command::new(&options.runtime_binary);
    command.arg("--windowed");
    if !options.host_abi_profile.as_os_str().is_empty() {
        command.arg("--allow-unverified-build");
    }
    command.env_clear();
    for (key, value) in &environment {
        command.env(
            std::ffi::OsString::from_vec(key.clone()),
            std::ffi::OsString::from_vec(value.clone()),
        );
    }
    let status = match command.status() {
        Ok(status) => status,
        Err(e) => {
            // Distinguish spawn failure from wait failure the way the C++
            // does is impractical through Command; spawn errors surface
            // from status() here, so report them as start failures.
            result.error = format!("cannot start unsafe latest Roblox: {}", errno_text(&e));
            return result;
        }
    };
    match status.code() {
        Some(code) => {
            result.exit_code = code;
            if code != 0 {
                result.error =
                    format!("unsafe latest Roblox exited with status {code}");
            }
        }
        None => {
            let signal = status.signal().unwrap_or(0);
            result.exit_code = 128 + signal;
            result.error =
                "unsafe latest Roblox terminated before a normal exit".to_string();
        }
    }
    result
}

// -------------------------------------------------------------- C ABI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

#[no_mangle]
pub extern "C" fn melon_ul_run(input_json: *const c_char) -> *mut c_char {
    if input_json.is_null() {
        return std::ptr::null_mut();
    }
    let input: serde_json::Value =
        serde_json::from_str(&cstr(input_json)).unwrap_or(serde_json::Value::Null);
    let get = |k: &str| {
        PathBuf::from(input.get(k).and_then(|v| v.as_str()).unwrap_or(""))
    };
    let inherited: Vec<String> = input
        .get("inherited_environment")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let options = RunOptions {
        runtime_binary: get("runtime_binary"),
        payload_directory: get("payload_directory"),
        compatibility_manifest: get("compatibility_manifest"),
        host_abi_profile: get("host_abi_profile"),
        inherited_environment: inherited,
    };
    let result = run_unsafe_latest_candidate(&options);
    let doc = serde_json::json!({"exit_code": result.exit_code, "error": result.error});
    CString::new(doc.to_string()).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_ul_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-ul-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_executable(path: &Path, script: &str) {
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn make_payload(dir: &Path) -> PathBuf {
        let payload = dir.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("libroblox.so"), b"lib").unwrap();
        payload
    }

    fn valid_options(dir: &Path, script: &str) -> (RunOptions, PathBuf) {
        let payload = make_payload(dir);
        let compat = dir.join("compat.json");
        std::fs::write(&compat, b"{}").unwrap();
        let runtime = dir.join("fake-runtime");
        write_executable(&runtime, script);
        (
            RunOptions {
                runtime_binary: runtime,
                payload_directory: payload,
                compatibility_manifest: compat,
                host_abi_profile: PathBuf::new(),
                inherited_environment: Vec::new(),
            },
            dir.to_path_buf(),
        )
    }

    #[test]
    fn validation_errors_in_order() {
        let dir = temp_root("valid");
        let payload = make_payload(&dir);
        let compat = dir.join("compat.json");
        std::fs::write(&compat, b"{}").unwrap();
        // Missing runtime.
        let options = RunOptions {
            runtime_binary: dir.join("nope"),
            payload_directory: payload.clone(),
            compatibility_manifest: compat.clone(),
            ..Default::default()
        };
        assert_eq!(
            run_unsafe_latest_candidate(&options).error,
            "unsafe latest runtime is not an executable regular file"
        );
        // Non-executable runtime.
        let runtime = dir.join("runtime");
        std::fs::write(&runtime, b"x").unwrap();
        let options = RunOptions {
            runtime_binary: runtime.clone(),
            payload_directory: payload.clone(),
            compatibility_manifest: compat.clone(),
            ..Default::default()
        };
        assert_eq!(
            run_unsafe_latest_candidate(&options).error,
            "unsafe latest runtime is not an executable regular file"
        );
        write_executable(&runtime, "#!/bin/sh\nexit 0\n");
        // Missing payload library.
        let empty_payload = dir.join("empty-payload");
        std::fs::create_dir_all(&empty_payload).unwrap();
        let options = RunOptions {
            runtime_binary: runtime.clone(),
            payload_directory: empty_payload,
            compatibility_manifest: compat.clone(),
            ..Default::default()
        };
        assert_eq!(
            run_unsafe_latest_candidate(&options).error,
            "unsafe latest payload library is not a regular file"
        );
        // Missing compat manifest.
        let options = RunOptions {
            runtime_binary: runtime.clone(),
            payload_directory: payload.clone(),
            compatibility_manifest: dir.join("missing.json"),
            ..Default::default()
        };
        assert_eq!(
            run_unsafe_latest_candidate(&options).error,
            "unsafe latest compatibility manifest is not a regular file"
        );
        // Missing host profile.
        let options = RunOptions {
            runtime_binary: runtime,
            payload_directory: payload,
            compatibility_manifest: compat,
            host_abi_profile: dir.join("missing-profile.json"),
            ..Default::default()
        };
        assert_eq!(
            run_unsafe_latest_candidate(&options).error,
            "unsafe latest HostAbi profile is not a regular file"
        );
    }

    #[test]
    fn child_environment_and_exit() {
        let dir = temp_root("envexit");
        let dump = dir.join("env.txt");
        let script = format!(
            "#!/bin/sh\nenv > '{}'\nexit 0\n",
            dump.display()
        );
        let (mut options, _) = valid_options(&dir, &script);
        options.inherited_environment = vec![
            "ROBLOX_LIB_PATH=/evil/lib.so".into(),
            "KEEP_ME=yes".into(),
            "MELON_SKIP_UPDATE_CHECK=0".into(),
            "MELON_UNSAFE_LATEST=0".into(),
        ];
        let result = run_unsafe_latest_candidate(&options);
        assert!(result.error.is_empty(), "{}", result.error);
        assert_eq!(result.exit_code, 0);
        let env_text = std::fs::read_to_string(&dump).unwrap();
        assert!(env_text.contains(&format!(
            "ROBLOX_LIB_PATH={}",
            options.payload_directory.join("libroblox.so").display()
        )), "{env_text}");
        assert!(env_text.contains("KEEP_ME=yes"), "{env_text}");
        assert!(env_text.contains("MELON_SKIP_UPDATE_CHECK=1"), "{env_text}");
        assert!(env_text.contains("MELON_UNSAFE_LATEST=1"), "{env_text}");
        assert!(!env_text.contains("/evil/lib.so"), "{env_text}");
        assert!(!env_text.contains("MELON_HOST_ABI_CANARY"), "{env_text}");
    }

    #[test]
    fn child_exit_and_signal() {
        let dir = temp_root("exitcode");
        let (options, _) = valid_options(&dir, "#!/bin/sh\nexit 3\n");
        let result = run_unsafe_latest_candidate(&options);
        assert_eq!(result.exit_code, 3);
        assert_eq!(result.error, "unsafe latest Roblox exited with status 3");

        let dir = temp_root("signal");
        let (options, _) = valid_options(&dir, "#!/bin/sh\nkill -TERM $$\n");
        let result = run_unsafe_latest_candidate(&options);
        assert_eq!(result.exit_code, 128 + 15);
        assert_eq!(result.error, "unsafe latest Roblox terminated before a normal exit");
    }

    #[test]
    fn child_args_with_profile() {
        let dir = temp_root("args");
        let dump = dir.join("args.txt");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
            dump.display()
        );
        let (mut options, _) = valid_options(&dir, &script);
        let profile = dir.join("profile.json");
        std::fs::write(&profile, b"{}").unwrap();
        options.host_abi_profile = profile;
        let result = run_unsafe_latest_candidate(&options);
        assert!(result.error.is_empty(), "{}", result.error);
        let args = std::fs::read_to_string(&dump).unwrap();
        assert_eq!(args, "--windowed\n--allow-unverified-build\n");
    }
}
