#!/usr/bin/env python3
"""Builds the kernel, boots it in QEMU and checks what Stages 1 and 2 promise.

Usage: scripts/boot_test.py [part of a test name ...]    (needs qemu-system-aarch64)
Independent virtual machines run at the same time.
Uses temporary disks only; never touches vayraos_disk.img.
"""
import json, os, random, re, select, socket, struct, subprocess, sys, tempfile, threading, time, zlib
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


def file_disk_args(path, log=None):
    if not log:
        return ["-drive", f"file={path},if=none,format=raw,id=f",
                "-device", "virtio-blk-device,drive=f"]
    # Records every write and flush, to replay power cuts from.
    return ["-blockdev", f"driver=file,filename={path},node-name=data",
            "-blockdev", f"driver=file,filename={log},node-name=log",
            "-blockdev", "driver=blklogwrites,file=data,log=log,node-name=f",
            "-device", "virtio-blk-device,drive=f"]


def run_vm(kernel, until, cpus, timeout=60, memory="128M", disk=None, keys=(), settle=0.0,
           machine="virt,gic-version=3", net="user,id=n", mac="02", idle=None, files=None):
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
        if files:
            cmd += file_disk_args(files)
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
    with tempfile.TemporaryDirectory() as tmp:
        log = boot(test_kernel, DONE, cpus=cpus, files=new_disk(tmp, 16), **options)
    if verbose:
        print("\n".join(l for l in log.splitlines() if "[selftest]" in l))
    ok = "ALL PASSED" in log and "PANIC" not in log and f"[smp] {cpus} CPU(s)" in log
    check(f"self-test, {cpus} CPU(s) {options or ''}", ok and all(e in log for e in expect), log)


def memory_size(mem, want):
    log = boot(kernel, r"\n/\$ |PANIC", memory=mem)
    check(f"boots to a shell with {mem}, without a disk",
          want in log and "/$ " in log and "PANIC" not in log, log)


def idle_desktop():
    with tempfile.TemporaryDirectory() as tmp:
        used = []
        log = boot(kernel, r"/\$ ", cpus=2, disk=new_disk(tmp), files=new_disk(tmp, 16), idle=used)
        check(f"idle desktop lets the CPU sleep ({used[0] / 5:.1%} of one CPU)",
              used[0] < 0.025 and ACTIVE in log and "/$ " in log, log)  # Polling every 4 ms costs 0.05 s.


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


def new_disk(tmp, mib=1):
    disk = os.path.join(tmp, f"disk{mib}.img")
    with open(disk, "wb") as f:
        f.truncate(mib << 20)
    return disk


class Shell:
    """A machine without display, driven through the shell on its serial port."""

    def __init__(self, files=None, log=None, cpus=2, extra=()):
        self.cpus = cpus
        budget.take(cpus)
        cmd = ["qemu-system-aarch64", "-machine", "virt,gic-version=3", "-smp", str(cpus),
               "-global", "virtio-mmio.force-legacy=false", "-cpu", "cortex-a57", "-m", "128M",
               "-display", "none", "-monitor", "none", "-serial", "stdio", "-kernel", kernel,
               *extra]
        if files:
            cmd += file_disk_args(files, log)
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
        self.text = ""
        self.at = 0

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.cut_power()

    def cut_power(self):
        if self.p:
            self.p.kill()
            self.p.wait()
            self.p = None
            budget.give(self.cpus)

    def type(self, text):
        self.p.stdin.write(text.encode())

    def until(self, what, timeout=30):
        """Returns the output up to `what`."""
        end = time.time() + timeout
        while True:
            found = self.text.find(what, self.at)
            if found >= 0:
                out = self.text[self.at:found]
                self.at = found + len(what)
                return out
            if time.time() > end:
                raise TimeoutError(f"no {what!r} within {timeout} s")
            if select.select([self.p.stdout], [], [], 0.1)[0]:
                data = os.read(self.p.stdout.fileno(), 65536)
                if not data:
                    raise EOFError("machine stopped")
                self.text += data.decode("ascii", "replace").replace("\r", "")

    def prompt(self, timeout=30):
        """Waits for the next prompt; returns the output before it."""
        out = self.until("$ ", timeout)
        return out[:out.rfind("\n") + 1]

    def run(self, command, timeout=30):
        self.type(command + "\n")
        self.until(command + "\n", timeout)
        return self.prompt(timeout)


