//! Makes a drive that a PC with UEFI can start VayraOS from:
//!
//!     cargo run -p new_os_hal --example pc_image -- OUT LOADER KERNEL [OPTIONS [MiB for files]]
//!
//! With room for files the drive is like one after installation, otherwise like a USB stick.

use std::fs;
use std::io::{Seek, SeekFrom, Write};

use new_os_hal::fat::{self, File};
use new_os_hal::gpt::{self, Partition};

const MIB: u64 = 2048;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, loader, kernel, more @ ..] = &args[..] else {
        panic!("pc_image OUT LOADER KERNEL [OPTIONS [MiB for files]]");
    };
    let read = |path| fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let (loader, kernel) = (read(loader), read(kernel));
    let options = more.first().map_or("", |o| o);
    let files_size: u64 = more.get(1).map_or(0, |n| n.parse().expect("a number"));

    let boot_size = (kernel.len() as u64 / 512 / MIB + 8).max(64) * MIB;
    let sectors = MIB + boot_size + files_size * MIB + MIB;
    // The same every time, so that images can be compared.
    let part = |kind, first, size, name, n| Partition { kind, unique: [n; 16], first, last: first + size - 1, name };
    let mut parts = vec![part(gpt::BOOT, MIB, boot_size, "VayraOS start", 1)];
    if files_size > 0 {
        parts.push(part(gpt::FILES, MIB + boot_size, files_size * MIB, "VayraOS files", 2));
    }
    let mut disk = fs::File::create(out).expect("cannot create the image");
    disk.set_len(sectors * 512).expect("no space");
    let mut write = |at: u64, data: &[u8]| {
        disk.seek(SeekFrom::Start(at * 512)).and_then(|_| disk.write_all(data)).is_ok()
    };
    let files = [
        File { path: "EFI/BOOT/BOOTX64.EFI", data: &loader },
        File { path: "VayraOS/kernel", data: &kernel },
        File { path: "VayraOS/options", data: options.as_bytes() },
    ];
    fat::format(boot_size, MIB, 0x5641_5952, &files, |at, data| write(MIB + at, data)).expect("cannot make the start partition");
    let (start, end_at, end) = gpt::write(sectors, [9; 16], &parts);
    assert!(write(0, &start) && write(end_at, &end), "cannot write the list of partitions");
}
