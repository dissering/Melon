//! Rust counterpart of `scripts/roblox_abi_check.py`.
//!
//! CLI/exit-status contract (argparse):
//!   --reference-lib REF --reference-profile REFJSON
//!   [--reference-compatibility MANIFEST]... --candidate-lib LIB
//!   [--cache-dir CACHE_DIR]   (default ~/.cache/melon/function_index)
//! Exit 0 agree, 1 differ or one side failed, 2 both failed or a
//! preflight AnalyzerError (message `roblox-abi-check: error: ...`).

use std::path::{Path, PathBuf};

use abi_tools::{
    check_inputs, check_status, deriver_derive_profile, deriver_derive_runtime_compatibility,
    describe_error, load_reference_runtime_profile, solver_runtime_source, validated_sidecar,
    ElfImage, Result, Solver,
};
use serde_json::{Map, Value};

struct Args {
    reference_lib: String,
    reference_profile: String,
    reference_compatibility: Vec<PathBuf>,
    candidate_lib: String,
    cache_dir: String,
}

const KNOWN_LONGS: &[&str] = &[
    "help",
    "reference-lib",
    "reference-profile",
    "reference-compatibility",
    "candidate-lib",
    "cache-dir",
];

fn prog_name() -> String {
    let arg0 = std::env::args_os().next().unwrap_or_default();
    let path = PathBuf::from(&arg0);
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "roblox_abi_check".to_string())
}

fn usage_lines(prog: &str) -> Vec<String> {
    let parts = [
        "[-h]",
        "--reference-lib REF",
        "--reference-profile REFJSON",
        "[--reference-compatibility MANIFEST]",
        "--candidate-lib LIB",
        "[--cache-dir CACHE_DIR]",
    ];
    let prefix = format!("usage: {prog} ");
    let indent = " ".repeat(7 + prog.len() + 1);
    // argparse HelpFormatter width: terminal columns (COLUMNS env) minus 2.
    let columns: usize = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v: &usize| *v > 0)
        .unwrap_or(80);
    let wrap_limit = columns.saturating_sub(2);
    let mut lines: Vec<String> = Vec::new();
    let mut current = prefix.clone();
    let mut has_part = false;
    for part in parts {
        if has_part && current.len() + 1 + part.len() > wrap_limit {
            lines.push(current);
            current = format!("{indent}{part}");
        } else {
            if has_part {
                current.push(' ');
            }
            current.push_str(part);
        }
        has_part = true;
    }
    lines.push(current);
    lines
}

fn print_usage_error(prog: &str, message: &str) -> ! {
    for line in usage_lines(prog) {
        eprintln!("{line}");
    }
    eprintln!("{prog}: error: {message}");
    std::process::exit(2);
}

fn print_help(prog: &str) -> ! {
    for line in usage_lines(prog) {
        println!("{line}");
    }
    println!();
    println!("Run the HostAbi deriver and the solver on one update and compare them");
    println!();
    println!("options:");
    println!("  -h, --help            show this help message and exit");
    println!("  --reference-lib REF");
    println!("  --reference-profile REFJSON");
    println!("  --reference-compatibility MANIFEST");
    println!("  --candidate-lib LIB");
    println!("  --cache-dir CACHE_DIR");
    println!("                        where function indexes are kept; empty to disable");
    std::process::exit(0);
}

fn is_negative_number(token: &str) -> bool {
    // argparse: ^-\d+$ or ^-\d*\.\d+$
    let rest = match token.strip_prefix('-') {
        Some(r) => r,
        None => return false,
    };
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    match rest.split_once('.') {
        Some((a, b)) => {
            (a.is_empty() || a.bytes().all(|c| c.is_ascii_digit()))
                && !b.is_empty()
                && b.bytes().all(|c| c.is_ascii_digit())
        }
        None => false,
    }
}

fn looks_like_option(token: &str) -> bool {
    token.len() > 1 && token.starts_with('-') && !is_negative_number(token)
}

