//! Links the kernel with its own memory layout, then builds the user programs
//! and embeds the resulting ELF files.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const APPS: [&str; 39] = [
    "hello", "crash", "selftest", "init", "fsd", "sh", "fstest", "wm", "files", "edit", "term",
    "calc", "activity", "settings", "badapp", "netd", "get",
    "linkd", "link", "browser", "webload", "webscript", "websock", "websound", "decoder", "soundd", "play", "music", "video", "view",
    "archive", "unrar", "pdf", "pdfread", "print", "setup", "sysd", "sysupdate", "updated",
];
/// Small commands that share one program, which looks at the name it was started with.
const TOOLS: [&str; 26] = [
    "ls", "cat", "cp", "mv", "rm", "mkdir", "touch", "echo", "ps", "free", "df", "sync", "check",
    "uname", "net", "sum", "grep", "wc", "sort", "head", "tail", "sleep", "zip",
    "unzip", "tar", "notify",
];
/// Features of `user/`.
const CODECS: [&str; 2] = ["h264", "h265"];
/// In the order of `new_os_abi::syscall::fonts`.
const FONTS: [&str; 5] = [
    "LiberationSans-Regular.ttf",
    "LiberationSans-Bold.ttf",
    "DejaVuSansMono.ttf",
    "DejaVuSans.ttf",
    "NotoSansDevanagari-Regular.ttf",
];
/// What programs are built for. For a PC that is the target for Linux without a C library,
/// because the one without a system has no hardware floating point. Nothing of Linux gets
/// into the programs: `user/` brings its own start, system calls and memory functions.
fn user_target() -> &'static str {
    match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "x86_64" => "x86_64-unknown-linux-musl",
        _ => "aarch64-unknown-none",
    }
}

/// Place and length of each font and of the pictures, the files, and zeros up to a whole page.
fn fonts(folder: &Path) -> Vec<u8> {
    let mut files = FONTS.map(|f| fs::read(folder.join(f)).unwrap()).to_vec();
    files.push(fs::read(folder.join("../kit/kit.bin")).unwrap());
    let mut head = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    for file in &files {
        head.push((files.len() * 8 + body.len()) as u32);
        head.push(file.len() as u32);
        body.extend(file);
        body.resize(body.len().next_multiple_of(8), 0);
    }
    let mut all: Vec<u8> = head.iter().flat_map(|n| n.to_le_bytes()).collect();
    all.extend(body);
    all.resize(all.len().next_multiple_of(4096), 0);
    all
}

