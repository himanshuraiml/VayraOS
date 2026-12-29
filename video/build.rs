//! Compiles the decoders. Their C library is `clib`, on every system.

use std::{env, fs};

const DAV1D: [&str; 25] = [
    "cdf", "cpu", "ctx", "data", "decode", "dequant_tables", "getbits", "intra_edge", "itx_1d", "lf_mask", "lib",
    "log", "mem", "msac", "obu", "pal", "picture", "qm", "ref", "refmvs", "scan", "tables", "thread_task", "warpmv",
    "wedge",
];
/// Once for pictures with 8 bits and once for more.
const DAV1D_TWICE: [&str; 13] = [
    "cdef_apply", "cdef", "fg_apply", "filmgrain", "ipred_prepare", "ipred", "itx", "lf_apply", "loopfilter",
    "looprestoration", "lr_apply", "mc", "recon",
];
const DAV1D_ARM: [&str; 18] = [
    "itx", "lf_mask", "looprestoration_common", "msac", "refmvs", "cdef", "filmgrain", "ipred", "loopfilter",
    "looprestoration", "mc", "cdef16", "filmgrain16", "ipred16", "itx16", "loopfilter16", "looprestoration16",
    "mc16",
];

fn main() {
    for part in ["c", "dav1d", "libvpx", "../clib/c"] {
        println!("cargo:rerun-if-changed={part}");
    }
    let is_arm = env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "aarch64";

    let mut av1 = c();
    av1.include("dav1d/include").include("dav1d").file("c/av1.c").files(DAV1D.map(|f| format!("dav1d/src/{f}.c")));
    if is_arm {
        av1.file("dav1d/src/arm/cpu.c");
    }
    av1.compile("vayra_dav1d");
    for bits in ["8", "16"] {
        let mut twice = c();
        twice.include("dav1d/include").include("dav1d").define("BITDEPTH", bits);
        twice.files(DAV1D_TWICE.map(|f| format!("dav1d/src/{f}_tmpl.c"))).compile(&format!("vayra_dav1d_{bits}"));
    }
    if is_arm {
        let mut fast = cc::Build::new();
        let files = DAV1D_ARM.map(|f| format!("dav1d/src/arm/64/{f}.S"));
        fast.files(files).include("c").include("dav1d").compile("vayra_dav1d_arm");
    }

    let mut vpx = c();
    vpx.include("c/vpx").include("libvpx").file("c/vpx.c");
    for list in ["sources", "sources-arm"].iter().take(1 + is_arm as usize) {
        // See `scripts/vpx_headers.py`.
        let files = fs::read_to_string(format!("c/vpx/{list}.txt")).unwrap();
        vpx.files(files.lines().map(|f| format!("libvpx/{f}")));
    }
    vpx.compile("vayra_vpx");
}

fn c() -> cc::Build {
    let mut build = cc::Build::new();
    build
        .include("c")
        .include("../clib/c")
        .std("c11")
        .flag("-U__linux__")
        .flag("-U__gnu_linux__")
        .flag("-U__APPLE__")
        .flag("-include")
        .flag("../clib/c/vayra.h")
        .flag("-ffreestanding")
        .define("NDEBUG", None)
        .opt_level(3)
        .warnings(false);
    build
}
