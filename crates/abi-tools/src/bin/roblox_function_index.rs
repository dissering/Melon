//! Rust counterpart of `scripts/roblox_function_index.py`.
//!
//! The Python script is a library module with no CLI: running it directly
//! ignores argv and exits 0 silently. This binary preserves that behavior
//! (no arguments needed) and only adds an explicit `--help`/`-h` response.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: roblox_function_index\n\n\
             Library module (no CLI in the Python original): the per-library \
             function index is used through roblox_abi_check. Running it \
             directly does nothing and exits 0."
        );
    }
    std::process::exit(0);
}