def storage(name, test):
    """Runs `test(tmp)`, which returns a list of `(what, ok)` and uses `Shell`s."""
    shells = []

    def start(*args, kind=Shell, **options):
        shells.append(kind(*args, **options))
        return shells[-1]

    with tempfile.TemporaryDirectory() as tmp:
        try:
            problems = [what for what, ok in test(tmp, start) if not ok]
        except (TimeoutError, EOFError) as e:
            problems = [str(e)]
        finally:
            for s in shells:
                s.cut_power()
        logs = "\n=== next machine ===\n".join(s.text[-3000:] for s in shells)
        panicked = any("PANIC" in s.text for s in shells)
        check(name, not problems and not panicked, f"wrong: {problems}\n{logs}")


def files_and_folders(tmp, start):
    disk = new_disk(tmp, 16)
    with start(disk) as s:
        s.prompt()
        for c in ["mkdir -p a/b", "echo one > a/b/f", "echo 'two words' >> a/b/f", "cp -r a copy",
                  "mv a/b/f \"/new name\"", "echo gone > x", "rm x", "hello > out"]:
            yield c, s.run(c) == ""
        yield "cat", s.run("cat 'new name' copy/b/f") == "one\ntwo words\n" * 2
        yield "redirected output", s.run("cat out").count("[hello]") == 2
        yield "relative paths", s.run("cd copy/b") == "" and s.run("cat ../b/./f") == "one\ntwo words\n"
        s.run("cd /")
        for c, error in [("rm a", "not empty"), ("cat nope", "no such file"), ("cat a", "is a folder"),
                         ("ls new/x", "no such file"), ("nope", "no such command"),
                         ("cp a b", "is a folder"), ("cp -r a a/b", "into itself"),
                         ("mv a a/b", "invalid name"), ("mkdir a", "already exists"),
                         ("ls -z", "unknown option"), ("echo 'x", "closing quote"),
                         ("echo x > a", "is a folder"), ("cat " + "y" * 200, "invalid name")]:
            yield c, error in s.run(c)
        yield "sync", s.run("sync") == ""
    with start(disk) as s:
        s.prompt()
        yield "kept after restart", s.run("ls") == "a/\ncopy/\nnew name\nout\n"
        yield "content kept", s.run("cat 'new name'") == "one\ntwo words\n"
        # Without `sync` too, after a moment.
        s.run("echo later > later")
        time.sleep(1.5)
    with start(disk) as s:
        s.prompt()
        yield "saved without sync", s.run("cat later") == "later\n"
        yield "check", "No errors" in s.run("check")


def console_keys(tmp, start):
    with start(new_disk(tmp, 16)) as s:
        s.prompt()
        s.type("cat > typed\nfirst lne\x7f\x7fine\nsecond\n\x04")
        s.prompt()
        yield "typing into a file", s.run("cat typed") == "first line\nsecond\n"
        s.type("cat\n")
        s.until("cat\n")
        time.sleep(0.3)
        s.type("\x03")
        yield "Ctrl-C ends a waiting program", "cat stopped" in s.prompt()
        s.type("fstest write 100000\n")
        s.until("synced 6\n")
        s.type("\x03")
        yield "Ctrl-C ends a busy program", "fstest stopped" in s.prompt()
        s.type("half a command\x03")
        s.prompt()
        yield "files still work", "No errors" in s.run("check")
        yield "crash is contained", "crashed" in s.run("crash") and s.run("echo ok") == "ok\n"
        listing = s.run("ps")
        yield "nothing left running", all(n in listing for n in ("fsd", "sh", "ps")) \
            and not any(n in listing for n in ("cat", "fstest", "crash"))


def full_disk(tmp, start):
    with start(new_disk(tmp, 4)) as s:
        s.prompt()
        s.run("fstest write 40")
        out = ""
        for i in range(60):
            out = s.run(f"cp -r fstest copy{i}")
            if out:
                break
        yield "says the disk is full", "disk is full" in out
        yield "no damage", "No errors" in s.run("check")
        yield "old files intact", "fstest: OK" in s.run("fstest verify 40")
        for j in range(i + 1):
            yield "can delete", s.run(f"rm -r copy{j}") == ""
        yield "usable again", s.run("cp -r fstest again") == ""


def other_disks(tmp, start):
    """Unknown or damaged disks must stay exactly as they are."""
    disk = new_disk(tmp, 16)
    with start(disk) as s:
        s.prompt()
        s.run("echo x > x")
        s.run("sync")
    with open(disk, "r+b") as f:  # Both superblocks, as only a broken disk would do.
        for at in (100, 4196):
            f.seek(at)
            f.write(b"\xff" * 8)
    foreign = os.path.join(tmp, "foreign.img")
    with open(foreign, "wb") as f:
        f.write(b"\0" * 1024 + os.urandom(1 << 20))
        f.truncate(16 << 20)
    for path, message in ((disk, "Cannot open the disk"), (foreign, "does not know")):
        before = open(path, "rb").read()
        with start(path) as s:
            yield message, message in s.prompt()
            yield "writing is refused", "no storage" in s.run("echo x > y")
            yield "the rest works", "KiB free" in s.run("free")
        yield "unchanged", open(path, "rb").read() == before


