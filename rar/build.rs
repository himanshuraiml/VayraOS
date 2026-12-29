//! Compiles libarchive's readers for `.rar`. Their C library is `clib`, on every system.

fn main() {
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=libarchive");
    println!("cargo:rerun-if-changed=../clib/c");
    cc::Build::new()
        .files(["ppmd7", "blake2s_ref", "blake2sp_ref"].map(|f| format!("libarchive/archive_{f}.c")))
        .files(["c/bridge.c", "c/rar4.c", "c/rar5.c"])
        .include("libarchive")
        .include("c")
        .include("../clib/c")
        .std("c11")
        .flag("-U__linux__")
        .flag("-U__gnu_linux__")
        .flag("-U__APPLE__")
        .flag("-include")
        .flag("../clib/c/vayra.h")
        .flag("-ffreestanding")
        .define("PLATFORM_CONFIG_H", "\"config.h\"")
        .define("__LIBARCHIVE_BUILD", None)
        .define("NDEBUG", None)
        .opt_level(2)
        .warnings(false)
        .compile("vayra_rar");
}
