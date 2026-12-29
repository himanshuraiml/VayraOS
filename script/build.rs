//! Compiles the engine. On VayraOS there is no C library: `clib` has the little it needs.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=../clib/c");
    println!("cargo:rerun-if-changed=quickjs");
    println!("cargo:rustc-check-cfg=cfg(vayra)");
    // Programs for a PC are built with the tools for Linux (see `kernel/build.rs`).
    let target = env::var("TARGET").unwrap();
    let vayra = target.ends_with("-none") || target == "x86_64-unknown-linux-musl";
    let mut build = cc::Build::new();
    build
        .files(["quickjs", "libregexp", "libunicode", "dtoa"].map(|f| format!("quickjs/{f}.c")))
        .file("c/bridge.c")
        .include("quickjs")
        .std("c11")
        .flag("-funsigned-char")
        .define("NDEBUG", None)
        // The clock comes from us, on every system.
        .define("QJS_DISABLE_OS_CLOCK", None)
        .opt_level(2)
        .warnings(false);
    if vayra {
        println!("cargo:rustc-cfg=vayra");
        build
            .flag("-U__linux__")
            .flag("-U__gnu_linux__")
            .include("../clib/c")
            .include("c/freertos")
            .flag("-include")
            .flag("../clib/c/vayra.h")
            .flag("-ffreestanding")
            .define("VS_NO_MALLOC", None)
            // No threads and no shared memory between scripts.
            .define("QJS_FREERTOS", None);
    }
    build.compile("vayra_quickjs");
}
