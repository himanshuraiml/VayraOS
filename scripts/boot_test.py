#!/usr/bin/env python3
"""Builds the kernel, boots it in QEMU and checks what Stages 1 to 3 promise.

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


DONE = r"selftest\] (ALL PASSED|FAILED)|PANIC"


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


def phone_to_laptop():
    """The phone may show up long after the laptop has started."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    with tempfile.TemporaryDirectory() as a, tempfile.TemporaryDirectory() as b, \
            ThreadPoolExecutor(2) as pool:
        budget.take(2)  # For both at once, so that the phone cannot get ahead.
        try:
            laptop = pool.submit(run_vm, kernel, r"RX AUTH\+DECRYPT ok|PANIC", 1, timeout=15,
                                 disk=new_disk(a), net=f"socket,id=n,listen=127.0.0.1:{port}")
            time.sleep(3)
            phone = pool.submit(run_vm, kernel, r"sent=OK|PANIC", 1, timeout=15, disk=new_disk(b),
                                mac="01", settle=1, net=f"socket,id=n,connect=127.0.0.1:{port}")
            log = laptop.result() + phone.result()
        finally:
            budget.give(2)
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

    def content(self, path):
        """What is in a file, also if it does not end with a new line."""
        self.type(f"cat {path}\n")
        self.until(f"cat {path}\n")
        return self.until("/$ ")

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
        except Exception as e:  # Such as an answer that makes no sense.
            problems = [f"{type(e).__name__}: {e}"]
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
        yield "kept after restart", s.run("ls") == "Documents/\nSystem/\na/\ncopy/\nnew name\nout\n"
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
    SHIFTED = {">": "dot", "*": "8"}

    def __init__(self, files, tmp, state=None, size=(1280, 720), **options):
        state_disk = ["-drive", f"file={state},if=none,format=raw,id=h,readonly=on",
                      "-device", "virtio-blk-device,drive=h"] if state else []
        self.qmp = None
        self.qmp_path = f"{tmp}/qmp{time.monotonic_ns()}"
        self.size = size
        super().__init__(files, extra=[
            "-device", f"virtio-gpu-device,xres={size[0]},yres={size[1]}",
            "-device", "virtio-keyboard-device", "-device", "virtio-tablet-device",
            *state_disk, "-netdev", "user,id=n",
            "-device", "virtio-net-device,netdev=n,mac=52:54:00:00:00:02",
            "-qmp", f"unix:{self.qmp_path},server=on,wait=off"], **options)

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

    def move(self, x, y):
        w, h = self.size
        self.events(("abs", {"axis": "x", "value": (x * 32768 + w // 2) // w}),
                    ("abs", {"axis": "y", "value": (y * 32768 + h // 2) // h}))

    def button(self, down):
        self.events(("btn", {"button": "left", "down": down}))

    def click(self, x, y, times=1):
        self.move(x, y)
        for down in (True, False) * times:
            self.button(down)

    def press(self, *keys):
        keys = [{"type": "qcode", "data": k} for k in keys]
        for down in (True, False):
            self.events(*(("key", {"down": down, "key": k}) for k in keys))

    def keyboard(self, text):
        for c in text:
            if c in self.SHIFTED or c.isupper():
                self.press("shift", self.SHIFTED.get(c, c.lower()))
            else:
                self.press(self.KEYS.get(c, c))

    def screenshot(self, name=None):
        """The pixels, as rows of RGB bytes. Named ones are kept if SCREENSHOTS is a folder."""
        keep = os.environ.get("SCREENSHOTS") if name else None
        path = f"{keep}/{name}.ppm" if keep else self.qmp_path + ".ppm"
        self.command("screendump", filename=path)
        with open(path, "rb") as f:
            magic, size, depth, pixels = f.read().split(b"\n", 3)
        w = int(size.split()[0])
        return [pixels[i:i + 3 * w] for i in range(0, len(pixels), 3 * w)]

    def see(self, what, timeout=5):
        """Waits until `what(rows)` is true of the picture on the screen."""
        end = time.time() + timeout
        while not (seen := what(self.screenshot())) and time.time() < end:
            time.sleep(0.05)
        return bool(seen)

    def settle(self, name=None):
        """Waits until the picture stops changing, and returns it."""
        old = None
        for _ in range(60):
            new = self.screenshot(name)
            if new == old:
                return new
            old = new
            time.sleep(0.12)
        raise TimeoutError("the screen keeps changing")

    def open(self, app):
        """Starts an app from the dock and waits for its window."""
        self.click(480 + 54 * APPS.index(app), 681)
        self.running(app)
        self.settle()

    def running(self, program, count=1, timeout=10):
        """Waits until that many copies run."""
        end = time.time() + timeout
        while (n := len(re.findall(rf" {program}$", self.run("ps"), re.M))) != count:
            if time.time() > end:
                raise TimeoutError(f"{n} x {program} instead of {count}")
            time.sleep(0.1)


APPS = ["launcher", "files", "edit", "term", "calc", "activity", "settings"]


def pixel(rows, x, y):
    return tuple(rows[y][3 * x:3 * x + 3])


def state_disk(path, theme, notes):
    """A disk as the first version of VayraOS wrote it."""
    with open(path, "wb") as f:
        for number, note in notes:
            s = b"VYR2" + struct.pack("<QBBH", number, theme, 0, len(note)) + note
            s = s.ljust(508, b"\0")
            f.write(s + struct.pack("<I", zlib.crc32(s)))
        f.truncate(1 << 20)


def app_files(tmp, start):
    """Create, edit, copy, move, rename and delete files with the separate apps."""
    files = new_disk(tmp, 16)
    with start(files, tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.open("files")
        s.click(340, 101)  # New folder
        s.keyboard("work\n")
        s.settle()
        s.click(434, 101)  # New file
        s.keyboard("plan.txt\n")
        s.settle()
        yield "created", s.run("ls /Documents") == "plan.txt\nwork/\n"
        s.press("ret")  # It is selected: opens in the editor.
        s.running("edit")
        s.settle()
        s.keyboard("buy milk\nbuy bread\n")
        s.press("ctrl", "s")
        s.settle("editor")
        yield "edited", s.content("/Documents/plan.txt") == "buy milk\nbuy bread\n"
        s.press("up")
        s.press("shift", "end")
        s.press("ctrl", "x")
        s.press("ctrl", "home")
        s.press("ctrl", "v")
        s.keyboard("x")
        s.press("ctrl", "z")
        s.press("alt", "f4")  # Asks, because of the changes.
        s.settle("unsaved")
        yield "unsaved text keeps the editor open", " edit" in s.run("ps")
        s.press("ret")
        s.running("edit", 0)
        out = s.content("/Documents/plan.txt")
        yield f"cut, paste, undo, save on closing: {out!r}", out == "buy breadbuy milk\n\n"
        # Back in Files, with plan.txt still selected.
        s.settle()
        for keys in ["c", "v"]:
            s.press("ctrl", keys)
            s.settle()
        yield "copied", "plan copy.txt" in s.run("ls /Documents")
        s.press("f2")
        s.settle()
        s.keyboard("list.txt\n")
        s.settle("files")
        s.press("ctrl", "x")
        s.press("home")
        s.press("ret")  # Into the folder `work`.
        s.settle()
        s.press("ctrl", "v")
        s.settle()
        out = s.run("ls /Documents") + s.content("/Documents/work/list.txt")
        yield f"renamed and moved: {out!r}", out == "plan.txt\nwork/\nbuy breadbuy milk\n\n"
        s.press("backspace")
        s.settle()
        s.press("end")
        s.press("delete")
        s.settle("delete")
        s.press("esc")
        s.settle()
        yield "delete can be cancelled", "plan.txt" in s.run("ls /Documents")
        s.press("delete")
        s.settle()
        s.press("ret")
        s.settle()
        yield "deleted", s.run("ls /Documents") == "work/\n"
        s.open("settings")
        dark = pixel(s.settle(), 5, 500)
        s.click(555, 240)  # Daylight
        yield "theme changes everywhere", s.see(lambda p: sum(pixel(p, 5, 500)) > 3 * sum(dark) + 100)
        s.settle("daylight")
        yield "theme is stored", s.content("/System/settings") == "theme=Daylight\n"
    with start(files, tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        light = s.settle()
        yield "theme is kept after a restart", sum(pixel(light, 5, 500)) > 3 * sum(dark) + 100
        yield "files are kept after a restart", s.run("ls /Documents/work") == "list.txt\n"


def window_handling(tmp, start):
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.move(5, 5)  # So that the pointer is not in the picture.
        empty = s.settle()
        s.open("calc")
        placed = s.settle()
        s.keyboard("12.5*4\n")
        first = s.settle("calculator")
        yield "typing reaches the calculator", first != placed
        # The window is 300 wide, 434 high, and starts at (415, 44).
        s.move(600, 60)
        s.button(True)
        s.move(700, 100)
        s.move(300, 160)
        s.button(False)
        moved = s.settle()
        same = all(moved[y + 100][3 * 125:3 * 400] == first[y][3 * 425:3 * 700] for y in range(90, 440))
        yield "a window can be moved", same
        yield "nothing is left behind", moved[50:130] == empty[50:130]
        s.move(414, 400)  # The right edge
        s.button(True)
        s.move(600, 400)
        s.button(False)
        s.settle("resized")
        yield "a window can be made larger", s.see(lambda p: p[300][3 * 420:3 * 590] != empty[300][3 * 420:3 * 590])
        s.click(300, 160, times=2)
        big = s.settle("maximized")
        yield "double click maximizes", all(big[y][:30] != empty[y][:30] for y in range(100, 600, 50))
        s.click(20 + 22, 50)
        yield "a window can be minimized", s.see(lambda p: p[100:600] == empty[100:600])
        s.click(480 + 54 * 4, 681)
        s.move(5, 5)
        yield "the dock brings it back", s.see(lambda p: p[200:600] == big[200:600])
        s.open("activity")
        s.press("alt", "tab")
        yield "Alt-Tab switches", s.see(lambda p: p[200:600] == big[200:600])
        s.press("alt", "f4")
        s.running("calc", 0)
        s.press("alt", "f4")
        s.running("activity", 0)
        s.press("meta_l")
        s.settle("launcher")
        s.press("right")
        s.press("ret")
        s.running("edit")
        s.settle()
        s.press("alt", "f4")
        s.running("edit", 0)
        s.move(5, 5)
        yield "all windows are gone", s.see(lambda p: p[100:600] == empty[100:600])


def bad_apps(tmp, start):
    pink = lambda p: pixel(p, 700, 300) == (255, 0, 255) or pixel(p, 540, 300) == (255, 0, 255)
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.open("term")
        terminal = s.settle()
        s.keyboard("badapp crash\n")
        yield "its window appears", s.see(pink)
        s.until("fault class")
        s.running("badapp", 0)
        yield "the window of a crashed app goes away", s.see(lambda p: not pink(p))
        s.settle()
        s.keyboard("badapp hang\n")
        yield "a hanging app is shown", s.see(pink)
        s.move(300, 600)
        s.settle()
        s.press("alt", "f4")
        s.move(310, 600)
        yield "the desktop goes on without it", s.see(lambda p: pixel(p, 310, 602) != pixel(terminal, 310, 602))
        s.running("badapp", 0)
        yield "a hanging app is ended", s.see(lambda p: not pink(p))
        s.settle("ended")
        memory = lambda: int(re.search(r"(\d+) K +\w+ +wm$", s.run("ps"), re.M)[1])
        s.keyboard("badapp lie\n")
        time.sleep(0.3)
        s.running("badapp", 0)
        s.settle("lied")
        before = memory()
        for _ in range(3):
            s.keyboard("badapp lie\n")
            time.sleep(0.2)
            s.running("badapp", 0)
        s.keyboard("echo at once > /Documents/typed\n")  # The last window may still be there.
        s.settle()
        yield "no key is lost when an app ends", s.content("/Documents/typed") == "at once\n"
        yield f"false messages do no harm ({before} K, {memory()} K)", memory() <= before + 64
        yield "the same desktop is still running", s.text.count("Desktop ready.") == 1
        s.run("echo > /Documents/still-here")
        s.keyboard("ls > seen\n")
        end = time.time() + 5
        while not (works := "still-here" in s.content("/Documents/seen")) and time.time() < end:
            time.sleep(0.1)
        yield "the terminal still works", works
        s.keyboard("exit\n")
        s.running("term", 0)
        s.running("sh")  # Only the one on the serial port.


def terminal_window(tmp, start):
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.open("term")
        for line in ["mkdir docs", "echo from the window > docs/a.txt", "cat docs/a.txt > docs/b.txt"]:
            s.keyboard(line + "\n")
        s.settle("terminal")
        yield "typed in the window", s.content("/Documents/docs/b.txt") == "from the window\n"
        s.keyboard("cat\n")
        s.running("cat")
        s.press("ctrl", "c")
        s.running("cat", 0)
        s.press("up")
        s.press("up")
        s.press("backspace")  # docs/b.tx
        s.press("ret")
        s.settle()
        yield "history", "b.tx\n" in s.run("ls /Documents/docs")
        yield "one shell for each console", len(re.findall(r" sh$", s.run("ps"), re.M)) == 2
        for _ in range(3):
            s.keyboard("help\n")
        newest = s.settle()
        s.press("pgup")
        yield "Page Up scrolls", s.settle("scrolled") != newest
        s.press("pgdn")
        yield "Page Down returns", s.see(lambda p: p == newest)
        s.keyboard("edit docs/a.txt\n")
        s.running("edit")
        s.settle()
        s.press("end")
        s.keyboard(" and the editor")
        s.press("ctrl", "s")
        s.settle("edit-from-terminal")
        out = s.content("/Documents/docs/a.txt")
        yield f"editor started from the terminal: {out!r}", out == "from the window and the editor\n"
        s.press("alt", "f4")
        s.running("edit", 0)
        yield "its window goes away", s.see(lambda p: pixel(p, 700, 300) == pixel(newest, 700, 300))
        # Closing the window ends the shell and a program that reads from it, but not an app.
        s.keyboard("cat\n")
        s.running("cat")
        s.press("alt", "f4")
        for program in ["term", "cat"]:
            s.running(program, 0)
        s.running("sh")
        s.open("term")
        s.keyboard("edit\n")
        s.running("edit")
        s.settle()
        s.press("alt", "tab")
        s.settle()
        s.press("alt", "f4")
        s.running("term", 0)
        s.running("edit")
        s.settle()
        s.press("alt", "f4")
        s.running("edit", 0)
        s.running("sh")


def phone_layout(tmp, start):
    with start(new_disk(tmp, 16), tmp, size=(400, 800), kind=Desktop) as s:
        s.until("Desktop ready.")
        s.move(5, 5)
        home = s.settle("phone-home")
        s.click(75, 100)
        s.running("files")
        files = s.settle("phone-files")
        yield "an app fills the screen", all(files[y][:9] != home[y][:9] and files[y][-9:] != home[y][-9:]
                                             for y in range(60, 700, 80))
        s.click(66, 774)  # Home
        yield "Home shows the apps", s.see(lambda p: p[300:700] == home[300:700])
        s.click(200, 100)
        s.running("edit")
        s.keyboard("on the phone")
        s.settle("phone-editor")
        s.press("ctrl", "s")
        s.settle()
        s.keyboard("/Documents/phone.txt\n")
        s.settle()
        yield "editor works", s.content("/Documents/phone.txt") == "on the phone"
        s.click(200, 774)  # Switch
        s.settle("phone-switched")
        s.click(66, 774)
        s.settle()
        s.click(75, 100)  # Opens the same Files again.
        s.settle()
        s.running("files")
        for app in ["files", "edit"]:
            s.click(333, 774)  # Close
            s.running(app, 0)
        yield "home again after the last app", s.see(lambda p: p[300:700] == home[300:700])


def old_state(tmp, start):
    files, state = new_disk(tmp, 16), f"{tmp}/state.img"
    state_disk(state, 2, [(8, b"newest note"), (7, b"older note")])
    before = open(state, "rb").read()
    note = "/Documents/Notes.txt"
    with start(files, tmp, state=state, kind=Desktop) as s:
        s.until("Desktop ready.")
        yield "each disk has its role", "for files" in s.text and "old desktop state" in s.text
        yield "note is taken over", s.content(f"{note}") == "newest note"
        yield "theme is taken over", s.content("/System/settings") == "theme=Nord\n"
        s.run(f"echo changed > {note}")
        s.run("sync")
    with start(files, tmp, state=state, kind=Desktop) as s:
        s.until("Desktop ready.")
        yield "only once", s.content(f"{note}") == "changed\n"
    yield "the old disk is unchanged", open(state, "rb").read() == before


def idle_desktop(tmp, start):
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        for app in ["files", "edit", "term", "calc", "settings"]:
            s.open(app)
        time.sleep(1)
        before = cpu_seconds(s.p.pid)
        time.sleep(5)
        used = (cpu_seconds(s.p.pid) - before) / 5
        yield f"five open apps keep the CPU busy ({used:.1%})", used < 0.012


def selftest_desktop():
    with tempfile.TemporaryDirectory() as tmp:
        log = boot(test_kernel, DONE, cpus=4, disk=new_disk(tmp))
        check("self-test while keyboard, mouse and screen are attached",
              "ALL PASSED" in log and "[virtio-gpu] display" in log and "PANIC" not in log, log)


if __name__ == "__main__":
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
        "idle": (storage, "the CPU sleeps while nothing happens", idle_desktop),
        "phone": (phone_to_laptop,),
        "old-state": (storage, "note and theme of the old desktop are taken over", old_state),
        "apps": (storage, "files handled with Files, Editor and Settings", app_files),
        "windows": (storage, "moving, resizing and switching windows", window_handling),
        "bad-apps": (storage, "crashing, hanging and lying apps", bad_apps),
        "terminal": (storage, "Terminal window", terminal_window),
        "mobile": (storage, "phone layout", phone_layout),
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
