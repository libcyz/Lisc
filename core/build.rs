fn main() {
    println!("cargo:rerun-if-changed=audio/engine.c");
    println!("cargo:rerun-if-changed=audio/engine.h");
    println!("cargo:rerun-if-changed=../third_party/miniaudio/miniaudio.h");

    let mut build = cc::Build::new();
    build
        .file("audio/engine.c")
        .include("audio")
        .include("../third_party/miniaudio")
        .warnings(false);

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env != "msvc" {
        build.flag_if_supported("-std=c99");
        build.flag_if_supported("-O2");
    }
    build.compile("lisc_audio");

    match target_os.as_str() {
        "linux" => {
            println!("cargo:rustc-link-lib=dl");
            println!("cargo:rustc-link-lib=pthread");
            println!("cargo:rustc-link-lib=m");
        }
        "macos" | "freebsd" | "netbsd" | "openbsd" => {
            println!("cargo:rustc-link-lib=pthread");
            println!("cargo:rustc-link-lib=m");
        }
        _ => {}
    }
}