fn parse_args() -> Args {
    let prog = prog_name();
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();

    let default_cache = {
        #[allow(deprecated)]
        let home = std::env::home_dir()
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()));
        home.join(".cache").join("melon").join("function_index").to_string_lossy().into_owned()
    };

    let mut reference_lib: Option<String> = None;
    let mut reference_profile: Option<String> = None;
    let mut reference_compatibility: Vec<PathBuf> = Vec::new();
    let mut candidate_lib: Option<String> = None;
    let mut cache_dir = default_cache;
    let mut extras: Vec<String> = Vec::new();
    let mut after_separator = false;

    let mut i = 0usize;
    while i < argv.len() {
        let token = argv[i].clone();
        i += 1;
        if after_separator {
            extras.push(token);
            continue;
        }
        if token == "--" {
            extras.push(token);
            after_separator = true;
            continue;
        }
        if token == "-" {
            extras.push(token);
            continue;
        }
        if token.starts_with("--") {
            let body = &token[2..];
            let (name, explicit) = match body.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (body.to_string(), None),
            };
            let canonical: &str = if KNOWN_LONGS.contains(&name.as_str()) {
                KNOWN_LONGS.iter().copied().find(|k| *k == name.as_str()).unwrap()
            } else {
                let matches: Vec<&str> = KNOWN_LONGS
                    .iter()
                    .copied()
                    .filter(|k| k.starts_with(&name))
                    .collect();
                match matches.len() {
                    1 => matches[0],
                    0 => {
                        extras.push(token);
                        continue;
                    }
                    _ => {
                        let list: Vec<String> = matches.iter().map(|m| format!("--{m}")).collect();
                        print_usage_error(
                            &prog,
                            &format!(
                                "ambiguous option: --{name} could match {}",
                                list.join(", ")
                            ),
                        );
                    }
                }
            };
            if canonical == "help" {
                if let Some(v) = explicit {
                    print_usage_error(
                        &prog,
                        &format!("argument -h/--help: ignored explicit argument '{v}'"),
                    );
                }
                print_help(&prog);
            }
            let value = if let Some(v) = explicit {
                v
            } else {
                match argv.get(i) {
                    Some(next) if !looks_like_option(next) => {
                        let v = next.clone();
                        i += 1;
                        v
                    }
                    _ => print_usage_error(
                        &prog,
                        &format!("argument --{canonical}: expected one argument"),
                    ),
                }
            };
            match canonical {
                "reference-lib" => reference_lib = Some(value),
                "reference-profile" => reference_profile = Some(value),
                "reference-compatibility" => reference_compatibility.push(PathBuf::from(value)),
                "candidate-lib" => candidate_lib = Some(value),
                "cache-dir" => cache_dir = value,
                _ => unreachable!(),
            }
            continue;
        }
        if token.starts_with('-') && token.len() > 1 {
            if token.as_bytes()[1] == b'h' {
                print_help(&prog);
            }
            extras.push(token);
            continue;
        }
        extras.push(token);
    }

    let mut missing: Vec<&str> = Vec::new();
    if reference_lib.is_none() {
        missing.push("--reference-lib");
    }
    if reference_profile.is_none() {
        missing.push("--reference-profile");
    }
    if candidate_lib.is_none() {
        missing.push("--candidate-lib");
    }
    if !missing.is_empty() {
        print_usage_error(
            &prog,
            &format!(
                "the following arguments are required: {}",
                missing.join(", ")
            ),
        );
    }
    if !extras.is_empty() {
        print_usage_error(&prog, &format!("unrecognized arguments: {}", extras.join(" ")));
    }

    Args {
        reference_lib: reference_lib.unwrap(),
        reference_profile: reference_profile.unwrap(),
        reference_compatibility,
        candidate_lib: candidate_lib.unwrap(),
        cache_dir,
    }
}

fn run_solver(
    reference: ElfImage,
    candidate: ElfImage,
    sidecar: &Value,
    manifests: &[PathBuf],
    cache_dir: Option<PathBuf>,
) -> Result<Value> {
    check_inputs(&reference, &candidate, sidecar)?;
    let reference_build_id = reference.build_id.clone();
    let mut solver = Solver::new(reference, candidate, cache_dir.as_deref())?;
    let (profile, anchors) = solver.derive_profile(sidecar)?;
    let source = load_reference_runtime_profile(manifests, &reference_build_id)?;
    let converted = solver_runtime_source(&source)?;
    let runtime = solver.derive_runtime_compatibility(&converted)?;
    let mut result = Map::new();
    result.insert("profile".to_string(), profile);
    result.insert("derivation_anchors".to_string(), anchors);
    result.insert("runtime".to_string(), runtime);
    Ok(Value::Object(result))
}

fn check(arguments: &Args) -> Result<i32> {
    let sidecar = validated_sidecar(Path::new(&arguments.reference_profile))?;
    let manifests = arguments.reference_compatibility.clone();
    let cache_dir = if arguments.cache_dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(&arguments.cache_dir))
    };
    let reference = ElfImage::open(Path::new(&arguments.reference_lib))?;
    let candidate = ElfImage::open(Path::new(&arguments.candidate_lib))?;

    let (mut derived, mut deriver_error) = (None::<Value>, None::<String>);
    match deriver_derive_profile(&reference, &candidate, &sidecar) {
        Ok((profile, anchors)) => match deriver_derive_runtime_compatibility(
            &reference,
            &candidate,
            &manifests,
        ) {
            Ok(runtime) => {
                let mut result = Map::new();
                result.insert("profile".to_string(), profile);
                result.insert("derivation_anchors".to_string(), anchors);
                result.insert("runtime".to_string(), runtime);
                derived = Some(Value::Object(result));
            }
            Err(e) => deriver_error = Some(describe_error(&e)),
        },
        Err(e) => deriver_error = Some(describe_error(&e)),
    }

    let (solved, solver_error) = match run_solver(reference, candidate, &sidecar, &manifests, cache_dir) {
        Ok(v) => (Some(v), None::<String>),
        Err(e) => (None, Some(describe_error(&e))),
    };

    let (status, lines) = check_status(
        derived.as_ref(),
        solved.as_ref(),
        deriver_error.as_deref(),
        solver_error.as_deref(),
    );
    for line in lines {
        println!("{line}");
    }
    Ok(status)
}

fn main() {
    let arguments = parse_args();
    let code = match check(&arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("roblox-abi-check: error: {error}");
            2
        }
    };
    std::process::exit(code);
}
