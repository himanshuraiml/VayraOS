//! Links the kernel with its own memory layout, then builds the user programs
//! and embeds the resulting ELF files.

use std::path::Path;
use std::process::Command;
use std::{env, fs};

const APPS: [&str; 15] = [
    "hello", "crash", "selftest", "init", "fsd", "sh", "fstest", "wm", "files", "edit", "term",
    "calc", "activity", "settings", "badapp",
];
/// Small commands that share one program, which looks at the name it was started with.
const TOOLS: [&str; 14] = [
    "ls", "cat", "cp", "mv", "rm", "mkdir", "touch", "echo", "ps", "free", "df", "sync", "check",
    "uname",
];
const TARGET: &str = "aarch64-unknown-none";

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = env::var("OUT_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{root}/aarch64.ld");
    println!("cargo:rerun-if-changed=aarch64.ld");
    println!("cargo:rerun-if-changed=src/boot.S");
    println!("cargo:rerun-if-changed=../user");
    println!("cargo:rerun-if-changed=../abi/src");
    println!("cargo:rerun-if-changed=../hal/src");

    let target_dir = Path::new(&out).join("user-target");
    let status = Command::new(env::var("CARGO").unwrap())
        .args(["build", "--release", "--target", TARGET, "--manifest-path"])
        .arg(Path::new(&root).join("../user/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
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
}
