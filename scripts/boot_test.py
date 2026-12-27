#!/usr/bin/env python3
"""Builds the kernel, boots it in QEMU and checks Stage 1 guarantees.

Usage: scripts/boot_test.py        (needs qemu-system-aarch64)
Independent virtual machines run at the same time.
Uses temporary disks only; never touches vayraos_disk.img.
"""
import os, re, struct, subprocess, sys, tempfile, time, zlib
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGET = "aarch64-unknown-none"
failures = 0


def check(name, ok, log=""):
    global failures
    print(("ok    " if ok else "FAIL  ") + name)
    if not ok:
        failures += 1
        print("----- serial log -----\n" + log + "\n----------------------")


def build(target_dir, *extra):
    subprocess.run(
        ["cargo", "build", "-q", "--release", "-p", "new_os_kernel", "--target", TARGET,
         "--target-dir", os.path.join(ROOT, target_dir), *extra], cwd=ROOT, check=True)
    return os.path.join(ROOT, target_dir, TARGET, "release", "new_os_kernel")


def boot(kernel, until, timeout=60, memory="128M", disk=None, keys=(), settle=0.0):
    """Boots, waits for `until` in the serial log, types `keys`, returns the log."""
    with tempfile.TemporaryDirectory() as tmp:
        log_path = os.path.join(tmp, "serial.log")
        cmd = ["qemu-system-aarch64", "-machine", "virt,gic-version=3",
               "-global", "virtio-mmio.force-legacy=false", "-cpu", "cortex-a57",
               "-m", memory, "-display", "none", "-monitor", "stdio",
               "-serial", "file:" + log_path, "-kernel", kernel]
        if disk:
            cmd += ["-device", "virtio-gpu-device", "-device", "virtio-keyboard-device",
                    "-device", "virtio-tablet-device",
                    "-drive", f"file={disk},if=none,format=raw,id=h",
                    "-device", "virtio-blk-device,drive=h",
                    "-device", "virtio-net-device,netdev=n,mac=52:54:00:00:00:02",
                    "-netdev", "user,id=n"]
        p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, text=True)
        read = lambda: open(log_path, errors="replace").read() if os.path.exists(log_path) else ""
        try:
            end = time.time() + timeout
            while time.time() < end and p.poll() is None and not re.search(until, read()):
                time.sleep(0.1)
            for k in keys:
                p.stdin.write(f"sendkey {k}\n")
                p.stdin.flush()
                time.sleep(0.3)
            time.sleep(settle)
            return read()
        finally:
            p.kill()
            p.wait()


def slots(disk):
    """(generation, note) for each valid slot, else None."""
    out = []
    with open(disk, "rb") as f:
        for _ in range(2):
            s = f.read(512)
            ok = s[:4] == b"VYR2" and zlib.crc32(s[:508]) == struct.unpack("<I", s[508:])[0]
            n = struct.unpack("<H", s[14:16])[0]
            out.append((struct.unpack("<Q", s[4:12])[0], s[16:16 + n]) if ok else None)
    return out


DONE = r"selftest\] (ALL PASSED|FAILED)|PANIC"
ACTIVE = r"interactive mouse"


def selftest_bare():
    log = boot(test_kernel, DONE)
    print("\n".join(l for l in log.splitlines() if "[selftest]" in l))
    check("self-test, no desktop", "ALL PASSED" in log and "PANIC" not in log, log)
    check("RAM size read from device tree", "size=0x8000000" in log, log)


def memory_size(mem, want):
    log = boot(kernel, r"\[hello\].*goodbye|PANIC", memory=mem)
    check(f"boots with {mem}", want in log and "goodbye" in log and "PANIC" not in log, log)


def new_disk(tmp):
    disk = os.path.join(tmp, "disk.img")
    with open(disk, "wb") as f:
        f.truncate(1 << 20)
    return disk


def selftest_desktop():
    with tempfile.TemporaryDirectory() as tmp:
        log = boot(test_kernel, DONE, disk=new_disk(tmp))
        check("self-test while the desktop runs",
              "ALL PASSED" in log and "keyboard active" in log and "PANIC" not in log, log)


def saved_state():
    with tempfile.TemporaryDirectory() as tmp:
        disk = new_disk(tmp)
        log = boot(kernel, ACTIVE, disk=disk, keys=("h", "i"), settle=1)
        s = slots(disk)
        ok = None not in s and max(s)[1].endswith(b"hi") and min(s)[1].endswith(b"h")
        check("typing is saved to alternating slots", ok, f"{s}\n{log}")
        if not ok:
            return
        # Damage the newest copy, as a power cut during a write would.
        newest = 0 if s[0] > s[1] else 1
        with open(disk, "r+b") as f:
            f.seek(newest * 512 + 20)
            f.write(b"\xff" * 40)
        log = boot(kernel, ACTIVE, disk=disk, keys=("x",), settle=1)
        after = slots(disk)
        check("damaged save falls back to the previous one",
              f"restored persistent state gen={min(s)[0]}" in log
              and None not in after and max(after)[1].endswith(b"hx"), f"{after}\n{log}")


with ThreadPoolExecutor(2) as pool:
    test_build = pool.submit(build, "target/selftest", "--features", "selftest")
    kernel = build("target")
    test_kernel = test_build.result()

# Each VM keeps one core busy, so leave some free for reliable timing checks.
with ThreadPoolExecutor(max(1, min(4, (os.cpu_count() or 2) // 2))) as pool:
    jobs = [pool.submit(f) for f in (selftest_bare, selftest_desktop, saved_state)]
    jobs += [pool.submit(memory_size, *a) for a in (("512M", "size=0x20000000"), ("2G", "size=0x80000000"))]
    for j in jobs:
        j.result()

print("\nPASSED" if failures == 0 else f"\n{failures} FAILED")
sys.exit(failures != 0)
