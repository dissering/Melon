use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let base = std::env::var("CARGO_PKG_VERSION")
        .unwrap_or_else(|_| "0.0.0".to_string());
    let mut version = base.clone();
    if let Ok(output) = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
    {
        if output.status.success() {
            let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !commit.is_empty() && commit.chars().all(|c| c.is_ascii_hexdigit()) {
                version = format!("{base}+g{commit}");
            }
        }
    }
    println!("cargo:rustc-env=MELON_CLI_VERSION={version}");
}
