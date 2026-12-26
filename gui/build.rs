use std::env;
use std::path::Path;

use rpkg_config::{Link, PkgConfig};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/lisc-gui.rc");
    println!("cargo:rerun-if-changed=../assets/icon.ico");
    embed_windows_icon();

    let mut cfg = cmake::Config::new(sdl3_src::SOURCE_DIR);
    cfg.define("CMAKE_POLICY_DEFAULT_CMP0091", "NEW")
        .define("CMAKE_MSVC_RUNTIME_LIBRARY", "")
        .define("SDL_REVISION", sdl3_src::REVISION)
        .define("SDL_STATIC", "ON")
        .define("SDL_SHARED", "OFF")
        .define("SDL_TESTS", "OFF")
        .define("SDL_EXAMPLES", "OFF")
        /* Only video + GPU; Lisc ships its own native C audio engine. */
        .define("SDL_VIDEO", "ON")
        .define("SDL_GPU", "ON")
        .define("SDL_AUDIO", "OFF")
        .define("SDL_RENDER", "OFF")
        .define("SDL_CAMERA", "OFF")
        .define("SDL_JOYSTICK", "OFF")
        .define("SDL_HAPTIC", "OFF")
        .define("SDL_HIDAPI", "OFF")
        .define("SDL_POWER", "OFF")
        .define("SDL_SENSOR", "OFF")
        .define("SDL_DIALOG", "OFF")
        .define("SDL_TRAY", "OFF")
        .define("SDL_OPENGL", "OFF")
        .define("SDL_OPENGLES", "OFF");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "linux" {
        cfg.define("SDL_VULKAN", "ON")
            .define("SDL_WAYLAND", "ON")
            .define("SDL_WAYLAND_SHARED", "ON")
            .define("SDL_KMSDRM", "OFF")
            .define("SDL_DBUS", "OFF")
            .define("SDL_IBUS", "OFF")
            .define("SDL_LIBUDEV", "OFF")
            .define("SDL_X11_XSCRNSAVER", "OFF")
            .define("SDL_X11_XTEST", "OFF")
            .define("SDL_WAYLAND_LIBDECOR", "OFF");
    }

    let out = cfg.build();
    let pc_path = out
        .join("lib/pkgconfig/sdl3.pc")
        .exists()
        .then(|| out.join("lib/pkgconfig/sdl3.pc"))
        .unwrap_or_else(|| out.join("lib64/pkgconfig/sdl3.pc"));

    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if let Ok(pc) = PkgConfig::open(&pc_path) {
        if let Ok(links) = pc.libs_with_private(true) {
            for link in links {
                match link {
                    Link::SearchLib(p) => println!("cargo:rustc-link-search=native={}", p.display()),
                    Link::SearchFramework(p) => {
                        println!("cargo:rustc-link-search=framework={}", p.display())
                    }
                    Link::Lib(p) if p == Path::new("SDL3") => {
                        let name = if is_msvc { "SDL3-static" } else { "SDL3" };
                        println!("cargo:rustc-link-lib=static={name}");
                    }
                    Link::Lib(p) => println!("cargo:rustc-link-lib={}", p.display()),
                    Link::Framework(p) | Link::WeakFramework(p) => {
                        println!("cargo:rustc-link-lib=framework={}", p.display())
                    }
                    _ => {}
                }
            }
            return;
        }
    }

    println!("cargo:rustc-link-search=native={}/lib", out.display());
    println!("cargo:rustc-link-search=native={}/lib64", out.display());
    let name = if is_msvc { "SDL3-static" } else { "SDL3" };
    println!("cargo:rustc-link-lib=static={name}");
    if target_os == "windows" {
        for lib in [
            "user32", "gdi32", "winmm", "imm32", "ole32", "oleaut32",
            "version", "uuid", "advapi32", "setupapi", "shell32", "cfgmgr32",
        ] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}

fn embed_windows_icon() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out_dir = env::var("OUT_DIR").unwrap_or_default();
    let res = Path::new(&out_dir).join("lisc-gui.res");
    let rc = Path::new("../assets/lisc-gui.rc");
    let ok = std::process::Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg(rc)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bin=lisc-gui={}", res.display());
    }
}
