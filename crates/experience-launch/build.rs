use std::path::Path;

fn main() {
    // libcurl's URL API parses PlaceLauncher URLs (urlapi.h), matching
    // the C++ semantics exactly. The unversioned .so symlink ships
    // with libcurl-devel (present in the Podman build image); on hosts
    // without it, link the versioned soname directly.
    println!("cargo:rerun-if-changed=build.rs");
    if Path::new("/usr/lib64/libcurl.so").exists() || Path::new("/usr/lib/libcurl.so").exists() {
        println!("cargo:rustc-link-lib=curl");
    } else {
        println!("cargo:rustc-link-arg=-l:libcurl.so.4");
    }
}