/// `llvm-ar` of the Rust toolchain.
fn archiver() -> Option<PathBuf> {
    let rustc = env::var("RUSTC").unwrap();
    let out = Command::new(rustc).args(["--print", "sysroot"]).output().ok()?;
    let host = env::var("HOST").unwrap();
    let ar = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin/llvm-ar");
    ar.exists().then_some(ar)
}

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = env::var("OUT_DIR").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{root}/src/arch/{arch}/kernel.ld");
    println!("cargo:rerun-if-changed=src/arch");
    println!("cargo:rerun-if-changed=../user");
    println!("cargo:rerun-if-changed=../abi/src");
    println!("cargo:rerun-if-changed=../hal/src");
    println!("cargo:rerun-if-changed=../archive/src");
    println!("cargo:rerun-if-changed=../clib");
    println!("cargo:rerun-if-changed=../rar");
    println!("cargo:rerun-if-changed=../video");
    println!("cargo:rerun-if-changed=../opus");
    println!("cargo:rerun-if-changed=../vault/src");
    println!("cargo:rerun-if-changed=../link/src");
    println!("cargo:rerun-if-changed=../web/src");
    println!("cargo:rerun-if-changed=../media/src");
    println!("cargo:rerun-if-changed=../picture/src");
    println!("cargo:rerun-if-changed=../script");
    println!("cargo:rerun-if-changed=../pdf");

    let target_dir = Path::new(&out).join("user-target");
    let target = user_target();
    let name = target.replace('-', "_");
    let headers = Path::new(&root).join("../user/c-headers");
    // Codecs that are left out, because of their patents (see `docs/CODECS.md`).
    println!("cargo:rerun-if-env-changed=VAYRA_WITHOUT");
    let without = env::var("VAYRA_WITHOUT").unwrap_or_default();
    let without: Vec<&str> = without.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    assert!(without.iter().all(|w| CODECS.contains(w)), "VAYRA_WITHOUT can only name {CODECS:?}");
    let codecs: Vec<&str> = CODECS.into_iter().filter(|c| !without.contains(c)).collect();
    println!("cargo:rerun-if-env-changed=VAYRA_UPDATE_KEY");
    let update_key = env::var("VAYRA_UPDATE_KEY").ok();
    if let Some(key) = &update_key {
        assert!(
            key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
            "VAYRA_UPDATE_KEY must be exactly 64 hex digits"
        );
    }
    println!("cargo:rerun-if-env-changed=VAYRA_VERSION");
    let version = env::var("VAYRA_VERSION").ok();
    if let Some(ver) = &version {
        assert!(
            !ver.is_empty() && ver.len() <= 32 && ver.bytes().all(|b| (0x20..=0x7E).contains(&b)),
            "VAYRA_VERSION must be 1 to 32 printable ASCII bytes"
        );
    }
    println!("cargo:rerun-if-env-changed=VAYRA_UPDATE_URL");
    let update_url = env::var("VAYRA_UPDATE_URL").ok();
    if let Some(url) = &update_url {
        assert!(
            !url.is_empty()
                && (url.starts_with("https://") || url.starts_with("http://"))
                && url.bytes().all(|b| b.is_ascii_graphic())
                && !url.contains(['?', '#']),
            "VAYRA_UPDATE_URL must be an http:// or https:// base URL without query or fragment"
        );
    }
    println!("cargo:rerun-if-env-changed=VAYRA_NUMBER");
    let number = env::var("VAYRA_NUMBER").unwrap_or_else(|_| "1".into());
    let mut cargo = Command::new(env::var("CARGO").unwrap());
    cargo.env("VAYRA_NUMBER", number); // Checked by the build script of the programs.
    match &update_key {
        Some(key) => cargo.env("VAYRA_UPDATE_KEY", key),
        None => cargo.env_remove("VAYRA_UPDATE_KEY"),
    };
    match &version {
        Some(ver) => cargo.env("VAYRA_VERSION", ver),
        None => cargo.env_remove("VAYRA_VERSION"),
    };
    match &update_url {
        Some(url) => cargo.env("VAYRA_UPDATE_URL", url),
        None => cargo.env_remove("VAYRA_UPDATE_URL"),
    };
    if arch == "x86_64" {
        cargo
            .env(format!("CARGO_TARGET_{}_LINKER", name.to_uppercase()), "rust-lld")
            // Programs are far from address 0, which only this kind of code allows.
            .env(
                format!("CARGO_TARGET_{}_RUSTFLAGS", name.to_uppercase()),
                "-Clinker-flavor=ld.lld -Clink-self-contained=no -Cdefault-linker-libraries=no \
                 -Crelocation-model=pic -Clink-arg=--no-pie",
            )
            .env(format!("CC_{name}"), "clang")
            .env(
                format!("CFLAGS_{name}"),
                format!("--target=x86_64-unknown-none-elf -ffreestanding -fPIC -I{}", headers.display()),
            );
    } else {
        // The C parts of `ring` expect two standard headers, which this target lacks.
        cargo.env(format!("CFLAGS_{name}"), format!("-I{}", headers.display()));
    }
    let status = cargo
        .args(["build", "--release", "--target", target, "--manifest-path"])
        .arg(Path::new(&root).join("../user/Cargo.toml"))
        .args(["--no-default-features", "--features", &codecs.join(",")])
        .arg("--target-dir")
        .arg(&target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        // Not found: the compiler of the host is tried, which is fine on Linux.
        .envs(archiver().map(|ar| (format!("AR_{name}"), ar)))
        .status()
        .expect("could not start cargo for user programs");
    assert!(status.success(), "building user programs failed");

    let mut table = String::from("pub static APPS: &[(&str, &[u8])] = &[\n");
    for app in APPS {
        let path = target_dir.join(target).join("release").join(app);
        table += &format!("    ({app:?}, include_bytes!({path:?})),\n");
    }
    let tools = target_dir.join(target).join("release").join("tools");
    for tool in TOOLS {
        table += &format!("    ({tool:?}, TOOLS),\n");
    }
    table += "];\n";
    table += &format!("static TOOLS: &[u8] = include_bytes!({tools:?});\n");
    fs::write(Path::new(&out).join("apps.rs"), table).unwrap();
    fs::write(Path::new(&out).join("fonts.bin"), fonts(&Path::new(&root).join("../user/fonts"))).unwrap();
}
