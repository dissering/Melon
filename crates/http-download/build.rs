use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if Path::new("/usr/lib64/libcurl.so").exists() || Path::new("/usr/lib/libcurl.so").exists() {
        println!("cargo:rustc-link-lib=curl");
    } else {
        println!("cargo:rustc-link-arg=-l:libcurl.so.4");
    }
}
