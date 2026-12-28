//! Compiles the engine. On VayraOS there is no C library: `c/libc` has the little it needs.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=c");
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
            .file("c/libc/libc.c")
            .include("c/libc")
            .flag("-include")
            .flag("c/libc/vayra.h")
            .flag("-ffreestanding")
            // No threads and no shared memory between scripts.
            .define("QJS_FREERTOS", None);
    }
    build.compile("vayra_quickjs");
}
