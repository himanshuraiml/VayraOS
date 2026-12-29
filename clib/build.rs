//! Compiles the functions that are written in C.

fn main() {
    println!("cargo:rerun-if-changed=c");
    cc::Build::new()
        .files(["c/libc.c", "c/setjmp.S"])
        .include("c")
        .std("c11")
        .flag("-U__linux__")
        .flag("-U__gnu_linux__")
        .flag("-ffreestanding")
        .opt_level(2)
        .warnings(false)
        .compile("vayra_clib");
}