def replay(log_path, size):
    """Yields `(flushed image, writes since)` after each entry of a blklogwrites log."""
    image, pending = bytearray(size), []
    with open(log_path, "rb") as f:
        if f.read(8) != struct.pack("<Q", 0x6A736677736872):
            return  # QEMU writes the header with the first flush.
        f.seek(512)
        while len(head := f.read(512)) == 512:
            sector, count, flags, _ = struct.unpack("<4Q", head[:32])
            if flags & ~3 or sector * 512 + count * 512 > size:
                return
            data = f.read(count * 512)
            if len(data) < count * 512 or (count == 0 and flags == 0):
                return  # The end; QEMU was killed while writing it.
            if flags & 1:
                for at, d in pending:
                    image[at:at + len(d)] = d
                pending = []
            if data:
                pending.append((sector * 512, data))
            yield image, pending


def power_cuts(tmp, start, seed):
    """Cuts the power during heavy writing, then tries many moments in between, where the
    disk may have lost or half-written anything it was not told to flush."""
    rng = random.Random(seed)
    disk, log = new_disk(tmp, 8), os.path.join(tmp, "writes.log")
    open(log, "wb").close()
    with start(disk, log) as s:
        s.prompt()
        s.type("fstest write 1000000\n")
        s.until(f"synced {3 * rng.randrange(10, 60)}\n")
        time.sleep(rng.random() / 5)
        s.cut_power()
        synced = int(re.findall(r"synced (\d+)\n", s.text)[-1])
    total = sum(1 for _ in replay(log, 8 << 20))
    yield f"log has enough entries ({total})", total > 60
    if total <= 60:
        return
    # Superblock writes are the interesting moments: try right after some of them, too.
    heads = [i for i, (_, w) in enumerate(replay(log, 8 << 20)) if w and w[-1][0] < 8192]
    cuts = {total - 1} | set(rng.sample(range(total), 3)) | set(rng.sample(heads, 3))
    for i, (image, pending) in enumerate(replay(log, 8 << 20)):
        if i not in cuts:
            continue
        after = bytearray(image)
        for at, d in pending:
            keep = rng.choice([0, len(d), rng.randrange(len(d) // 512) * 512])
            after[at:at + keep] = d[:keep]
        path = os.path.join(tmp, f"cut{i}.img")
        with open(path, "wb") as f:
            f.write(after)
        promised = synced if i == total - 1 else 0
        with start(path) as s:
            s.prompt()
            out = s.run(f"fstest verify {promised}")
            # The very first commits have no folder yet.
            yield f"cut {i} of {total}, round {promised}: {out}", "fstest: OK" in out
        os.remove(path)


class Desktop(Shell):
    """A machine with display, keyboard and mouse. Its console is still on the serial port."""

    KEYS = {" ": "spc", "\n": "ret", "/": "slash", ".": "dot", "-": "minus"}

    def __init__(self, files, state, tmp):
        super().__init__(files, extra=[
            "-device", "virtio-gpu-device", "-device", "virtio-keyboard-device",
            "-device", "virtio-tablet-device", "-drive", f"file={state},if=none,format=raw,id=h",
            "-device", "virtio-blk-device,drive=h", "-netdev", "user,id=n",
            "-device", "virtio-net-device,netdev=n,mac=52:54:00:00:00:02",
            "-qmp", f"unix:{tmp}/qmp,server=on,wait=off"])
        self.qmp = None
        self.qmp_path = f"{tmp}/qmp"

    def command(self, name, **arguments):
        if not self.qmp:
            sock = socket.socket(socket.AF_UNIX)
            sock.connect(self.qmp_path)
            self.qmp = sock.makefile("rw")
            self.qmp.readline()
            self.command("qmp_capabilities")
        self.qmp.write(json.dumps({"execute": name, "arguments": arguments}) + "\n")
        self.qmp.flush()
        while "event" in (answer := json.loads(self.qmp.readline())):
            pass
        if "error" in answer:
            raise EOFError(str(answer))

    def events(self, *events):
        self.command("input-send-event", events=[{"type": t, "data": d} for t, d in events])
        time.sleep(0.03)

    def click(self, x, y):
        self.events(("abs", {"axis": "x", "value": x * 32768 // 1280}),
                    ("abs", {"axis": "y", "value": y * 32768 // 720}))
        for down in (True, False):
            self.events(("btn", {"button": "left", "down": down}))

    def press(self, *keys):
        keys = [{"type": "qcode", "data": k} for k in keys]
        for down in (True, False):
            self.events(*(("key", {"down": down, "key": k}) for k in keys))

    def keyboard(self, text):
        for c in text:
            self.press(*(["shift", "dot"] if c == ">" else [self.KEYS.get(c, c)]))

    def screenshot(self, path):
        self.command("screendump", filename=path)
        with open(path, "rb") as f:
            return f.read()


TERMINAL_IN_SIDEBAR = (130, 236)


def terminal_window(tmp, start):
    state, files = new_disk(tmp), new_disk(tmp, 16)
    keep = os.environ.get("SCREENSHOTS", tmp)
    with start(files, state, tmp, kind=Desktop) as s:
        s.until("$ ")
        yield "each disk has its role", "for files" in s.text and "for desktop state" in s.text
        s.keyboard("note")  # Notes is in front: the shell must not see this.
        s.click(*TERMINAL_IN_SIDEBAR)
        s.keyboard("mkdir docs\n")
        s.until("mkdir docs\n")
        s.prompt()
        for line in ["echo from the window > docs/a.txt", "cat docs/a.txt", "ls -l", "ps"]:
            s.keyboard(line + "\n")
            s.until(line + "\n")
            out = s.prompt()
            if line.startswith("cat"):
                yield "typed in the window", out == "from the window\n"
        s.keyboard("cat")
        s.press("ret")
        s.until("cat\n")
        time.sleep(0.2)
        s.press("ctrl", "c")
        yield "Ctrl-C in the window", "cat stopped" in s.prompt()
        time.sleep(0.3)
        shown = s.screenshot(f"{keep}/terminal.ppm")
        for _ in range(3):
            s.run("help")
        time.sleep(0.3)
        newest = s.screenshot(f"{keep}/newest.ppm")
        s.press("pgup")
        time.sleep(0.3)
        yield "Page Up scrolls", s.screenshot(f"{keep}/scrolled.ppm") != newest != shown
        s.press("pgdn")
        time.sleep(0.3)
        yield "Page Down returns", s.screenshot(f"{keep}/again.ppm") == newest
    yield "the note was saved", max(slots(state))[1].endswith(b"note")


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

seed = random.randrange(1 << 32)
# The slowest first, so nothing long is left for the end.
jobs = {
    "selftest-4": (selftest, 4, True),
    **{f"power-cut-{i}": (storage, f"power cuts while writing (seed {seed + i})",
                          lambda tmp, start, s=seed + i: power_cuts(tmp, start, s))
       for i in range(3)},
    "selftest-8": (selftest, 8),
    "selftest-3G": (lambda: selftest(4, memory="3G", expect=["ok   more than 1 GiB"]),),
    "selftest-el2": (lambda: selftest(2, machine="virt,gic-version=3,virtualization=on"),),
    "selftest-1": (selftest, 1),
    "selftest-2": (selftest, 2),
    "selftest-desktop": (selftest_desktop,),
    "idle": (idle_desktop,),
    "phone": (phone_to_laptop,),
    "saved-state": (saved_state,),
    "terminal": (storage, "Terminal window with keyboard and mouse", terminal_window),
    "files": (storage, "files, folders and errors; kept after restart", files_and_folders),
    "console": (storage, "typing, Ctrl-C and Ctrl-D", console_keys),
    "full-disk": (storage, "full disk", full_disk),
    "other-disks": (storage, "unknown and damaged disks are left alone", other_disks),
    "memory-512M": (memory_size, "512M", "size=0x20000000"),
    "memory-6G": (memory_size, "6G", "size=0x180000000"),
}
wanted = {n: j for n, j in jobs.items() if not sys.argv[1:] or any(w in n for w in sys.argv[1:])}
if not wanted:
    sys.exit("no such test; choose from: " + " ".join(jobs))


def timed(name, job):
    start = time.time()
    job[0](*job[1:])
    return f"{name} {time.time() - start:.0f}s"


with ThreadPoolExecutor(len(wanted)) as pool:
    results = [pool.submit(timed, n, j) for n, j in wanted.items()]
    print("\n" + ", ".join(r.result() for r in results))

print("\nPASSED" if failures == 0 else f"\n{failures} FAILED")
sys.exit(failures != 0)
