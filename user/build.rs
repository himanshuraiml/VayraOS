//! Sets the memory layout of programs and adds the assembly files of `ring`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{root}/user.ld");
    println!("cargo:rustc-link-arg-bins=-zmax-page-size=4096");
    // Pages may be deeply nested, and layout calls itself for each level.
    println!("cargo:rustc-link-arg-bin=browser=--defsym=STACK_WANTED=524288");
    // The engine for scripts stops them when they use too much of it (see `webscript`).
    println!("cargo:rustc-link-arg-bin=webscript=--defsym=STACK_WANTED=2097152");
    // Some kinds of JPEG need much of it.
    for program in ["webload", "view", "print"] {
        println!("cargo:rustc-link-arg-bin={program}=--defsym=STACK_WANTED=524288");
    }
    // Sound decoders and TLS have large stack frames (26-38 KiB); `music` also decodes covers on
    // a 512 KiB thread, and its main stack matches.
    for program in ["music", "websound", "play", "video", "get", "websock"] {
        println!("cargo:rustc-link-arg-bin={program}=--defsym=STACK_WANTED=524288");
    }
    // The decoders for films and Opus, and the PDF renderer, need a 1 MiB stack.
    for program in ["decoder", "pdfread"] {
        println!("cargo:rustc-link-arg-bin={program}=--defsym=STACK_WANTED=1048576");
    }
    println!("cargo:rerun-if-changed=user.ld");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-env-changed=VAYRA_UPDATE_KEY");
    if let Ok(key) = env::var("VAYRA_UPDATE_KEY") {
        assert!(
            key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
            "VAYRA_UPDATE_KEY must be exactly 64 hex digits"
        );
    }
    println!("cargo:rerun-if-env-changed=VAYRA_VERSION");
    if let Ok(ver) = env::var("VAYRA_VERSION") {
        assert!(
            !ver.is_empty() && ver.len() <= 32 && ver.bytes().all(|b| (0x20..=0x7E).contains(&b)),
            "VAYRA_VERSION must be 1 to 32 printable ASCII bytes"
        );
    }
    // The number of this system among all that are given out: only a higher one is an update.
    println!("cargo:rerun-if-env-changed=VAYRA_NUMBER");
    let number: u64 = env::var("VAYRA_NUMBER").map_or(1, |n| n.parse().expect("VAYRA_NUMBER must be a number"));
    assert!(number > 0, "VAYRA_NUMBER starts at 1");
    println!("cargo:rustc-env=VAYRA_NUMBER={number}");
    println!("cargo:rerun-if-env-changed=VAYRA_UPDATE_URL");
    if let Ok(url) = env::var("VAYRA_UPDATE_URL") {
        assert!(
            !url.is_empty()
                && (url.starts_with("https://") || url.starts_with("http://"))
                && url.bytes().all(|b| b.is_ascii_graphic())
                && !url.contains(['?', '#']),
            "VAYRA_UPDATE_URL must be an http:// or https:// base URL without query or fragment"
        );
    }
    // For a PC, ring's own build script adds them.
    if env::var("CARGO_CFG_TARGET_ARCH").unwrap() == "aarch64" {
        add_ring_assembly();
    }
}

/// `ring` comes with assembly for this processor, but its build script only includes it
/// for operating systems that it knows. The files are the same for all with ELF.
fn add_ring_assembly() {
    let ring = ring_folder();
    let version = ring.file_name().unwrap().to_str().unwrap().strip_prefix("ring-").unwrap();
    let prefix = format!("ring_core_{}__", version.replace('.', "_"));
    let mut files: Vec<PathBuf> = fs::read_dir(ring.join("pregenerated"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|f| {
            let name = f.file_name().unwrap().to_str().unwrap();
            name.contains("armv8") && name.ends_with("-linux64.S") || name == "aesv8-armx-linux64.S"
                || name == "ghashv8-armx-linux64.S"
        })
        .collect();
    files.sort();

    // Like ring's own build script: names get a prefix with the version.
    let mut names = String::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        for name in text.lines().filter_map(|l| l.strip_prefix(".globl")) {
            let name = name.trim();
            // Rust and assembly disagree about some names; ring's script knows these too.
            let known_as = match name.strip_prefix("ecp_nistz256_") {
                Some("ord_mul_mont") => "p256_scalar_mul_mont",
                Some("ord_sqr_mont") => "p256_scalar_sqr_rep_mont",
                Some(n) if n.starts_with("point_") || n.ends_with("_mont") => &format!("p256_{n}"),
                _ => name,
            };
            names += &format!("#define {name} {prefix}{known_as}\n");
        }
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let headers = out.join("ring_core_generated");
    fs::create_dir_all(&headers).unwrap();
    fs::write(headers.join("prefix_symbols_asm.h"), names).unwrap();
    cc::Build::new().include(ring.join("include")).include(&out).files(&files).compile("ring_asm");
}

/// Where cargo keeps the source of the version in use.
fn ring_folder() -> PathBuf {
    let out = Command::new(env::var("CARGO").unwrap())
        // Only what this processor needs: the rest may not have been downloaded.
        .args(["metadata", "--format-version=1", "--offline", "--locked"])
        .args(["--filter-platform", &env::var("TARGET").unwrap()])
        .output()
        .expect("could not run cargo metadata");
    let text = String::from_utf8(out.stdout).unwrap();
    text.split('"')
        .map(Path::new)
        .filter(|p| p.ends_with("Cargo.toml"))
        .filter_map(Path::parent)
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ring-0.")))
        .expect("ring is not among the dependencies")
        .into()
}
