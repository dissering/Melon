
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: roblox_abi_solver\n\n\
             Library module (no CLI in the Python original): the evidence-scoring \
             HostAbi solver is used through roblox_abi_check. Running it directly \
             does nothing and exits 0."
        );
    }
    std::process::exit(0);
}
