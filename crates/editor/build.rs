use std::path::PathBuf; // used to resolve the shim header for rerun-if-changed

fn main() {
    println!("cargo:rerun-if-changed=shim/shim.c");
    println!("cargo:rerun-if-changed=shim/shim.h");

    let libnm = pkg_config::Config::new()
        .probe("libnm")
        .expect("libnm development files are required (package 'libnm' on Arch Linux)");
    let gtk = pkg_config::Config::new()
        .probe("gtk4")
        .expect("gtk4 development files are required (package 'gtk4')");

    let mut build = cc::Build::new();
    build
        .file("shim/shim.c")
        .flag_if_supported("-Wno-deprecated-declarations")
        .flag_if_supported("-Wno-unused-parameter");

    for path in libnm.include_paths.iter().chain(gtk.include_paths.iter()) {
        build.include(path);
    }

    build.compile("nmv2ray_shim");

    // Make the compiler pick up shim/shim.h as well.
    let _ = PathBuf::from("shim/shim.h");
}
