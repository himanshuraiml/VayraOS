//! Compiles what plays sound in libopus. Its C library is `clib`, on every system.

fn main() {
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=libopus");
    println!("cargo:rerun-if-changed=../clib/c");
    let mut files = vec!["c/bridge.c".into()];
    for folder in ["src", "celt", "silk"] {
        let list = std::fs::read_dir(format!("libopus/{folder}")).unwrap().map(|f| f.unwrap().path());
        files.extend(list.filter(|f| f.extension().is_some_and(|e| e == "c")));
    }
    files.sort();
    cc::Build::new()
        .files(files)
        .includes(["c", "libopus/include", "libopus/celt", "libopus/silk", "libopus/src", "../clib/c"])
        .std("c11")
        .flag("-U__linux__")
        .flag("-U__gnu_linux__")
        .flag("-U__APPLE__")
        .flag("-include")
        .flag("../clib/c/vayra.h")
        .flag("-ffreestanding")
        .define("HAVE_CONFIG_H", None)
        .define("NDEBUG", None)
        .opt_level(2)
        .warnings(false)
        .compile("vayra_opus");
}
