#!/usr/bin/env python3
"""Builds the kernel, boots it in QEMU and checks Stage 1 guarantees.

Usage: scripts/boot_test.py        (needs qemu-system-aarch64)
Independent virtual machines run at the same time.
Uses temporary disks only; never touches vayraos_disk.img.
"""
import os, re, socket, struct, subprocess, sys, tempfile, threading, time, zlib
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


class CpuBudget:
    """Limits busy virtual CPUs, so timing checks stay reliable and the Mac responsive."""

    def __init__(self):
        self.free = max(4, (os.cpu_count() or 4) - 2)
        self.cond = threading.Condition()

    def take(self, n):
        with self.cond:
            self.cond.wait_for(lambda: self.free >= n)
            self.free -= n

    def give(self, n):
        with self.cond:
            self.free += n
            self.cond.notify_all()


budget = CpuBudget()


def boot(kernel, until, cpus=1, **options):
    budget.take(cpus)
    try:
        return run_vm(kernel, until, cpus, **options)
    finally:
        budget.give(cpus)


def cpu_seconds(pid):
    text = subprocess.run(["ps", "-o", "cputime=", "-p", str(pid)],
                          capture_output=True, text=True).stdout.strip()
    total = 0.0
    for part in text.replace("-", ":").split(":"):
        total = total * 60 + float(part)
    return total


def run_vm(kernel, until, cpus, timeout=60, memory="128M", disk=None, keys=(), settle=0.0,
           machine="virt,gic-version=3", net="user,id=n", mac="02", idle=None):
    """Boots, waits for `until` in the serial log, types `keys`, returns the log."""
    with tempfile.TemporaryDirectory() as tmp:
        log_path = os.path.join(tmp, "serial.log")
        cmd = ["qemu-system-aarch64", "-machine", machine, "-smp", str(cpus),
               "-global", "virtio-mmio.force-legacy=false", "-cpu", "cortex-a57",
               "-m", memory, "-display", "none", "-monitor", "stdio",
               "-serial", "file:" + log_path, "-kernel", kernel]
        if disk:
            cmd += ["-device", "virtio-gpu-device", "-device", "virtio-keyboard-device",
                    "-device", "virtio-tablet-device",
                    "-drive", f"file={disk},if=none,format=raw,id=h",
                    "-device", "virtio-blk-device,drive=h",
                    "-device", f"virtio-net-device,netdev=n,mac=52:54:00:00:00:{mac}",
                    "-netdev", net]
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
            if idle is not None:
                time.sleep(1)
                before = cpu_seconds(p.pid)
                time.sleep(5)
                idle.append(cpu_seconds(p.pid) - before)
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


def selftest(cpus, verbose=False, expect=(), **options):
    log = boot(test_kernel, DONE, cpus=cpus, **options)
    if verbose:
        print("\n".join(l for l in log.splitlines() if "[selftest]" in l))
    ok = "ALL PASSED" in log and "PANIC" not in log and f"[smp] {cpus} CPU(s)" in log
    check(f"self-test, {cpus} CPU(s) {options or ''}", ok and all(e in log for e in expect), log)


def memory_size(mem, want):
    log = boot(kernel, r"\[hello\].*goodbye|PANIC", memory=mem)
    check(f"boots with {mem}", want in log and "goodbye" in log and "PANIC" not in log, log)


def idle_desktop():
    with tempfile.TemporaryDirectory() as tmp:
        used = []
        log = boot(kernel, ACTIVE, cpus=2, disk=new_disk(tmp), idle=used)
        check(f"idle desktop lets the CPU sleep ({used[0] / 5:.1%} of one CPU)",
              used[0] < 0.025 and ACTIVE in log, log)  # Polling every 4 ms costs 0.05 s.


def phone_to_laptop():
    """The phone may show up long after the laptop has started."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    with tempfile.TemporaryDirectory() as a, tempfile.TemporaryDirectory() as b, \
            ThreadPoolExecutor(2) as pool:
        laptop = pool.submit(boot, kernel, r"RX AUTH\+DECRYPT ok|PANIC", timeout=15, disk=new_disk(a),
                             net=f"socket,id=n,listen=127.0.0.1:{port}")
        time.sleep(3)
        phone = pool.submit(boot, kernel, r"sent=OK|PANIC", timeout=15, disk=new_disk(b), mac="01",
                            settle=1, net=f"socket,id=n,connect=127.0.0.1:{port}")
        log = laptop.result() + phone.result()
        check("laptop receives from a phone started 3 s later", "RX AUTH+DECRYPT ok" in log, log)


def new_disk(tmp):
    disk = os.path.join(tmp, "disk.img")
    with open(disk, "wb") as f:
        f.truncate(1 << 20)
    return disk


def selftest_desktop():
    with tempfile.TemporaryDirectory() as tmp:
        log = boot(test_kernel, DONE, cpus=4, disk=new_disk(tmp))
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

jobs = [
    (selftest, 4, True),
    (selftest, 1),
    (selftest, 2),
    (selftest, 8),
    (selftest_desktop,),
    (saved_state,),
    (idle_desktop,),
    (phone_to_laptop,),
    (memory_size, "512M", "size=0x20000000"),
    (memory_size, "6G", "size=0x180000000"),
]
with ThreadPoolExecutor(len(jobs) + 2) as pool:
    results = [pool.submit(*job) for job in jobs]
    results.append(pool.submit(selftest, 4, memory="3G", expect=["ok   more than 1 GiB"]))
    results.append(pool.submit(selftest, 2, machine="virt,gic-version=3,virtualization=on"))
    for r in results:
        r.result()

print("\nPASSED" if failures == 0 else f"\n{failures} FAILED")
sys.exit(failures != 0)
