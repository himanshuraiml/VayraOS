//! Links the kernel with its own memory layout, then builds the user programs
//! and embeds the resulting ELF files.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const APPS: [&str; 27] = [
    "hello", "crash", "selftest", "init", "fsd", "sh", "fstest", "wm", "files", "edit", "term",
    "calc", "activity", "settings", "badapp", "netd", "get",
    "linkd", "link", "browser", "webload", "webscript", "soundd", "play", "music", "view",
    "archive",
];
/// Small commands that share one program, which looks at the name it was started with.
const TOOLS: [&str; 26] = [
    "ls", "cat", "cp", "mv", "rm", "mkdir", "touch", "echo", "ps", "free", "df", "sync", "check",
    "uname", "net", "sum", "grep", "wc", "sort", "head", "tail", "sleep", "zip",
    "unzip", "tar", "notify",
];
/// In the order of `new_os_abi::syscall::fonts`.
const FONTS: [&str; 5] = [
    "LiberationSans-Regular.ttf",
    "LiberationSans-Bold.ttf",
    "DejaVuSansMono.ttf",
    "DejaVuSans.ttf",
    "NotoSansDevanagari-Regular.ttf",
];
const TARGET: &str = "aarch64-unknown-none";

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
    println!("cargo:rustc-link-arg-bins=-T{root}/aarch64.ld");
    println!("cargo:rerun-if-changed=aarch64.ld");
    println!("cargo:rerun-if-changed=src/boot.S");
    println!("cargo:rerun-if-changed=../user");
    println!("cargo:rerun-if-changed=../abi/src");
    println!("cargo:rerun-if-changed=../hal/src");
    println!("cargo:rerun-if-changed=../vault/src");
    println!("cargo:rerun-if-changed=../link/src");
    println!("cargo:rerun-if-changed=../web/src");
    println!("cargo:rerun-if-changed=../media/src");
    println!("cargo:rerun-if-changed=../script");

    let target_dir = Path::new(&out).join("user-target");
    let status = Command::new(env::var("CARGO").unwrap())
        .args(["build", "--release", "--target", TARGET, "--manifest-path"])
        .arg(Path::new(&root).join("../user/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        // The C parts of `ring` expect two standard headers, which this target lacks.
        .env(
            "CFLAGS_aarch64_unknown_none",
            format!("-I{}", Path::new(&root).join("../user/c-headers").display()),
        )
        // Not found: the compiler of the host is tried, which is fine on Linux.
        .envs(archiver().map(|ar| ("AR_aarch64_unknown_none", ar)))
        .status()
        .expect("could not start cargo for user programs");
    assert!(status.success(), "building user programs failed");

    let mut table = String::from("pub static APPS: &[(&str, &[u8])] = &[\n");
    for app in APPS {
        let path = target_dir.join(TARGET).join("release").join(app);
        table += &format!("    ({app:?}, include_bytes!({path:?})),\n");
    }
    let tools = target_dir.join(TARGET).join("release").join("tools");
    for tool in TOOLS {
        table += &format!("    ({tool:?}, TOOLS),\n");
    }
    table += "];\n";
    table += &format!("static TOOLS: &[u8] = include_bytes!({tools:?});\n");
    fs::write(Path::new(&out).join("apps.rs"), table).unwrap();
    fs::write(Path::new(&out).join("fonts.bin"), fonts(&Path::new(&root).join("../user/fonts"))).unwrap();
}
