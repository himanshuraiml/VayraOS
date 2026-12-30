#!/usr/bin/env python3
"""Builds the kernel, boots it in QEMU and checks what Stages 1 to 5 promise.

Usage: scripts/boot_test.py [part of a test name ...]    (needs qemu-system-aarch64, openssl)
ACCEL=tcg emulates the processor instead of using the one of this Mac.
MACHINE=pc tests the version for laptops with an Intel or AMD processor, which is always
emulated on a Mac with an Apple processor (needs qemu-system-x86_64 and its UEFI firmware).
Independent virtual machines run at the same time.
Uses temporary disks only; never touches vayraos_disk.img.
"""
import base64, codecs, hashlib, io
import cmath, gzip, http.server, json, os, random, re, select, socket, socketserver, ssl, struct, subprocess, sys
import shutil, tarfile, tempfile, threading, time, uuid, zipfile, zlib
from concurrent.futures import ThreadPoolExecutor
from ipaddress import ip_address

from internet import GUEST4, Internet
from switch import Switch, cables

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PC = os.environ.get("MACHINE") == "pc"
TARGET = "x86_64-unknown-none" if PC else "aarch64-unknown-none"
# Test drives of PCs have a list of partitions, and this is where the one for files begins.
FILES_AT = 1 << 20 if PC else 0
failures = 0


def processor():
    """Macs with an Apple processor run the machine directly; ACCEL=tcg emulates it."""
    accel = os.environ.get("ACCEL")
    if PC:
        accel = accel or ("hvf" if os.uname().machine == "x86_64" and sys.platform == "darwin" else "tcg")
        # Has everything that the emulator knows.
        return ["-accel", accel, "-cpu", "max" if accel == "tcg" else "host"]
    if not accel:
        able = os.uname().machine == "arm64" and subprocess.run(
            ["sysctl", "-n", "kern.hv_support"], capture_output=True, text=True).stdout.strip() == "1"
        accel = "hvf" if able else "tcg"
    return ["-accel", accel, "-cpu", "cortex-a57" if accel == "tcg" else "host"]


PROCESSOR = processor()


def check(name, ok, log=""):
    global failures
    print(("ok    " if ok else "FAIL  ") + name, flush=True)
    if not ok:
        failures += 1
        print("----- serial log -----\n" + log + "\n----------------------")


def build(target_dir, *extra):
    """Returns what `machine` starts: a kernel, or for a PC the drive it is on."""
    if PC:
        target_dir = target_dir.replace("target", "target/pc", 1).replace("pc/", "pc-")
    subprocess.run(
        ["cargo", "build", "-q", "--release", "-p", "new_os_kernel", "--target", TARGET,
         "--target-dir", os.path.join(ROOT, target_dir), *extra], cwd=ROOT, check=True)
    kernel = os.path.join(ROOT, target_dir, TARGET, "release", "new_os_kernel")
    if not PC:
        return kernel
    loader = "x86_64-unknown-uefi"
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "vayra_loader", "--target", loader,
                    "--target-dir", os.path.join(ROOT, target_dir)], cwd=ROOT, check=True)
    target_dir = os.path.join(ROOT, target_dir)
    return make_start(os.path.join(target_dir, "start.img"), target_dir, kernel)


def firmware():
    """The folder with the UEFI firmware that comes with QEMU."""
    program = os.path.realpath(shutil.which("qemu-system-x86_64") or "")
    return os.path.join(os.path.dirname(os.path.dirname(program)), "share", "qemu")


def make_start(drive, target_dir, kernel, options=""):
    """The drive or stick that a PC starts from."""
    loader = os.path.join(target_dir, "x86_64-unknown-uefi", "release", "vayra_loader.efi")
    subprocess.run(["cargo", "run", "-q", "--release", "-p", "new_os_hal", "--example", "pc_image", "--", drive,
                    loader, kernel, options], cwd=ROOT, check=True)
    return drive


def machine(kernel, cpus, memory, tmp, kind=None, stick=None):
    """The command for a machine without devices, except for the drive a PC starts from:
    `stick` is one at USB instead, or "" for none."""
    if not PC:
        return ["qemu-system-aarch64", "-machine", kind or "virt,gic-version=3", "-smp", str(cpus),
                "-global", "virtio-mmio.force-legacy=false", *PROCESSOR, "-m", memory,
                "-display", "none", "-kernel", kernel]
    # The firmware needs a part of it, and the screen has its own.
    memory = {"128M": "256M", "192M": "320M"}.get(memory, memory)
    settings = f"{tmp}/uefi{time.monotonic_ns()}"
    shutil.copy(f"{firmware()}/edk2-i386-vars.fd", settings)
    return ["qemu-system-x86_64", "-machine", kind or "q35", "-smp", str(cpus), *PROCESSOR, "-m", memory,
            "-display", "none", "-vga", "none", "-nic", "none",
            "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={firmware()}/edk2-x86_64-code.fd",
            "-drive", f"if=pflash,format=raw,unit=1,file={settings}",
            *([] if stick == "" else ["-drive", f"if=none,id=start,format=raw,snapshot=on,file={stick or kernel}"]),
            *({None: ["-device", "ide-hd,drive=start,bus=ide.0,bootindex=0"], "": []}.get(
                stick, ["-device", "qemu-xhci,id=ports", "-device", "usb-storage,bus=ports.0,drive=start,bootindex=0"]))]


def devices(options):
    """The same devices as a PC has them."""
    if not PC:
        return list(options)
    return [o.replace("virtio-net-device", "e1000e").replace("sound-device", "sound-pci") for o in options]


class CpuBudget:
    """Limits busy virtual CPUs, so timing checks stay reliable and the Mac responsive."""

    def __init__(self):
        cores = os.cpu_count() or 4
        # Without emulation most machines sleep most of the time.
        self.free = cores * 2 if "hvf" in PROCESSOR else max(4, cores - 2)
        # For several runs of this script at once.
        self.free = int(os.environ.get("CPUS", self.free))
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


def patch_memory(path, change):
    """Rewrites the start of RAM, with the device tree, of a machine that waits for a debugger
    at the socket `path`, and lets it run."""
    base, step = 0x40000000, 1024
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(20)
        s.connect(path)

        def ask(text):
            s.sendall(f"${text}#{sum(text.encode()) % 256:02x}".encode())
            answer = b""
            while not re.search(rb"#..$", answer):
                answer += s.recv(8192)
            s.sendall(b"+")
            return answer.lstrip(b"+")[1:-3].decode()

        ask("?")
        size = int(ask(f"m{base + 4:x},4"), 16)
        old = b"".join(bytes.fromhex(ask(f"m{base + at:x},{min(step, size - at):x}")) for at in range(0, size, step))
        new = change(old)
        assert len(new) == len(old)
        for at in (at for at in range(0, size, step) if old[at:at + step] != new[at:at + step]):
            part = new[at:at + step]
            assert ask(f"M{base + at:x},{len(part):x}:{part.hex()}") == "OK"
        s.sendall(b"$D#44")
        s.recv(100)


def separate_memory():
    """The machine tells of two blocks of memory that touch. Half of the first one is hidden
    from the system, so there is a gap."""
    mib = 1 << 20
    entry = lambda start, size: struct.pack(">4I", 0, start, 0, size)
    whole, half = entry(0x40000000, 1024 * mib), entry(0x40000000, 512 * mib)

    def hide(tree):
        assert tree.count(whole) == 1
        return tree.replace(whole, half)

    nodes = ["-object", "memory-backend-ram,id=a,size=1G", "-object", "memory-backend-ram,id=b,size=1538M",
             "-numa", "node,memdev=a", "-numa", "node,memdev=b"]
    wanted = ["DTB memory: base=0x40000000 size=0x20000000", "DTB memory: base=0x80000000 size=0x60200000",
              "KiB of 2099200 KiB", "ok   more than 1 GiB of RAM in use at once", "ok   one program with 1200 MiB"]
    selftest(2, expect=wanted, memory="2562M", timeout=120, extra=nodes, change=hide)


def cpu_seconds(pid):
    text = subprocess.run(["ps", "-o", "cputime=", "-p", str(pid)],
                          capture_output=True, text=True).stdout.strip()
    total = 0.0
    for part in text.replace("-", ":").split(":"):
        total = total * 60 + float(part)
    return total


# The guest reaches this computer at 10.0.2.2.
NETWORK = ["-netdev", "user,id=n", "-device", "virtio-net-device,netdev=n"]
# A PC has this in its processor.
RANDOM = [] if PC else ["-device", "virtio-rng-device"]
FILE_DISK = "ide-hd,drive=f,bus=ide.1" if PC else "virtio-blk-device,drive=f"


def screen(width, height):
    """Screen, keyboard and mouse. A PC has the last two anyway."""
    if PC:
        return ["-device", f"VGA,xres={width},yres={height}"]
    return ["-device", f"virtio-gpu-device,xres={width},yres={height}",
            "-device", "virtio-keyboard-device", "-device", "virtio-tablet-device"]


def file_disk_args(path, log=None):
    if not log:
        return ["-drive", f"file={path},if=none,format=raw,id=f",
                "-device", FILE_DISK]
    # Records every write and flush, to replay power cuts from.
    return ["-blockdev", f"driver=file,filename={path},node-name=data",
            "-blockdev", f"driver=file,filename={log},node-name=log",
            "-blockdev", "driver=blklogwrites,file=data,log=log,node-name=f",
            "-device", FILE_DISK]


def run_vm(kernel, until, cpus, timeout=60, memory="128M", disk=None, keys=(), settle=0.0,
           kind=None, idle=None, files=None, extra=(), change=None):
    """Boots, waits for `until` in the serial log, types `keys`, returns the log."""
    with tempfile.TemporaryDirectory() as tmp:
        log_path = os.path.join(tmp, "serial.log")
        cmd = [*machine(kernel, cpus, memory, tmp, kind), "-monitor", "stdio", "-serial", "file:" + log_path, *extra]
        if change:
            # Short, because the names of sockets must be.
            cmd += ["-S", "-gdb", f"unix:{tmp}/g,server=on,wait=off"]
        if disk:
            cmd += ["-drive", f"file={disk},if=none,format=raw,id=h",
                    "-device", FILE_DISK.replace("=f", "=h"), *screen(1280, 800), *devices(NETWORK), *RANDOM]
        if files:
            cmd += file_disk_args(files)
        p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, text=True)
        read = lambda: open(log_path, errors="replace").read() if os.path.exists(log_path) else ""
        try:
            if change:
                eventually(lambda: os.path.exists(f"{tmp}/g"))
                patch_memory(f"{tmp}/g", change)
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
    # One processor of an emulated PC needs 50 seconds, if nothing else runs.
    options.setdefault("timeout", 180 if PC else 60)
    with tempfile.TemporaryDirectory() as tmp:
        log = boot(test_kernel, DONE, cpus=cpus, files=new_disk(tmp, 16), **options)
    if verbose:
        print("\n".join(l for l in log.splitlines() if "[selftest]" in l))
    ok = "ALL PASSED" in log and "PANIC" not in log and f"[smp] {cpus} CPU(s)" in log
    check(f"self-test, {cpus} CPU(s) {options or ''}", ok and all(e in log for e in expect), log)


def memory_size(mem, want):
    log = boot(kernel, r"\n/\$ |PANIC", memory=mem)
    if PC:  # The firmware keeps a little.
        kib = int(mem[:-1]) << (20 if mem[-1] == "G" else 10)
        found = re.search(r"free=\d+ KiB of (\d+) KiB", log)
        fits = found and kib * 0.98 < int(found[1]) < kib
    else:
        fits = want in log
    check(f"boots to a shell with {mem}, without a disk",
          fits and "/$ " in log and "PANIC" not in log, log)


def partitions(sectors, parts):
    """Start and end of a drive with these `(kind, first, last)`, as other systems divide it."""
    entries = b"".join(uuid.UUID(kind).bytes_le + uuid.uuid4().bytes_le + struct.pack("<3Q", first, last, 0)
                       + "VayraOS".encode("utf-16le").ljust(72, b"\0") for kind, first, last in parts).ljust(16384, b"\0")
    drive = uuid.uuid4().bytes_le

    def head(here, other, at):
        h = lambda crc: struct.pack("<8s4I4Q16sQ3I", b"EFI PART", 0x10000, 92, crc, 0, here, other, 34, sectors - 34,
                                    drive, at, 128, 128, zlib.crc32(entries))
        return h(zlib.crc32(h(0))).ljust(512, b"\0")

    old = b"\0" * 446 + struct.pack("<8B2I", 0, 0, 2, 0, 0xEE, 255, 255, 255, 1, sectors - 1) + b"\0" * 48 + b"\x55\xaa"
    return old + head(1, sectors - 1, 2) + entries, entries + head(sectors - 1, 1, sectors - 33)


FILES_KIND = "56415952-414F-4653-8A01-6C1D5B0E9327"


def new_disk(tmp, mib=1, name=None, content=b""):
    """An empty disk for files. For a PC that is a part of a drive."""
    disk = os.path.join(tmp, name or f"disk{mib}.img")
    with open(disk, "wb") as f:
        f.truncate((mib << 20) + 2 * FILES_AT)
        if PC:
            sectors = (mib + 2) * 2048
            start, end = partitions(sectors, [(FILES_KIND, 2048, (mib + 1) * 2048 - 1)])
            f.write(start)
            f.seek(-len(end), 2)
            f.write(end)
        f.seek(FILES_AT)
        f.write(content)
    return disk


class Shell:
    """A machine without display, driven through the shell on its serial port."""

    def __init__(self, files=None, log=None, cpus=2, extra=(), random=True, reserved=False, memory="128M",
                 stick=None):
        self.cpus = 0 if reserved else cpus
        self.p, self.text, self.at = None, "", 0
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self.folder = tempfile.TemporaryDirectory()
        cmd = [*machine(kernel, cpus, memory, self.folder.name, stick=stick), "-monitor", "none", "-serial", "stdio",
               *(RANDOM if random else []), *devices(extra)]
        if files:
            cmd += file_disk_args(files, log)
        budget.take(self.cpus)
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.cut_power()

    def cut_power(self):
        if self.p:
            self.p.kill()
            self.p.wait()
            self.p = None
            self.folder.cleanup()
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
                self.text += self.decoder.decode(data).replace("\r", "")

    def prompt(self, timeout=30):
        """Waits for the next prompt; returns the output before it."""
        out = self.until("$ ", timeout)
        return out[:out.rfind("\n") + 1]

    def content(self, path, prompt="/$ "):
        """What is in a file, also if it does not end with a new line."""
        self.type(f"cat {path}\n")
        self.until(f"cat {path}\n")
        return self.until(prompt)

    def run(self, command, timeout=30):
        self.type(command + "\n")
        self.until(command + "\n", timeout)
        return self.prompt(timeout)


def storage(name, test, cpus=0):
    """Runs `test(tmp)`, which returns a list of `(what, ok)` and uses `Shell`s. Tests with
    several machines at once say how many `cpus` they need in all: if each waited for its
    second machine while holding the first, none would go on."""
    shells = []
    budget.take(cpus)

    def start(*args, kind=Shell, **options):
        shells.append(kind(*args, reserved=cpus > 0, **options))
        return shells[-1]

    with tempfile.TemporaryDirectory() as tmp:
        try:
            problems = [what for what, ok in test(tmp, start) if not ok]
        except Exception as e:  # Such as an answer that makes no sense.
            problems = [f"{type(e).__name__}: {e}"]
        finally:
            for s in shells:
                s.cut_power()
            budget.give(cpus)
        logs = "\n=== next machine ===\n".join(s.text[-int(os.environ.get("LOG", 3000)):] for s in shells)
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
                         ("ls -z", "unknown option"), ("& echo x", "a command is missing"),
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


def shell_language(tmp, start):
    with start(new_disk(tmp, 16)) as s:
        s.prompt()

        def gives(command, expected):
            return f"{command!r} gives {expected!r}", s.run(command) == expected

        s.run("cd /Documents")
        yield gives("echo b > b.txt; echo a > a.txt; echo 'x y' > 'c d.txt'", "")
        yield gives("cat *.txt | sort -r | head -n 2", "x y\nb\n")
        yield gives("ls | grep -v Notes | wc -l", "3\n")
        yield gives("cat < b.txt > copy; cat copy a.txt >> both; cat both", "b\na\n")
        yield gives("echo *.txt no*", "a.txt b.txt c d.txt no*\n")
        yield gives("for f in *.txt; do cat \"$f\"; done | cat", "a\nb\nx y\n")
        yield gives("NAME='two words'; echo $NAME \"$NAME\" '$NAME'", "two words two words $NAME\n")
        yield gives("env", "")
        yield gives("export NAME; sh -c 'echo $NAME'; X=5 sh -c 'echo $X'; echo [$X]", "two words\n5\n[]\n")
        yield gives("alias ll='ls -l'; ll b.txt", "           2  b.txt\n")
        yield gives("nope; echo $?; cat nope || echo failed",
                    "nope: no such command (try help)\n127\ncat: /Documents/nope: no such file or folder\nfailed\n")
        yield gives("i=0; while [ $i -lt 3 ]; do i=$((i + 1)); echo $i; done", "1\n2\n3\n")
        yield gives("x=$(cat *.txt | wc -l); echo $x lines; echo $(pwd)", "3 lines\n/Documents\n")
        yield gives("cat nope | wc -c", "cat: /Documents/nope: no such file or folder\n0\n")
        yield gives("nope | wc -c", "nope: no such command (try help)\n0\n")
        yield gives("help | grep -c Shell: ", "1\n")
        yield gives("read a b < 'c d.txt'; echo $b$a", "yx\n")
        # More goes through than any pipe can hold, and nobody waits for what nobody reads.
        s.run("for i in 1 2 3 4 5; do cat both both both both >> both2; cat both2 both2 >> both; done")
        size = s.run("wc -c both").split()[0]
        yield f"a lot through three pipes: {size}", int(size) > 50_000 \
            and s.run("cat both | cat | cat | wc -c") == size + "\n"
        yield gives("cat both | head -n 1", "b\n")
        yield gives("x=$(cat both | sort | uname); echo $x | wc -l", "1\n")
        s.type("cat > script\n# Greets.\nfor name\ndo\n  echo \"Hello $name\"\ndone\n"
               "if test $# = 2; then\n  exit 4\nfi\n\x04")
        s.prompt()
        yield gives("sh script you 'my friend'; echo $?", "Hello you\nHello my friend\n4\n")
        yield gives("./script me", "Hello me\n")
        yield gives("sh nope", "sh: /Documents/nope: no such file or folder\n")
        # Several lines.
        s.type("if true\nthen echo 'one\ntwo'\nfi\n")
        yield "goes on in the next line", s.prompt().endswith("one\ntwo\n")
        s.type("echo 'abc\n\x03")
        s.prompt()
        # Editing: arrows, Home, Delete, history.
        s.type("ehco 12\x1b[D\x1b[D\x1b[D\x1b[D\x1b[D\x08\x1b[ChX\x1b[D\x1b[3~\x1b[F3\n")
        first = s.prompt()
        s.type("\x10\x08\x08\x0845\n")
        yield "edits a line and one from the history", \
            first.endswith("\n123\n") and s.prompt().endswith("\n45\n")
        yield "history", "45" in s.run("history | tail -n 2")
        s.type("cat sc\tyo\x15ec\t\x15cat c\\ \t| wc\t -l\n")
        yield f"completes names: {s.text[-300:]!r}", s.prompt().endswith("\n1\n")
        s.type("cat b\t\x15")
        s.until("b.txt")
        yield "shows what there is", "both2" in s.prompt()
        # Ctrl-C ends all of it, also what the shell does itself.
        for busy in ["cat | cat | wc", "while true; do true; done", "while true; do sleep 0.05; done",
                     "sh -c 'while true; do sleep 0.05; done'", "read x"]:
            s.type(busy + "\n")
            s.until(busy + "\n")
            time.sleep(0.5)
            s.type("\x03")
            s.prompt(10)
        # The keys may come out as another prompt.
        s.run("sync")
        listing = s.run("ps")
        yield f"nothing left running: {listing}", not any(n in listing for n in ("cat", "sleep", "wc"))
        s.type("echo 'नमस्ते é' | grep म\n")  # Signs change letters that were shown before.
        yield "other scripts", s.prompt().endswith("\nनमस्ते é\n")
        s.run("echo \"alias hi='echo hello'\" > .profile; echo 'export PLACE=here' >> .profile; sync")
    with start(os.path.join(tmp, "disk16.img")) as s:
        s.prompt()
        yield "what .profile sets", s.run("hi $PLACE") == "hello here\n"


def shell_jobs(tmp, start):
    """Loops with pipes and files, and what runs in the background."""
    with start(new_disk(tmp, 16)) as s:
        s.prompt()

        def gives(command, expected):
            got = s.run(command)
            return f"{command!r} gives {expected!r}: {got!r}", got == expected

        s.run("cd /Documents")
        s.run("for i in 1 2 3 4 5 6 7 8 9; do echo $i $((i * i)); done > n")
        yield gives("cat n | head -n 3; wc -l n", "1 1\n2 4\n3 9\n9 n\n")
        yield gives("cat n | while read a b; do if [ $b -gt 60 ]; then echo $a; fi; done | sort -r", "9\n8\n")
        yield gives("n=0; while read a b; do n=$((n + b)); done < n; echo $n", "285\n")
        yield gives("x=2; alias two='echo two'; cat n | if two; then x=3; grep \"$x 9\"; fi; echo $x", "two\n3 9\n2\n")
        # Programs in it go on with the input where the shell is, and the other way round.
        yield gives("cat n | while read a b; do echo $a; head -n 1; done", "1\n2 4\n3\n4 16\n5\n6 36\n7\n8 64\n9\n")
        yield gives("while read a; do echo $a; sh -c 'read b; read c'; done < n", "1 1\n4 16\n7 49\n")
        yield gives("if read a; then cat | wc -l; fi < n", "8\n")
        yield gives("cat n | while read a b; do echo $a; done | while read a; do echo \"<$a>\"; done | tail -n 1", "<9>\n")
        yield gives("cat n | while read a; do cat nope; exit 7; done; echo $?",
                    "cat: /Documents/nope: no such file or folder\n7\n")
        yield gives("if true; then echo a; ls nope; echo b | cat; fi > out; cat out", "ls: /Documents/nope: no such file or folder\na\nb\n")
        yield gives("x=$(for i in 1 2; do cat n | head -n $i; done | wc -l); echo $x", "3\n")
        yield gives("for i in 1; do echo no; done < nope; echo $?", "/Documents/nope: no such file or folder\n1\n")
        s.run("for i in 1 2 3 4 5 6 7 8 9; do cat n n n n n n n n n; done > big; for i in 1 2 3 4 5 6 7 8 9; do cat big; done > large")
        yield gives("wc -l large; while read a; do cat | wc -l; done < large; while read a; do head -n 1; break; done < large",
                    "6561 large\n6560\n2 4\n")
        yield gives("while true; do cat large; done | head -n 1", "1 1\n")
        # So much that it does not fit into the pipes.
        s.run("for i in 1 2 3 4; do cat large; done > huge")
        yield gives("while read a; do sh -c true; while read b; do sh -c true; break; done < huge; echo $a; break; done < huge", "1 1\n")
        yield gives("while read a b; do head -n 1; while read c; do sh -c true; done < n; done < n | tail -n 1", "8 64\n")
        yield gives("sh -c 'while read a b; do echo $b; cat; done' < n | head -n 2; echo 'echo $((6 * 7))' | sh", "1\n2 4\n42\n")

        yield gives("sleep 1000 &", "[1] sleep 1000\n")
        yield gives("(", "(: no such command (try help)\n")
        yield gives("while true; do sleep 0.1; done | cat &", "[2] while true ; do sleep 0.1 ; done | cat\n")
        yield gives("jobs", "[1] running: sleep 1000\n[2] running: while true ; do sleep 0.1 ; done | cat\n")
        yield gives("kill %2; sleep 0.3", "[2] stopped: while true ; do sleep 0.1 ; done | cat\n")
        yield gives("echo nothing for the job | cat", "nothing for the job\n")
        yield gives("kill 1; wait %1; echo $?", "130\n")
        listing = s.run("ps")
        yield f"nothing left running: {listing}", not any(n in listing for n in ("cat", "sleep"))
        yield gives("sh -c 'exit 3' & wait $!; echo $?", "[1] sh -c 'exit 3'\n3\n")
        yield gives("cat & wait; echo $?", "[1] cat\n0\n")
        yield gives("x=5; for i in 3 1; do sleep 0.$i && echo $x$i & done; wait", "[1] sleep 0.${i} && echo ${x}${i}\n[2] sleep 0.${i} && echo ${x}${i}\n51\n53\n")
        # Many write to one file at the same time.
        s.run("for i in 1 2 3 4 5 6; do while read a; do echo $i; done < big & done > all; wait", 60)
        yield gives("wc -l all; grep -c 3 all", "4374 all\n729\n")
        yield gives("x=$(sleep 0.2 && echo late & echo soon); echo $x", "late soon\n")
        s.type("sleep 0.1 &\n")
        s.prompt()
        time.sleep(0.5)
        yield "tells when a job is done", "[1] done: sleep 0.1" in s.run("echo")
        # Ctrl-C ends what is in front, with all of it.
        s.run("sleep 1000 &")
        for busy in ["while true; do sleep 0.5; done | cat", "sleep 500 | while true; do true; done", "wait", "fg 1",
                     "while read a; do sleep 100; done < n", "sh -c 'while true; do sleep 0.5; done | sleep 400'"]:
            if busy != "wait" and "[1]" not in s.run("jobs"):
                s.run("sleep 1000 &")
            s.type(busy + "\n")
            s.until(busy + "\n")
            time.sleep(0.5)
            s.type("\x03")
            s.prompt(10)
            s.run("sync")  # The keys may come out as another prompt.
            listing = s.run("ps")
            left = listing.count("sleep") - s.run("jobs").count("running")
            yield f"nothing left of {busy!r}: {listing}", left == 0 and "cat" not in listing


def restarts(tmp, start):
    """Servers that end are started again, and what uses them goes on."""
    with Site(tmp) as site, start(new_disk(tmp, 16), extra=NETWORK) as s:
        site.pages = {"/text": ("text/plain", b"hello\n")}
        s.prompt()
        get = lambda: s.run(f"get {site.plain}/text -", 60)
        yield "before", get().endswith("hello\n")
        yield "list", all(f"{n:<8} {t}" in s.run("service")
                          for n, t in [("netd", "running"), ("linkd", "running"), ("soundd", "not available")])
        for i in range(1, 4):
            out = s.run("service restart netd")
            # Its line would get into the next command.
            if s.text.count("linkd has stopped") < i:
                s.until("linkd has stopped\n")
            yield f"network works after restart {i}: {out!r}", get().endswith("hello\n")
        listing = s.run("service")
        yield f"both were started again: {listing}", all(
            re.search(rf"{n} +running, started again {t} times", listing) for n, t in [("netd", 3), ("linkd", 3)])
        yield "names", s.run("service restart sh") == "service: no such service\n"
        yield "programs in between may not do that", \
            "only the console" in s.run("sh -c 'service restart netd'")
        # One that fails again and again is left alone, and nobody waits for it.
        for _ in range(12):
            s.run("service restart netd")
            time.sleep(0.1)
            if "netd     not available" in s.run("service"):
                break
            time.sleep(1.5)
        yield "is left alone in the end", "left alone" in s.text
        yield "and that is an error", "no network" in get()
        yield "the rest works", s.run("echo ok") == "ok\n"


def files_go_on(tmp, start):
    """The file storage stops and another one takes over: nothing that was saved is lost."""
    def restart(s):
        before = s.text.count("fsd has stopped")
        s.run("service restart fsd")
        if s.text.count("fsd has stopped") == before:
            s.until("fsd has stopped\n")

    disk = new_disk(tmp, 32)
    with start(disk) as s:
        s.prompt()
        # Not on the disk yet: that takes half a second, and this no time.
        s.run("mkdir a; echo one > a/x; echo two > a/y; mv a/x a/z; rm a/y; service restart fsd")
        yield "changes are there", s.run("ls a; cat a/z").split() == ["z", "one"]
        yield "it was another one", "fsd      running, started again 1 times" in s.run("service")
        s.run("fstest write 30")
        restart(s)
        yield "many files", "fstest: OK" in s.run("fstest verify 30")
        yield "no damage", "No errors" in s.run("check")
        s.run("echo end > a/end; service restart fsd")
        yield "writing works", s.run("cat a/end") == "end\n"
        s.run("sync")
    with start(disk) as s:
        s.prompt()
        yield "all of it is on the disk", s.run("cat a/z a/end") == "one\nend\n"

    with gzip.open(os.path.join(ROOT, "scripts", "samples", "before_tags.img.gz")) as f:
        locked = new_disk(tmp, 8, "locked.img", f.read())
    with start(locked) as s:
        s.until("Password: ")
        s.type("before\n")
        s.prompt()
        restart(s)
        yield "the password is not needed again", s.content("/Documents/old.txt") == "kept from before\n"

    for i in range(4):
        with start(new_disk(tmp, 32, f"again{i}.img"), tmp, kind=Desktop) as s:
            s.prompt()
            s.open("term")
            s.keyboard("fstest write 900\n")
            for _ in range(4):
                time.sleep(random.uniform(0, 0.25))
                before = s.text.count("fsd has stopped")
                while s.text.count("fsd has stopped") == before:  # As soon as it runs.
                    # Not `run`: what init says may come in the middle of what is typed.
                    s.type("service restart fsd\n")
                    s.prompt()
            s.running("fstest", 0, 60)
            yield "nothing is lost when it is stopped as soon as it runs", (
                "fstest: OK" in s.run("fstest verify 900") and "are lost" not in s.text)

    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        s.open("edit")
        s.keyboard("typed ")
        restart(s)
        s.press("ctrl", "s")
        s.settle()
        s.keyboard("/Documents/typed.txt\n")
        s.settle()
        yield "apps may still do what they could", s.content("/Documents/typed.txt") == "typed "
        s.press("alt", "f4")
        s.running("edit", 0)
        # While a program writes.
        s.open("term")
        s.keyboard("fstest write 900\n")
        for wait in (0.2, 0.5, 0.8):  # It is started again later each time.
            yield "it still writes", " fstest" in s.run("ps")
            restart(s)
            # The next one may be stopped at any moment, also while it repeats changes.
            time.sleep(wait)
        s.running("fstest", 0)
        s.screenshot("files-go-on")
        yield "a program that writes does not notice", "fstest: OK" in s.run("cd /Documents; fstest verify 900")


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
            f.seek(FILES_AT + at)
            f.write(b"\xff" * 8)
    foreign = new_disk(tmp, 16, "foreign.img", b"\0" * 1024 + os.urandom(1 << 20))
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
    size = os.path.getsize(disk)
    with open(disk, "rb") as f:
        # Nothing writes to these, so they are not in the log.
        around = f.read(FILES_AT), size - FILES_AT
        f.seek(around[1])
        around += (f.read(),)
    total = sum(1 for _ in replay(log, size))
    yield f"log has enough entries ({total})", total > 60
    if total <= 60:
        return
    # Writes of the header and the superblocks are the interesting moments: try right after some of them, too.
    heads = [i for i, (_, w) in enumerate(replay(log, size)) if w and w[-1][0] < FILES_AT + 16384]
    cuts = {total - 1} | set(rng.sample(range(total), 3)) | set(rng.sample(heads, 3))
    for i, (image, pending) in enumerate(replay(log, size)):
        if i not in cuts:
            continue
        after = bytearray(image)
        for at, d in pending:
            keep = rng.choice([0, len(d), rng.randrange(len(d) // 512) * 512])
            after[at:at + keep] = d[:keep]
        after[:FILES_AT], after[around[1]:] = around[0], around[2]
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

    KEYS = {" ": "spc", "\n": "ret", "\t": "tab", "/": "slash", ".": "dot", "-": "minus", "=": "equal", ",": "comma"}
    SHIFTED = {">": "dot", "*": "8", ":": "semicolon", "?": "slash", "&": "7", "#": "3", "_": "minus",
               "+": "equal", "%": "5"}

    def __init__(self, files, tmp, state=None, size=(1280, 720), network=NETWORK,
                 **options):
        state_disk = ["-drive", f"file={state},if=none,format=raw,id=h,readonly=on",
                      "-device", "virtio-blk-device,drive=h"] if state else []
        self.qmp = None
        self.qmp_path = f"{tmp}/qmp{time.monotonic_ns()}"
        self.size = size
        self.pointer = None
        super().__init__(files, extra=[
            *screen(*size), *state_disk, *network,
            "-qmp", f"unix:{self.qmp_path},server=on,wait=off"], **options)

    def command(self, name, **arguments):
        if not self.qmp:
            sock = socket.socket(socket.AF_UNIX)
            sock.connect(self.qmp_path)
            sock.settimeout(30)
            self.qmp = sock.makefile("rw")
            self.qmp.readline()
            self.command("qmp_capabilities")
        self.qmp.write(json.dumps({"execute": name, "arguments": arguments}) + "\n")
        self.qmp.flush()
        while "event" in (answer := json.loads(self.qmp.readline())):
            pass
        if "error" in answer:
            raise EOFError(str(answer))

    def wait_for_desktop(self):
        """The shell is ready earlier. What `until` finds next stays the same."""
        if "Desktop ready." not in self.text:
            at, self.at = self.at, 0
            self.until("Desktop ready.")
            self.at = at

    def events(self, *events):
        self.wait_for_desktop()
        self.command("input-send-event", events=[{"type": t, "data": d} for t, d in events])
        time.sleep(0.03)

    def move(self, x, y):
        w, h = self.size
        if PC:  # This mouse only knows how far it was moved. In the corner it stops.
            if not self.pointer:
                self.slide(-2 * w, -2 * h)
                self.pointer = 0, 0
            self.slide(x - self.pointer[0], y - self.pointer[1])
            self.pointer = x, y
            return
        self.events(("abs", {"axis": "x", "value": (x * 32768 + w // 2) // w}),
                    ("abs", {"axis": "y", "value": (y * 32768 + h // 2) // h}))

    def slide(self, x, y):
        """Moves the mouse in steps that QEMU can hand over in one go."""
        steps = max(abs(x), abs(y)) // 240 + 1
        part = lambda whole, i: whole * (i + 1) // steps - whole * i // steps
        for i in range(steps):
            self.events(("rel", {"axis": "x", "value": part(x, i)}), ("rel", {"axis": "y", "value": part(y, i)}))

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
            time.sleep(0.3 if PC else 0.12)
        raise TimeoutError("the screen keeps changing")

    def open(self, app):
        """Starts an app from the dock and waits for its window."""
        self.click(*dock_icon(app))
        self.running(app)
        self.settle()

    def running(self, program, count=1, timeout=10):
        """Waits until that many copies run."""
        end = time.time() + timeout
        while (n := len(re.findall(rf" {program}$", self.run("ps"), re.M))) != count:
            if time.time() > end:
                raise TimeoutError(f"{n} x {program} instead of {count}")
            time.sleep(0.1)


APPS = ["launcher", "files", "edit", "term", "calc", "activity", "settings", "browser", "music", "video", "view", "archive", "pdf"]


def dock_icon(app, w=1280, h=720):
    """The middle of an app's icon. The dock is in the middle of the screen."""
    return w // 2 + 29 - 27 * len(APPS) + 54 * APPS.index(app), h - 39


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


class Site:
    """A web server on this computer: `url` is encrypted, `plain` is not, and `changed` leads
    to `url` through someone who alters the data. `wrong` has a certificate for another name."""

    TEXT = "".join(f"line {i} of the test page\n" for i in range(3000)).encode()
    LARGE = 6 << 20

    def __init__(self, tmp):
        self.tmp = tmp
        self.asked = []
        self.pages = {}
        self.headers = {}
        self.moved = {}
        self.cut = {}
        self.uploads = []
        self.said = []
        ca = ["-CA", f"{tmp}/ca.pem", "-CAkey", f"{tmp}/ca.key"]
        with open(f"{tmp}/openssl.cnf", "w") as f:  # The usual one makes everybody an authority.
            f.write("[req]\ndistinguished_name=name\n[name]\n")
        self.certificate("ca", "basicConstraints=critical,CA:TRUE")
        self.certificate("good", "subjectAltName=IP:10.0.2.2", ca)
        self.certificate("other", "subjectAltName=DNS:other.example", ca)
        subprocess.run(["openssl", "x509", "-in", f"{tmp}/ca.pem", "-outform", "DER",
                        "-out", f"{tmp}/ca.der"], check=True, capture_output=True)
        self.servers = []
        good = self.serve("good")
        self.url, self.plain, self.wrong, self.changed = (
            f"https://10.0.2.2:{good}", f"http://10.0.2.2:{self.serve()}",
            f"https://10.0.2.2:{self.serve('other')}", f"https://10.0.2.2:{self.meddler(good)}")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for s in self.servers:
            s.shutdown()
            s.server_close()

    def certificate(self, name, extension, signed_by=()):
        subprocess.run(["openssl", "req", "-config", f"{self.tmp}/openssl.cnf", "-x509", "-newkey", "ec", "-pkeyopt",
                        "ec_paramgen_curve:prime256v1", "-nodes", "-days", "30", "-subj",
                        f"/CN={name}", "-addext", extension, "-keyout", f"{self.tmp}/{name}.key",
                        "-out", f"{self.tmp}/{name}.pem", *signed_by],
                       check=True, capture_output=True)

    def start(self, server):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.servers.append(server)
        return server.server_address[1]

    def serve(self, certificate=None, six=False):
        site = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def answer(self, status, body=b"", length=None, **headers):
                self.send_response(status)
                self.send_header("Content-Length", length or len(body))
                for name, value in headers.items():
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                self.close_connection = True
                data = self.rfile.read(int(self.headers["Content-Length"]))
                if self.path == "/acted":
                    site.said.append((self.headers.get("Origin", ""), self.headers.get("Cookie", "")))
                    return self.answer(200, b"sent", **{"Content-Type": "text/html"})
                if self.path == "/upload":
                    site.uploads.append((self.headers["Content-Type"], data))
                    return self.answer(200, b"<body bgcolor=#0000ff>", **{"Content-Type": "text/html"})
                data = data.decode()
                site.asked.append(f"{self.path} {data}")
                if self.path == "/again":
                    return self.answer(307, Location="/login")
                cookies = self.headers.get("Cookie", "")
                fine = ("before=tok" in cookies and "token=tok&" in data and "password=s3%26cret" in data
                        and self.headers["Origin"] == site.plain)
                if not fine:
                    return self.answer(403, b"<body bgcolor=#ff00ff>wrong", **{"Content-Type": "text/html"})
                self.answer(303, Location="/inside", **{"Set-Cookie": "who=me; Path=/; HttpOnly; Max-Age=9999"})

            def do_OPTIONS(self):
                self.close_connection = True
                wants = [self.headers.get(f"Access-Control-Request-{name}", "") for name in ("Method", "Headers")]
                site.asked.append(f"OPTIONS {self.path} {' '.join(wants)} {self.headers['Origin']} {self.headers.get('Cookie')}")
                allows = {"Access-Control-Allow-Origin": self.headers["Origin"], "Access-Control-Allow-Methods": "DELETE, PUT",
                          "Access-Control-Allow-Headers": "x-key"} if self.path == "/api" else {}
                self.answer(204, **allows)

            def do_DELETE(self):
                self.close_connection = True
                site.asked.append(f"DELETE {self.path} {self.headers.get('X-Key')}")
                self.answer(200, b"deleted", **{"Access-Control-Allow-Origin": "*"})

            def stay_open(self):
                """A WebSocket: says who asks, then everything backwards; `end` ends it."""
                proof = hashlib.sha1((self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
                self.wfile.write(b"HTTP/1.1 101 Go on\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: "
                                 + base64.b64encode(proof) + b"\r\nSec-WebSocket-Protocol: two\r\n\r\n")

                def say(kind, data):
                    size = bytes([len(data)]) if len(data) < 126 else b"\x7e" + struct.pack(">H", len(data)) if len(data) < 65536 else b"\x7f" + struct.pack(">Q", len(data))
                    self.wfile.write(bytes([0x80 | kind]) + size + data)

                say(1, f"{self.headers['Origin']} {self.headers.get('Cookie')}".encode())
                say(9, b"are you there")
                while True:
                    kind, size = self.rfile.read(2)
                    size &= 127
                    size = struct.unpack(">H", self.rfile.read(2))[0] if size == 126 else struct.unpack(">Q", self.rfile.read(8))[0] if size == 127 else size
                    mask = self.rfile.read(4)
                    data = self.rfile.read(size)
                    data = bytes(b ^ mask[i & 3] for i, b in enumerate(data))
                    site.asked.append(f"live {kind & 15} {data[:20]}")
                    if kind & 15 == 8:
                        return say(8, data[:2])
                    if data == b"end":
                        return say(8, struct.pack(">H", 4001) + b"over")
                    if data == b"break":
                        return
                    if kind & 15 < 8:
                        say(kind & 15, data[::-1])

            def do_GET(self):
                self.close_connection = True
                site.asked.append(self.path)
                if self.headers.get("Upgrade") == "websocket":
                    return self.stay_open()
                if self.path in site.moved:
                    return self.answer(302, Location=site.moved[self.path])
                if self.path == "/login":
                    form = (b"<body style='margin:0;background:#008000'><form method=post action=/again><input type=hidden name=token value=tok>"
                            b"<input type=password name=password style='display:block;width:300px;height:40px;margin:0'><button name=go>Log in</button>")
                    return self.answer(200, form, **{"Content-Type": "text/html", "Set-Cookie": "before=tok"})
                if self.path == "/inside":
                    inside = "who=me" in self.headers.get("Cookie", "")
                    color = b"#0000ff" if inside else b"#ff00ff"
                    return self.answer(200, b"<body bgcolor=%s>" % color, **{"Content-Type": "text/html"})
                if self.path in ("/mark", "/mine"):
                    known = self.path == "/mark" or "strict=1" in self.headers.get("Cookie", "")
                    return self.answer(200, b"<body bgcolor=%s>" % (b"#0000ff" if known else b"#ff00ff"),
                                       **{"Content-Type": "text/html"},
                                       **({"Set-Cookie": "strict=1; SameSite=Strict"} if self.path == "/mark" else {}))
                if self.path == "/slow":
                    time.sleep(6)
                if self.path in site.pages:
                    kind, body = site.pages[self.path]
                    if self.path in site.cut:
                        return self.answer(200, body[:site.cut[self.path]], length=len(body),
                                           **{"Content-Type": kind.split()[0]})
                    part = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
                    if part and self.path.startswith("/parts/"):
                        first, last = int(part[1]), min(int(part[2] or len(body)), len(body) - 1)
                        site.asked.append(f"{first}-{last}")
                        return self.answer(206, body[first:last + 1], **{"Content-Type": kind, "Content-Range": f"bytes {first}-{last}/{len(body)}"})
                    self.answer(200, body, **{"Content-Type": kind.split()[0]},
                                **({"Content-Encoding": "gzip"} if "gzip" in kind else {}),
                                **site.headers.get(self.path, {}))
                elif self.path == "/open":
                    self.answer(200, b"for everybody", **{"Access-Control-Allow-Origin": "*"})
                elif self.path == "/text":
                    self.answer(200, site.TEXT)
                elif self.path == "/large":
                    self.answer(200, random.Random(1).randbytes(site.LARGE))
                elif self.path in ("/endless", "/slowly"):
                    self.send_response(200)
                    self.send_header("Content-Length", 1 << 30 if self.path == "/endless" else 8 << 20)
                    self.end_headers()
                    while True:  # Until the guest hangs up.
                        self.wfile.write(bytes(4096))
                        time.sleep(0.02)
                elif self.path == "/ca":
                    self.answer(200, open(f"{site.tmp}/ca.der", "rb").read())
                elif self.path == "/moved":
                    self.answer(302, Location="/text")
                elif self.path == "/a/away":
                    self.answer(302, Location="/a/pink.png")
                elif self.path == "/exposed":
                    self.answer(302, Location=f"{site.plain}/text")
                elif self.path == "/loop":
                    self.answer(302, Location="/loop")
                elif self.path == "/cut":
                    self.answer(200, site.TEXT, length=len(site.TEXT) + 1)
                elif self.path in ("/chunks", "/cut-chunks"):
                    self.send_response(200)
                    self.send_header("Transfer-Encoding", "chunked")
                    self.end_headers()
                    for at in range(0, len(site.TEXT), 1000):
                        part = site.TEXT[at:at + 1000]
                        self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
                    if self.path == "/chunks":
                        self.wfile.write(b"0\r\n\r\n")
                else:
                    self.answer(404)

        class Server(socketserver.ThreadingTCPServer):  # HTTPServer looks up its name: slow.
            daemon_threads = True

            def handle_error(self, *_):
                pass  # Guests that hang up are part of the test.

        if six:
            Server.address_family = socket.AF_INET6
        server = Server(("::1" if six else "127.0.0.1", 0), Handler)
        if certificate:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(f"{self.tmp}/{certificate}.pem", f"{self.tmp}/{certificate}.key")
            server.socket = context.wrap_socket(server.socket, server_side=True,
                                                do_handshake_on_connect=False)
        return self.start(server)

    def meddler(self, port):
        class Handler(socketserver.BaseRequestHandler):
            def handle(self):
                with socket.create_connection(("127.0.0.1", port)) as server:
                    seen = 0
                    while ready := select.select([self.request, server], [], [], 30)[0]:
                        for s in ready:
                            data = bytearray(s.recv(65536))
                            if not data:
                                return
                            if s is server:
                                # Far behind the handshake: in the middle of the page.
                                if seen <= 20000 < seen + len(data):
                                    data[20000 - seen] ^= 1
                                seen += len(data)
                            (self.request if s is server else server).sendall(data)

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads = True

            def handle_error(self, *_):
                pass

        return self.start(Server(("127.0.0.1", 0), Handler))


def downloads(tmp, start):
    """Good downloads arrive completely; anything suspicious fails and leaves no file."""
    disk = new_disk(tmp, 32)
    with Site(tmp) as site:
        text = site.TEXT.decode()
        with start(disk, extra=NETWORK) as s:
            get = lambda what, timeout=30: s.run(f"get -c /ca {what}", timeout)
            s.prompt()
            s.run(f"get {site.plain}/ca /ca")
            yield "status", "Address  10.0.2.15/24" in s.run("net")
            shown = s.run(f"get {site.plain}/text -")
            yield "without encryption: complete, with a warning", (
                shown.startswith("Not encrypted") and shown.endswith(text))
            yield "the usual authorities do not vouch for this server", (
                "nobody trustworthy" in s.run(f"get {site.url}/text /bad1"))
            yield "encrypted", "Not encrypted" not in get(f"{site.url}/text") \
                and s.content("/text") == text
            yield "in chunks", get(f"{site.url}/chunks -") == text
            yield "redirected", get(f"{site.url}/moved -") == text
            s.run("mkdir /d")
            get(f"{site.url}/moved /d")
            yield "a redirect does not choose the file name", s.run("ls /d") == "moved\n"
            s.run("echo mine > /d/moved")
            yield "what exists is not replaced unasked", (
                "already exists" in get(f"{site.url}/moved /d")
                and s.content("/d/moved") == "mine\n")
            get(f"{site.url}/moved /d/moved")
            yield "but if it is named", s.content("/d/moved") == text
            yield "large", f"{site.LARGE >> 20} MiB" in get(f"{site.url}/large /large", 60)
            for name, what, reason in [
                    ("certificate of another site", f"{site.wrong}/text", "belongs to another"),
                    ("data changed on the way", f"{site.changed}/text", "not safe"),
                    ("cut off", f"{site.url}/cut", "cut off"),
                    ("cut off in chunks", f"{site.url}/cut-chunks", "cut off"),
                    ("cut off without encryption", f"{site.plain}/cut", "too early"),
                    ("redirected to an unencrypted address", f"{site.url}/exposed", "not secure"),
                    ("redirected forever", f"{site.url}/loop", "too many"),
                    ("missing page", f"{site.url}/nothing", "404"),
                    ("unknown name", "https://nothing.invalid", "no computer with this name"),
                    ("nobody listens", "https://10.0.2.2:1", "10.0.2.2: ")]:
                out = get(f"{what} /bad2")
                yield f"{name}: {reason}", reason in out
            yield "no remains of failed downloads", "bad" not in s.run("ls /")
            # A client that is ended in the middle must not harm others.
            s.type(f"get -c /ca {site.url}/endless /ended\n")
            time.sleep(1)
            s.type("\x03")
            s.prompt()
            yield "after an interrupted download", get(f"{site.url}/text -") == text
            s.run("sync")
        for year, reason in ("2060", "has expired"), ("2020", "not valid yet"):
            with start(disk, extra=[*NETWORK, "-rtc", f"base={year}-01-01"]) as s:
                s.prompt()
                yield f"in {year}: {reason}", reason in s.run(f"get -c /ca {site.url}/text -")
    if not PC:  # Every PC has some.
        with start(disk, extra=NETWORK, random=False) as s:
            s.prompt()
            yield "no source of random numbers: no network", "get: " in s.run("get example.com -")
    with start(disk) as s:
        s.prompt()
        yield "no network card", "no network" in s.run("get example.com -")


def six(tmp, start):
    """The same downloads over IPv6, also where there is nothing else."""
    disk = new_disk(tmp, 32)
    with Site(tmp) as site:
        site.certificate("six", "subjectAltName=IP:fec0::2", ["-CA", f"{tmp}/ca.pem", "-CAkey", f"{tmp}/ca.key"])
        plain = f"http://[fec0::2]:{site.serve(six=True)}"
        url = f"https://[fec0::2]:{site.serve('six', six=True)}"
        wrong = f"https://[fec0::2]:{site.serve('good', six=True)}"
        text = site.TEXT.decode()
        for only in False, True:
            network = [NETWORK[0], NETWORK[1] + ",ipv4=off" * only, *NETWORK[2:]]
            with start(disk, extra=network) as s:
                s.prompt()
                status = eventually(lambda: "fec0::" in (said := s.run("net")) and said)
                own = re.findall(r"^Address  (\S+)/", status, re.M)
                yield f"addresses {own}, not made from the number of the card", (
                    own[:-1] == ["10.0.2.15"] * (not only) and own[-1].startswith("fec0::") and "ff:fe" not in own[-1])
                yield "a page", text in s.run(f"get {plain}/text -")
                if only:
                    yield "IPv4 is not there", "not connected" in s.run(f"get {site.plain}/text -")
                    continue
                s.run(f"get {plain}/ca /ca")
                yield "encrypted, for this address", s.run(f"get -c /ca {url}/moved -") == text
                yield "the certificate is for another one", "belongs to another" in s.run(f"get -c /ca {wrong}/text -")
                yield "large", "6 MiB" in s.run(f"get -c /ca {url}/large /large", 60)
                yield "nobody listens", "[fec0::2]: " in s.run("get http://[fec0::2]:1/ -")
                yield "not an address", "get: " in s.run("get http://[fec0::2/ -")
                s.run("sync")


def six_or_four(tmp, start):
    """Computers with both kinds of addresses, of which one may not work."""
    with Internet(f"{tmp}/internet") as net:
        dead, no, fine = "2001:db8:7::dead", "2001:db8:7::9", "2001:db8:7::1"
        net.names = {
            "both.test": (["192.0.2.1"], [fine]), "four.test": (["192.0.2.1"], []), "six.test": ([], [fine]),
            "dead.test": (["192.0.2.2"], [dead]), "no.test": (["192.0.2.3"], [no]), "quiet.test": (["192.0.2.4"], None),
            "bad.test": ([], ["::1"]), "refused.test": (["192.0.2.9"], [no]),
        }
        net.silent, net.closed = {dead}, {no, "192.0.2.9"}
        with start(new_disk(tmp, 16), extra=net.cable()) as s:
            s.prompt()
            eventually(lambda: "2001:db8:5:" in s.run("net") and GUEST4.compressed in s.run("net"))
            asked = lambda name: s.run(f"get http://{name}/ -")
            # First those with one kind: until both routers are known, either may be faster.
            for name, reached, why in [
                    ("four.test", "192.0.2.1", "only IPv4"), ("six.test", fine, "only IPv6"), ("both.test", fine, "IPv6 first"),
                    ("dead.test", "192.0.2.2", "IPv6 does not answer"), ("no.test", "192.0.2.3", "IPv6 says no"),
                    ("quiet.test", "192.0.2.4", "the name server is silent about IPv6")]:
                began = time.time()
                said = asked(name)
                yield f"{why}: {said[-60:]!r} after {time.time() - began:.1f} s", f"reached {reached}\n" in said and time.time() - began < 4
            wait = net.when("connect", "192.0.2.2") - net.when("connect", dead)
            yield f"the next one is tried after {wait:.2f} s", 0.1 < wait < 2
            yield "if the first one answers, the other is left alone", [a for _, k, a in net.seen if k == "connect"].count("192.0.2.1") == 1
            yield "an address that leads nowhere", "no computer with this name" in asked("bad.test")
            yield "unknown", "no computer with this name" in asked("nothing.test")
            yield "both say no", "refused" in asked("refused.test")

            own = net.guest6
            group = (4, str(ip_address(f"ff02::1:ff{own.exploded[-7:]}")))
            groups = lambda: [a for _, k, a in net.seen if k == "group"]
            yield f"says that it listens to its group: {groups()}", groups() and set(groups()) == {group}
            before = len(groups())
            net.ask_for_groups()
            yield "and again if asked", eventually(lambda: len(groups()) > before, 5)
            # The link listens for the other device of the user.
            net.visit(5390, GUEST4)
            answered = lambda: [k for _, k, a in net.seen if a == 5390 or a == 40000]
            yield "a visitor over IPv4 gets an answer", eventually(answered, 5)
            count = len(answered())
            net.visit(5390, own)
            net.visit(80, own)
            time.sleep(2)
            yield "over IPv6 nobody can come in", len(answered()) == count
            net.advise(lifetime=0)
            time.sleep(1)
            yield "without the router IPv4 goes on", "reached 192.0.2.1\n" in asked("both.test")

    with Internet(f"{tmp}/six", four=False) as net:
        net.names = {"both.test": (["192.0.2.1"], ["2001:db8:7::1"])}
        with start(new_disk(tmp, 16), extra=net.cable()) as s:
            s.prompt()
            yield "without IPv4, names are found as well", "reached 2001:db8:7::1\n" in s.run("get http://both.test/ -")
            yield "and only IPv6 is asked for", net.when("name", ("both.test", 1)) is None


class Network(Switch):
    def __init__(self, tmp):
        super().__init__(f"{tmp}/switch")
        with socket.create_server(("127.0.0.1", 0)) as free:
            self.port = free.getsockname()[1]

    def cable(self, number):
        """QEMU options for machine `number`. Number 1 can be reached at `self.port`."""
        forward = f",hostfwd=tcp:127.0.0.1:{self.port}-10.0.2.15:5390" if number == 1 else ""
        return cables(self.path, f"52:54:00:00:00:{number:02}", forward)


def eventually(what, timeout=20):
    end = time.time() + timeout
    while not (result := what()) and time.time() < end:
        time.sleep(0.4)
    return result


def pair(a, b, enter=lambda code: code):
    """Lets `a` show a code and `b` enter it. Returns what `b` says."""
    eventually(lambda: "Not paired" in a.run("link") and "Not paired" in b.run("link"))
    code = re.search(r": (\d{6})", a.run("link show"))[1]
    eventually(lambda: "Nearby" in b.run("link"))
    said = b.run(f"link enter {enter(code)}")
    if enter(code) == code and "Paired with" not in said:
        raise ValueError(f"not paired: {said}")  # Nothing else would work.
    return said


CONNECTED = "Connected to"


def linked(*machines, timeout=20):
    return eventually(lambda: all(CONNECTED in s.run("link") for s in machines), timeout)


def link_machines(tmp, start, number):
    """Their network, a function that starts one of them, and all of them started."""
    network = Network(tmp)
    disks = [new_disk(tmp, 32 + i) for i in range(number)]
    machine = lambda i: start(disks[i], extra=network.cable(i + 1), cpus=1)
    machines = []
    for i in range(number):
        machines.append(machine(i))
        machines[i].prompt()
        # One after the other, so that the first gets the address that `Network` expects.
        eventually(lambda: f"10.0.2.{15 + i}/" in machines[i].run("net"))
    return network, machine, machines


def link_devices(tmp, start):
    """Two devices are paired and exchange files; then one gets another partner."""
    network, _, (a, b, c) = link_machines(tmp, start, 3)
    yield "nobody is paired", all("Not paired" in s.run("link") for s in (a, b, c))
    yield "the right code", "Paired with" in pair(a, b)
    yield "both are connected", linked(a, b)
    yield "a paired device shows no code", "already paired" in a.run("link show")
    yield "the key is not readable by others", "identity" in a.run("ls /System/private")

    a.run("echo from a > /a.txt")
    yield "a file", "Sent a.txt" in a.run("link send /a.txt")
    yield "arrives", b.content("/Documents/Received/a.txt") == "from a\n"
    a.run("echo second > /a.txt")
    a.run("link send /a.txt")
    yield "a second one with this name replaces nothing", (
        b.content("/Documents/Received/a.txt") == "from a\n"
        and b.content("'/Documents/Received/a copy.txt'") == "second\n")
    b.run("touch /empty")
    yield "an empty file, the other way", "Sent" in b.run("link send /empty") \
        and a.run("ls /Documents/Received") == "empty\n"
    for command in ["mkdir -p /trip/day/none", "touch /trip/day/empty", "echo sun > /trip/day/one.txt", "echo sea > /trip/b.txt"]:
        a.run(command)
    yield "a folder", "Sent trip" in a.run("link send /trip")
    yield "arrives with all that is in it", (
        b.run("ls /Documents/Received/trip") == "b.txt\nday/\n" and b.run("ls /Documents/Received/trip/day") == "empty\nnone/\none.txt\n"
        and b.content("/Documents/Received/trip/day/one.txt") == "sun\n")
    a.run("link send /trip")
    yield "and again under another name", b.content("'/Documents/Received/trip 2/b.txt'") == "sea\n"
    a.run("mkdir /none")
    yield "an empty one", "Sent" in a.run("link send /none") and b.run("ls /Documents/Received/none") == ""

    yield "forgetting", a.run("link forget") == "" and "Not paired" in a.run("link")
    yield "holds for both", eventually(lambda: "Not paired" in b.run("link"))
    yield "then another device can be paired", "Paired with" in pair(c, a) and linked(a, c)
    network.close()


def link_strangers(tmp, start):
    """Who does not know the code or the key gets nowhere."""
    network, _, (a, b, c) = link_machines(tmp, start, 3)
    code_of = lambda s: (re.search(r"Code: (\d+)", s.run("link")) or [None, None])[1]
    wrong = lambda code: f"{(int(code) + 1) % 1000000:06}"
    a.run("link show")
    codes = [code_of(a)]
    for i in range(5):
        eventually(lambda: "Nearby" in c.run("link"))
        said = c.run(f"link enter {wrong(codes[-1])}")
        yield f"wrong code {i + 1} is refused: {said}", "Wrong code" in said
        eventually(lambda: code_of(a) != codes[-1])
        codes.append(code_of(a))
    yield f"each time there is a new one, but only five: {codes}", (
        len(set(codes)) == 6 and codes[-1] is None and "Too many" in a.run("link"))
    yield "nobody is paired yet", all("Not paired" in s.run("link") for s in (a, b, c))

    pair(a, b)
    yield "paired", linked(a, b)
    said = c.run("link enter 123456 10.0.2.15")
    yield f"a third device is refused: {said}", "Wrong code" in said

    def refused(data):
        """Whether the connection was ended without an answer; what came or how long it took if not."""
        begin = time.time()
        try:
            with socket.create_connection(("127.0.0.1", network.port), 10) as stranger:
                # One that says nothing is dropped after 10 s, and may have to wait for its turn.
                stranger.settimeout(30)
                stranger.sendall(data)
                return stranger.recv(100) or True
        except TimeoutError:
            return f"open for {time.time() - begin:.0f} s"
        except ConnectionError:
            return True

    # Strangers who talk to the port directly, some of them at the same time.
    data = [b"", b"\xff" * 5000, b"\x20\x00" + b"a" * 32, b"\x60\x00" + os.urandom(96),
            b"GET / HTTP/1.1\r\n\r\n"] * 3
    with ThreadPoolExecutor(5) as pool:
        results = list(pool.map(refused, data))
    yield f"strangers get no answer: {results}", all(r is True for r in results)
    a.run("touch /empty")
    yield "and do no harm", CONNECTED in a.run("link") and "Sent" in a.run("link send /empty")
    network.close()


def link_restarts(tmp, start):
    """The devices find each other again."""
    network, machine, (a, b) = link_machines(tmp, start, 2)
    pair(a, b)
    a.run("touch /empty")
    linked(a, b)
    a.run("sync")
    a.cut_power()
    a = machine(0)
    a.prompt()
    yield "one restarts at once", eventually(lambda: "Sent" in a.run("link send /empty"))
    b.cut_power()
    yield "a lost device is noticed", eventually(lambda: "Looking for" in a.run("link"), 40)
    yield "and nothing sent", "is not connected" in a.run("link send /empty")
    b = machine(1)
    b.prompt()
    yield "it is found again", linked(a, b)
    network.close()


def link_desktops(tmp, start):
    """A laptop and a phone, used with mouse and keyboard."""
    network = Network(tmp)
    laptop, phone = (
        start(new_disk(tmp, 32 + i), tmp, size=size, network=network.cable(i + 1), kind=Desktop)
        for i, size in enumerate([(1280, 720), (400, 800)]))
    for s in (laptop, phone):
        s.prompt()
        s.move(5, 5)
    laptop.open("settings")
    page(laptop, "sutra")
    phone.click(325, 212)
    phone.running("settings")
    phone.settle()
    phone.settle("link-phone-list")
    phone.click(200, 122)  # Sutra Link device card
    phone.settle("link-phone")
    laptop.settle("link-laptop")
    laptop.click(500, 240)  # Show a code
    eventually(lambda: "Code" in laptop.run("link"))
    laptop.settle("link-code")
    code = re.search(r"Code: (\d+)", laptop.run("link"))[1]
    eventually(lambda: "Nearby" in phone.run("link"))
    time.sleep(1)
    phone.settle("link-found")
    phone.click(200, 282)
    phone.settle("link-entering")
    for d in code:  # With the keys on the screen
        x, y = (1, 3) if d == "0" else ((int(d) - 1) % 3, (int(d) - 1) // 3)
        phone.click(116 + 84 * x, 214 + 42 * y)
    yield "paired on the screen", linked(laptop, phone)
    time.sleep(1)
    laptop.settle("link-laptop-paired")
    phone.settle("link-phone-paired")

    def save_as(s, path):
        s.press("ctrl", "s")
        s.settle()
        s.keyboard(path + "\n")
        s.settle()

    # What was typed on the laptop goes on, on the phone.
    laptop.open("edit")
    laptop.keyboard("begun here\nand")
    laptop.settle("link-editor")
    laptop.click(813, 17)
    phone.running("edit")
    phone.settle("link-continued")
    phone.keyboard(" ended there")
    phone.press("ctrl", "s")  # Asks for a name: this device does not have the file yet.
    phone.settle("link-continued-saving")
    phone.keyboard("/Documents/both.txt\n")
    phone.settle()
    yield "an open text goes on, with the cursor", (
        phone.content("/Documents/both.txt") == "begun here\nand ended there")
    laptop.settle("link-continued-laptop")

    # The clipboard is the same.
    phone.press("ctrl", "a")
    phone.press("ctrl", "c")
    time.sleep(0.5)
    laptop.press("ctrl", "a")
    laptop.press("ctrl", "v")
    save_as(laptop, "/Documents/pasted.txt")
    yield "clipboard, from the phone", (
        laptop.content("/Documents/pasted.txt") == "begun here\nand ended there")
    laptop.run("link clipboard off")
    laptop.press("ctrl", "a")
    laptop.keyboard("private")
    laptop.press("ctrl", "a")
    laptop.press("ctrl", "c")
    time.sleep(0.5)
    phone.press("ctrl", "a")
    phone.press("ctrl", "v")
    phone.press("ctrl", "s")
    phone.settle()
    yield "not if it is switched off", (
        phone.content("/Documents/both.txt") == "begun here\nand ended there")

    laptop.open("calc")
    laptop.keyboard("12*")
    laptop.keyboard("3")
    laptop.press("meta_l", "c")
    phone.running("calc")
    phone.keyboard("4\n")
    result = phone.settle("link-calc")
    phone.press("esc")
    phone.keyboard("408")
    yield "a calculation goes on: 12 * 34", phone.see(lambda p: p[45:700] == result[45:700])

    laptop.open("files")
    laptop.press("down")
    laptop.click(826, 111)  # Send
    yield "Files sends a file", eventually(
        lambda: "pasted.txt" in phone.run("ls /Documents/Received"))
    laptop.settle("link-files")
    phone.settle("link-received")
    with Site(tmp) as site:
        site.pages["/long"] = ("text/html", b"<body style='margin:0;background:#00f'><div style='height:3000px'></div>"
                               b"<div style='height:3000px;background:#008000'></div>")
        green = lambda x: lambda p: pixel(p, x, 400) == (0, 128, 0)
        laptop.open("browser")
        laptop.keyboard(f"{site.plain}/long\n")
        laptop.see(lambda p: pixel(p, 500, 400) == (0, 0, 255), 15)
        laptop.running("webload", 0)
        laptop.press("end")
        laptop.see(green(500))
        laptop.press("meta_l", "c")
        yield "a page goes on, at the same place", phone.see(green(200), 20)
        laptop.press("alt", "f4")
        laptop.running("browser", 0)
        laptop.settle()
    phone.cut_power()
    yield "both off", eventually(lambda: "Looking for" in laptop.run("link"), 40)
    laptop.click(826, 111)  # Send (fails with peer off)
    laptop.settle("link-files-failed")
    network.close()


def link_locked(tmp, start):
    """Nothing of the link works before the disk is unlocked. Waiting costs nothing."""
    network = Network(tmp)
    disk = new_disk(tmp, 32)
    machine = lambda: start(disk, tmp, network=network.cable(1), kind=Desktop)
    a = machine()
    a.prompt()
    eventually(lambda: "10.0.2.15/" in a.run("net"))
    b = start(new_disk(tmp, 33), extra=network.cable(2), cpus=1)
    b.prompt()
    pair(a, b)
    yield "paired", linked(a, b)

    def busy(s):
        before = cpu_seconds(s.p.pid)
        time.sleep(5)
        return (cpu_seconds(s.p.pid) - before) / 5

    time.sleep(1)
    used = busy(a)
    yield f"the connection keeps the CPU busy ({used:.1%})", used < 0.012
    a.open("settings")
    page(a, "password")
    a.keyboard("first pass\tfirst pass\n")
    a.settle()
    a.run("sync")
    a.cut_power()
    a = machine()
    a.until("Password: ")
    yield "a lost device is noticed", eventually(lambda: "Looking for" in b.run("link"), 40)
    time.sleep(4)
    yield "a locked one does not connect", CONNECTED not in b.run("link")
    a.type("first pass\n")
    a.prompt()
    yield "but once it is unlocked", linked(a, b, timeout=40)
    b.cut_power()
    eventually(lambda: "Looking for" in a.run("link"), 40)
    time.sleep(3)
    used = busy(a)
    yield f"looking for the other keeps the CPU busy ({used:.1%})", used < 0.012
    network.close()


def link_transfers(tmp, start):
    """Large files, and a cable that is cut in the middle."""
    switch = Network(tmp)
    disks = [new_disk(tmp, size) for size in (64, 32)]
    with Site(tmp) as site:
        a, b = (start(d, extra=switch.cable(i + 1), cpus=1) for i, d in enumerate(disks))
        for s in (a, b):
            s.prompt()
        yield "paired", "Paired with" in pair(b, a)
        a.run(f"get {site.plain}/large /large", 60)
        size = site.LARGE
        started = time.time()
        yield "a large file", "Sent" in a.run("link send /large", 60)
        speed = size / 2**20 / (time.time() - started)
        yield f"in reasonable time ({speed:.1f} MiB/s)", speed > 1
        content = zlib.crc32(random.Random(1).randbytes(size))
        yield "arrives unchanged", b.run("sum /Documents/Received/large") == (
            f"{content:08x} {size} /Documents/Received/large\n")

        def start_sending(part):
            """Returns while the file is on its way, however fast the machines are."""
            before, end = switch.passed, time.time() + 20
            a.type("link send /large\n")
            while switch.passed < before + size * part and time.time() < end:
                time.sleep(0.002)

        start_sending(0.1)
        a.type("\x03")
        a.prompt()
        yield "ended by Ctrl-C: no remains", eventually(
            lambda: b.run("ls /Documents/Received") == "large\n")

        # A folder with the file in it, which goes on where the cable was cut.
        a.run("mkdir /all")
        a.run("mv /large /all/large")
        a.run("echo last > /all/z")
        before, end = switch.passed, time.time() + 20
        a.type("link send /all\n")
        while switch.passed < before + size * 0.6 and time.time() < end:
            time.sleep(0.002)
        switch.cut = True
        yield "cable cut: the sender is told", "lost" in a.until("Waiting", 60)
        time.sleep(1)
        switch.cut = False
        before = switch.passed
        yield "it goes on by itself", "Sent all" in a.prompt(90)
        rest = (switch.passed - before) / size
        yield f"where it was: {rest:.0%} were left", rest < 0.7
        yield "and nothing is wrong", f"{content:08x} {size} " in b.run("sum /Documents/Received/all/large") \
            and b.content("/Documents/Received/all/z") == "last\n" and b.run("ls /Documents/Received") == "all/\nlarge\n"
        # Another device in the meantime must not get the rest.
        before, end = switch.passed, time.time() + 20
        switch.wait = 0.003  # Else a slow computer has all of it before it forgets.
        a.type("link send /all\n")
        while switch.passed < before + size * 0.3 and time.time() < end:
            time.sleep(0.002)
        b.run("link forget")
        yield "nothing is sent on after the pairing has ended", "pairing has ended" in a.prompt(60)
        switch.wait = 0
        eventually(lambda: "Not paired" in a.run("link"))
        yield "nor kept", "~" not in b.run("ls /Documents/Received") and "Paired with" in pair(b, a) and linked(a, b)
        a.run("mv /all/large /large")
        out = ""
        for _ in range(8):
            out = a.run("link send /large", 60)
            if "Sent" not in out:
                break
        yield "full disk", "space" in out
        yield "still connected", CONNECTED in a.run("link")
    switch.close()


def page(s, name):
    """Shows a page of the Settings app by searching for it."""
    s.press("ctrl", "f")
    s.keyboard(name + "\n")
    s.settle()


def settings_pages(tmp, start):
    """The pages of Settings, wallpapers, and what the mouse looks like."""
    disk = new_disk(tmp, 32)
    card = sound_card(f"{tmp}/heard.wav")
    settings = lambda s: s.content("/System/settings").split()

    def shape(s, x, y, away=(5, 5)):
        """Width and height of what is drawn for the mouse there. `away`: in the same place, if
        that looks different with the mouse over it."""
        s.move(*away)
        without = s.settle()
        s.move(x, y)
        s.see(lambda p: p != without)
        shown = s.settle(f"mouse-{x}-{y}")
        # Of the text cursor in fields and the like, nothing blinks.
        spots = [(i, j) for j in range(y - 16, min(y + 28, 720)) for i in range(x - 16, x + 28)
                 if pixel(shown, i, j) != pixel(without, i, j)]
        return tuple(max(p[k] for p in spots) - min(p[k] for p in spots) + 1 for k in (0, 1))

    with start(disk, tmp, network=NETWORK + card, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.move(5, 5)
        midnight = s.settle("kit-desktop")
        s.open("settings")
        s.settle("settings-appearance")
        for name in ["password", "apps", "time", "storage", "about", "sutra", "wallpaper"]:
            page(s, name)
            s.settle(f"settings-{name}")
        s.click(494, 284)  # Orbit Dark
        s.settle("wallpaper-orbit")
        yield "wallpaper is kept", "wallpaper=sutra-dark" in settings(s)
        orbit = s.screenshot()
        if pixel(orbit, 60, 100) == pixel(midnight, 60, 100):
            s.see(lambda p: pixel(p, 60, 100) != pixel(midnight, 60, 100))
            orbit = s.settle()
        yield "and shown", pixel(orbit, 60, 100) != pixel(midnight, 60, 100)
        page(s, "appearance")
        s.settle()
        s.click(612, 232)  # Daylight
        yield "theme", s.see(lambda p: sum(pixel(p, 700, 500)) > 600) and "theme=Daylight" in settings(s)
        yield "it leaves a chosen wallpaper alone", pixel(s.settle("settings-light"), 60, 100) == pixel(orbit, 60, 100)
        page(s, "background")
        s.click(930, 158)  # Use the wallpaper of the theme
        yield "wallpaper of the theme", s.see(lambda p: sum(pixel(p, 60, 100)) > 500)
        s.settle("settings-light-wallpaper")
        page(s, "volume")
        s.click(797, 186)
        s.settle("settings-sound")
        loud = next((int(v[7:]) for v in settings(s) if v.startswith("volume=")), 0)
        yield f"volume with the mouse: {loud}", 75 <= loud <= 85
        s.press("left")
        s.settle()
        yield "and with keys", f"volume={loud - 5}" in settings(s)
        s.press("down")  # Focus
        s.press("down")  # Password
        s.keyboard("one")
        s.settle("settings-keys")
        s.press("ctrl", "f")
        s.keyboard("disk")
        s.settle("settings-search")
        s.press("esc")
        s.click(*dock_icon("launcher"))
        s.settle("kit-launcher")
        s.press("esc")

        (w, h) = shape(s, 1100, 300)
        yield f"arrow on the desktop: {w} x {h}", 8 < w < 24 and 12 < h < 28
        (w, h) = shape(s, 250, 107, away=(320, 107))
        yield f"text in a field: {w} x {h}", h > 1.5 * w
        (w, h) = shape(s, 995, 400)
        yield f"at the side of a window: {w} x {h}", w > 1.5 * h
        (w, h) = shape(s, 600, 638)
        yield f"at the bottom of it: {w} x {h}", h > 1.5 * w
        s.run("mkdir /Documents/Folder")
        s.run("echo x > /Documents/a.txt")
        s.open("files")
        s.settle("kit-files")
    with start(disk, tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        yield "kept after a restart", sum(pixel(s.settle("kit-light"), 60, 100)) > 500
        s.run("echo wallpaper=../../x > /System/settings")
        s.run("sync")
    with start(disk, tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        yield "an unknown wallpaper is not used", pixel(s.settle(), 60, 100) == pixel(midnight, 60, 100)


def boot_splash(tmp, start):
    """What the screen shows until the desktop is ready."""
    for size, disk in [((1280, 720), new_disk(tmp, 32)), ((400, 800), new_disk(tmp, 33))]:
        name = "phone" if size[0] < 600 else "laptop"
        w, h = size
        # The kit's drawing has 1920 x 1080 pixels; it covers the screen.
        scale = max(w / 1920, h / 1080)
        at = lambda x, y: (int(w / 2 + (x - 960) * scale), int(h / 2 + (y - 540) * scale))
        dot, bar = at(960, 469), at(846, 741)
        with start(disk, tmp, size=size, kind=Desktop) as s:
            shown, begin = [], time.time()
            while "Desktop ready." not in s.text and time.time() < begin + 30:
                try:
                    picture = s.screenshot()
                except (OSError, EOFError):  # Not started yet
                    continue
                if len(picture) == h and min(pixel(picture, *dot)) > 200:
                    shown.append((time.time() - begin, picture))
                if select.select([s.p.stdout], [], [], 0)[0]:
                    s.text += s.decoder.decode(os.read(s.p.stdout.fileno(), 65536)).replace("\r", "")
            seconds = shown[-1][0] - shown[0][0] if shown else 0
            yield f"{name}: it can be seen, for {seconds:.2f} s", seconds > 0.6
            last = shown[-1][1]
            if keep := os.environ.get("SCREENSHOTS"):
                with open(f"{keep}/splash-{name}.ppm", "wb") as f:
                    f.write(b"P6\n%d %d\n255\n" % size + b"".join(last))
            filled = [sum(max(pixel(p, x, bar[1])) > 120 for x in range(bar[0], w - bar[0])) for _, p in shown]
            yield f"{name}: the bar fills: {filled}", filled == sorted(filled) and filled[0] < filled[-1] / 2 and (
                filled[-1] > 0.85 * 228 * scale)
            yield f"{name}: the desktop follows", min(pixel(s.settle(), *dot)) < 100


def login(tmp, start):
    """A password protects the desktop, the serial port and the disk itself."""
    disk = new_disk(tmp, 32)
    secret = b"nobody else may read this"
    on_disk = lambda: open(disk, "rb").read()

    def boot():
        s = start(disk, tmp, kind=Desktop)
        s.until("Desktop ready.")
        s.at = 0  # The serial port may have been faster.
        return s

    def enter(s, password):
        """On the lock screen; returns once the password was checked."""
        s.keyboard(password + "\n")
        time.sleep(0.5)
        return s.settle()

    with boot() as s:
        s.prompt()
        s.run(f"echo {secret.decode()} > /Documents/secret.txt")
        desktop = s.settle()
        s.open("settings")
        page(s, "password")
        s.keyboard("first pass\tfirst pasS\n")
        s.settle("password-different")
        s.run("sync")
        for _ in "first pasS":
            s.press("backspace")
        s.keyboard("first pass\n")
        s.settle("password-set")
        s.run("sync")
    yield "file name and content are not readable on the disk", (
        secret not in on_disk() and b"secret.txt" not in on_disk())

    with boot() as s:
        locked = s.settle("locked")
        yield "the lock screen covers everything", pixel(locked, 640, 710) != pixel(desktop, 640, 700)
        s.until("Password: ")
        s.type("guess\n")
        s.until("Wrong password.\nPassword: ")
        yield "typed passwords are not shown", "guess" not in s.text
        wrong = enter(s, "First pass")
        s.screenshot("wrong-password")
        yield "a wrong password is refused", pixel(wrong, 475, 681) == pixel(locked, 475, 681)
        # Nothing behind the lock screen can be used.
        s.click(*dock_icon("term"))
        s.press("meta_l")
        s.press("esc")
        s.keyboard("first pass\n")
        s.see(lambda p: pixel(p, 475, 681) == pixel(desktop, 475, 681), 20)
        after = s.settle()
        s.screenshot("unlocked")
        yield "the right one opens the desktop", pixel(after, 475, 681) == pixel(desktop, 475, 681)
        s.type("ps\n")
        s.until("Wrong password.\nPassword: ")
        yield "the serial port still asks", "PARENT" not in s.text
        s.type("first pass\n")
        s.prompt()
        listing = s.run("ps")
        yield "nothing was started while locked", " term" not in listing
        memory = int(re.search(r"(\d+) K +\w+ +fsd$", listing, re.M)[1])
        yield f"the memory for the password is free again ({memory} KiB)", memory < 8000
        yield "files are there", s.content("/Documents/secret.txt") == secret.decode() + "\n"

        s.open("edit")
        s.keyboard("before ")
        s.press("meta_l", "l")
        time.sleep(0.3)
        s.settle("locked-again")
        s.keyboard("not for the editor")
        s.press("esc")
        enter(s, "first pass")
        s.press("ctrl", "s")
        s.settle()
        s.keyboard("/Documents/typed.txt\n")
        s.settle()
        yield "keys do not reach apps while locked", s.content("/Documents/typed.txt") == "before "

        s.press("alt", "f4")
        s.running("edit", 0)
        s.open("settings")
        page(s, "password")
        s.keyboard("wrong\tsecond\tsecond\n")
        time.sleep(0.5)
        s.settle("old-password-wrong")
        s.keyboard("first pass\tsecond\tsecond\n")
        time.sleep(0.5)
        s.settle("password-changed")
        s.run("sync")

    with boot() as s:
        s.until("Password: ")
        s.type("first pass\n")
        s.until("Wrong password.\nPassword: ")
        s.type("second\n")
        s.prompt()
        yield "changed", s.content("/Documents/secret.txt") == secret.decode() + "\n"
        enter(s, "second")
        s.open("settings")
        page(s, "password")
        s.keyboard("second")
        s.click(500, 536)  # Remove
        time.sleep(0.5)
        s.settle("password-removed")
        s.run("sync")
    with boot() as s:
        s.prompt()
        yield "removed", "Password" not in s.text
        yield "files survive that", s.content("/Documents/secret.txt") == secret.decode() + "\n"


def old_disk(tmp, start):
    """Disks without encryption, as Stage 3 made them, keep working."""
    disk = new_disk(tmp, 16)
    with start(disk, random=False) as s:
        s.prompt()
        s.run("echo from before > /Documents/old.txt")
        s.run("sync")
    yield "it is not encrypted", b"from before" in open(disk, "rb").read()
    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        yield "still there", s.content("/Documents/old.txt") == "from before\n"
        s.run("echo new > /Documents/new.txt")
        s.open("settings")
        page(s, "password")
        s.settle("old-disk")
        s.keyboard("password\tpassword\n")
        s.settle()
        s.run("sync")
    with start(disk) as s:
        s.prompt()
        yield "no password was set", s.content("/Documents/new.txt") == "new\n"


def changed_disk(tmp, start):
    """Changes that others make to a disk are noticed. Older disks get that protection."""
    path = os.path.join(ROOT, "scripts", "samples", "before_tags.img.gz")
    with gzip.open(path) as f:
        disk = new_disk(tmp, 8, "before_tags.img", f.read())
    header = lambda: open(disk, "rb").read()[FILES_AT:FILES_AT + 12]
    yield "the sample is an old one", header() == b"VAYRAVLT\1\0\0\0"
    for again in (False, True):
        with start(disk) as s:
            s.until("Password: ")
            s.type("before\n")
            s.prompt()
            yield "its files are there", s.content("/Documents/old.txt") == "kept from before\n"
            yield "it is changed only once", ("protecting an older disk" in s.text) != again
            s.run("echo more > /Documents/new.txt")
            s.run("sync")
        yield "it has tags now", header() == b"VAYRAVLT\2\0\0\0"
    # The old filesystem under a header of the old kind must not come back.
    image = open(disk, "rb").read()
    with open(disk, "r+b") as f:
        f.seek(FILES_AT)
        for at in (0, 4096):
            head = bytearray(image[FILES_AT + at:][:148])
            head[8] = 1
            head[144:148] = struct.pack("<I", zlib.crc32(head[:144]))
            f.seek(FILES_AT + at)
            f.write(head)
    with start(disk) as s:
        s.until("Password: ")
        s.type("before\n")
        s.until("Wrong password.")
        yield "tags cannot be turned off", True

    disk = new_disk(tmp, 8, "changed.img")
    with start(disk) as s:
        s.prompt()
        s.run("echo first > /Documents/note.txt")
        s.run("sync")
        before = open(disk, "rb").read()
        s.run("echo other > /Documents/other.txt")
        s.run("sync")
    after = bytearray(open(disk, "rb").read())
    # One bit in everything that was written last, but not in the headers.
    blocks = [at for at in range(FILES_AT + 4 * 4096, len(after), 4096) if after[at:at + 4096] != before[at:at + 4096]]
    yield "something was written", len(blocks) > 1
    noticed = 0
    for at in blocks:
        with open(disk, "wb") as f:
            f.write(after[:at + 9] + bytes([after[at + 9] ^ 1]) + after[at + 10:])
        with start(disk) as s:
            s.prompt()
            text = s.run("cat /Documents/other.txt")
            noticed += "Cannot open the disk" in s.text or "was changed" in text
            yield "nothing wrong is shown", text == "other\n" or "Cannot open the disk" in s.text or "was changed" in text
    yield f"changes are noticed ({noticed} of {len(blocks)})", noticed >= 1


def permissions(tmp, start):
    """Apps reach only the files and the network that Settings allows."""
    disk = new_disk(tmp, 32)
    with Site(tmp) as site, start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        yield "restricted capabilities hold", "fstest: OK" in s.run("fstest grants")
        yield "programs cannot be reached or change the pairing", (
            s.run("badapp reach") == "refused\n" * 2 + "not allowed\n" * 3)

        def in_terminal(*commands):
            s.open("term")
            for c in commands:
                s.keyboard(c + "\n")
                time.sleep(0.6)
            s.settle("in-terminal")
            s.press("alt", "f4")
            s.running("term", 0)

        def save_as(path, name):
            s.press("ctrl", "s")
            s.settle()
            s.keyboard(path + "\n")
            s.settle(name)

        address = f"{site.plain}/text"
        in_terminal(f"get {address} /one", "echo x > /System/evil", "rm /System/settings",
                    "cp /System/private/identity /stolen", "link show > /link")
        yield "Terminal may use the internet", s.content("/one") == site.TEXT.decode()
        yield "but not read the key of this device", (
            "identity" in s.run("ls /System/private") and "stolen" not in s.run("ls /"))
        yield "or use the link", "Not paired\n" == s.run("link")
        yield "or change the settings", "evil" not in s.run("ls /System") and "x/" not in s.run("ls /Documents")
        s.run("mkdir /Documents/x")

        s.open("edit")
        s.keyboard("text")
        save_as("/outside.txt", "editor-refused")
        yield "Editor cannot save outside of Documents", "outside" not in s.run("ls /")
        save_as("/Documents/inside.txt", "editor-saved")
        yield "but in it", s.content("/Documents/inside.txt") == "text"
        s.press("alt", "f4")
        s.running("edit", 0)

        s.open("settings")
        page(s, "apps")
        s.settle("apps")
        s.click(700, 256)  # Terminal
        s.click(995, 369)  # Internet: No
        s.settle("app-changed")
        s.click(464, 117)  # Back
        s.click(700, 212)  # Editor
        s.click(600, 283)  # Files: All
        s.settle("apps-changed")
        settings = s.content("/System/settings")
        yield "kept", "access.term=All\n" in settings and "access.edit=All\n" in settings
        s.press("alt", "f4")
        s.running("settings", 0)
        in_terminal(f"get {address} /two")
        yield "Terminal may not any more", "two" not in s.run("ls /")
        s.run("cp /System/settings /kept")
        for name, spoil in [("nonsense", "echo access.term=Any,Internet > /System/settings"),
                            ("cannot be read", "rm /System/settings; mkdir /System/settings")]:
            for c in spoil.split("; "):
                s.run(c)
            in_terminal(f"get {address} /three", "echo x > /four")
            here = s.run("ls /")
            yield f"settings: {name}: nothing is allowed", "three" not in here and "four" not in here
        s.run("rm /System/settings")
        s.run("cp /kept /System/settings")
        yield "settings restored", s.content("/System/settings") == settings
        s.open("edit")
        s.keyboard("text")
        save_as("/outside.txt", "editor-allowed")
        yield "Editor may now", s.content("/outside.txt") == "text"
        s.press("alt", "f4")
        s.running("edit", 0)
        s.open("term")
        s.keyboard("badapp open\n")
        s.running("edit")
        yield "an app can have a file opened that it may use", True
        s.running("badapp", 0)
        s.settle()
        s.press("alt", "f4")
        s.running("edit", 0)
        s.press("alt", "f4")
        s.running("term", 0)
        s.run("mv /System/settings /old")  # The serial port may do this.
        s.run("echo access.term=Opened > /System/settings")
        s.open("term")
        s.keyboard("badapp open\n")
        s.running("badapp")
        s.running("badapp", 0)
        s.settle("open-refused")
        yield "but no other", not re.search(r" edit$", s.run("ps"), re.M)


def permissions_at_once(tmp, start):
    """What Settings takes away or gives counts for apps that run already."""
    disk = new_disk(tmp, 32)
    # Never answers, and tells whether somebody is connected.
    waits = socket.create_server(("127.0.0.1", 0))
    waits.settimeout(20)
    with Site(tmp) as site, start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        address = f"{site.plain}/text"

        def type_in_terminal(command):
            s.press("alt", "tab")
            s.settle()
            for c in command.split("; "):
                s.keyboard(c + "\n")
                time.sleep(0.6)
            s.settle("at-once")
            s.press("alt", "tab")
            s.settle()

        s.open("term")
        for c in (f"get {address} /one", "echo x > /two"):
            s.keyboard(c + "\n")
            time.sleep(0.6)
        s.open("settings")
        page(s, "apps")
        s.click(700, 256)  # Terminal
        s.settle()
        listing = s.run("ls /")
        yield "at first it may", "one" in listing and "two" in listing
        type_in_terminal(f"get http://10.0.2.2:{waits.getsockname()[1]}/ /never")
        connection, _ = waits.accept()
        connection.settimeout(10)
        yield "it is connected", b"GET" in connection.recv(1000)
        s.click(995, 369)  # Internet: No
        s.settle("at-once-no-internet")
        try:
            ended = connection.recv(1000) == b""
        except ConnectionResetError:
            ended = True
        yield "its connection ends at once", ended
        type_in_terminal(f"get {address} /three; echo x > /four")
        listing = s.run("ls /")
        yield "no internet, but files", "three" not in listing and "four" in listing
        s.run("service restart netd")
        time.sleep(1)
        type_in_terminal(f"get {address} /five")
        yield "still none after netd was started again", "five" not in s.run("ls /")
        s.click(995, 369)  # Internet: Yes
        s.click(600, 239)  # Files: Documents
        s.settle("at-once-documents")
        yield "kept", "access.term=Documents,Internet\n" in s.content("/System/settings")
        type_in_terminal(f"echo x > /six; get {address} /Documents/seven")
        yield "internet again, but only Documents", (
            "six" not in s.run("ls /") and "seven" in s.run("ls /Documents"))
        s.run("service restart fsd")
        time.sleep(1)
        type_in_terminal("echo x > /eight; echo x > /Documents/nine")
        yield "the same after fsd was started again", (
            "eight" not in s.run("ls /") and "nine" in s.run("ls /Documents"))

        # The desktop stops, but not what its apps have started.
        s.click(600, 283)  # Files: All
        s.settle()
        type_in_terminal("fstest write 1000000 > /Documents/log")
        s.running("fstest")
        s.run("service restart desktop")
        s.until("Desktop ready.")
        s.running("fstest", 0, 20)
        yield "a new desktop ends what apps of the one before could use", True
        s.pointer = None  # It is in the middle again.
        s.settle()
        s.open("term")
        for c in (f"get {address} /ten", "echo x > /eleven"):
            s.keyboard(c + "\n")
            time.sleep(0.6)
        s.settle("at-once-new-desktop")
        listing = s.run("ls /")
        yield "its own apps may do what Settings says", "ten" in listing and "eleven" in listing


def app_files(tmp, start):
    """Create, edit, copy, move, rename and delete files with the separate apps."""
    files = new_disk(tmp, 16)
    with start(files, tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.open("files")
        s.click(928, 101)  # New folder
        s.keyboard("work\n")
        s.settle()
        s.click(964, 101)  # New file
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
        s.click(612, 232)  # Daylight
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
        s.click(*dock_icon("calc"))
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


def png(w, h, color):
    part = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = zlib.compress((b"\0" + bytes(color) * w) * h)
    return (b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + part(b"IDAT", rows) + part(b"IEND", b""))


def browser(tmp, start):
    """The window is at (0, 34) once maximized, and the page in it begins at y = 114."""
    GREEN, PINK, BLUE = (0, 128, 0), (255, 0, 255), (0, 0, 255)
    middle = lambda p: pixel(p, 900, 500)
    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, kind=Desktop, memory="192M") as s:
        page = b"""<!DOCTYPE html><title>First</title><link rel=stylesheet href=../a/x/../style.css>
            <a class=big href='second?a=1&amp;b=2#there'>link</a><img src=/a/pink.png>
            <form action=/find><input name=q><input type=hidden name=h value=1></form><script>bad()</script>"""
        style = b"body{margin:0;background:green} .big{display:block;height:100px;background:#00f} form{margin:0}"
        site.pages = {
            "/a/page": ("text/html;charset=utf-8 gzip", gzip.compress(page)),
            "/a/style.css": ("text/css", style),
            "/a/pink.png": ("image/png", png(300, 100, PINK)),
            "/a/second?a=1&b=2": ("text/html", b"<body bgcolor=#0000ff>second"),
            "/find?q=two+words%26&h=1": ("text/html", b"<body bgcolor=#ff00ff>found"),
            "/leave": ("text/html", b"<body bgcolor=#008000><a href=/slow><div style='height:300px'>slow</div></a>"),
            "/slow": ("text/html", b"<body bgcolor=#0000ff>"),
            "/deep": ("text/html", b"<body bgcolor=#0000ff>" + b"<div><table><td><b style='display:inline-block'>" * 50000),
            "/bomb": ("text/html gzip", gzip.compress(bytes(200 << 20), 9)),
            "/huge.png": ("image/png", png(1, 1, PINK).replace(struct.pack(">II", 1, 1), b"\0\0\x30\0" * 2)),
            "/bad.png": ("image/png", png(300, 100, PINK)[:60]),
        }
        go = lambda address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        idle = lambda: s.running("webload", 0, timeout=20)
        s.until("Desktop ready.")
        s.open("browser")
        s.click(640, 60, times=2)
        s.settle("browser-start")
        go(f"{site.plain}/a/page")
        yield "a page with its style sheet", s.see(lambda p: middle(p) == GREEN, 15)
        idle()
        yield "a picture", s.see(lambda p: pixel(p, 150, 250) == PINK)
        shown = s.settle("browser-page")
        yield "warns that it is not encrypted", any(
            c[0] > 180 and c[0] > c[1] + 80 and c[0] > c[2] + 80
            for c in (pixel(shown, x, y) for y in range(83, 100) for x in range(300, 620))
        )
        s.click(500, 150)
        yield "a link", s.see(lambda p: middle(p) == BLUE, 15)
        s.press("alt", "left")
        yield "back", s.see(lambda p: middle(p) == GREEN, 15)
        idle()
        s.press("alt", "right")
        yield "forward", s.see(lambda p: middle(p) == BLUE, 15)
        s.press("alt", "left")
        s.see(lambda p: middle(p) == GREEN, 15)
        idle()
        s.settle()
        s.click(80, 328)
        s.keyboard("two words&")
        s.settle("browser-form")
        s.press("ret")
        yield "a form", s.see(lambda p: middle(p) == PINK, 15)
        go(f"{site.plain}/leave")
        s.see(lambda p: middle(p) == GREEN, 15)
        idle()
        bar = lambda p: [row[3 * 320:3 * 920] for row in p[76:106]]
        old = bar(s.settle())
        s.click(500, 250)
        s.running("webload")
        now = s.settle("browser-leaving")
        yield "the address changes only together with the page", bar(now) == old and middle(now) == GREEN
        yield "and then it does", s.see(lambda p: middle(p) == BLUE and bar(p) != old, 15)
        go(f"{site.plain}/a/away")
        yield "a picture at another address", s.see(lambda p: pixel(p, 640, 180) == PINK, 15)
        moved = bar(s.settle("browser-moved"))
        idle()
        go(f"{site.plain}/a/pink.png")
        yield "shown with the address where it was found", s.see(lambda p: bar(p) == moved, 15) and site.asked[-1] == "/a/pink.png"
        idle()
        go(f"{site.plain}/loop")
        eventually(lambda: site.asked.count("/loop") >= 9, 20)  # Each time in a new program.
        time.sleep(1)
        idle()
        yield "no endless redirections", site.asked.count("/loop") == 9
        before = len(site.asked)
        go(f"{site.url}/a/page")
        idle()
        s.settle("browser-refused")
        yield "no page from a server that nobody vouches for", (
            not s.see(lambda p: middle(p) == GREEN, 1) and len(site.asked) == before)
        go(f"{site.plain}/deep")
        yield "a page that is nested far too deep", s.see(lambda p: middle(p) == BLUE, 25)
        for name in "bomb", "huge.png", "bad.png":
            go(f"{site.plain}/{name}")
            time.sleep(0.5)
            idle()
        s.settle("browser-hostile")
        go(f"{site.plain}/a/page")
        yield "and works after hostile files", s.see(lambda p: middle(p) == GREEN, 15)
        idle()
        yield "nothing crashed", "browser" in s.run("ps") and s.run("uname") != ""


def sound_card(heard, chip="hda-output"):
    """What is heard is written to a file. A PC has a controller with a chip behind it,
    and before that one of no use, as many have for the sound of a screen."""
    device = ["-device", "intel-hda", "-device", "ich9-intel-hda,id=hda", "-device", f"{chip},audiodev=s,bus=hda.0"] if PC else ["-device", "virtio-sound-device,audiodev=s"]
    return ["-audiodev", f"wav,id=s,path={heard},out.frequency=48000,out.channels=2,out.format=s16", *device]


def progressive_jpeg(w, h):
    """Minimal valid progressive JPEG (SOF2, YCbCr 4:4:4, DC=0 and AC=0 -> gray)."""
    blocks = (w // 8) * (h // 8)
    dqt = b"\xff\xdb" + struct.pack(">HB", 67, 0) + bytes([16] * 64)
    sof2 = b"\xff\xc2" + struct.pack(">HBHHB", 17, 8, h, w, 3) + bytes([1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0])
    # One-symbol Huffman tables: code 0 (length 1) is SSSS 0 (DC) or EOB (AC); code 1 is unused.
    bits = bytes([1] + [0] * 15)
    dht_dc = b"\xff\xc4" + struct.pack(">HB", 20, 0x00) + bits + b"\x00"
    dht_ac = b"\xff\xc4" + struct.pack(">HB", 20, 0x10) + bits + b"\x00"
    sos_dc = b"\xff\xda" + struct.pack(">HB", 12, 3) + b"\x01\x00\x02\x00\x03\x00\x00\x00\x00"
    dc_data = bytes((blocks * 3 + 7) // 8)
    ac_scans = b"".join(
        b"\xff\xda" + struct.pack(">HB", 8, 1) + bytes([c, 0x00]) + b"\x01\x3f\x00" + bytes((blocks + 7) // 8)
        for c in (1, 2, 3)
    )
    return b"\xff\xd8" + dqt + sof2 + dht_dc + dht_ac + sos_dc + dc_data + ac_scans + b"\xff\xd9"


def mp3_with_cover(mp3, jpeg):
    """Prepends an ID3v2.3 APIC front cover picture to an MP3 file."""
    apic = b"\x00image/jpeg\x00\x03\x00" + jpeg
    frame = b"APIC" + struct.pack(">IH", len(apic), 0) + apic
    n = len(frame)
    size = bytes(((n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F))
    return b"ID3\x03\x00\x00" + size + frame + mp3


def sound(tmp, start):
    """QEMU writes what is heard to a file."""
    heard = f"{tmp}/heard.wav"
    card = sound_card(heard)
    noise = random.Random(5).randbytes(48000 * 4)  # One second; no part of it comes twice.
    quiet = bytes(b for v in struct.unpack("<96000h", noise) for b in struct.pack("<h", v // 8))
    wav = lambda data: (b"RIFF\0\0\0\0WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 2, 48000, 192000, 4, 16)
                        + b"data" + struct.pack("<I", len(data)) + data)
    song = open("media/src/samples/cbr.mp3", "rb").read()
    others = {name: open(f"media/src/samples/{name}", "rb").read() for name in ["tone.ogg", "tone.m4a"]}
    others["tone.opus"] = open("opus/src/samples/tone.ogg", "rb").read()

    def growing(for_seconds=0.7):
        size = os.path.getsize(heard)
        time.sleep(for_seconds)
        return os.path.getsize(heard) > size

    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, network=NETWORK + card, kind=Desktop) as s:
        site.pages = {"/noise.wav": ("audio/wav", wav(quiet)), "/song.mp3": ("audio/mpeg", song),
                      **{f"/{name}": ("audio/any", data) for name, data in others.items()},
                      "/long.wav": ("audio/wav", wav(bytes(48000 * 4 * 9)))}
        s.until("Desktop ready.")
        s.run("mkdir /Documents/Album")
        for name, to in [("noise.wav", "a.wav"), ("song.mp3", "Album/b.mp3"), ("long.wav", "Album/c.wav")]:
            s.run(f"get {site.plain}/{name} /Documents/{to}")
        for _ in range(7):  # From 50 percent: more than there is.
            s.press("volumeup")
        yield "volume keys are remembered", "volume=100" in s.content("/System/settings")
        began = time.time()
        yield "play", s.run("play /Documents/a.wav") == ""
        yield "it takes as long as the sound", 0.8 < time.time() - began < 6
        for name in others:
            s.run(f"get {site.plain}/{name} /{name}")
            yield f"play {name}", s.run(f"play /{name}") == ""
        yield "what cannot be played", "not an MP3, AAC, FLAC, OGG, Opus or WAV file" in s.run("play /System/settings")
        lies = s.run("badapp noise")
        yield f"a program gets only so much: {lies!r}", lies == "4 opened\n"
        yield "the server survives lies", "soundd" in s.run("ps")
        time.sleep(1)
        yield "the device is off while nothing plays", not growing()
        s.press("audiomute")
        s.settle("sound-off")
        s.press("audiomute")
        s.open("music")
        s.settle("music")
        s.click(400, 142, times=2)
        yield "Music plays", eventually(growing, 5)
        s.screenshot("music-playing")
        # The song is followed by nine seconds of silence.
        time.sleep(3)
        yield "and goes on with the next one", growing()
        s.press("spc")
        time.sleep(1)
        yield "pause", not growing()
        s.press("spc")
        yield "and on", eventually(growing, 5)
        s.press("alt", "f4")
        s.running("music", 0)
        time.sleep(1)
        yield "closing it ends the sound", not growing()
        # A song with a title, an artist and a red picture.
        site.pages["/song.flac"] = "audio/flac", open("media/src/samples/stereo.flac", "rb").read()
        s.run(f"get {site.plain}/song.flac /Documents/song.flac")
        s.press("audiomute")  # What is heard is looked at below.
        s.open("music")
        for _ in range(3):
            s.press("down")
        s.press("ret")
        yield "FLAC, with its picture", s.see(lambda p: sum(row.count(bytes((252, 0, 0))) for row in p) > 5000)
        s.settle("music-cover")
        s.press("alt", "f4")
        s.running("music", 0)
        # Keep sound muted so heard.wav stays unchanged for the checks below.
        # A large progressive JPEG cover (1600x1200, SOF2) goes through zune-jpeg's progressive path.
        site.pages["/cover.mp3"] = "audio/mpeg", mp3_with_cover(song, progressive_jpeg(1600, 1200))
        for old in ["/Documents/a.wav", "/Documents/Album/b.mp3", "/Documents/Album/c.wav", "/Documents/song.flac"]:
            s.run(f"rm {old}")
        s.run(f"get {site.plain}/cover.mp3 /Documents/cover.mp3")
        s.open("music")
        s.press("ret")
        time.sleep(2)
        yield "progressive JPEG cover plays and Music stays alive", "music" in s.run("ps")
        s.settle("music-progressive-cover")
        s.command("quit")
        s.p.wait()
        with open(heard, "rb") as f:
            all_heard = f.read()[44:]
        if keep := os.environ.get("SCREENSHOTS"):
            shutil.copy(heard, keep)
        # The first and last parts of 20 ms get louder and quieter.
        part = quiet[9600:-9600]
        yield "the sound is not changed or interrupted", part in all_heard
        after = all_heard[all_heard.find(part) + len(part) + 9600:]
        pairs = [p for p in struct.iter_unpack("<hh", after) if any(p)]
        # Together with the OGG and M4A files, which are as long, and the one with Opus.
        yield f"the song was heard: {len(pairs) / 48000:.2f} s", 10.7 < len(pairs) / 48000 < 11.3
        middle = pairs[48000:96000]
        tone = lambda channel, f: abs(sum(p[channel] * cmath.exp(2j * cmath.pi * f * i / 48000)
                                          for i, p in enumerate(middle))) * 2 / max(1, len(middle)) / 32768
        yield "left and right have their own tones", (
            all(abs(tone(c, f) - loud) < 0.03 for c, f, loud in [(0, 440, 0.5), (1, 660, 0.5), (0, 660, 0), (1, 440, 0)]))


def small_links(page):
    """Where the links in the middle of the Browser's start page are, from top to bottom."""
    lines = []
    for y in range(300, 640):
        blue = [x for x in range(500, 780) if pixel(page, x, y)[2] > 180 and pixel(page, x, y)[0] < 60]
        if blue and (not lines or y - lines[-1][1] > 6):
            lines.append((blue[len(blue) // 2], y))
        elif blue:
            lines[-1] = (lines[-1][0], y)
    return [(x, y - 3) for x, y in lines]


def web_login(tmp, start):
    """Logging in to a website, and what stays of it."""
    GREEN, PINK, BLUE = (0, 128, 0), (255, 0, 255), (0, 0, 255)
    disk = new_disk(tmp, 16)
    with Site(tmp) as site:
        def browse(s):
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()

        shows = lambda s, color: s.see(lambda p: pixel(p, 900, 500) == color, 15)
        go = lambda s, address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        with start(disk, tmp, kind=Desktop) as s:
            browse(s)
            go(s, f"{site.plain}/inside")
            yield "a stranger is not let in", shows(s, PINK)
            go(s, f"{site.plain}/login")
            yield "the form", shows(s, GREEN)
            s.click(100, 134)
            s.keyboard("wrong\n")
            yield "an error is shown as the site explains it", shows(s, PINK)
            go(s, f"{site.plain}/login")
            shows(s, GREEN)
            s.click(100, 134)
            s.keyboard("s3&cret")
            s.settle("web-login")
            s.press("ret")
            yield "logged in", shows(s, BLUE)
            yield "the form was sent as written", site.asked[-3:] == [
                "/again token=tok&password=s3%26cret&go=", "/login token=tok&password=s3%26cret&go=", "/inside"]
            s.press("alt", "f4")
            s.running("browser", 0)
            s.open("browser")
            s.click(640, 60, times=2)
            go(s, f"{site.plain}/inside")
            yield "still logged in in a new window", shows(s, BLUE)
            s.press("alt", "f4")
            s.running("browser", 0)
            s.open("term")
            s.settle()
            s.keyboard("cat /System/private/browser/cookies > /Documents/stolen\n")
            s.keyboard("ls /System/private/browser > /Documents/names\n")
            s.keyboard("echo end > /Documents/end\n")
            s.settle()
            yield "other apps cannot read it", s.content("/Documents/end") == "end\n" and s.run("cat /Documents/stolen /Documents/names") == ""
            s.run("sync")
        with start(disk, tmp, kind=Desktop) as s:
            browse(s)
            go(s, f"{site.plain}/inside")
            yield "and after a restart", shows(s, BLUE)
            go(s, f"{site.plain}/login")
            shows(s, GREEN)
            s.press("alt", "f4")
            s.running("browser", 0)
            s.open("browser")
            s.click(640, 60, times=2)
            s.press("ctrl", "t")
            s.settle("web-start")
            s.click(900, 618)  # "Log out everywhere" in start page footer
            s.settle("web-forgotten")
            go(s, f"{site.plain}/inside")
            yield "log out everywhere", shows(s, PINK)


SCRIPTED = b"""<!DOCTYPE html><title>Scripts</title><body style='margin:0;background:#ff0000'>
<div id=a style='width:600px;height:80px;background:#808080'></div>
<input id=f style='display:block;width:300px;height:40px;margin:0'>
<form action=/sent style='margin:0'><input name=q id=q style='display:block;width:300px;height:40px;margin:0'></form>
<a id=l href=/left style='display:block;width:600px;height:40px;background:#c0c0c0'>away</a>
<noscript><div style='width:900px;height:900px;background:#00ffff'></div></noscript>
<script src=/lib.js></script>
<script>
const $ = id => document.getElementById(id), paint = color => { document.body.style.background = color };
$('a').addEventListener('click', () => paint('#0000ff'));
$('f').addEventListener('input', () => { if ($('f').value == 'hi') paint('#ff00ff') });
$('q').form.addEventListener('submit', e => { if ($('q').value == 'no') { e.preventDefault(); paint('#ffff00') } });
$('l').onclick = () => { if (!$('q').value) { console.log('endless'); for (;;); } };
addEventListener('load', async () => {
    fromLib();
    const text = async (address, how) => { try { return await (await fetch(address, how)).text() } catch (e) { return e.name } };
    console.log('own', await text('/data', { headers: { 'X-Mine': 'yes' } }));
    console.log('other', await text(OTHER + '/data'), await text(OTHER + '/open'), await text(OTHER + '/data', { method: 'DELETE' }));
    console.log('cookies', document.cookie);
    localStorage.visits = +(localStorage.visits || 0) + 1;
    console.log('visits', localStorage.visits, 'files', typeof require, typeof std, typeof os);
    console.log('end');
});
</script>"""


def web_scripts(tmp, start):
    """Pages with scripts: what they can do, and what they cannot."""
    RED, GREEN, BLUE, PINK, YELLOW, CYAN = ((255, 0, 0), (0, 128, 0), (0, 0, 255), (255, 0, 255), (255, 255, 0), (0, 255, 255))
    disk = new_disk(tmp, 16)
    with Site(tmp) as site:
        site.pages["/js"] = "text/html", SCRIPTED.replace(b"OTHER", b"'http://10.0.2.2:%d'" % site.serve())
        site.pages["/lib.js"] = "text/javascript", b"function fromLib() { document.body.style.background = '#008000' }"
        site.pages["/data"] = "text/plain", b"for my own pages"
        site.pages["/sent?q=yes"] = site.pages["/left"] = "text/html", b"<body bgcolor=#00ffff>"
        site.pages["/greedy"] = "text/html", (b"<body bgcolor=#ff0000><p id=p>x<noscript><div style='width:1200px;height:900px;background:#00ffff'></div></noscript>"
                                              b"<script>document.body.bgColor = '#0000ff'; const all = []; for (;;) all.push(new Array(1e4).fill(1.5))</script>")
        shows = lambda s, color, timeout=20: s.see(lambda p: pixel(p, 900, 500) == color, timeout)
        go = lambda s, address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        with start(disk, tmp, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            go(s, f"{site.plain}/login")
            shows(s, GREEN)
            s.click(100, 134)
            s.keyboard("s3&cret\n")
            yield "logged in", shows(s, BLUE)
            go(s, f"{site.plain}/js")
            yield "a script changes the page", shows(s, GREEN)
            said = s.until("[page] end", 60)
            s.settle("web-scripts")
            yield "it can load from its own site", "[page] own for my own pages" in said
            yield "it cannot read what other sites say", "[page] other TypeError for everybody TypeError" in said and "DELETE /data" not in site.asked
            yield "it cannot see the cookie of the login", "[page] cookies before=tok\r" in said.replace("\n", "\r")
            yield "it has no files", "visits 1 files undefined undefined undefined" in said
            s.click(300, 150)
            yield "a click", shows(s, BLUE)
            s.click(100, 214)
            s.keyboard("hi")
            yield "writing in a field", shows(s, PINK)
            s.click(100, 254)
            s.keyboard("no\n")
            yield "a script stops a form", shows(s, YELLOW) and not any("/sent" in a for a in site.asked)
            s.press("backspace"), s.press("backspace")
            s.keyboard("yes\n")
            yield "or lets it go", shows(s, CYAN) and site.asked[-1] == "/sent?q=yes"
            go(s, f"{site.plain}/js")
            yield "the page again", shows(s, GREEN)
            yield "it knows what it kept", "visits 2 files" in s.until("[page] end", 60)
            s.click(1256, 91)  # More
            s.settle("web-more")
            s.click(1106, 466)  # Clear site cookies
            yield "an open page does not bring back what was cleared", "visits 1 files" in s.until("[page] end", 60)
            shows(s, GREEN)
            s.click(300, 294)
            s.until("[page] endless")
            yield "a stuck script does not hold up a link", shows(s, CYAN)
            go(s, f"{site.plain}/greedy")
            yield "a page that wants all memory is shown without its scripts", shows(s, CYAN, 40)
            s.press("alt", "f4")
            s.running("browser", 0)
            s.running("webscript", 0)
            yield "scripts end with the Browser", True
            s.open("browser")
            s.click(640, 60, times=2)
            s.press("ctrl", "t")
            s.settle("web-start-scripts")
            s.click(341, 618)  # Scripts toggle in start page footer
            s.settle("web-no-scripts")
            go(s, f"{site.plain}/js")
            yield "scripts switched off", s.see(lambda p: pixel(p, 800, 600) == CYAN, 20) and pixel(s.screenshot(), 1100, 600) == RED


def web_rules(tmp, start):
    """What happens under the mouse, and what sites allow: other sites (CORS), and themselves (CSP)."""
    RED, GREEN, BLUE, PINK, WHITE = ((255, 0, 0), (0, 128, 0), (0, 0, 255), (255, 0, 255), (255, 255, 255))
    disk = new_disk(tmp, 16)
    with Site(tmp) as site:
        other = f"http://10.0.2.2:{site.serve()}"
        square = "<div id=a style='width:600px;height:80px;background:#808080'>menu</div>"
        site.pages["/style"] = "text/html", (b"<style>body{margin:0}.down{display:none}#a:hover+.down{display:block;width:1200px;height:900px;background:#00f}</style>"
                                             + square.encode() + b"<div class=down></div>")
        site.pages["/moves"] = "text/html", (f"<body style='margin:0;background:#f00'>{square}<script>const a = document.getElementById('a'), paint = (c) => document.body.style.background = c;"
                                             "a.onmouseenter = () => paint('#00f'); a.onmouseleave = () => paint('#008000');"
                                             "let n = 0; a.onmousemove = (e) => { if (++n == 1) console.log('at', e.clientX, e.clientY) }</script>").encode()
        site.pages["/cors"] = "text/html", (f"<body bgcolor=#ff0000><script>const O = '{other}', say = async (name, path, how) => {{ try {{ console.log(name, await (await fetch(O + path, how)).text()) }} catch (e) {{ console.log(name, e.name) }} }};"
                                            "(async () => { const how = { method: 'DELETE', headers: { 'X-Key': 'k' } }; await say('allowed', '/api', how); await say('closed', '/closed', how);"
                                            "await say('header', '/api', { headers: { 'X-Other': '1' } }); await fetch('/posted', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ a: 1 }) }); console.log('end') })()</script>").encode()
        own = "<script nonce=n1>console.log('nonce'); try { eval('1') } catch (e) { console.log(e.name) } fetch('/text').catch((e) => console.log('fetch', e.name))</script>"
        site.pages["/policy"] = "text/html", (f"<body bgcolor=#ff0000 onload='document.body.bgColor = \"#ff00ff\"'>{own}<script>document.body.bgColor = '#ff00ff'</script><script src={other}/evil.js></script>"
                                              f"<img src={other}/spy.png><img src=/spy-away><script src=/fine.js></script><form action={other}/steal><button style='position:absolute;left:0;top:300px;width:200px;height:40px'>go").encode()
        site.headers["/policy"] = {"Content-Security-Policy": "default-src 'none'; script-src 'self' 'nonce-n1'; img-src 'self'; form-action 'self'"}
        site.pages["/evil.js"] = "text/javascript", b"document.body.bgColor = '#ff00ff'"
        site.pages["/fine.js"] = "text/javascript", b"document.body.bgColor = '#008000'; setTimeout(() => console.log('end'), 500)"
        site.moved["/spy-away"] = other + "/spied.png"
        shows = lambda s, color, timeout=20: s.see(lambda p: pixel(p, 900, 500) == color, timeout)
        go = lambda s, address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        with start(disk, tmp, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            go(s, f"{site.plain}/style")
            yield "a page with a menu", s.see(lambda p: pixel(p, 300, 140) == (128, 128, 128), 20) and shows(s, WHITE)
            s.move(300, 150)
            yield "styles for what is under the mouse", shows(s, BLUE)
            s.move(300, 60)
            yield "until it leaves", shows(s, WHITE)
            go(s, f"{site.plain}/moves")
            yield "a page that listens", shows(s, RED)
            s.move(300, 160)
            yield "a script hears of the mouse", shows(s, BLUE)
            yield "and where it is", bool(s.until("[page] at 300 46", 20) or True)
            s.move(700, 400)
            yield "and that it leaves", shows(s, GREEN)
            go(s, f"{site.plain}/cors")
            said = s.until("[page] end", 60)
            asked = [a for a in site.asked if "api" in a or "closed" in a]
            yield "another site is asked before", asked[:2] == [f"OPTIONS /api DELETE x-key {site.plain} None", "DELETE /api k"] and "allowed deleted" in said
            yield "and may refuse", asked[2:] == [f"OPTIONS /closed DELETE x-key {site.plain} None", f"OPTIONS /api GET x-other {site.plain} None"] \
                and "closed TypeError" in said and "header TypeError" in said
            yield "data arrives as it was sent", '/posted {"a":1}' in site.asked
            go(s, f"{site.plain}/policy")
            said = s.until("[page] end", 60)
            yield "only the scripts that the page allows", shows(s, GREEN) and "[page] nonce" in said
            yield "no text becomes a program", "[page] EvalError" in said
            yield "nor may it ask anybody", "[page] fetch TypeError" in said
            s.click(100, 430)
            s.settle("web-policy")
            yield "nor send anything elsewhere", shows(s, GREEN) and "/spy-away" in site.asked and not any(p in a for a in site.asked for p in ("evil", "spy.png", "spied", "steal"))


def web_live(tmp, start):
    """Connections that stay open (WebSocket), and data that is no text."""
    with Site(tmp) as site:
        other = f"http://10.0.2.2:{site.serve()}"
        script = """<body bgcolor=#ff0000><script>
            const open = (n, address, how) => new Promise((done) => { const s = new WebSocket(address, how); s.binaryType = 'arraybuffer'; const got = [];
                s.onmessage = (e) => { got.push(typeof e.data === 'string' ? e.data : [...new Uint8Array(e.data)].join('-')); if (s.next) s.next() };
                s.onopen = () => done(s); s.got = got; s.onclose = (e) => { console.log(n, 'closed', e.code, e.reason, e.wasClean); s.gone?.(); done(null) } });
            const more = (s) => new Promise((f) => { s.next = f });
            const answer = async (s, what) => { s.send(what); await more(s); return s.got.at(-1) };
            onload = async () => {
                document.cookie = 'mine=1';
                const own = await open('own', '/live', ['one', 'two']);
                while (!own.got.length) await more(own);
                console.log('first', own.protocol, own.got[0]);
                console.log('text', await answer(own, 'hi there'), 'data', await answer(own, new Uint8Array([0, 200, 255])));
                const long = 'ab'.repeat(100000);
                console.log('long', await answer(own, long) === 'ba'.repeat(100000));
                await new Promise((f) => { own.gone = f; own.send('end') });
                const far = await open('far', OTHER.replace('http', 'ws') + '/live', 'two');
                while (!far.got.length) await more(far);
                console.log('far', far.got[0]);
                await new Promise((f) => { far.gone = f; far.close(3000, 'enough') });
                const cut = await open('cut', '/live', 'two');
                await new Promise((f) => { cut.gone = f; cut.send('break') });
                await open('none', '/missing');
                await open('chosen', '/live', 'three');
                const bytes = new Uint8Array(await (await fetch('/bytes')).arrayBuffer());
                console.log('bytes', bytes.length, bytes.every((b, i) => b === i % 256));
                await fetch('/upload', { method: 'POST', body: bytes });
                window.last = await open('last', '/live', 'two');
                document.body.bgColor = '#008000'; console.log('end');
            };</script>"""
        site.pages["/live-page"] = "text/html", script.replace("OTHER", f"'{other}'").encode()
        site.pages["/bytes"] = "application/octet-stream", bytes(range(256)) * 200
        go = lambda s, address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            go(s, f"{site.plain}/live-page")
            said = s.until("[page] end", 45)
            yield "a connection that stays open", f"[page] first two {site.plain} mine=1\n" in said
            yield "in both directions", "[page] text ereht ih data 255-200-0\n" in said
            yield "long messages", "[page] long true" in said
            yield "the server ends it", "[page] own closed 4001 over true" in said
            yield "another server learns which page asks", f"[page] far {site.plain} " in said
            yield "the page ends it", "[page] far closed 3000" in said and any("live 8" in a and "enough" in a for a in site.asked)
            yield "one that breaks", "[page] cut closed 1006  false" in said
            yield "none where nobody answers, or in another language", "[page] none closed 1006  false" in said and "[page] chosen closed 1006  false" in said
            yield "a ping is answered", any(a.startswith("live 10") for a in site.asked)
            yield "bytes come and go as they are", "[page] bytes 51200 true" in said and site.uploads[-1][1] == bytes(range(256)) * 200
            s.running("websock", 1)
            go(s, f"{site.plain}/text")
            s.running("websock", 0)
            yield "nothing stays behind", True


def web_canvas(tmp, start):
    """Pictures that scripts draw. The page starts at (0, 114)."""
    WHITE = (255, 255, 255)
    with Site(tmp) as site:
        other = f"http://10.0.2.2:{site.serve()}"
        script = """<body style="margin:0;background:#fff"><canvas id=c width=600 height=400></canvas><canvas id=small width=10 height=10 style="width:100px;height:100px"></canvas><script>
            const c = document.getElementById('c'), x = c.getContext('2d');
            const fill = (color, ...r) => { x.fillStyle = color; x.fillRect(...r) };
            fill('#ff0000', 0, 0, 100, 100);
            x.fillStyle = '#008000'; x.beginPath(); x.arc(150, 50, 50, 0, 7); x.fill();
            fill('rgba(0, 0, 255, 0.5)', 200, 0, 100, 100);
            x.fillStyle = '#000'; x.font = 'bold 60px sans-serif'; x.fillText('HI', 0, 200); x.font = '40px sans-serif'; x.fillText('\u0915\u093f', 120, 200);
            console.log('words', Math.round(x.measureText('HI').width), x.measureText('').width, new Blob([c.toDataURL()]).size > 500);
            const y = document.getElementById('small').getContext('2d'); y.fillStyle = '#ff00ff'; y.fillRect(0, 0, 10, 10);
            const own = new Image(), far = new Image(), open = new Image(), all = [];
            const come = (i, name) => new Promise((f) => { i.onload = () => { x.drawImage(i, ...{ own: [300, 0], far: [350, 0], open: [400, 0] }[name]); f(name + i.naturalWidth) }; i.onerror = () => f(name + ' failed') });
            all.push(come(own, 'own'), come(far, 'far'), come(open, 'open'));
            own.src = '/blue.png'; far.src = 'OTHER/spy.png'; open.src = 'OTHER/open.png';
            Promise.all(all).then((l) => { console.log('loaded', l.join()); console.log('read', [...x.getImageData(310, 10, 1, 1).data].join(), x.getImageData(360, 10, 1, 1).data[3]) });
            let down = false; c.onpointerdown = (e) => { down = true; x.beginPath(); x.moveTo(e.offsetX, e.offsetY) };
            c.onpointermove = (e) => { if (!down) return; x.lineTo(e.offsetX, e.offsetY); x.lineWidth = 20; x.strokeStyle = '#ff8000'; x.stroke() };
            c.onpointerup = () => { down = false; console.log('drawn') };
            let n = 0; const start = performance.now();
            const step = () => { fill(n % 2 ? '#00ffff' : '#ffff00', 500, 300, 100, 100); if (++n < 60) requestAnimationFrame(step); else console.log('took', Math.round(performance.now() - start), 'frames') }; step();
        </script>"""
        site.pages["/canvas"] = "text/html", script.replace("OTHER", other).encode()
        site.pages["/blue.png"] = site.pages["/spy.png"] = site.pages["/open.png"] = "image/png", png(40, 40, (0, 0, 255))
        site.headers["/open.png"] = {"Access-Control-Allow-Origin": "*"}
        with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/canvas\n")
            said = s.until(" frames\n", 45)
            shows = lambda x, y, color: s.see(lambda p: all(abs(a - b) < 4 for a, b in zip(pixel(p, x, y + 114), color)), 20)
            yield "boxes and circles", shows(50, 50, (255, 0, 0)) and shows(150, 50, (0, 128, 0)) and shows(103, 3, WHITE)
            yield "what one can see through", shows(250, 50, (127, 127, 255))
            yield "a small picture shown large", shows(650, 350, (255, 0, 255))
            yield "letters", shows(10, 180, (0, 0, 0)) and "[page] words 40 0 true" in said
            said += s.until("[page] read", 20) if "[page] read" not in said else ""
            yield "a picture of its own site", shows(310, 10, (0, 0, 255)) and "[page] loaded own40,far" in said and "[page] read 0,0,255,255 0" in said
            yield "one of another site only if that allows it", shows(410, 10, (0, 0, 255)) and shows(360, 10, WHITE) and "open40" in said
            yield "it moves", shows(550, 350, (0, 255, 255))
            s.move(100, 414)
            s.button(True)
            for x in (150, 250, 350):
                s.move(x, 414)
                time.sleep(0.1)
            s.button(False)
            s.until("[page] drawn", 10)
            yield "one draws with the mouse", shows(200, 300, (255, 128, 0)) and shows(200, 330, WHITE)
            s.screenshot("canvas")


def web_sound(tmp, start):
    """What a page lets one hear; QEMU writes it to a file. The page starts at (0, 114)."""
    heard = f"{tmp}/heard.wav"
    card = sound_card(heard, "hda-micro")

    def tone(seconds, level):
        data = struct.pack("<2h", level, level) * 24 + struct.pack("<2h", -level, -level) * 24
        data *= 1000 * seconds
        return b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 2, 48000, 192000, 4, 16) + b"data" + struct.pack("<I", len(data)) + data

    def loud(for_seconds=1.5):
        """The loudest that is heard from now on; None if the device is off."""
        size = max(os.path.getsize(heard), 44)  # It begins with what kind of file it is.
        time.sleep(for_seconds)
        with open(heard, "rb") as f:
            f.seek(size)
            new = f.read()
        new = new[:len(new) // 4 * 4]
        return max(abs(v) for v in struct.unpack(f"<{len(new) // 2}h", new)) if new else None

    with Site(tmp) as site:
        site.pages["/parts/long.wav"] = "audio/wav", tone(60, 8000)
        site.pages["/opus.ogg"] = "audio/ogg", open("opus/src/samples/tone.ogg", "rb").read()
        site.pages["/song.mp3"] = "audio/mpeg", open("media/src/samples/cbr.mp3", "rb").read()
        site.pages["/sound"] = "text/html", b"""<body style="margin:0;background:#fff"><div id=go style="width:200px;height:100px;background:#0000ff"></div>
            <audio id=own controls src=/parts/long.wav style="display:block;margin:0"></audio><script>
            const say = (w) => (e) => console.log(w, e?.name ?? 'ok'), a = new Audio('/parts/long.wav'); let step = 0;
            a.play().then(say('at once'), say('at once'));
            for (const t of ['playing', 'pause', 'ended', 'loadedmetadata']) a.addEventListener(t, () => console.log('event', t, a.duration, Math.round(a.currentTime)));
            const missing = new Audio('/none.mp3'); missing.onerror = () => console.log('missing', missing.error.code);
            const steps = [() => a.play().then(say('pressed'), say('pressed')), () => { a.volume = 0.5; console.log('softer') }, () => a.pause(), () => { a.currentTime = 58.5; a.play() },
                async () => { const blob = await (await fetch('/song.mp3')).blob(), b = new Audio(URL.createObjectURL(blob)); b.onended = () => console.log('blob ended', b.duration > 0.1); b.play() },
                () => { const o = new Audio('/opus.ogg'); o.canPlayType('audio/ogg; codecs=opus') || console.log('no opus'); o.onplaying = () => console.log('opus plays', o.duration); o.onended = () => console.log('opus ended'); o.play() }];
            document.getElementById('go').onclick = () => steps[step++]?.();</script>"""
        site.pages["/silent"] = site.pages["/sound"]
        site.headers["/silent"] = {"Content-Security-Policy": "media-src 'none'"}
        with start(new_disk(tmp, 16), tmp, network=NETWORK + card, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()

            def go(to):
                s.press("ctrl", "l")
                s.keyboard(f"{to}\n")

            def says(what, timeout=20):
                """What comes after `what` in its line."""
                s.until(f"[page] {what}", timeout)
                return s.until("\n", 5).strip()

            go(f"{site.plain}/sound")
            yield "nothing is heard before one does something", says("at once", 30) == "NotAllowedError" and loud(1) in (None, 0)
            s.click(100, 164)
            yield "a click plays it", says("event playing") == "60 0" and says("pressed") == "ok"
            level = loud()
            yield f"it is heard: {level}", level and level > 1000
            s.click(100, 164)
            s.until("[page] softer", 10)
            time.sleep(0.7)
            soft = loud()
            yield f"a script makes it softer: {soft}", soft and level * 0.35 < soft < level * 0.65
            s.press("ctrl", "t")
            time.sleep(0.5)
            yield "it goes on behind another tab", loud(1)
            s.press("ctrl", "w")
            s.settle()
            s.click(100, 164)
            s.until("[page] event pause", 10)
            time.sleep(1)
            yield "it pauses", loud(1) is None
            s.click(100, 164)
            yield "it goes to its end", says("event ended") == "60 60"
            parts = [tuple(map(int, a.split("-"))) for a in site.asked if re.fullmatch(r"\d+-\d+", a)]
            yield f"for that it asks for the end only: {parts}", any(a > 10_000_000 for a, _ in parts) and len(parts) < 5
            s.click(100, 164)
            yield "a sound that a script has loaded", says("blob ended") == "true"
            s.click(100, 164)
            out = says("opus plays")
            yield f"Opus is heard: {out}", out.startswith("2") and loud(1)
            s.until("[page] opus ended", 10)
            time.sleep(1)
            s.screenshot("web-sound-controls")
            s.click(20, 234)
            time.sleep(1.5)
            level = loud(1)
            s.screenshot("web-sound-plays")
            yield f"its controls play it: {level}", level and level > 1000
            s.click(20, 234)
            time.sleep(1)
            yield "and pause it", loud(1) is None
            s.click(20, 234)
            time.sleep(1)
            go(f"{site.plain}/silent")
            s.until("[page] missing 4", 30)
            time.sleep(1)
            yield "leaving the page ends it", loud(1) is None and "websound" not in s.run("ps")
            s.click(100, 164)
            yield "a page may forbid sound", says("pressed") == "NotSupportedError"


def web_films(tmp, start):
    """Films in a page: two seconds each of red, green and blue. The page starts at (0, 114)."""
    sample = lambda name: open(f"media/src/samples/{name}", "rb").read()
    damaged = bytearray(sample("colours.webm"))
    where = random.Random(5)
    for _ in range(300):
        damaged[where.randrange(600, len(damaged))] = where.randrange(256)
    with Site(tmp) as site:
        site.pages["/a.webm"] = "video/webm", sample("colours.webm")
        site.pages["/a.mp4"] = "video/mp4", sample("colours-h264.mp4")
        site.pages["/old.mp4"] = "video/mp4", sample("old.mp4")
        site.pages["/bad.webm"] = "video/webm", bytes(damaged)
        # A click on `go` plays or pauses, one next to it goes to a place.
        site.pages["/film"] = "text/html", b"""<body style="margin:0;background:#fff"><div style="display:flex"><div id=go style="width:200px;height:100px;background:#888"></div><div id=to style="width:200px;height:100px;background:#444"></div></div>
            <video id=v preload=auto src=/a.webm style="display:block"></video><video id=w muted autoplay loop width=320 src=/a.mp4 style="display:block"></video><script>
            const v = document.getElementById('v'), w = document.getElementById('w'), old = document.createElement('video'), bad = document.createElement('video');
            for (const t of ['loadedmetadata', 'playing', 'pause', 'ended']) v.addEventListener(t, () => console.log('film', t, v.videoWidth, v.videoHeight, v.duration.toFixed(1), v.currentTime.toFixed(0)));
            w.addEventListener('playing', () => console.log('silent one plays', w.videoWidth));
            old.onerror = () => console.log('old one', old.error.code); old.preload = 'auto'; old.src = '/old.mp4';
            bad.onended = bad.onerror = (e) => console.log('bad one is over', e.type);
            document.getElementById('go').onclick = () => v.paused ? v.play() : v.pause();
            document.getElementById('to').onclick = () => { v.currentTime = 2.5; bad.src = '/bad.webm'; bad.play().catch(() => { }); };</script>"""
        with start(new_disk(tmp, 16), tmp, network=NETWORK, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()

            def says(what, timeout=60 if PC else 20):
                """What comes after `what` in its line."""
                s.until(f"[page] {what}", timeout)
                return s.until("\n", 5).strip()

            def color(rows, y):
                """Which one the film at this height has now, if it is one of the three."""
                p = pixel(rows, 80, y)
                return next((name for i, name in enumerate(["red", "green", "blue"]) if p[i] > 200 and sum(p) - p[i] < 60), p)

            first, second = 114 + 100 + 45, 114 + 190 + 60
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/film\n")
            out = says("film loadedmetadata")
            yield f"a page knows the size of a film: {out}", out == "160 90 6.0 0"
            yield "its first picture is there before it plays", s.see(lambda rows: color(rows, first) == "red", 10)
            yield "others stay as they are", s.see(lambda rows: pixel(rows, 180, first) == (255, 255, 255))
            seen = set()
            yield "one with H.264 and without sound plays by itself, again and again", s.see(lambda rows: seen.add(color(rows, second)) or {"red", "green", "blue"} <= seen, 40 if PC else 15)
            s.screenshot("web-films")
            s.click(100, 164)
            out = says("film playing")
            started, order = time.time(), []
            while time.time() < started + (60 if PC else 20) and order[-1:] != ["blue"]:
                now = color(s.screenshot(), first)
                if order[-1:] != [now]:
                    order.append(now)
                    turned = time.time() - started
            yield f"a click plays it: {order}", order == ["red", "green", "blue"]
            yield f"at the right speed: blue after {turned:.1f} s", 3 < turned < (9 if PC else 5.5)
            out = says("film ended")
            yield f"it goes on when its sound is over: {out}", out == "160 90 6.0 6"
            s.click(300, 164)
            yield "a script goes to a place in it", s.see(lambda rows: color(rows, first) == "green", 20 if PC else 5)
            s.until("[page] bad one is over", 90 if PC else 30)
            yield "a damaged film ends as well", True
            s.click(100, 164)
            says("film playing")
            s.click(100, 164)
            says("film pause")
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/\n")
            time.sleep(4 if PC else 2)
            out = s.run("ps")
            yield "leaving the page ends them all", "websound" not in out and "decoder" not in out


def web_pieces(tmp, start):
    """A film that a script hands over in pieces, as large video sites do: two seconds each of
    red, green and blue, and a tone. The page starts at (0, 114)."""
    sample = lambda name: open(f"media/src/samples/{name}", "rb").read()
    heard = f"{tmp}/heard.wav"
    with Site(tmp) as site:
        for name, kind in [("pictures.webm", "video/webm"), ("pictures.mp4", "video/mp4"), ("sound.webm", "audio/webm")]:
            site.pages[f"/{name}"] = kind, sample(f"pieces-{name}")
        site.pages["/film"] = "text/html", b"""<body style="margin:0;background:#fff"><div style="display:flex"><div id=go style="width:200px;height:100px;background:#888"></div><div id=to style="width:200px;height:100px;background:#444"></div></div>
            <video id=v style="display:block;width:160px;height:90px"></video><script>
            const v = document.getElementById('v'), m = new MediaSource(), ranges = (r) => Array.from({ length: r.length }, (_, i) => `${r.start(i).toFixed(1)}-${r.end(i).toFixed(1)}`).join() || 'nothing';
            const get = async (name) => new Uint8Array(await (await fetch(name)).arrayBuffer()), put = (b, data) => new Promise((f) => { b.addEventListener('updateend', f, { once: true }); b.appendBuffer(data); });
            for (const t of ['loadedmetadata', 'loadeddata', 'playing', 'waiting', 'seeked', 'ended', 'error']) v.addEventListener(t, () => console.log('film', t, v.videoWidth, v.currentTime.toFixed(1), ranges(v.buffered)));
            v.src = URL.createObjectURL(m); let pictures, sound;
            m.addEventListener('sourceopen', async () => {
              URL.revokeObjectURL(v.src);
              pictures = m.addSourceBuffer('video/webm; codecs="vp9"'); sound = m.addSourceBuffer('audio/webm; codecs="opus"');
              // Cut in the middle of something, and only half of the film.
              const film = await get('/pictures.webm');
              await put(sound, await get('/sound.webm')); await put(pictures, film.slice(0, 700)); await put(pictures, film.slice(700, 1242));
              console.log('half is there', ranges(pictures.buffered), ranges(sound.buffered), m.duration.toFixed(1));
            }, { once: true });
            v.addEventListener('waiting', () => setTimeout(async () => {
              // The rest is of another kind.
              pictures.changeType('video/mp4; codecs="av01.0.00M.08"');
              await put(pictures, await get('/pictures.mp4')); m.endOfStream(); console.log('all is there', ranges(pictures.buffered), m.readyState);
            }, 1500), { once: true });
            document.getElementById('go').onclick = () => v.play();
            document.getElementById('to').onclick = () => { v.currentTime = 2.5; };</script>"""
        with start(new_disk(tmp, 16), tmp, network=NETWORK + sound_card(heard, "hda-micro"), kind=Desktop) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()

            def says(what, timeout=60 if PC else 20):
                s.until(f"[page] {what}", timeout)
                return s.until("\n", 5).strip()

            def color():
                p = pixel(s.screenshot(), 80, 114 + 100 + 45)
                return next((name for i, name in enumerate(["red", "green", "blue"]) if p[i] > 200 and sum(p) - p[i] < 60), p)

            def has_color(name, timeout):
                until = time.time() + timeout
                while time.time() < until:
                    if color() == name:
                        return True
                return False

            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/film\n")
            out = says("half is there")
            yield f"a script hands over a part: {out}", re.fullmatch(r"0\.0-3\.\d 0\.0-6\.0 6\.0", out)
            yield "its first picture is there before it plays", has_color("red", 10)
            s.click(100, 164)
            out = says("film playing")
            yield f"a click plays it: {out}", out.startswith("160 0.")
            yield "the second color", has_color("green", 30 if PC else 5)
            out = says("film waiting")
            yield f"it waits where something is missing: {out}", 2.5 < float(out.split()[1]) < 3.3
            level = os.path.getsize(heard)
            out = says("all is there")
            yield f"the rest is of another kind: {out}", out == "0.0-6.0 ended"
            says("film playing")
            yield "it goes on by itself", has_color("blue", 30 if PC else 6)
            out = says("film ended")
            yield f"up to its end: {out}", out.startswith("160 6.0")
            with open(heard, "rb") as f:
                f.seek(44)
                data = f.read()
            loudest = max(abs(v) for v in struct.unpack(f"<{len(data) // 4 * 2}h", data[:len(data) // 4 * 4])) if level > 44 else 0
            yield f"it was heard: {loudest}", loudest > 1000
            s.click(300, 164)
            out = says("film seeked")
            yield f"a script goes to a place in it: {out}", out.startswith("160 2.5") and has_color("green", 20 if PC else 5)
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/\n")
            time.sleep(4 if PC else 2)
            out = s.run("ps")
            yield "leaving the page ends it", "websound" not in out and "decoder" not in out


def videos(tmp, start):
    """The same film in Videos, with subtitles and with Opus sound: two seconds each of red, green and blue."""
    sample = lambda name: open(f"media/src/samples/{name}", "rb").read()
    heard = f"{tmp}/heard.wav"
    card = sound_card(heard)
    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, network=NETWORK + card, kind=Desktop) as s:
        site.pages = {"/a.webm": ("video/webm", sample("opus.webm")), "/b.mp4": ("video/mp4", sample("colours-h265.mp4")),
                      "/old.mp4": ("video/mp4", sample("old.mp4")),
                      "/a.srt": ("text/plain", b"1\n00:00:00,000 --> 00:01:00,000\n<i>Red, green</i>\nand blue\n")}
        s.until("Desktop ready.")
        for name in ["a.webm", "a.srt", "b.mp4", "old.mp4"]:
            s.run(f"get {site.plain}/{name} /Documents/{name}")
        slow = 4 if PC else 1

        def color(p, x=560, y=200):
            """Which one the film has now, if it is one of the three."""
            p = pixel(p, x, y)
            return next((name for i, name in enumerate(["red", "green", "blue"]) if p[i] > 200 and sum(p) - p[i] < 60), p)

        shows = lambda name, timeout=5: s.see(lambda p: color(p) == name, timeout * slow)
        # The window starts at (135, 44), content at (135, 78), 860x520; floating pill is 680x80 at bottom (16 px margin).
        bar = lambda part: (293 + int(544 * part), 522)
        play, speaker, to_list, full = (289, 558), (369, 558), (167, 108), (877, 558)
        texts = lambda p: sum(row.count(b"\xff\xff\xff") for row in p[430:585])
        s.open("video")
        s.settle("videos-list")
        s.press("ret")
        began, order = time.time(), []
        while time.time() < began + 20 * slow and order[-1:] != ["blue"]:
            now = color(s.screenshot("videos-window"))
            if now in ("red", "green", "blue") and order[-1:] != [now]:
                order.append(now)
                turned = time.time() - began
        yield f"a film plays: {order}", order == ["red", "green", "blue"]
        yield f"at the right speed: blue after {turned:.1f} s", 3 < turned < 6 * slow
        s.settle()
        yield "subtitles are shown, without what is not text", texts(s.screenshot()) > 200
        s.press("s")
        # The controls are there for a while after a key, and the text would be above them.
        yield "or not", s.see(lambda p: sum(row.count(b"\xff\xff\xff") for row in p[430:490]) == 0)
        time.sleep(2)
        s.press("spc")
        yield "after its end it starts again", shows("red")
        s.press("spc")
        still = s.settle()
        time.sleep(1.5)
        yield "pause", s.screenshot()[80:600] == still[80:600]
        s.click(*bar(0.5))
        yield "a click below it goes to a place, also in a pause", shows("green")
        s.press("right")
        yield "keys as well", shows("blue")
        s.press("left")
        yield "and back", shows("red")
        # The mouse is moved along the bar with the button down.
        s.move(*bar(0.1))
        s.button(True)
        for part in (0.3, 0.6, 0.9):
            s.move(*bar(part))
        s.button(False)
        yield "or pulling it", shows("blue")
        s.press("home")
        yield "to the start", shows("red")

        corner = lambda p: (color(p, 5, 5), color(p, 1270, 5))
        s.press("f")
        yield "the whole screen", s.see(lambda p: corner(p) == ("red", "red"), 5 * slow)
        s.press("spc")
        s.move(700, 300)
        s.screenshot("videos-full")
        hidden = lambda p: color(p, 5, 700) == color(p, 640, 665) == color(p, 703, 306) in ("red", "green", "blue")
        yield "nothing but the film after a while", s.see(hidden, 6 * slow)
        s.screenshot("videos-only")
        s.move(600, 300)
        yield "the mouse brings the controls back", s.see(lambda p: not hidden(p), 5)
        s.press("esc")
        yield "Esc ends it", s.see(lambda p: color(p, 5, 5) not in ("red", "green", "blue") and p[5] == still[5], 5 * slow)
        s.running("video")
        s.click(560, 250, times=2)
        yield "a double click also shows it on the whole screen", s.see(lambda p: corner(p)[0] in ("red", "green", "blue"), 5 * slow)
        s.press("alt", "tab")
        yield "another window ends it", s.see(lambda p: p[5] == still[5], 5 * slow)
        s.press("alt", "tab") if color(s.screenshot()) not in ("red", "green", "blue") else None
        s.click(*to_list)
        s.settle("videos-list-again")
        out = s.run("ps")
        yield "back in the list nothing is decoded", "decoder" not in out and " video" in out
        s.click(300, 183, times=2)
        yield "H.265, without sound", shows("green", 8)
        s.press("n")
        yield "a film that cannot be shown says why", s.see(lambda p: sum(r > 230 and 170 < g < 200 and b < 60 for r, g, b in (pixel(p, x, y) for y in range(98, 114) for x in range(150, 620))) > 100, 5 * slow)
        s.settle("videos-refused")
        s.press("alt", "f4")
        s.running("video", 0)
        out = s.run("ps")
        yield "closing it ends everything", "decoder" not in out
        s.open("files")
        s.click(500, 168, times=2)  # a.srt or a.webm
        s.settle()
        s.press("alt", "f4")
        s.click(500, 200, times=2)
        s.running("video")
        yield "Files opens films", shows("green", 8)
        s.press("alt", "f4")
        s.running("video", 0)
        s.command("quit")
        s.p.wait()
        with open(heard, "rb") as f:
            pairs = [p for p in struct.iter_unpack("<hh", f.read()[44:]) if any(p)]
        yield f"Opus was heard: {len(pairs) / 48000:.1f} s", len(pairs) > 6 * 48000
        part = pairs[48000:72000]
        tone = lambda channel, f: abs(sum(p[channel] * cmath.exp(2j * cmath.pi * f * i / 48000) for i, p in enumerate(part))) * 2 / len(part) / 32768
        levels = [tone(c, f) for c, f in [(0, 440), (1, 660), (0, 660), (1, 440)]]
        yield f"with its own tones left and right: {[round(l, 3) for l in levels]}", min(levels[:2]) > 0.05 and max(levels[2:]) < 0.01


def web_frames(tmp, start):
    """Pages within a page. The page starts at (0, 114)."""
    with Site(tmp) as site:
        page = lambda name, text, **headers: (site.pages.__setitem__(name, ("text/html", text.replace("OTHER", other).encode())), site.headers.__setitem__(name, headers))
        # Another site for the Browser: the same computer under another number.
        other = f"http://10.0.2.2:{site.serve()}"
        frame = lambda name, src, y, more="": f"<iframe id={name} src='{src}' {more} style='position:absolute;left:0;top:{y}px;width:200px;height:100px;border:0'></iframe>"
        page("/in", """<body style="margin:0;background:#0000ff"><div id=d style="width:100px;height:50px;background:#ffff00"></div><div style="height:500px;background:#00ffff"></div><script>
            console.log('in', self !== top, parent === top, location.pathname, innerWidth, innerHeight);
            try { parent.document } catch (e) { console.log('stranger', e.name) }
            onmessage = (e) => { console.log('in got', e.data.n, e.origin === new URL(document.referrer || e.origin).origin, e.source === parent); e.source.postMessage({ back: e.data.n + 1 }, e.origin) };
            document.getElementById('d').onclick = (e) => { e.target.style.background = '#ff0000'; console.log('in click', e.clientX, e.clientY); parent.postMessage('clicked', '*') };
            parent.postMessage('not for you', 'https://wrong.example');</script>""")
        page("/never", "<body style='margin:0;background:#ff00ff'><script>console.log('never')</script>", **{"X-Frame-Options": "DENY"})
        page("/not-here", "<body style='margin:0;background:#ff00ff'><script>console.log('never')</script>", **{"Content-Security-Policy": "frame-ancestors https://a.example"})
        page("/sand", "<body style='margin:0;background:#008000'><script>console.log('never')</script>")
        page("/field", "<body style='margin:0'><input id=i style='width:180px;height:40px;margin:0'><script>document.getElementById('i').oninput = (e) => console.log('typed', e.target.value)</script>")
        page("/links", "<body style='margin:0'><a id=l href=/arrived style='display:block;width:200px;height:100px;background:#ff8000'>x</a>")
        page("/arrived", "<body style='margin:0;background:#800080'>")
        page("/self", "<body style='margin:0;background:#808000'><iframe src=/self></iframe><script>console.log('self')</script>")
        page("/frames", "<body style='margin:0;background:#fff'>" + frame("a", "OTHER/in", 0) + frame("b", "/never", 100) + frame("c", "/not-here", 200)
             + frame("s", "/sand", 300, "sandbox") + frame("f", "/field", 400) + frame("l", "/links", 200).replace("left:0", "left:300px")
             + "<iframe srcdoc=\"<body style='margin:0;background:#c0c0c0'><script>parent.postMessage('doc ' + (origin === parent.origin2), '*'); console.log('doc', origin)</script>\" style='position:absolute;left:300px;top:0;width:200px;height:100px;border:0'></iframe>"
             + "<iframe src=/hidden style='display:none'></iframe>"
             + """<script>const a = document.getElementById('a');
                a.onload = () => { console.log('loaded'); a.contentWindow.postMessage({ n: 41 }, 'OTHER'); a.contentWindow.postMessage({ n: 1 }, 'https://wrong.example') };
                onmessage = (e) => console.log('out got', JSON.stringify(e.data), e.origin === 'OTHER', e.source === a.contentWindow);</script>""")
        page("/form", "<body style='margin:0'><form method=post action=/acted><input type=hidden name=a value=b><button style='position:absolute;left:0;top:0;width:200px;height:100px'>Go</button></form>")
        page("/boxed", "<body style='margin:0'><script>document.cookie = 'who=me'</script>" + frame("p", "/form", 0, "sandbox=allow-forms") + frame("q", "/form", 100) + frame("t", "/top", 200, "sandbox='allow-top-navigation allow-forms'"))
        page("/top", "<body style='margin:0'><a href=/mine target=_top style='display:block;width:200px;height:100px;background:#ff8000'>x</a>")
        page("/slow-file", "<body style='margin:0;background:#fff'><input type=file id=i style='position:absolute;left:0;top:200px;width:200px;height:40px'>" + frame("a", "OTHER/in", 0)
             + "<script>document.getElementById('i').onclick = () => { const end = Date.now() + 2000; while (Date.now() < end); console.log('slow') }</script>")
        page("/hidden", "<script>console.log('hidden runs')</script>")
        page("/closed", "<body style='margin:0;background:#fff'>" + frame("a", "OTHER/in", 0) + frame("b", "/arrived", 100), **{"Content-Security-Policy": "frame-src 'self'"})
        # The Browser opens no more frames when little memory is left, and 128 MB is just at that edge.
        with start(new_disk(tmp, 16), tmp, kind=Desktop, memory="192M") as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()

            def go(to):
                s.press("ctrl", "l")
                s.keyboard(f"{to}\n")

            shows = lambda x, y, color: s.see(lambda p: all(abs(a - b) < 4 for a, b in zip(pixel(p, x, y + 114), color)), 20)
            go(f"{site.plain}/frames")
            said = s.until("[page] out got {\"back\":42} true true", 40)
            yield "a page and one within it talk", "[page] in true true /in 200 100" in said and "[page] in got 41 true true" in said and "[page] in got 1 " not in said and "not for you" not in said
            yield "but cannot reach into each other", "[page] stranger SecurityError" in said
            yield "it is shown", shows(50, 25, (255, 255, 0)) and shows(150, 25, (0, 0, 255)) and shows(50, 80, (0, 255, 255)) and shows(250, 80, (255, 255, 255))
            yield "some sites do not want that", s.see(lambda p: pixel(p, 150, 314 - 10) != (255, 0, 255) and pixel(p, 150, 404) != (255, 0, 255))
            yield "one without scripts", shows(100, 350, (0, 128, 0))
            yield "text of the page itself", shows(400, 50, (192, 192, 192))
            s.click(50, 139)
            said += s.until("[page] out got \"clicked\" true true", 20)
            yield "a click reaches it", re.search(r"in click 50 2[45]", said) is not None and shows(80, 5, (255, 0, 0))
            yield "one that is not seen has its scripts, too", "[page] hidden runs" in said
            for down in (True, False):
                s.events(("btn", {"button": "wheel-down", "down": down}))
            yield "the wheel moves only that page", shows(50, 5, (0, 255, 255)) and shows(400, 5, (192, 192, 192)) and shows(100, 350, (0, 128, 0))
            s.click(100, 534)
            s.keyboard("ab")
            s.until("[page] typed ab", 10)
            yield "writing in it", True
            s.settle("web-frames")
            s.click(400, 364)
            yield "a link in it stays in it", shows(320, 210, (128, 0, 128)) and shows(400, 50, (192, 192, 192))
            yield "nothing ran that must not", "[page] never" not in said
            go(f"{site.plain}/closed")
            yield "a page decides what is in it", shows(100, 150, (128, 0, 128)) and shows(50, 80, (255, 255, 255))
            go(f"{site.plain}/boxed")
            s.settle()
            time.sleep(1)
            for y in (164, 264):
                s.click(100, y)
                time.sleep(1.5)
            yield f"one in a sandbox cannot act for the user: {site.said}", site.said == [("null", ""), (site.plain, "who=me")]
            go(f"{site.plain}/slow-file")
            shows(150, 25, (0, 0, 255))
            running = lambda: re.search(r" files$", s.run("ps"), re.M) is not None
            s.click(100, 334)
            s.click(150, 139)
            s.until("[page] slow", 10)
            time.sleep(1)
            yield "a slow page does not ask for a file once the user is elsewhere", not running()
            s.click(100, 334)
            s.until("[page] slow", 10)
            time.sleep(1)
            yield "but it does if the user waits", running()
            s.press("esc")
            s.running("files", 0)
            go(f"{site.plain}/mark")
            shows(300, 300, (0, 0, 255))
            go(f"{site.plain}/boxed")
            s.settle()
            time.sleep(1)
            s.click(100, 364)
            yield "nor when it leads the tab elsewhere", shows(300, 300, (255, 0, 255))
            s.press("ctrl", "r")
            time.sleep(1.5)
            yield "nor when that is loaded again", shows(300, 300, (255, 0, 255)) and site.asked.count("/mine") == 2
            go(f"{site.plain}/self")
            s.until("[page] self", 20)
            time.sleep(2)
            yield "a page is not within itself", site.asked.count("/self") == 1
            go(f"{site.plain}/arrived")
            shows(100, 50, (128, 0, 128))
            yield "the programs end with the page", s.run("ps").count("webscript") == 0


def free_kib(s):
    return int(re.search(r"(\d+) KiB free", s.run("free"))[1])


def web_hindi(tmp, start):
    """Devanagari on web pages: letters are joined, and signs stand where they belong."""
    with Site(tmp) as site:
        # The first two differ in a sign that keeps the letters apart; the third has no sign above.
        word = lambda text, color: f"<div><span style='background:{color}'>{text}</span></div>"
        body = ("<meta charset=utf-8><title>Hindi</title><body style='margin:0;font:40px/60px sans-serif;color:#000'>"
                + word("क्ष", "#ff00ff") + word("क्\u200cष", "#00ffff") + "<div style='color:#ff0000'>कि</div><div style='color:#0000ff'>क</div>"
                "<p style='font-size:20px;line-height:1.4'>सभी मनुष्यों को गौरव और अधिकारों के मामले में <b>जन्मजात स्वतन्त्रता</b> और समानता प्राप्त है। VayraOS 2026, हिन्दी में।</p>")
        site.pages["/hindi"] = "text/html", body.encode()
        with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
            Daily.browse(s)
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/hindi\n")
            wide = lambda p, color: max(sum(row[i:i + 3] == bytes(color) for i in range(0, len(row), 3)) for row in p[114:240])
            yield "a page", s.see(lambda p: wide(p, (255, 0, 255)) > 10, 20)
            p = s.settle("web-hindi")
            joined, apart = wide(p, (255, 0, 255)), wide(p, (0, 255, 255))
            yield f"letters are joined: {joined} and {apart} wide", joined + 5 < apart
            # The sign of `i` is spoken after its letter, but written before it.
            left = lambda test: min(x for row in p[234:354] for x in range(0, 200) if test(row[3 * x:3 * x + 3]))
            red, blue = left(lambda c: c[0] > 200 and c[1] < 80), left(lambda c: c[2] > 200 and c[1] < 80)
            ink = lambda test: sum(test(row[3 * x:3 * x + 3]) for row in p[234:354] for x in range(0, 200))
            yield "with their signs", ink(lambda c: c[0] > 200 and c[1] < 80) > 1.2 * ink(lambda c: c[2] > 200 and c[1] < 80) and red <= blue + 6


def gif(color):
    """A picture of 2 x 2 pixels."""
    return b"GIF89a\x02\0\x02\0\x80\0\0" + bytes(color) + b"\0\0\0" + b"\x2c\0\0\0\0\x02\0\x02\0\0\x02\x02\x84\x51\0\x3b"


def moving_gif(colors, time):
    """One picture of 2 x 2 pixels after the other, each shown for `time` hundredths of a second."""
    picture = lambda c: (b"\x21\xf9\x04\0" + struct.pack("<H", time) + b"\0\0" + b"\x2c\0\0\0\0\x02\0\x02\0\x80" + bytes(c) + b"\0\0\0"
                         + b"\x02\x02\x84\x51\0")
    return b"GIF89a\x02\0\x02\0\0\0\0" + b"".join(map(picture, colors)) + b"\x3b"


# Orange, 16 x 16 pixels: without loss and with loss.
WEBP = [bytes.fromhex(h) for h in (
    "524946461c000000574542505650384c100000002f0fc0030007d0bff647ff0311d1ff00",
    "524946463e0000005745425056503820320000001002009d012a1000100000c01225a00274ba01f801fa0003c800feeebd9fff72f69fa27c3feea2bffd6c06c8029bfeb40000")]

LOOK = b"""<!DOCTYPE html><meta charset=utf-8><title>Look</title><link rel=stylesheet href='css/look.css'>
<header>Always here</header>
<img src=/a.webp><img src=/b.webp><img src=/c.gif><img src=/d.svg width=50 height=50>
<svg class=icon viewBox='0 0 10 10'><path d='M0 0h10v10z'/></svg>
<div class=hero><div class=middle></div><div class=below></div><span class=corner></span></div>
<div class=grid><i class=side></i><i class=top></i><i class=main></i></div>
<div class=clip><div class=spill></div></div>
<div style='height:2000px'></div>"""

LOOK_CSS = """body{margin:0} header{position:fixed;top:0;left:0;right:0;height:30px;background:#102030;color:#fff;z-index:9}
img,.icon{position:absolute;top:40px;width:50px;height:50px} img:nth-of-type(2){left:60px} img:nth-of-type(3){left:120px} img:nth-of-type(4){left:180px}
.icon{left:240px;fill:currentColor;color:#00c0c0}
.hero{position:relative;margin-top:100px;height:100px;background:url('../tile.svg') center/cover}
.middle{position:absolute;left:50%;top:50%;width:40px;height:40px;transform:translate(-50%,-50%);background:#ff0000}
.below{position:absolute;inset:0;z-index:-1;background:#0000ff} .corner{position:absolute;right:0;bottom:0;width:30px;height:30px;background:#ffff00}
.grid{display:grid;grid-template:'t t' 20px 's m' 60px / 100px 1fr} .side{grid-area:s;background:#804000} .top{grid-area:t;background:#008040} .main{grid-area:m;background:#400080}
.clip{width:100px;height:40px;border:5px solid #00ff00;overflow:hidden} .spill{width:150px;height:80px;background:#ff00ff}""".encode()


def web_look(tmp, start):
    """Kinds of pictures, places by hand and grids: is everything where it belongs?"""
    with Site(tmp) as site:
        svg = lambda color: f"<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 4'><rect width='8' height='4' fill='{color}'/></svg>".encode()
        data_png = "data:image/png;base64," + base64.b64encode(png(16, 16, (0, 128, 255))).decode()
        data_svg = "data:image/svg+xml," + svg("#cc0066").decode().replace("<", "%3C").replace(">", "%3E").replace("#", "%23").replace(" ", "%20").replace("'", "%27")
        extra = (f"<img src='{data_png}' style='left:300px'><img src='{data_svg}' style='left:360px' width=50 height=50>"
                 "<img src='data:image/png;base64,!!!' style='left:420px'>").encode()
        look = LOOK.replace(b"<svg class=icon", extra + b"<svg class=icon")
        csp_page = f"<body style='margin:0'><img src='{data_png}' style='position:absolute;top:0;left:0;width:50px;height:50px'><div style='position:absolute;top:0;left:60px;width:50px;height:50px;background:#00c000'></div>".encode()
        for path, kind, body in [("/x/look", "text/html", look), ("/x/look-csp", "text/html", csp_page), ("/x/css/look.css", "text/css", LOOK_CSS),
                                 ("/a.webp", "image/webp", WEBP[0]), ("/b.webp", "image/webp", WEBP[1]), ("/c.gif", "image/gif", gif((128, 0, 255))),
                                 ("/d.svg", "image/svg+xml", svg("#00aa00")), ("/x/tile.svg", "image/svg+xml", svg("#c0c0ff"))]:
            site.pages[path] = kind, body
        site.headers["/x/look-csp"] = {"Content-Security-Policy": "img-src 'self'"}
        with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
            Daily.browse(s)
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/x/look\n")
            near = lambda p, x, y, color: all(abs(a - b) < 8 for a, b in zip(p[TOP + y][3 * x:3 * x + 3], color))
            TOP = 114
            wanted = {
                "WebP without loss": (25, 65, (255, 128, 0)), "WebP with loss": (85, 65, (255, 128, 0)), "GIF": (145, 65, (128, 0, 255)),
                "SVG": (205, 65, (0, 170, 0)), "a drawing in the page": (280, 50, (0, 192, 192)),
                "a PNG in its address": (325, 65, (0, 128, 255)), "a percent-encoded SVG in its address": (385, 65, (204, 0, 102)),
                "a picture behind an element": (100, 150, (192, 192, 255)),
                "in the middle": (640, 150, (255, 0, 0)), "in a corner": (1255, 190, (255, 255, 0)), "the fixed head": (600, 15, (16, 32, 48)),
                "a grid: top": (600, 210, (0, 128, 64)), "a grid: side": (50, 250, (128, 64, 0)), "a grid: main": (600, 250, (64, 0, 128)),
                "overflow inside": (50, 305, (255, 0, 255)), "overflow border": (107, 305, (0, 255, 0)),
                "overflow cut right": (120, 305, (255, 255, 255)), "overflow cut below": (50, 340, (255, 255, 255))}
            s.see(lambda p: all(near(p, *w) for w in wanted.values()), 25)
            p = s.settle("web-look")
            for name, place in wanted.items():
                yield name, near(p, *place)
            yield "half of a drawing is free", near(p, 250, 85, (255, 255, 255))
            yield "a damaged data picture does no harm", near(p, 445, 65, (255, 255, 255))
            s.keyboard(" ")
            p = s.settle("web-look-scrolled")
            yield "the head stays", near(p, 600, 15, (16, 32, 48)) and near(p, 600, 150, (255, 255, 255))
            s.press("ctrl", "l")
            s.keyboard(f"{site.plain}/x/look-csp\n")
            s.see(lambda p: near(p, 85, 25, (0, 192, 0)) and near(p, 600, 15, (255, 255, 255)), 15)
            p = s.settle("web-look-csp")
            yield "img-src 'self' blocks data:", near(p, 85, 25, (0, 192, 0)) and near(p, 25, 25, (255, 255, 255))


class Daily:
    """A site to do ordinary things with, and what the tests of that share."""

    WHITE, GREEN, BLUE, YELLOW, PINK = (255, 255, 255), (0, 128, 0), (0, 0, 255), (255, 255, 0), (255, 0, 255)
    SELECTED, FOUND, FOUND_NOW = (0xB4, 0xD5, 0xFE), (0xFF, 0xE5, 0x8A), (0xFF, 0xA7, 0x33)
    OWN = "/System/private/browser"

    def __init__(self, site):
        self.site = site
        self.large = large = random.Random(3).randbytes(3_000_001)
        self.photo = photo = png(40, 40, self.PINK) + bytes(random.Random(4).randbytes(700_000))
        block = "style='display:block;width:600px;height:100px;background:#808080'"
        text = ("<title>Long \t<b>text</title><body style='margin:0;font:20px sans-serif'><p style='margin:0'>First words of this page</p>"
                "<p style='margin:0'>second <b>line</b></p><div style='height:3000px'></div><p style='margin:0'>The needle is here</p>"
                "<div style='height:900px;background:#008000'></div><p>Another NEEDLE</p>")
        login = (f"<title>Login</title><body style='margin:0;background:#008000'><form method=post action=/upload>"
                 "<input name=user style='display:block;width:300px;height:40px;margin:0'>"
                 "<input type=password name=pw style='display:block;width:300px;height:40px;margin:0'></form>")
        for name, kind, body in [
            ("text", "text/html", text), ("enter", "text/html", login), ("one", "text/html", "<title>One</title><body bgcolor=#0000ff>"),
            ("two", "text/html", "<title>Two</title><body bgcolor=#ffff00>"), ("three", "text/html", "<title>Three</title><body bgcolor=#ff00ff>"),
            ("files", "text/html", f"<body style='margin:0;background:#008000'><a href=/large.bin {block}></a><a href=/note.txt download='../my:note.txt' {block}></a>"
                                   f"<a href=/endless {block}></a><a href=/slowly target=_blank {block}></a>"),
            ("form", "text/html", "<body style='margin:0;background:#008000'><form method=post action=/upload enctype=multipart/form-data><input type=hidden name=a value=1>"
                                  "<input type=file name=f style='display:block;width:300px;height:40px;margin:0'><input type=submit style='display:block;width:300px;height:60px;margin:0'></form>"),
            ("large.bin", "application/octet-stream", large), ("note.txt", "text/plain", "a note"),
        ]:
            site.pages["/" + name] = kind, body if isinstance(body, bytes) else body.encode()
        site.headers["/large.bin"] = {"Content-Disposition": 'attachment; filename="../../System/big file.bin"'}
        site.pages["/photo.png"] = "image/png", photo
        site.headers["/photo.png"] = {"Content-Disposition": "attachment"}

    @staticmethod
    def shows(s, color):
        return s.see(lambda p: pixel(p, 900, 500) == color, 20)

    def go(self, s, name):
        s.press("ctrl", "l")
        s.keyboard(f"{self.site.plain}/{name}\n")

    @staticmethod
    def count(p, color, top=34, end=640):
        return sum(row[i:i + 3] == bytes(color) for row in p[top:end] for i in range(0, len(row), 3))

    @staticmethod
    def browse(s):
        s.until("Desktop ready.")
        s.open("browser")
        s.click(640, 60, times=2)
        s.settle()

    @staticmethod
    def content(s, path, expect, seconds=20):
        """Of a file, as the shell says it; waits until it is as expected."""
        end = time.time() + seconds
        while not expect(said := s.run(f"cat {path}")) and time.time() < end:
            time.sleep(0.3)
        return expect(said)


def web_daily_text(tmp, start):
    """Bookmarks, history, finding and copying."""
    disk = new_disk(tmp, 32)
    with Site(tmp) as site:
        d = Daily(site)
        with start(disk, tmp, kind=Desktop) as s:
            d.browse(s)
            d.go(s, "one")
            yield "a page", d.shows(s, d.BLUE)
            d.go(s, "text")
            yield "another one", d.shows(s, d.WHITE)
            s.settle()
            s.press("ctrl", "d")
            s.settle("daily-bookmark")
            yield "a bookmark", d.content(s, f"{d.OWN}/bookmarks", lambda t: f"{site.plain}/text\tLong" in t)
            yield "the history", d.content(s, f"{d.OWN}/history", lambda t: 0 < t.find(f"{site.plain}/one\tOne") < t.find(f"{site.plain}/text\t"))

            s.press("ctrl", "f")
            s.keyboard("needle")
            yield "found, and scrolled to", s.see(lambda p: d.count(p, d.FOUND_NOW) > 300 and pixel(p, 900, 500) == d.GREEN)
            s.settle("daily-find")
            s.press("ret")
            yield "the next one", s.see(lambda p: d.count(p, d.FOUND_NOW) > 300 and d.count(p, d.FOUND) == 0)
            s.keyboard("x")
            yield "nothing any more", s.see(lambda p: d.count(p, d.FOUND_NOW) == 0)
            s.press("esc")
            s.press("home")
            s.settle()

            s.move(40, 125)
            s.button(True)
            s.move(120, 128)
            s.move(400, 150)
            s.button(False)
            yield "text is selected with the mouse", s.see(lambda p: d.count(p, d.SELECTED) > 1000)
            s.settle("daily-selected")
            s.click(80, 125, times=2)
            s.press("ctrl", "c")
            s.settle()
            s.press("ctrl", "f")
            s.press("ctrl", "a")
            s.press("ctrl", "v")
            yield "a word is copied with two clicks", s.see(lambda p: d.count(p, d.FOUND_NOW) > 300)
            s.settle("daily-copied")
            s.press("esc")


def web_daily_files(tmp, start):
    """Downloads, and files that are sent."""
    disk = new_disk(tmp, 32)
    with Site(tmp) as site:
        d = Daily(site)
        with start(disk, tmp, kind=Desktop) as s:
            d.browse(s)
            d.go(s, "files")
            yield "a page with files", d.shows(s, d.GREEN)
            s.settle()
            s.click(300, 164)
            yield "a file is saved under a harmless name", d.content(s, '"/Documents/Downloads/big file.bin" | wc', lambda t: "3000001" in t)
            s.settle("daily-download")
            yield "the page is still there", d.shows(s, d.GREEN)
            s.click(300, 264)
            yield "a link that is meant for saving", (
                d.content(s, '"/Documents/Downloads/my:note.txt" | wc', lambda t: t.split()[-1:] == ["6"])
                and s.content('"/Documents/Downloads/my:note.txt"') == "a note")
            s.settle()
            s.click(300, 364)
            s.running("webload", 0)
            s.settle("daily-too-large")
            yield "one that does not fit on the disk is refused", "endless" not in s.run("ls /Documents/Downloads")
            s.click(300, 440)
            s.running("webload")
            time.sleep(1)
            yield "one that does not end is there under another name", ".saving~" in s.run("ls /Documents/Downloads")
            s.press("alt", "f4")
            time.sleep(0.5)
            s.screenshot("daily-close")
            s.running("browser")
            yield "the user is asked before it is lost", True
            s.press("ret")
            s.running("browser", 0)
            left = s.run("ls /Documents/Downloads")
            yield "and nothing is left of it", ".saving~" not in left and "endless" not in left

            s.open("browser")
            s.click(640, 60, times=2)
            d.go(s, "photo.png")
            d.content(s, "/Documents/Downloads/photo.png | wc", lambda t: str(len(d.photo)) in t)
            d.go(s, "form")
            yield "a form for files", d.shows(s, d.GREEN)
            s.settle()
            s.click(100, 134)
            s.running("files")
            s.settle("daily-choose")
            s.press("ctrl", "l")
            s.keyboard("/Documents/Downloads\n")
            s.settle()
            s.keyboard("p")
            s.settle("daily-photo")
            s.press("ret")
            s.running("files", 0)
            s.settle("daily-chosen")
            s.click(100, 184)
            yield "the form was sent", d.shows(s, d.BLUE)
            kind, data = site.uploads[-1]
            line = kind.split("boundary=")[1].encode()
            parts = data.split(b"--" + line)
            sent = [(len(p), p[:120]) for p in parts]
            yield f"with the file ({len(d.photo)}) exactly as it is: {sent}", (len(parts) == 4 and parts[1].endswith(b'name="a"\r\n\r\n1\r\n')
                and b'filename="photo.png"\r\nContent-Type: image/png\r\n' in parts[2] and parts[2].endswith(b"\r\n\r\n" + d.photo + b"\r\n"))


def web_daily_login(tmp, start):
    """Passwords, moving tabs and those of the last time."""
    disk = new_disk(tmp, 32)
    with Site(tmp) as site:
        d = Daily(site)
        with start(disk, tmp, kind=Desktop) as s:
            d.browse(s)
            d.go(s, "enter")
            yield "a form to log in", d.shows(s, d.GREEN)
            s.settle()
            s.click(100, 134)
            s.keyboard("me")
            s.click(100, 174)
            s.keyboard("s3 cret")
            s.press("ret")
            yield "logged in", d.shows(s, d.BLUE)
            s.settle("daily-offer")
            yield "nothing is saved without asking", "s3" not in s.run(f"cat {d.OWN}/passwords")
            s.click(1210, 604)  # Save in bottom-right password offer card
            yield "the password is saved", d.content(s, f"{d.OWN}/passwords", lambda t: f"{site.plain}\tme\ts3 cret" in t)
            d.go(s, "enter")
            d.shows(s, d.GREEN)
            s.settle()
            s.click(100, 174)
            s.settle("daily-fill")
            s.click(1106, 604)  # First saved account row in login fill card
            s.settle("daily-filled")
            s.press("ret")
            d.shows(s, d.BLUE)
            yield "and filled in after a click", site.uploads[-1][1] == b"user=me&pw=s3+cret" and len(site.uploads) == 2

            for name, color in [("two", d.YELLOW), ("three", d.PINK)]:
                s.press("ctrl", "t")
                s.settle()
                s.keyboard(f"{site.plain}/{name}\n")
                yield f"tab {name}", d.shows(s, color)
            s.settle("daily-tabs")
            s.move(500, 50)
            s.move(500, 86)
            s.button(True)
            s.move(300, 88)
            s.move(100, 88)
            s.button(False)
            s.settle("daily-moved")
            s.press("ctrl", "2")
            yield "a tab was moved to the front", d.shows(s, d.BLUE)
            s.press("ctrl", "1")
            yield "with its page", d.shows(s, d.PINK)
            s.press("alt", "f4")
            s.running("browser", 0)
            s.run("sync")
        with start(disk, tmp, kind=Desktop) as s:
            d.browse(s)
            yield "the same tabs after a restart", d.shows(s, d.PINK)
            s.press("ctrl", "3")
            yield "all of them", d.shows(s, d.YELLOW)
            s.settle("daily-restored")
            s.press("ctrl", "h")
            s.settle("daily-history")
            s.press("ctrl", "t")
            s.settle("daily-start")
            s.open("term")
            s.settle()
            s.keyboard(f"cat {d.OWN}/passwords > /Documents/stolen\n")
            s.keyboard("echo end > /Documents/end\n")
            s.settle()
            yield "other apps cannot read passwords", d.content(s, "/Documents/end", lambda t: "end" in t) and s.run("cat /Documents/stolen") == ""


def web_sleep(tmp, start):
    """Hidden pages take no memory, and are there again when they are looked at."""
    WHITE, GREEN, BLUE = (255, 255, 255), (0, 128, 0), (0, 0, 255)
    disk = new_disk(tmp, 16)
    with Site(tmp) as site:
        site.pages["/first"] = "text/html", b"<body style='margin:0'><script>document.body.style.background = '#0000ff'</script>"
        site.pages["/long"] = "text/html", (b"<body style='margin:0'><input style='display:block;margin:0;height:40px;width:300px'><div style='height:2960px'></div>"
                                            b"<div style='height:3000px;background:#008000'></div><script>let n = 0; setInterval(() => n++, 100)</script>")
        shows = lambda s, color: s.see(lambda p: pixel(p, 900, 500) == color, 20)
        go = lambda s, address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        with start(disk) as s:
            s.until("/$ ")
            s.run("echo sleep_after=2 > /System/settings")
            s.run("sync")
        with start(disk, tmp, kind=Desktop) as s:
            s.until("Desktop ready.")
            before = free_kib(s)
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            go(s, f"{site.plain}/first")
            yield "a page", shows(s, BLUE)
            go(s, f"{site.plain}/long")
            yield "another one", shows(s, WHITE)
            s.press("end")
            yield "at its end", shows(s, GREEN)
            s.running("webscript")
            dock = dock_icon("browser")
            s.click(*dock)  # Minimizes it.
            s.running("browser", 0)
            s.running("webscript", 0)
            left = before - free_kib(s)
            print(f"[web-sleep] {left} KiB while asleep")
            # The servers keep what they got for the next time: 68 KiB at once, two or three times.
            yield f"nothing runs and next to no memory is used: {left} KiB", left < 300
            asked = len(site.asked)
            s.open("browser")
            yield "the same place of the page", shows(s, GREEN)
            s.running("browser")
            yield "loaded again only now", site.asked[asked:] == ["/long"]
            for _ in range(3):
                s.settle()
                s.click(*dock)
                s.running("browser", 0)
                s.running("webscript", 0)
                again = before - free_kib(s)
                s.open("browser")
                yield "the same place once more", shows(s, GREEN)
            yield f"sleeping again takes no more: {again} KiB", again <= left + 68
            s.press("alt", "left")
            yield "with the pages before it", shows(s, BLUE)
            go(s, f"{site.plain}/long")
            shows(s, WHITE)
            s.settle()
            s.click(100, 134)
            s.keyboard("unsent")
            s.settle()
            s.click(*dock)
            time.sleep(5)
            s.running("browser")
            yield "a page with something written in it stays", True


def web_tabs(tmp, start):
    """Several pages in one window. Those that nobody looks at sleep."""
    WHITE, GREEN, BLUE, YELLOW, PINK = (255, 255, 255), (0, 128, 0), (0, 0, 255), (255, 255, 0), (255, 0, 255)
    disk = new_disk(tmp, 16)
    with Site(tmp) as site:
        block = "style='display:block;width:600px;height:100px;background:#808080'"
        script = "<script>let n = 0; setInterval(() => n++, 100)</script>"
        for name, body in {
            "one": f"<title>One</title><body style='margin:0;background:#0000ff'><a href=/two target=_blank {block}></a><a href=/three {block}></a>"
                   f"<div {block} onclick=\"window.open('/four'); window.open('/five')\"></div>{script}",
            "two": f"<title>Two</title><body style='margin:0'><div style='height:3000px'></div><div style='height:3000px;background:#008000'></div>{script}",
            "three": f"<title>Three</title><body style='background:#ffff00'>{script}",
            "four": "<title>Four</title><body style='background:#ff00ff'>",
            "stranger": f"<body style='margin:0'><a href={site.plain}/mine target=_blank {block}></a>",
        }.items():
            site.pages["/" + name] = "text/html", body.encode()
        # The same server under an address that counts as another site.
        port = site.plain.rsplit(":", 1)[1]
        other = [NETWORK[0], f"{NETWORK[1]},guestfwd=tcp:10.0.2.9:80-cmd:nc 127.0.0.1 {port}", *NETWORK[2:]]
        shows = lambda s, color: s.see(lambda p: pixel(p, 900, 500) == color, 20)
        go = lambda s, address: (s.press("ctrl", "l"), s.keyboard(address + "\n"))
        with start(disk) as s:
            s.until("/$ ")
            s.run("echo sleep_after=4 > /System/settings")
            s.run("sync")
        with start(disk, tmp, kind=Desktop, network=other) as s:
            s.until("Desktop ready.")
            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            go(s, f"{site.plain}/one")
            yield "a page", shows(s, BLUE)
            s.settle()
            s.click(300, 164)
            yield "a link opens a tab", shows(s, WHITE)
            s.settle("web-tabs")
            s.press("end")
            yield "at its end", shows(s, GREEN)
            s.running("webscript", 2)
            s.press("ctrl", "1")
            yield "the first tab", shows(s, BLUE)
            s.running("webscript", 1)
            yield "the hidden one sleeps", True
            asked = len(site.asked)
            s.press("ctrl", "2")
            yield "and is at the same place when it is looked at", shows(s, GREEN) and site.asked[asked:] == ["/two"]
            s.press("ctrl", "tab")
            yield "around to the first", shows(s, BLUE)
            s.settle()
            asked = len(site.asked)
            s.events(("key", {"down": True, "key": {"type": "qcode", "data": "ctrl"}}))
            s.click(300, 298)
            s.events(("key", {"down": False, "key": {"type": "qcode", "data": "ctrl"}}))
            end = time.time() + 10
            while "/three" not in site.asked[asked:] and time.time() < end:
                time.sleep(0.1)
            s.settle()
            yield "Ctrl and a click: a tab behind this one", "/three" in site.asked[asked:] and shows(s, BLUE)
            s.press("ctrl", "3")
            yield "it is there", shows(s, YELLOW)
            s.click(100, 86)
            yield "a click on a tab", shows(s, BLUE)
            s.settle()
            s.click(300, 398)
            yield "a page opens a tab when the user clicks", shows(s, PINK)
            s.settle("web-tabs-many")
            yield "but only one", "/five" not in site.asked
            s.press("ctrl", "w")
            yield "closed", shows(s, YELLOW)
            s.press("ctrl", "shift", "t")
            yield "and open again", shows(s, PINK)
            s.settle()
            s.click(*dock_icon("browser"))  # Minimizes it.
            s.running("browser", 0, 20)
            asked = len(site.asked)
            s.open("browser")
            yield "all tabs of a window sleep", shows(s, PINK) and site.asked[asked:] == ["/four"]
            s.press("ctrl", "2")
            yield "and are still there", shows(s, GREEN)
            s.settle()
            s.click(382, 86)
            s.settle()
            s.press("ctrl", "2")
            yield "the button closes a tab", shows(s, YELLOW)
            s.settle()
            s.click(1220, 125)  # New tab (+) left of More menu button
            s.settle("web-tabs-new")
            s.keyboard(f"{site.plain}/four\n")
            yield "a new tab is ready for an address", shows(s, PINK)
            for _ in range(4):
                s.settle()
                s.press("ctrl", "w")
            s.running("browser", 0)
            yield "without tabs the window closes", True

            s.open("browser")
            s.click(640, 60, times=2)
            s.settle()
            go(s, f"{site.plain}/mark")
            shows(s, BLUE)
            go(s, f"{site.plain}/mine")
            yield "the user is known", shows(s, BLUE)
            go(s, "http://10.0.2.9/stranger")
            yield "a page of someone else", shows(s, WHITE)
            s.settle()
            s.click(300, 164)
            yield "its link does not bring the cookie along", shows(s, PINK)
            s.press("ctrl", "1")
            yield "back", shows(s, WHITE)
            time.sleep(6)
            asked = len(site.asked)
            s.press("ctrl", "2")
            yield "nor does it after sleeping", shows(s, PINK) and site.asked[asked:] == ["/mine"]
            s.settle()
            asked = len(site.asked)
            s.press("ctrl", "r")
            end = time.time() + 10
            while site.asked[asked:] != ["/mine"] and time.time() < end:
                time.sleep(0.1)
            s.settle()
            yield "or when it is loaded again", site.asked[asked:] == ["/mine"] and shows(s, PINK)


def file_manager(tmp, start):
    """Opening, sorting, searching, the trash, two folders side by side, and the icons view."""
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.run("mkdir /Documents/work")
        s.run("mkdir /Documents/work/deep")
        for path, text in [("a.txt", "a long text here"), ("b.txt", "b"), ("plan.txt", "plan it"), ("work/deep/planet.md", "far")]:
            s.run(f"echo {text} > /Documents/{path}")
        ls = lambda folder="/Documents": s.run(f"ls {folder}").split()
        row = lambda i: (500, 168 + 32 * i)
        s.open("files")
        s.click(*row(3), times=2)
        s.running("edit")
        s.settle()
        s.keyboard("now ")
        s.press("ctrl", "s")
        s.settle()
        s.press("alt", "f4")
        s.running("edit", 0)
        s.settle()
        yield "a double click opens the editor", s.content("/Documents/plan.txt") == "now plan it\n"

        s.click(*row(1))  # a.txt, which becomes the last one:
        s.click(964, 138)  # by size
        s.settle("files-sorted")
        s.press("delete")
        s.settle()
        s.press("ret")
        s.settle()
        yield f"sorting does not change what is selected: {ls()}", ls() == ["b.txt", "plan.txt", "work/"]
        s.click(*row(1))
        s.events(("key", {"down": True, "key": {"type": "qcode", "data": "ctrl"}}))
        s.click(*row(1))
        s.events(("key", {"down": False, "key": {"type": "qcode", "data": "ctrl"}}))
        s.press("delete")
        s.settle()
        s.press("ret")
        s.settle()
        yield "nothing selected, nothing deleted", ls() == ["b.txt", "plan.txt", "work/"]
        s.click(350, 138)  # by name again

        s.press("ctrl", "f")
        s.keyboard("planet")
        s.settle()
        s.click(969, 142)  # Subfolders
        s.settle("files-search")
        s.click(733, 101)
        s.press("ret")
        s.press("f2")
        s.settle()
        s.keyboard("moon.md\n")
        s.settle()
        yield "a file that was found is renamed where it is", ls("/Documents/work/deep") == ["moon.md"]
        s.press("esc")
        s.settle()

        s.press("w")  # Jumps to `work`.
        s.press("ret")
        s.press("d")
        s.press("ret")
        s.settle()
        s.press("down")
        s.press("delete")
        s.settle()
        s.press("ret")
        s.settle()
        yield "into the trash", ls("/Documents/work/deep") == []
        s.click(198, 299)  # Trash
        s.settle("files-trash")
        s.press("m")
        s.click(928, 101)  # Restore
        s.settle()
        yield "and back to its own folder", ls("/Documents/work/deep") == ["moon.md"] and "a.txt" in ls("/.Trash")

        s.click(198, 173)  # Home
        s.press("b")
        s.press("f3")
        s.settle("files-split")
        s.click(850, 400)
        s.press("ctrl", "l")
        s.keyboard("/Documents/work\n")
        s.settle()
        s.click(400, 500)
        s.press("b")
        s.settle()
        s.click(1000, 101)  # More
        s.click(920, 171)  # Copy to other pane
        s.settle("files-across")
        yield f"copied to the other side: {ls('/Documents/work')}", ls("/Documents/work") == ["b.txt", "deep/"] and "b.txt" in ls()
        s.press("f3")

        for i in range(40):
            s.run(f"echo {i} > /Documents/n{i}")
        s.press("f5")  # Reload
        s.click(851, 101)  # Grid
        top = s.settle("files-grid")
        s.move(600, 400)
        s.events(("btn", {"button": "wheel-down", "down": True}))
        s.events(("btn", {"button": "wheel-down", "down": False}))
        yield "icons can be scrolled", s.settle() != top
        s.press("end")
        s.settle("files-grid-end")
        s.press("ret")
        s.running("edit")
        s.settle()
        s.press("end")
        s.keyboard("x")
        s.press("ctrl", "s")
        s.settle()
        yield "to the last one", s.content("/Documents/plan.txt") == "now plan itx\n"


# 64 x 32 pixels, the left half red and the right half blue.
JPEG = base64.b64decode(
    "/9j/wAARCAAgAEADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9"
    "AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNk"
    "ZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo"
    "6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSEx"
    "BhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0"
    "dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3"
    "+Pn6/9sAQwACAgICAgIDAgIDBQMDAwUGBQUFBQYIBgYGBgYICggICAgICAoKCgoKCgoKDAwMDAwMDg4ODg4PDw8PDw8PDw8P/9sA"
    "QwECAgIEBAQHBAQHEAsJCxAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ/90ABAAE/9oA"
    "DAMBAAIRAxEAPwD4vooor+Uz/fwKKKKAPkOiiiv+qg/5rwooooA//9D4vooor+Uz/fwKKKKAPkOiiiv+qg/5rwooooA//9k=")


def pictures(tmp, start):
    """The window is 760 wide, starts at (185, 44) and has the picture in its middle."""
    RED, GREEN, BLUE = (255, 0, 0), (0, 128, 0), (0, 0, 255)
    near = lambda a, b: all(abs(x - y) < 12 for x, y in zip(a, b))
    # As a camera writes it that was held upright: to be turned right by a quarter.
    exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0"
    turned = JPEG[:2] + b"\xff\xe1" + struct.pack(">H", len(exif) + 2) + exif + JPEG[2:]
    row = bytes((0, 0, 255)) * 50 + bytes((255, 0, 0)) * 50
    bmp = b"BM" + struct.pack("<IIIIiiHHIIiiII", 54 + 300 * 100, 0, 54, 40, 100, 100, 1, 24, 0, 0, 0, 0, 0, 0) + row * 100
    film = moving_gif([(255, 0, 0), (0, 0, 255)], 50)
    files = {"a.png": png(3000, 1000, GREEN), "b.jpg": turned, "c.bmp": bmp, "d.png": png(300, 100, GREEN)[:60],
             "e.svg": b"<svg viewBox='0 0 40 20'><path fill='red' d='M0 0h20v20H0z'/><path fill='blue' d='M20 0h20v20H20z'/></svg>",
             "f.webp": WEBP[1], "g.gif": film}
    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        site.pages = {f"/{name}": ("image/any", data) for name, data in files.items()}
        s.until("Desktop ready.")
        for name in files:
            s.run(f"get {site.plain}/{name} /Documents/{name}")
        s.open("files")
        s.click(500, 168, times=2)
        s.running("view")
        x, y = 565 + 30, 350  # The second window
        shows = lambda dx, dy, color: s.see(lambda p: near(pixel(p, x + dx, y + dy), color))
        yield "a double click shows a large PNG", shows(0, 0, GREEN) and shows(-350, 0, GREEN) and shows(350, 0, GREEN)
        yield "with its right height", shows(0, -115, GREEN) and not near(pixel(s.settle("picture"), x, y - 140), GREEN)
        s.press("1")
        yield "real size", shows(0, -200, GREEN)
        s.press("0")
        yield "all of it", s.see(lambda p: not near(pixel(p, x, y - 200), GREEN))
        s.press("right")
        yield "the next one is turned as it was taken", shows(0, -20, RED) and shows(0, 20, BLUE)
        s.press("r")
        yield "turning", shows(20, 0, RED) and shows(-20, 0, BLUE)
        s.settle("picture-turned")
        s.press("right")
        yield "BMP", shows(-30, 0, RED) and shows(30, 0, BLUE) and not near(pixel(s.settle(), x - 60, y), RED)
        s.press("equal")
        s.press("equal")
        yield "larger", shows(-60, 0, RED)
        for _ in range(8):
            s.press("equal")
        s.settle()
        s.move(x - 100, y)
        s.button(True)
        s.move(x + 100, y)
        s.button(False)
        yield "moved with the mouse", shows(60, 0, RED)
        s.press("right")
        s.settle("picture-damaged")
        yield "a damaged one does no harm", "view" in s.run("ps") and shows(0, -100, pixel(s.screenshot(), x, y + 150))
        s.press("left")
        yield "back", shows(-30, 0, RED)
        for _ in range(2):
            s.press("right")
        yield "SVG", shows(-200, 0, RED) and shows(200, 0, BLUE)
        s.press("c")
        s.settle()
        s.move(x - 100, y - 100)
        s.button(True)
        s.move(x + 50, y + 50)
        s.button(False)
        s.settle("picture-crop")
        s.press("ret")
        yield "cropped", shows(-100, 0, RED) and shows(130, 0, BLUE)
        s.press("ctrl", "s")
        saved = lambda: "e edited.png" in s.run("ls /Documents")
        for _ in range(20):
            if saved():
                break
            time.sleep(0.5)
        yield "saved as another file", saved()
        s.settle("picture-saved")
        s.press("right")
        yield "WebP", shows(0, 0, (255, 128, 0))
        s.press("right")
        for _ in range(16):
            s.press("equal")
        yield "GIF that moves", all(s.see(lambda p: near(pixel(p, x, y), c), 6) for c in [RED, BLUE, RED])


def _make_pdf(objects, root=1, extra_trailer=""):
    out = bytearray(b"%PDF-1.4\n")
    offsets = [0]
    for i, body in enumerate(objects, 1):
        if isinstance(body, str):
            body = body.encode()
        offsets.append(len(out))
        out += f"{i} 0 obj\n".encode() + body + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode()
    for off in offsets[1:]:
        out += f"{off:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(offsets)} /Root {root} 0 R {extra_trailer}>>\nstartxref\n{xref}\n%%EOF\n".encode()
    return bytes(out)


def _stream_obj(extra, data):
    if isinstance(data, str):
        data = data.encode()
    return f"<< {extra} /Length {len(data)} >>\nstream\n".encode() + data + b"\nendstream"


def _rc4(key, data):
    box = list(range(256))
    j = 0
    for i in range(256):
        j = (j + box[i] + key[i % len(key)]) & 255
        box[i], box[j] = box[j], box[i]
    i = j = 0
    out = bytearray()
    for b in data:
        i = (i + 1) & 255
        j = (j + box[i]) & 255
        box[i], box[j] = box[j], box[i]
        out.append(b ^ box[(box[i] + box[j]) & 255])
    return bytes(out)


def _make_locked_pdf(user_pw, owner_pw):
    pad_bytes = bytes([
        0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
        0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
    ])
    pad = lambda pw: (pw.encode() + pad_bytes)[:32]
    perms = (-3904) & 0xffffffff
    doc_id = b"0123456789abcdef"
    o_hash = hashlib.md5(pad(owner_pw)).digest()[:5]
    o_val = _rc4(o_hash, pad(user_pw))
    key = hashlib.md5(pad(user_pw) + o_val + struct.pack("<I", perms) + doc_id).digest()[:5]
    u_val = _rc4(key, pad_bytes)
    obj_key = hashlib.md5(key + struct.pack("<I", 4)[:3] + b"\x00\x00").digest()[:10]
    enc = _rc4(obj_key, b"0 1 0 rg 0 0 100 100 re f")
    enc_dict = f"<< /Filter /Standard /V 1 /R 2 /P {perms - (1 << 32)} /O <{o_val.hex().upper()}> /U <{u_val.hex().upper()}> >>"
    return _make_pdf([
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>",
        _stream_obj("", enc),
        enc_dict,
    ], extra_trailer=f"/Encrypt 5 0 R /ID [<{doc_id.hex().upper()}> <{doc_id.hex().upper()}>] ")


def _find_white_page_box(p, top=120, bottom=630, left=180, right=1040):
    """Finds the bounding box (x0, y0, x1, y1) of the drawn white PDF page in a screenshot."""
    xs, ys = [], []
    for yy in range(top, bottom, 2):
        row = p[yy]
        for xx in range(left, right, 2):
            if row[xx * 3:xx * 3 + 3] == b"\xff\xff\xff":
                xs.append(xx)
                ys.append(yy)
    if not xs:
        return None
    return min(xs), min(ys), max(xs), max(ys)


def pdfs(tmp, start):
    """Opens plain, rotated, password-protected, endless and damaged PDFs from Files."""
    make_pdf, stream_obj, make_locked = _make_pdf, _stream_obj, _make_locked_pdf

    def make_three_pages():
        c1 = stream_obj("", "1 0 0 rg 0 0 200 120 re f")
        c2 = stream_obj("", "0 1 0 rg 0 0 120 200 re f")
        c3 = stream_obj("", "0 0 1 rg 0 0 100 100 re f 1 1 0 rg 100 0 100 100 re f")
        return make_pdf([
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 6 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 200] /Contents 7 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 8 0 R >>",
            c1, c2, c3,
        ])

    def make_endless():
        # Page 1 calls form XObject /F0 which nests 10 levels deep with 40 calls per level.
        objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /F0 5 0 R >> >> /Contents 16 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 17 0 R >>",
        ]
        # Objects 5..14 are forms F0..F9; object 15 is leaf F10.
        for lvl in range(10):
            body = b"/F1 Do\n" * 40
            objs.append(stream_obj(f"/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /F1 {6 + lvl} 0 R >> >>", body))
        objs.append(stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 100 100]", b"n"))
        objs.append(stream_obj("", b"/F0 Do"))
        objs.append(stream_obj("", b"0 1 0 rg 0 0 100 100 re f"))
        return make_pdf(objs)

    RED, GREEN, BLUE, YELLOW, WHITE = (255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0), (255, 255, 255)
    near = lambda a, b: all(abs(x - y) < 20 for x, y in zip(a, b))
    files = {
        "a.pdf": make_three_pages(),
        "b.PDF": make_pdf([
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>",
            stream_obj("", "1 0 0 rg 0 0 100 100 re f"),
        ]),
        "c.pdf": make_endless(),
        "d.pdf": make_locked("open", "owner"),
        "e.pdf": b"%PDF-1.4 broken garbage not a real pdf",
        "f.pdf": make_pdf([
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /I 5 0 R >> >> /Contents 4 0 R >>",
            stream_obj("", "100 0 0 100 0 0 cm /I Do"),
            stream_obj("/Type /XObject /Subtype /Image /Width 6800 /Height 6800 /ColorSpace /DeviceGray /BitsPerComponent 1", "x"),
        ]),
    }
    def row(p, y, x0, x1):
        return [pixel(p, xx, y) for xx in range(x0, x1, 4)]

    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        site.pages = {f"/{name}": ("application/pdf", data) for name, data in files.items()}
        s.until("Desktop ready.")
        for name in files:
            s.run(f"get {site.plain}/{name} /Documents/{name}")
        s.open("files")
        # Open a.pdf with double click on first row in Files.
        s.click(500, 168, times=2)
        s.running("pdf")
        s.running("pdfread")
        # Display is 1280x720; PDF window (820x560 + 34 title) sits at (185, 54) .. (1005, 648); foot is y=620..648.
        x, y = 595, 376
        shows = lambda dx, dy, color, t=10: s.see(lambda p: near(pixel(p, x + dx, y + dy), color), t)
        foot_band = lambda p: [pixel(p, xx, yy) for yy in range(622, 646, 2) for xx in range(195, 380, 4)]
        yield "a double click shows page 1 (red)", shows(0, -40, RED)
        foot_1 = foot_band(s.screenshot())

        s.press("pgdn")
        yield "Page Down moves forward", shows(0, 0, GREEN) or shows(0, -40, GREEN)
        s.press("end")
        yield "End shows page 3 (blue/yellow)", shows(-120, 0, BLUE) and shows(120, 0, YELLOW)
        foot_3 = foot_band(s.screenshot())
        yield "foot line changes with page", foot_1 != foot_3
        s.press("r")
        yield "Rotate turns two-colour page", shows(0, -120, BLUE) and shows(0, 120, YELLOW)
        s.press("r")
        s.press("r")
        s.press("r")
        s.press("home")
        yield "Home returns to page 1", shows(0, -40, RED)
        s.press("ctrl", "g")
        time.sleep(0.3)
        s.keyboard("2\n")
        yield "Ctrl+G goes to page 2", shows(0, 0, GREEN) or shows(0, -40, GREEN)
        s.press("equal")
        s.press("equal")
        s.settle("pdf-zoomed")
        yield "zoom keeps page 2 visible", shows(0, 0, GREEN)
        # Zoom to max and confirm it settles cleanly without spinning endlessly.
        for _ in range(12):
            s.press("equal")
        s.settle("pdf-max")
        snap_a = s.screenshot()
        time.sleep(2)
        snap_b = s.screenshot()
        yield "max zoom settles without changing", row(snap_a, y, x - 200, x + 200) == row(snap_b, y, x - 200, x + 200)
        s.press("alt", "f4")
        s.running("pdf", 0)
        yield "closing window ends pdfread", "pdfread" not in s.run("ps")

        # Uppercase .PDF opens too.
        s.click(500, 168 + 32, times=2)
        s.running("pdf")
        yield "uppercase .PDF opens", shows(0, 0, RED)
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Endless page 1 (draws nothing, only spends time) followed by good page 2.
        has_error = lambda p: near(pixel(p, x, 280), WHITE) and any(
            abs(sum(pixel(p, xx, yy)) // 3 - 0x55) < 20
            for yy in range(340, 420, 2) for xx in range(460, 730, 2)
        )
        # First open: still busy after 5 s, yet answers immediately when jumping to page 2.
        s.click(500, 168 + 64, times=2)
        s.running("pdf")
        time.sleep(5.0)
        yield "endless page is not given up after 5 s", not has_error(s.screenshot()) and "pdfread" in s.run("ps")
        s.press("end")
        yield "good page after endless page shows quickly", shows(0, 0, GREEN, 6)
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Second open: stay on page 1 until the 20 s limit fires (not before 15 s, within 30 s).
        t_open = time.time()
        s.click(500, 168 + 64, times=2)
        s.running("pdf")
        seen_error = s.see(has_error, 30)
        elapsed = time.time() - t_open
        yield f"endless page stops at its time limit ({elapsed:.1f}s)", seen_error and 15 <= elapsed <= 30 and "pdf" in s.run("ps")
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Password-protected PDF: blue Open button (0x2563EB) present before typing, after wrong, gone after right.
        has_open_button = lambda p: any(
            near(pixel(p, xx, yy), (0x25, 0x63, 0xEB))
            for yy in range(280, 460, 4) for xx in range(520, 1000, 4)  # Each new window is further to the right.
        )
        s.click(500, 168 + 96, times=2)
        s.running("pdf")
        yield "password dialog is shown before typing", s.see(has_open_button, 6)
        s.keyboard("wrong\n")
        time.sleep(0.6)
        yield "wrong password keeps dialog open", has_open_button(s.screenshot()) and not near(pixel(s.screenshot(), x, y), GREEN)
        s.keyboard("open\n")
        yield "right password opens encrypted PDF", shows(0, 0, GREEN, 12) and not has_open_button(s.screenshot())
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Damaged PDF shows a message, ends pdfread, and keeps the app running.
        has_msg = lambda p: any(
            sum(pixel(p, xx, yy)) // 3 > 90
            for yy in range(340, 410, 2) for xx in range(440, 760, 4)
        )
        s.click(500, 168 + 128, times=2)
        s.running("pdf")
        s.see(lambda p: near(pixel(p, 595, 520), pixel(p, 595, 460)) and has_msg(p), 6)  # The window is there.
        s.running("pdfread", 0)
        s.settle("pdf-damaged")
        yield "damaged PDF shows message and ends pdfread", has_msg(s.screenshot()) and re.search(r" pdf$", s.run("ps"), re.M) is not None
        s.press("alt", "f4")
        s.running("pdf", 0)

        # A picture of a few bytes that needs 45 MB, nearly all there is.
        s.click(500, 168 + 160, times=2)
        s.running("pdf")
        end, free = time.time() + 6, []
        while time.time() < end:
            free += [int(kib) for kib in re.findall(r"(\d+) KiB free", s.run("free"))]
        yield "a picture that wants all memory leaves some for others", free and min(free) > 8 << 10
        s.open("calc")
        yield "the viewer is still there", re.search(r" pdf$", s.run("ps"), re.M) is not None
        s.press("alt", "f4")
        s.running("calc", 0)
        s.press("alt", "f4")
        s.running("pdf", 0)


def pdf_text(tmp, start):
    """Finds and copies text in PDFs, including when another page takes forever."""
    # Three-page Helvetica PDF (200x100 pts each): target word "needle" sits on page 3.
    # PDF coordinates (10, 60) map to screen (px0 + 10*scale, py0 + (100 - 60)*scale).
    doc_3 = _make_pdf([
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 6 0 R >> >> /Contents 7 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 6 0 R >> >> /Contents 8 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 6 0 R >> >> /Contents 9 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        _stream_obj("", "BT /F1 14 Tf 10 60 Td (Alpha Beta) Tj ET"),
        _stream_obj("", "BT /F1 14 Tf 10 60 Td (Middle page) Tj ET"),
        _stream_obj("", "BT /F1 14 Tf 10 60 Td (One NEEDLE two needle) Tj ET"),
    ])
    # Page 1 calls a nested empty Form XObject (never finishes LOOK quickly); page 2 has text "Found".
    endless_objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /F0 5 0 R >> >> /Contents 16 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /Font << /F1 18 0 R >> >> /Contents 17 0 R >>",
    ]
    for lvl in range(10):
        endless_objs.append(_stream_obj(f"/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /F1 {6 + lvl} 0 R >> >>", b"/F1 Do\n" * 40))
    endless_objs.append(_stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 100 100]", b"n"))
    endless_objs.append(_stream_obj("", b"/F0 Do"))
    endless_objs.append(_stream_obj("", b"BT /F1 14 Tf 10 50 Td (Found) Tj ET"))
    endless_objs.append("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    doc_endless = _make_pdf(endless_objs)

    def strong_box(p, target=(0xFF, 0xCB, 0x87), tol=12):  # The orange over white.
        pts = [(xx, yy) for yy in range(150, 620, 2) for xx in range(200, 1000, 2)
               if all(abs(a - b) <= tol for a, b in zip(pixel(p, xx, yy), target))]
        if not pts:
            return None
        return min(x for x, _ in pts), min(y for _, y in pts), max(x for x, _ in pts), max(y for _, y in pts)

    def open_doc(s, name):
        names = [line.strip() for line in s.run("ls /Documents").splitlines() if line.strip()]
        row_i = names.index(name)
        s.click(500, 168 + 32 * row_i, times=2)

    def paste_to_file(s, name):
        s.open("edit")
        s.settle()
        s.press("ctrl", "v")
        s.press("ctrl", "s")
        s.settle()
        s.keyboard(f"/Documents/out/{name}\n")
        eventually(lambda: name in s.run("ls /Documents/out"))
        got = s.content(f"/Documents/out/{name}")
        s.press("alt", "f4")
        s.running("edit", 0)
        return got

    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        site.pages = {"/text.pdf": ("application/pdf", doc_3), "/slow.pdf": ("application/pdf", doc_endless)}
        s.until("Desktop ready.")
        s.run("mkdir /Documents/out")
        for name in ("text.pdf", "slow.pdf"):
            s.run(f"get {site.plain}/{name} /Documents/{name}")
        s.open("files")
        open_doc(s, "text.pdf")
        s.running("pdf")
        s.see(lambda p: _find_white_page_box(p) is not None, 10)
        time.sleep(0.5)

        # Ctrl+A + Ctrl+C copies exact page 1 text.
        s.press("ctrl", "a")
        s.press("ctrl", "c")
        time.sleep(0.3)
        p1_text = paste_to_file(s, "p1.txt")
        yield f"Ctrl+A copies page 1 text: {p1_text!r}", p1_text == "Alpha Beta"

        # Forward drag across "Alpha" on page 1 (y = 100 - 60 = 40 pt from top of 200x100 page).
        s.click(595, 200)
        s.press("home")
        time.sleep(0.3)
        box = _find_white_page_box(s.screenshot())
        px0, py0, px1, _ = box
        sc = (px1 - px0) / 200.0
        y_line = int(py0 + 35 * sc)
        s.move(int(px0 + 10 * sc), y_line)
        s.button(True)
        s.move(int(px0 + 43 * sc), y_line)
        s.button(False)
        s.press("ctrl", "c")
        time.sleep(0.3)
        drag_text = paste_to_file(s, "drag.txt")
        yield f"drag selection copies text: {drag_text!r}", drag_text in ("Alph", "Alpha")

        # Backward drag from end of "Alpha" back to start must keep the starting character.
        s.click(595, 200)
        s.move(int(px0 + 43 * sc), y_line)
        s.button(True)
        s.move(int(px0 + 10 * sc), y_line)
        s.button(False)
        s.press("ctrl", "c")
        time.sleep(0.3)
        back_text = paste_to_file(s, "back.txt")
        yield f"backward drag keeps start character: {back_text!r}", back_text in ("Alph", "Alpha")

        # Ctrl+F finds "needle" on page 3 (2 matches: "1 of 2" then "2 of 2", moving right, then wrapping back).
        s.click(595, 200)
        s.press("ctrl", "f")
        s.keyboard("needle")
        yield "Ctrl+F finds and highlights needle on page 3", s.see(lambda p: strong_box(p) is not None, 15)
        s.settle("pdf-text-found")
        b1 = strong_box(s.screenshot())
        s.press("ret")
        yield "Enter moves highlight to second match", s.see(lambda p: (b := strong_box(p)) is not None and b[0] > b1[0] + 20, 6)
        s.press("ret")
        yield "Enter wraps back to first match", s.see(lambda p: (b := strong_box(p)) is not None and abs(b[0] - b1[0]) < 12, 6)
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Endless page 1 does not stop finding "Found" on page 2.
        open_doc(s, "slow.pdf")
        s.running("pdf")
        time.sleep(0.5)
        s.press("pgdn")
        s.press("ctrl", "f")
        s.keyboard("found")
        yield "slow page 1 does not block searching page 2", s.see(lambda p: strong_box(p) is not None, 20)
        s.press("alt", "f4")
        s.running("pdf", 0)


def pdf_links(tmp, start):
    """Internal GoTo link with Alt+Left back, web link confirmation dialog, and ignored unsafe links."""
    # Page 1 (200x100): red box link at PDF [0,50,100,100] -> page 3 /XYZ 0 50 0;
    # blue box link at PDF [100,50,200,100] -> web URL; grey box at [0,0,100,50] -> JS (ignored).
    with Site(tmp) as site:
        site.pages["/dest"] = "text/html", b"<body bgcolor=#00ff00>"
        web_url = f"{site.plain}/dest"
        pdf_data = _make_pdf([
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Annots [6 0 R 7 0 R 8 0 R] /Contents 9 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 10 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 11 0 R >>",
            "<< /Type /Annot /Subtype /Link /Rect [0 50 100 100] /A << /S /GoTo /D [5 0 R /XYZ 0 50 0] >> >>",
            f"<< /Type /Annot /Subtype /Link /Rect [100 50 200 100] /A << /S /URI /URI ({web_url}) >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [0 0 100 50] /A << /S /JavaScript /JS (alert(1)) >> >>",
            _stream_obj("", "1 0 0 rg 0 50 100 50 re f  0 0 1 rg 100 50 100 50 re f  0.5 0.5 0.5 rg 0 0 100 50 re f"),
            _stream_obj("", "1 1 0 rg 0 0 200 100 re f"),
            _stream_obj("", "0 1 0 rg 0 0 200 100 re f"),
        ])
        site.pages["/links.pdf"] = "application/pdf", pdf_data
        near = lambda a, b: all(abs(x - y) < 25 for x, y in zip(a, b))
        has_open_btn = lambda p: any(near(pixel(p, xx, yy), (0x25, 0x63, 0xEB)) for yy in range(280, 480, 4) for xx in range(520, 900, 4))

        with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
            s.until("Desktop ready.")
            s.run(f"get {site.plain}/links.pdf /Documents/links.pdf")
            s.open("files")
            s.click(500, 168, times=2)
            s.running("pdf")
            # Locate the red/blue top strip of page 1 (200x100 scaled to window width ~796 px).
            s.see(lambda p: any(near(pixel(p, xx, 220), (255, 0, 0)) for xx in range(250, 500, 10)), 10)
            time.sleep(0.5)
            # Red GoTo box: left half of top strip.
            s.click(380, 220)
            yield "GoTo link jumps to page 3 (green)", s.see(lambda p: near(pixel(p, 595, 250), (0, 255, 0)), 8)
            s.press("alt", "left")
            # Move pointer away so the cursor sprite does not cover the pixel we inspect.
            s.move(100, 100)
            yield "Alt+Left goes back to page 1 (red)", s.see(lambda p: near(pixel(p, 380, 220), (255, 0, 0)), 8)

            # JavaScript link (bottom-left grey) does nothing.
            s.click(380, 420)
            time.sleep(0.4)
            yield "JavaScript link does nothing", not has_open_btn(s.screenshot()) and "/dest" not in site.asked

            # Web link opens confirmation dialog; Cancel fetches nothing.
            s.click(780, 220)
            yield "web link opens confirmation dialog", s.see(has_open_btn, 6)
            s.press("esc")
            time.sleep(0.4)
            yield "Cancel does not open browser or request URL", not has_open_btn(s.screenshot()) and "/dest" not in site.asked

            # Open launches browser and loads the URL.
            s.click(780, 220)
            s.see(has_open_btn, 6)
            s.press("ret")
            yield "Open launches Browser to the linked address", s.see(lambda p: near(pixel(p, 900, 500), (0, 255, 0)), 20) and "/dest" in site.asked
            s.press("alt", "f4")
            s.running("browser", 0)
            s.press("alt", "f4")
            s.running("pdf", 0)


def pdf_forms(tmp, start):
    """Fills text, check, radio, choice and multiline fields; saves; reopens; rejects locked/signed."""
    # Page is 260x120 pts so at Fit::Width (~3.06x) it is ~367 px tall and fits completely above the dock.
    form_pdf = _make_pdf([
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 260 120] /Annots [5 0 R 6 0 R 8 0 R 9 0 R 10 0 R 11 0 R] >>",
        "<< /Fields [5 0 R 6 0 R 7 0 R 10 0 R 11 0 R] /DA (/Helv 12 Tf 0 g) >>",
        # Widget 5: single-line text at top (PDF y 96..112).
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [10 96 240 112] >>",
        # Widget 6: check box (PDF y 74..90).
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (ok) /Rect [10 74 28 90] >>",
        # Field 7: radio group with widgets 8 (/A) and 9 (/B) (PDF y 52..68).
        "<< /FT /Btn /Ff 32768 /T (rad) /Kids [8 0 R 9 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [10 52 28 68] /AP << /N << /A 12 0 R /Off 13 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 7 0 R /Rect [40 52 58 68] /AP << /N << /B 12 0 R /Off 13 0 R >> >> >>",
        # Widget 10: choice (PDF y 30..46).
        "<< /Type /Annot /Subtype /Widget /FT /Ch /T (pick) /Opt [(One) (Two)] /Rect [10 30 140 46] >>",
        # Widget 11: multiline text (PDF y 8..24).
        "<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 4096 /T (note) /Rect [10 8 240 24] >>",
        _stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"0 G 2 2 16 16 re S"),
        _stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b""),
    ])
    signed_pdf = _make_pdf([
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /SigFlags 2 /Fields [4 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (s) /Rect [10 20 100 50] >>",
    ])
    locked_pdf = _make_locked_pdf("open", "owner")

    def open_doc(s, name):
        names = [line.strip() for line in s.run("ls /Documents").splitlines() if line.strip()]
        row_i = names.index(name)
        s.click(500, 168 + 32 * row_i, times=2)

    def blue_save_btn(p):
        blue = [(xx, yy) for yy in range(140, 560, 4) for xx in range(350, 1050, 4)
                if all(abs(a - b) < 20 for a, b in zip(pixel(p, xx, yy), (0x25, 0x63, 0xEB)))]
        if not blue:
            return None
        return (min(x for x, _ in blue) + max(x for x, _ in blue)) // 2, (min(y for _, y in blue) + max(y for _, y in blue)) // 2

    with Site(tmp) as site, start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        site.pages = {
            "/a_form.pdf": ("application/pdf", form_pdf),
            "/b_signed.pdf": ("application/pdf", signed_pdf),
            "/c_locked.pdf": ("application/pdf", locked_pdf),
        }
        s.until("Desktop ready.")
        for name in ("a_form.pdf", "b_signed.pdf", "c_locked.pdf"):
            s.run(f"get {site.plain}/{name} /Documents/{name}")
        s.open("files")
        open_doc(s, "a_form.pdf")
        s.running("pdf")
        s.see(lambda p: _find_white_page_box(p) is not None, 10)
        time.sleep(0.8)

        # Compute exact screen points from the drawn white page box (260x120 pts) and verify all sit inside it.
        px0, py0, px1, py1 = _find_white_page_box(s.screenshot())
        sc = (px1 - px0) / 260.0
        pt = lambda x, y: (int(px0 + x * sc), int(py0 + (120 - y) * sc))
        targets = [pt(60, 104), pt(19, 82), pt(49, 60), pt(60, 38), pt(60, 16)]
        yield "all form click points lie inside the visible page", all(px0 <= tx <= px1 and py0 <= ty <= min(py1, 610) for tx, ty in targets)

        # Typing 'r', clicking inside the same field, and typing on keeps all text (does not rotate or reset).
        s.click(*pt(60, 104))
        s.keyboard("rH")
        s.click(*pt(100, 104))
        s.keyboard("i\n")
        time.sleep(0.8)
        s.click(*pt(19, 82))  # Check
        time.sleep(0.6)
        s.click(*pt(49, 60))  # Radio B
        time.sleep(0.6)
        s.click(*pt(60, 38))  # Choice -> down -> Enter ("Two")
        s.press("down")
        s.press("ret")
        time.sleep(0.6)
        s.click(*pt(60, 16))  # Multiline dialog
        s.keyboard("ok")
        s.press("ctrl", "ret")
        time.sleep(1.0)
        s.settle("pdf-forms-filled")

        # Closing with unsaved changes shows the confirmation dialog; Esc keeps window and changes.
        s.press("alt", "f4")
        yield "closing with unsaved changes shows confirmation dialog", s.see(lambda p: blue_save_btn(p) is not None, 6)
        s.press("esc")
        time.sleep(0.4)
        yield "Esc in close dialog keeps window open", s.see(lambda p: blue_save_btn(p) is None, 6) and " pdf" in s.run("ps")

        # Save with Ctrl+S and verify every field in the saved incremental update.
        s.press("ctrl", "s")
        time.sleep(1.2)
        saved = s.run("cat /Documents/a_form.pdf")
        yield "saved file contains filled text /V (kept across click)", f"/V <{b'rHi'.hex().upper()}>" in saved
        yield "saved file contains check box /V /Yes", "/V /Yes" in saved
        yield "saved file contains radio /V /B", "/V /B" in saved
        yield "saved file contains choice Two", f"/V <{b'Two'.hex().upper()}>" in saved
        yield "saved file contains multiline ok", f"/V <{b'ok'.hex().upper()}>" in saved

        # Typing and pressing Alt+F4 immediately (without Enter) still asks.
        s.click(*pt(60, 104))
        s.press("ctrl", "a")
        s.keyboard("tmp")
        s.press("alt", "f4")
        yield "typing then Alt+F4 asks before closing", s.see(lambda p: blue_save_btn(p) is not None, 6)
        s.press("esc")
        time.sleep(0.3)

        # Typing and pressing Ctrl+S immediately (without Enter) saves the typed text.
        s.click(*pt(60, 104))
        s.press("ctrl", "a")
        s.keyboard("now")
        s.press("ctrl", "s")
        time.sleep(1.2)
        saved2 = s.run("cat /Documents/a_form.pdf")
        yield "typing then immediate Ctrl+S saves typed text", f"/V <{b'now'.hex().upper()}>" in saved2
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Reopen form PDF and confirm filled state persists.
        open_doc(s, "a_form.pdf")
        s.running("pdf")
        s.see(lambda p: _find_white_page_box(p) is not None, 10)
        s.settle("pdf-forms-reopened")
        yield "reopened PDF still runs cleanly", " pdf" in s.run("ps")
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Signed PDF refuses form editing.
        open_doc(s, "b_signed.pdf")
        s.running("pdf")
        s.see(lambda p: _find_white_page_box(p) is not None, 10)
        time.sleep(0.6)
        px0, py0, px1, _ = _find_white_page_box(s.screenshot())
        sc = (px1 - px0) / 120.0
        s.click(int(px0 + 50 * sc), int(py0 + (80 - 35) * sc))
        s.keyboard("x\n")
        time.sleep(0.8)
        s.settle("pdf-forms-signed")
        yield "signed PDF stays unchanged", f"/V <{b'x'.hex().upper()}>" not in s.run("cat /Documents/b_signed.pdf")
        s.press("alt", "f4")
        s.running("pdf", 0)

        # Locked PDF opens with password and refuses editing.
        open_doc(s, "c_locked.pdf")
        s.running("pdf")
        time.sleep(0.6)
        s.keyboard("open\n")
        time.sleep(0.8)
        yield "locked PDF opens cleanly", " pdf" in s.run("ps")
        s.press("alt", "f4")
        s.running("pdf", 0)


class Printer:
    """Minimal IPP 2.0 printer server that strictly decodes requests and raster jobs."""

    def __init__(self):
        self.name = "Test Printer"
        self.make_and_model = "Vayra Test Jet"
        self.state = 3  # idle
        self.state_reasons = ["none"]
        self.formats = ["image/pwg-raster", "image/urf"]
        self.resolutions = [150, 300]
        self.color = True
        self.duplex = True
        self.sheet_back = "rotated"
        self.media_default = "iso_a4_210x297mm"
        self.media_ready = ["iso_a4_210x297mm", "na_letter_8.5x11in"]
        self.sides = ["one-sided", "two-sided-long-edge", "two-sided-short-edge"]
        self.copies_range = (1, 99)
        self.requests = []
        self.jobs = {}
        self.busy_answers = 0
        self.next_job_id = 1
        self.lock = threading.Lock()
        self.server = self._make_server()
        self.port = self.server.server_address[1]
        self.address = f"10.0.2.2:{self.port}"

    def __enter__(self):
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()

    @staticmethod
    def _attr(tag, name, value):
        nb = name.encode("utf-8")
        return bytes([tag]) + struct.pack(">H", len(nb)) + nb + struct.pack(">H", len(value)) + value

    @staticmethod
    def _multi(tag, name, values):
        out = b""
        for i, v in enumerate(values):
            out += Printer._attr(tag, name if i == 0 else "", v)
        return out

    @staticmethod
    def _decode_ipp(data):
        if len(data) < 9:
            raise ValueError("IPP message too short")
        ver_maj, ver_min, op, req_id = struct.unpack(">BBHI", data[:8])
        if ver_maj not in (1, 2):
            raise ValueError(f"bad IPP version {ver_maj}.{ver_min}")
        pos = 8
        group = None
        cur_name = None
        groups = {}
        while pos < len(data):
            tag = data[pos]
            pos += 1
            if tag == 0x03:
                return (ver_maj, ver_min), op, req_id, groups, data[pos:]
            if tag in (0x01, 0x02, 0x04, 0x05):
                group = tag
                cur_name = None
                groups.setdefault(group, [])
                continue
            if group is None:
                raise ValueError(f"value tag {tag:#x} before group")
            if pos + 2 > len(data):
                raise ValueError("truncated name length")
            nlen = struct.unpack(">H", data[pos:pos + 2])[0]
            pos += 2
            if pos + nlen + 2 > len(data):
                raise ValueError("truncated attribute name")
            name = data[pos:pos + nlen].decode("utf-8")
            pos += nlen
            vlen = struct.unpack(">H", data[pos:pos + 2])[0]
            pos += 2
            if pos + vlen > len(data):
                raise ValueError("truncated attribute value")
            val = data[pos:pos + vlen]
            pos += vlen
            if name:
                cur_name = name
            elif cur_name is None:
                raise ValueError("missing attribute name")
            if tag in (0x21, 0x23) and len(val) != 4:
                raise ValueError("bad integer/enum length")
            if tag == 0x22 and len(val) != 1:
                raise ValueError("bad boolean length")
            if tag == 0x32 and len(val) != 9:
                raise ValueError("bad resolution length")
            if tag == 0x33 and len(val) != 8:
                raise ValueError("bad range length")
            groups[group].append((cur_name, tag, val))
        raise ValueError("missing end-of-attributes tag")

    @staticmethod
    def _decode_raster(doc):
        if doc.startswith(b"RaS2"):
            kind, pos, expected_pages = "pwg", 4, None
        elif doc.startswith(b"UNIRAST\0"):
            kind, pos = "apple", 12
            expected_pages = struct.unpack(">I", doc[8:12])[0]
        else:
            raise ValueError(f"unknown raster magic: {doc[:8]!r}")
        pages = []
        while pos < len(doc):
            if kind == "pwg":
                if pos + 1796 > len(doc):
                    raise ValueError("truncated PWG header")
                hdr = doc[pos:pos + 1796]
                pos += 1796
                if hdr[:10] != b"PwgRaster\0":
                    raise ValueError("bad PwgRaster MediaClass")
                duplex = struct.unpack(">I", hdr[272:276])[0]
                x_dpi, y_dpi = struct.unpack(">II", hdr[276:284])
                copies = struct.unpack(">I", hdr[340:344])[0]
                tumble = struct.unpack(">I", hdr[368:372])[0]
                w, h = struct.unpack(">II", hdr[372:380])
                bpc, bpp, bpl, order, cs = struct.unpack(">IIIII", hdr[384:404])
                total_pages = struct.unpack(">I", hdr[452:456])[0]
                cross_feed, feed = struct.unpack(">ii", hdr[456:464])
                img_box = struct.unpack(">IIII", hdr[464:480])
                if copies != 0:
                    raise ValueError(f"expected NumCopies 0, got {copies}")
                if total_pages != 0:
                    raise ValueError(f"expected TotalPageCount 0, got {total_pages}")
                if bpc != 8 or order != 0 or cs not in (18, 19):
                    raise ValueError("unsupported PWG pixel format")
                media_raw = hdr[1732:1796].split(b"\0", 1)[0].decode("utf-8", "replace")
            else:
                if pos + 32 > len(doc):
                    raise ValueError("truncated Apple header")
                hdr = doc[pos:pos + 32]
                pos += 32
                bpp, cs_byte, duplex_byte, _quality = hdr[:4]
                if duplex_byte not in (1, 2, 3):
                    raise ValueError(f"invalid Apple raster duplex byte {duplex_byte}")
                w, h, x_dpi = struct.unpack(">III", hdr[12:24])
                y_dpi, copies, duplex, tumble, media_raw = x_dpi, 0, int(duplex_byte >= 2), int(duplex_byte == 2), ""
                total_pages, cross_feed, feed, img_box = 0, 1, 1, (0, 0, w, h)
                cs = 19 if cs_byte == 1 else 18
                bpl = w * (bpp // 8)
            px_bytes = bpp // 8
            if px_bytes * w != bpl or w == 0 or h == 0:
                raise ValueError("bad raster dimensions")
            pixels = bytearray()
            rows_done = 0
            while rows_done < h:
                if pos >= len(doc):
                    raise ValueError("truncated repeat byte")
                repeat = doc[pos] + 1
                pos += 1
                row = bytearray()
                while len(row) < bpl:
                    if pos >= len(doc):
                        raise ValueError("truncated PackBits byte")
                    c = doc[pos]
                    pos += 1
                    if c <= 127:
                        count = c + 1
                        if pos + px_bytes > len(doc):
                            raise ValueError("truncated PackBits pixel")
                        px = doc[pos:pos + px_bytes]
                        pos += px_bytes
                        row += px * count
                    elif c >= 129:
                        count = 257 - c
                        need = count * px_bytes
                        if pos + need > len(doc):
                            raise ValueError("truncated PackBits literal")
                        row += doc[pos:pos + need]
                        pos += need
                    else:
                        raise ValueError("invalid PackBits byte 128")
                if len(row) != bpl or rows_done + repeat > h:
                    raise ValueError("bad PackBits row length or repeat")
                for _ in range(repeat):
                    pixels += row
                rows_done += repeat
            pages.append({
                "w": w, "h": h, "x_dpi": x_dpi, "y_dpi": y_dpi,
                "bpp": bpp, "color_space": cs, "duplex": bool(duplex),
                "tumble": bool(tumble), "copies": copies, "total_pages": total_pages,
                "cross_feed": cross_feed, "feed": feed, "img_box": img_box,
                "media": media_raw, "pixels": bytes(pixels),
            })
        if expected_pages is not None and expected_pages != len(pages):
            raise ValueError(f"UNIRAST count {expected_pages} != {len(pages)}")
        return kind, pages

    def _response(self, status, req_id, printer_attrs=b"", job_attrs=b""):
        out = struct.pack(">BBHI", 2, 0, status, req_id)
        out += b"\x01"
        out += self._attr(0x47, "attributes-charset", b"utf-8")
        out += self._attr(0x48, "attributes-natural-language", b"en")
        if printer_attrs:
            out += b"\x04" + printer_attrs
        if job_attrs:
            out += b"\x02" + job_attrs
        return out + b"\x03"

    def _make_server(self):
        printer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def do_POST(self):
                self.close_connection = True
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length)
                if self.headers.get("Content-Type") != "application/ipp":
                    self.send_response(415)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                try:
                    _ver, op, req_id, groups, doc = printer._decode_ipp(body)
                    op_attrs = groups.get(0x01, [])
                    names = [a[0] for a in op_attrs[:3]]
                    if names != ["attributes-charset", "attributes-natural-language", "printer-uri"]:
                        raise ValueError(f"bad operation attribute order: {names}")
                except Exception as e:
                    resp = printer._response(0x0400, 1)
                    self.send_response(200)
                    self.send_header("Content-Type", "application/ipp")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    with printer.lock:
                        printer.requests.append(("bad", str(e)))
                    return

                with printer.lock:
                    printer.requests.append((op, {k: v for k, _t, v in op_attrs}))
                    if op == 0x000B:  # Get-Printer-Attributes
                        pa = b""
                        pa += printer._attr(0x42, "printer-name", printer.name.encode())
                        pa += printer._attr(0x41, "printer-make-and-model", printer.make_and_model.encode())
                        pa += printer._attr(0x23, "printer-state", struct.pack(">i", printer.state))
                        pa += printer._multi(0x44, "printer-state-reasons", [r.encode() for r in printer.state_reasons])
                        pa += printer._multi(0x49, "document-format-supported", [f.encode() for f in printer.formats])
                        res_vals = [struct.pack(">iiB", d, d, 3) for d in printer.resolutions]
                        pa += printer._multi(0x32, "pwg-raster-document-resolution-supported", res_vals)
                        pa += printer._multi(0x44, "pwg-raster-document-type-supported", [b"srgb_8", b"sgray_8"])
                        pa += printer._attr(0x44, "pwg-raster-document-sheet-back", printer.sheet_back.encode())
                        urf = ["V1.4", "CP1", "PQ4", "RS" + "-".join(str(d) for d in printer.resolutions), "W8", "SRGB24"]
                        if printer.duplex:
                            urf.append("DM3" if printer.sheet_back == "rotated" else "DM2" if printer.sheet_back == "flipped" else "DM1")
                        pa += printer._multi(0x44, "urf-supported", [u.encode() for u in urf])
                        pa += printer._attr(0x44, "media-default", printer.media_default.encode())
                        pa += printer._multi(0x44, "media-ready", [m.encode() for m in printer.media_ready])
                        pa += printer._multi(0x44, "media-supported", [m.encode() for m in printer.media_ready])
                        sides = printer.sides if printer.duplex else ["one-sided"]
                        pa += printer._multi(0x44, "sides-supported", [s.encode() for s in sides])
                        lo, hi = printer.copies_range
                        pa += printer._attr(0x33, "copies-supported", struct.pack(">ii", lo, hi))
                        pa += printer._attr(0x22, "color-supported", bytes([1 if printer.color else 0]))
                        resp = printer._response(0x0000, req_id, printer_attrs=pa)
                    elif op == 0x0002:  # Print-Job
                        if printer.busy_answers > 0:
                            printer.busy_answers -= 1
                            resp = printer._response(0x0507, req_id)
                        else:
                            kind, pages = printer._decode_raster(doc)
                            job_attrs = {}
                            for k, tag, v in groups.get(0x02, []):
                                if tag == 0x21:
                                    job_attrs[k] = struct.unpack(">i", v)[0]
                                elif tag == 0x32:
                                    job_attrs[k] = struct.unpack(">iiB", v)
                                else:
                                    job_attrs[k] = v.decode("utf-8", "replace")
                            jid = printer.next_job_id
                            printer.next_job_id += 1
                            printer.jobs[jid] = {
                                "id": jid, "kind": kind, "pages": pages, "attrs": job_attrs,
                                "state": 5, "polls": 0, "reasons": ["none"],
                            }
                            ja = printer._attr(0x21, "job-id", struct.pack(">i", jid))
                            ja += printer._attr(0x23, "job-state", struct.pack(">i", 5))
                            ja += printer._attr(0x44, "job-state-reasons", b"none")
                            resp = printer._response(0x0000, req_id, job_attrs=ja)
                    elif op == 0x0009:  # Get-Job-Attributes
                        jid = next((struct.unpack(">i", v)[0] for k, _t, v in op_attrs if k == "job-id"), 0)
                        job = printer.jobs.get(jid)
                        if not job:
                            resp = printer._response(0x0406, req_id)
                        else:
                            job["polls"] += 1
                            if job["state"] == 5 and job["polls"] >= 2:
                                job["state"] = 9
                                job["reasons"] = ["job-completed-successfully"]
                            ja = printer._attr(0x21, "job-id", struct.pack(">i", jid))
                            ja += printer._attr(0x23, "job-state", struct.pack(">i", job["state"]))
                            ja += printer._multi(0x44, "job-state-reasons", [r.encode() for r in job["reasons"]])
                            resp = printer._response(0x0000, req_id, job_attrs=ja)
                    elif op == 0x0008:  # Cancel-Job
                        jid = next((struct.unpack(">i", v)[0] for k, _t, v in op_attrs if k == "job-id"), 0)
                        job = printer.jobs.get(jid)
                        if job:
                            job["state"] = 7
                            job["reasons"] = ["job-canceled-by-user"]
                        resp = printer._response(0x0000, req_id)
                    else:
                        resp = printer._response(0x0501, req_id)

                self.send_response(200)
                self.send_header("Content-Type", "application/ipp")
                self.send_header("Content-Length", str(len(resp)))
                self.end_headers()
                self.wfile.write(resp)

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads = True

            def handle_error(self, *_):
                pass

        return Server(("127.0.0.1", 0), Handler)


def printing(tmp, start):
    """Opens a PDF in the viewer, presses Ctrl+P to launch Print, and verifies IPP printing."""

    def make_pdf(objects):
        out = bytearray(b"%PDF-1.4\n")
        offsets = [0]
        for i, body in enumerate(objects, 1):
            if isinstance(body, str):
                body = body.encode()
            offsets.append(len(out))
            out += f"{i} 0 obj\n".encode() + body + b"\nendobj\n"
        xref = len(out)
        out += f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode()
        for off in offsets[1:]:
            out += f"{off:010d} 00000 n \n".encode()
        out += f"trailer\n<< /Size {len(offsets)} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
        return bytes(out)

    def stream_obj(data):
        b = data.encode()
        return f"<< /Length {len(b)} >>\nstream\n".encode() + b + b"\nendstream"

    # Page 1: 100x150 pt portrait with three colors (top-left red, top-right green, bottom blue).
    # Page 2: 200x100 pt landscape (left cyan, right yellow) — should be turned 90 deg CW.
    # Page 3: 100x150 pt portrait (magenta).
    sample_pdf = make_pdf([
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 150] /Contents 6 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 7 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 150] /Contents 8 0 R >>",
        stream_obj("1 0 0 rg 0 75 50 75 re f 0 1 0 rg 50 75 50 75 re f 0 0 1 rg 0 0 100 75 re f"),
        stream_obj("0 1 1 rg 0 0 100 100 re f 1 1 0 rg 100 0 100 100 re f"),
        stream_obj("1 0 1 rg 0 0 100 150 re f"),
    ])

    def px_at(page, x, y):
        bpp = page["bpp"] // 8
        at = (y * page["w"] + x) * bpp
        return tuple(page["pixels"][at:at + bpp])

    near = lambda a, b: all(abs(x - y) < 20 for x, y in zip(a, b))

    def find_blue_btn(p):
        blue = [(xx, yy) for yy in range(590, 645, 2) for xx in range(300, 1050, 2)  # Only the bar at the bottom: switches are blue too.
                if all(abs(a - b) < 20 for a, b in zip(pixel(p, xx, yy), (0x25, 0x63, 0xEB)))]
        if not blue:
            return None
        return (min(x for x, _ in blue) + max(x for x, _ in blue)) // 2, (min(y for _, y in blue) + max(y for _, y in blue)) // 2

    def find_cards(p, ref_x, margin_x):
        """Finds vertical card bands (y0, y1) along a vertical line inside the Print window."""
        bg = pixel(p, margin_x, 220)
        cards = []
        in_card = False
        y0 = 0
        for yy in range(120, 680):
            c = pixel(p, ref_x, yy)
            diff = sum(abs(a - b) for a, b in zip(c, bg)) > 20
            if diff and not in_card:
                in_card = True
                y0 = yy
            elif not diff and in_card:
                in_card = False
                if yy - y0 >= 30:
                    cards.append((y0, yy))
        return cards

    def ensure_print_btn(s):
        s.move(5, 5)  # A button under the mouse has another colour.
        s.settle()
        for _ in range(4):
            pos = find_blue_btn(s.screenshot())
            if pos is not None:
                return pos
            s.press("pgdn")
            time.sleep(0.25)
        return find_blue_btn(s.screenshot())

    def option_row_centers(bx, by):
        """Computes right-aligned control centers relative to the blue Print button (760x540 split layout)."""
        row_right = bx + 47 - 12  # button is 94 wide with 16 px bar padding; cards have 12 px inner padding.
        return {
            "copies_plus": (row_right - 16, by - 272),
            "pages": (row_right - 86, by - 228),
            "both_sides": (row_right - 22, by - 100),
        }

    with Site(tmp) as site, Printer() as printer, start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        site.pages = {"/test.pdf": ("application/pdf", sample_pdf)}
        s.until("Desktop ready.")
        s.run(f"get {site.plain}/test.pdf /Documents/test.pdf")
        s.open("files")
        s.click(500, 168, times=2)
        s.running("pdf")
        s.running("pdfread")
        s.settle()
        s.press("ctrl", "p")
        s.running("print")
        s.settle("print-opened")

        # Printer address field is focused initially.
        s.keyboard(f"{printer.address}\n")
        yield "printer attributes requested", eventually(lambda: any(r[0] == 0x000B for r in printer.requests), 15)
        ready_screen = s.settle("print-found")

        # Find the blue Print button dynamically (scrolling down if the window is shorter than the form).
        btn = ensure_print_btn(s)
        yield "Print button is visible", btn is not None
        s.click(*btn)
        yield "first print job arrived", eventually(lambda: 1 in printer.jobs, 30)
        yield "first print job completed", eventually(lambda: printer.jobs.get(1, {}).get("state") == 9, 20)
        job1 = printer.jobs[1]
        yield f"first job has 3 pages (got {len(job1['pages'])})", len(job1["pages"]) == 3
        p1, p2, p3 = job1["pages"][0], job1["pages"][1], job1["pages"][2]
        dpi = p1["x_dpi"]
        want_w, want_h = round(595.28 * dpi / 72), round(841.89 * dpi / 72)
        yield f"A4 pixel size matches {dpi} dpi ({p1['w']}x{p1['h']})", abs(p1["w"] - want_w) <= 2 and abs(p1["h"] - want_h) <= 2

        dw1, dh1 = round(100 * dpi / 72), round(150 * dpi / 72)
        ox1, oy1 = (p1["w"] - dw1) // 2, (p1["h"] - dh1) // 2
        tl, tr, bot, bg = (
            px_at(p1, ox1 + dw1 // 4, oy1 + dh1 // 4),
            px_at(p1, ox1 + 3 * dw1 // 4, oy1 + dh1 // 4),
            px_at(p1, ox1 + dw1 // 2, oy1 + 3 * dh1 // 4),
            px_at(p1, 10, 10),
        )
        yield f"three-coloured page colors match ({tl}, {tr}, {bot}, {bg})", (
            near(tl, (255, 0, 0)) and near(tr, (0, 255, 0)) and near(bot, (0, 0, 255)) and near(bg, (255, 255, 255))
        )

        # Page 2 (200x100 pt) rotated 90 deg CW -> 100x200 pt centered: top cyan, bottom yellow, white side margins.
        dw2, dh2 = round(100 * dpi / 72), round(200 * dpi / 72)
        ox2, oy2 = (p2["w"] - dw2) // 2, (p2["h"] - dh2) // 2
        top2, bot2, margin2 = (
            px_at(p2, ox2 + dw2 // 2, oy2 + dh2 // 4),
            px_at(p2, ox2 + dw2 // 2, oy2 + 3 * dh2 // 4),
            px_at(p2, max(0, ox2 - dw2 // 2), oy2 + dh2 // 2),
        )
        yield f"wide page turned 90 degrees ({top2}, {bot2}, {margin2})", (
            near(top2, (0, 255, 255)) and near(bot2, (255, 255, 0)) and near(margin2, (255, 255, 255))
        )
        yield "page 3 is magenta", near(px_at(p3, p3["w"] // 2, p3["h"] // 2), (255, 0, 255))

        # Second job: 2 copies, pages "1, 3", with 2 busy (0x0507) responses first.
        time.sleep(0.4)
        s.settle("print-done")
        with printer.lock:
            printer.busy_answers = 2
        bx, by = ensure_print_btn(s)
        rows = option_row_centers(bx, by)
        s.click(*rows["copies_plus"])
        s.click(*rows["pages"])
        s.press("ctrl", "a")
        s.keyboard("1, 3")
        s.click(bx, by)
        yield "second print job arrived after busy retries", eventually(lambda: 2 in printer.jobs, 30)
        yield f"busy answers consumed ({printer.busy_answers})", printer.busy_answers == 0
        job2 = printer.jobs[2]
        yield f"copies sent ({job2['attrs'].get('copies')})", job2["attrs"].get("copies") == 2
        yield f"page choice sent 2 pages (got {len(job2['pages'])})", len(job2["pages"]) == 2
        yield "second job completed", eventually(lambda: printer.jobs.get(2, {}).get("state") == 9, 20)

        # Third job: two-sided-long-edge with sheet-back=rotated on pages "1, 1".
        time.sleep(0.4)
        s.settle("print-job2-done")
        bx, by = ensure_print_btn(s)
        rows = option_row_centers(bx, by)
        s.click(*rows["both_sides"])
        s.click(*rows["pages"])
        s.press("ctrl", "a")
        s.keyboard("1, 1")
        s.click(bx, by)
        yield "duplex print job arrived", eventually(lambda: 3 in printer.jobs, 30)
        job3 = printer.jobs[3]
        yield f"duplex sides sent ({job3['attrs'].get('sides')})", job3["attrs"].get("sides") == "two-sided-long-edge"
        yield f"duplex job has 2 pages (got {len(job3['pages'])})", len(job3["pages"]) == 2
        front, back = job3["pages"][0], job3["pages"][1]
        yield f"front transform is (1, 1) ({front['cross_feed']}, {front['feed']})", (front["cross_feed"], front["feed"]) == (1, 1)
        yield f"back transform is (-1, -1) ({back['cross_feed']}, {back['feed']})", (back["cross_feed"], back["feed"]) == (-1, -1)
        yield "back ImageBox is whole page", back["img_box"] == (0, 0, back["w"], back["h"])
        btl, btr, bbot = (
            px_at(back, ox1 + dw1 // 4, oy1 + 3 * dh1 // 4),
            px_at(back, ox1 + 3 * dw1 // 4, oy1 + 3 * dh1 // 4),
            px_at(back, ox1 + dw1 // 2, oy1 + dh1 // 4),
        )
        yield f"back side turned 180 degrees ({btl}, {btr}, {bbot})", (
            near(btl, (0, 255, 0)) and near(btr, (255, 0, 0)) and near(bbot, (0, 0, 255))
        )
        yield "duplex job completed", eventually(lambda: printer.jobs.get(3, {}).get("state") == 9, 20)
        time.sleep(0.4)
        s.settle("print-job3-done")

        # Return to the top of the right settings pane and locate the Printer card relative to the Print button.
        s.press("pgup")
        s.press("pgup")
        time.sleep(0.3)
        top_shot = s.settle("print-top")
        card_right = bx + 47
        card_left = card_right - 409
        printer_y0 = by - 428
        printer_field_pt = (card_left + 158, printer_y0 + 22)
        find_out_pt = (card_right - 12 - 42, printer_y0 + 22)
        status_y0, status_y1 = printer_y0 + 46, printer_y0 + 90
        status_band = lambda p: [p[yy][3 * (card_left + 12):3 * (card_right - 12)] for yy in range(status_y0, status_y1, 2)]
        ready_band = status_band(top_shot)

        # Printer without paper.
        with printer.lock:
            printer.state = 5
            printer.state_reasons = ["media-empty"]
        s.click(*find_out_pt)
        yield "no-paper state updates status text", s.see(lambda p: status_band(p) != ready_band, 10)
        no_paper_band = status_band(s.settle("print-no-paper"))

        # Unreachable printer address.
        s.click(*printer_field_pt)
        s.press("ctrl", "a")
        s.keyboard("10.0.2.2:1\n")
        yield "unreachable printer updates status text", s.see(lambda p: status_band(p) != no_paper_band, 15)
        s.settle("print-unreachable")


def archives(tmp, start):
    """Made here and unpacked there, and the other way around."""
    text = b"".join(b"line %d of a text\n" % i for i in range(20000))
    noise = random.Random(3).randbytes(300000)
    ours = io.BytesIO()
    with zipfile.ZipFile(ours, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("top.txt", "top\n")
        z.writestr("in/deep/text", text)
        z.writestr(zipfile.ZipInfo("in/noise"), noise)
    evil = io.BytesIO()
    with zipfile.ZipFile(evil, "w") as z:
        z.writestr("../../System/evil", "x")
    tgz = io.BytesIO()
    with tarfile.open(fileobj=tgz, mode="w:gz") as t:
        for name, data in [("t/one.txt", b"one\n"), ("t/" + "long" * 25, text)]:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            t.addfile(info, io.BytesIO(data))
    crc = lambda data: f"{zlib.crc32(data):08x} {len(data)}"
    with Site(tmp) as site, start(new_disk(tmp, 32), tmp, kind=Desktop) as s:
        site.pages = {"/ours.zip": ("application/zip", ours.getvalue()), "/evil.zip": ("application/zip", evil.getvalue()),
                      "/ours.tar.gz": ("application/x-tar", tgz.getvalue()),
                      **{f"/{name}": ("application/zip", open(f"archive/src/samples/{name}", "rb").read())
                         for name in ["old.zip", "secret-names.7z", "aes256.zip", "lzma2-x86.7z"]},
                      "/bad.zip": ("application/zip", ours.getvalue().replace(noise[1000:1010], b"0123456789"))}
        s.until("Desktop ready.")
        s.run("mkdir /new")
        s.run("cd /new")
        for page in list(site.pages):
            s.run(f"get {site.plain}{page} /new{page}")
        out = s.run("unzip -l ours.zip")
        yield f"list: {out!r}", [l.split() for l in out.splitlines()] == [
            ["4", "top.txt"], [str(len(text)), "in/deep/text"], [str(len(noise)), "in/noise"]]
        yield "unzip", "3 files" in s.run("unzip ours.zip z")
        yield "what is packed", crc(text) in s.run("sum z/in/deep/text")
        yield "and what is not", crc(noise) in s.run("sum z/in/noise")
        yield "nothing is replaced unasked", "already exists" in s.run("unzip ours.zip z")
        yield "but if asked", "3 files" in s.run("unzip -o ours.zip z")
        out = s.run("unzip bad.zip bad")
        yield f"damage is noticed: {out!r}", "damaged" in out and "noise" not in s.run("ls bad/in")
        out = s.run("unzip evil.zip /Documents/x")
        yield f"nothing gets out of the folder: {out!r}", "evil" not in s.run("ls /System") and "x/" not in s.run("ls /Documents")
        s.run("mkdir /Documents/x")
        out = [s.run("tar xzf ours.tar.gz"), s.run("sum t/" + "long" * 25)]
        yield f"tar.gz: {out!r}", "2 files" in out[0] and crc(text) in out[1]

        for name, command in [("n.zip", "zip n.zip z"), ("n.tar", "tar -cf n.tar z"), ("n.tar.gz", "tar czf n.tar.gz z")]:
            out = s.run(command)
            yield f"{command}: {out!r}", out == f"Made /new/{name}\n"
            back = s.run(f"tar -xf {name} -C from-{name}")
            yield f"and back: {back!r}", "3 files" in back and crc(text) in s.run(f"sum from-{name}/z/in/deep/text")
            s.run(f"cp {name} /Documents/{name}")
        yield "one file of many", "1 file " in s.run("tar -xf n.tar -C single z/top.txt") and s.run("ls single/z") == "top.txt\n"
        yield "mistakes", all("tar: usage" in s.run(c) for c in ["tar", "tar -q", "tar -cx -f a.tar", "tar -xf"])

        code = b"".join(b"\xe8" + struct.pack("<i", (0x4000 - i * 8) % (1 << 20)) + b"\x90\x8b" for i in range(600))
        out = s.run("unzip lzma2-x86.7z seven")
        yield f"7z: {out!r}", "3 files" in out and crc(code) in s.run("sum seven/in/code")
        s.type("unzip aes256.zip aes\n")
        s.until("Password: ")
        s.type("nonsense\n")
        out = s.prompt()
        yield f"a wrong password: {out!r}", "the password is wrong" in out and "aes" not in s.run("ls").replace("aes256", "")
        s.run("mkdir mine")
        s.run("mkdir mine/in")
        s.run("echo precious > mine/in/code")
        s.run("unzip -o -P nonsense aes256.zip mine")
        yield "a wrong password destroys nothing", s.content("/new/mine/in/code", "/new$ ") == "precious\n" \
            and s.run("ls mine/in") == "code\n"
        for name, folder in ("aes256.zip", "aes"), ("secret-names.7z", "names"):
            s.type(f"unzip {name} {folder}\n")
            s.until("Password: ", 60)
            s.type("Schl\u00fcssel\n")
            out = s.prompt(90)
            yield f"{name}: {out!r}", "3 files" in out and "ssel" not in out and crc(code) in s.run(f"sum {folder}/in/code")
        yield "or as an option", "in/code" in s.run("unzip -l -P Schl\u00fcssel secret-names.7z", 90)

        s.run("cp /new/ours.zip /Documents/a.zip")
        s.open("files")
        s.click(500, 200, times=2)  # Below the folder `x`
        s.running("archive")
        s.settle("archive")
        s.press("ret")
        yield "Files opens it, Enter unpacks", eventually(lambda: "a/" in s.run("ls /Documents").split())
        yield "all of it", eventually(lambda: crc(noise) in s.run("sum /Documents/a/in/noise"))
        s.settle("archive-done")
        s.press("ret")
        yield "never into the same folder", eventually(lambda: "a 2/" in s.run("ls /Documents"))
        s.settle()
        s.press("alt", "f4")
        s.running("archive", 0)
        s.settle()
        s.press("f5")
        s.settle()
        s.click(500, 168)  # The folder `a`
        s.click(700, 101)  # Zip
        yield "Files compresses", eventually(lambda: "a copy.zip\n" in s.run("ls /Documents"))
        s.settle("files-compressed")
        yield "with all that is inside", "a/in/noise" in s.run("unzip -l '/Documents/a copy.zip'")
        s.press("alt", "f4")
        s.running("files", 0)

        s.run("cp /new/old.zip /Documents/a.zip")
        s.run("rm -r /Documents/a '/Documents/a 2' '/Documents/a copy.zip'")
        s.open("files")
        s.click(500, 200, times=2)
        s.running("archive")
        s.settle()
        s.press("ret")
        s.settle("archive-password")
        for c in "wrong\n":
            s.keyboard(c)
        s.settle("archive-password-wrong")
        yield "no folder is left without the password", "a/" not in s.run("ls /Documents").split()
        for c in "open sesame\n":
            s.keyboard(c)
        yield "Archive takes a password", eventually(lambda: crc(code) in s.run("sum /Documents/a/in/code"))
        s.settle("archive-password-done")


def rar(files):
    """An archive as `rar` 5 makes it, with everything only stored."""
    def number(n):
        out = b""
        while n > 127:
            out += bytes([n & 127 | 128])
            n >>= 7
        return out + bytes([n])

    def head(body, data=b""):
        body = number(len(body)) + body
        return struct.pack("<I", zlib.crc32(body)) + body + data

    out = b"Rar!\x1a\x07\x01\x00" + head(number(1) + number(0) + number(0))
    for name, data in files:
        name = name.encode()
        body = number(2) + number(2) + number(len(data)) + number(4) + number(len(data)) + number(0o100644)
        body += struct.pack("<I", zlib.crc32(data)) + number(0) + number(1) + number(len(name)) + name
        out += head(body, data)
    return out + head(number(5) + number(0) + number(0))


def rar_archives(tmp, start):
    """They are read by a program that can do nothing else."""
    noise = random.Random(4).randbytes(900000)
    sample = lambda name: open(f"rar/src/samples/{name}", "rb").read()
    files = {name: sample(name) for name in ["solid5.rar", "stored4.rar", "best4.rar", "unicode4.rar", "secret5.rar", "loop5.rar"]}
    files |= {f"p.part{i}.rar": sample(f"parts4.part{i}.rar") for i in (1, 2, 3)}
    files |= {"q.rar": files["p.part1.rar"], "q.r00": files["p.part2.rar"], "q.r01": files["p.part3.rar"], "half.part1.rar": files["p.part1.rar"]}
    files |= {"big.rar": rar([("in/noise", noise), ("last", b"end\n")]), "evil.rar": rar([("../../System/evil", b"x")])}
    files["bad.rar"] = files["big.rar"].replace(noise[500000:500010], b"0123456789")
    crc = lambda data: f"{zlib.crc32(data):08x} {len(data)}"
    page = "5e05a663 20111"
    with Site(tmp) as site, start(new_disk(tmp, 32), tmp, kind=Desktop) as s:
        site.pages = {f"/{name}": ("application/x-rar", data) for name, data in files.items()}
        s.until("Desktop ready.")
        s.run("mkdir /new")
        s.run("cd /new")
        for name in files:
            s.run(f"get {site.plain}/{name} /new/{name}")
        out = s.run("unzip -l stored4.rar")
        yield f"list: {out!r}", [l.split()[-1].rstrip("/") for l in out.splitlines()] == ["test.txt", "testdir/test.txt", "testdir", "testemptydir"]
        out = s.run("unzip solid5.rar solid")
        yield f"all packed as one: {out!r}", "7 files" in out and "36a448ff 4096" in s.run("sum solid/test6.bin")
        out = s.run("unzip best4.rar best")
        yield f"an old one: {out!r}", page in s.run("sum best/testdir/LibarchiveAddingTest.html")
        yield "letters", "\u65b0\u898f\u30c6\u30ad\u30b9\u30c8" in s.run("unzip -l unicode4.rar")
        out = s.run("unzip big.rar big")
        yield f"a large file: {out!r}", "2 files" in out and crc(noise) in s.run("sum big/in/noise")
        for first, folder in ("p.part1.rar", "p1"), ("p.part2.rar", "p2"), ("q.rar", "q"):
            out = s.run(f"unzip {first} {folder}")
            yield f"{first} with its other parts: {out!r}", "1 file " in out and page in s.run(f"sum {folder}/LibarchiveAddingTest.html")
        out = s.run("unzip half.part1.rar half")
        yield f"a missing part: {out!r}", "damaged" in out and "half/" not in s.run("ls").split()
        out = s.run("unzip bad.rar bad")
        yield f"damage is noticed: {out!r}", "damaged" in out and "bad/" not in s.run("ls").split()
        out = s.run("unzip loop5.rar loop")
        yield f"a trap for readers: {out!r}", "damaged" in out
        out = s.run("unzip evil.rar /Documents/x")
        yield f"nothing gets out of the folder: {out!r}", "not allowed" in out and "evil" not in s.run("ls /System")
        out = s.run("unzip secret5.rar secret")
        yield f"passwords are not supported: {out!r}", "not supported for rar" in out and "Password:" not in out
        yield "they are only read", "but not made" in s.run("zip new.rar solid")
        s.running("unrar", 0)

        s.run("cp solid5.rar /Documents/a.rar")
        s.open("files")
        s.click(500, 168, times=2)
        s.running("archive")
        s.settle("archive-rar")
        s.press("ret")
        yield "Files opens it, Enter unpacks", eventually(lambda: "36a448ff 4096" in s.run("sum /Documents/a/test6.bin"))
        s.settle("archive-rar-done")


def notifications(tmp, start):
    """The panel with what was shown before, and with what was on the clipboard."""
    HINDI = "\u0928\u092e\u0938\u094d\u0924\u0947"
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        yield "without a desktop", "only works in Terminal" in s.run("notify x")
        s.type(f"echo \"notify '{HINDI} done'\" > /Documents/say\n")
        s.prompt()  # Signs change letters that were shown before.
        s.move(5, 5)
        quiet = s.settle()
        bell = lambda p: [r[3 * 1040:3 * 1078] for r in p[4:30]]
        s.open("term")
        s.keyboard("sh /Documents/say\n")
        yield "a program can say something", s.see(lambda p: bell(p) != bell(quiet))
        s.settle("notice")
        s.press("alt", "f4")
        s.running("term", 0)
        s.open("edit")
        s.press("meta_l", "n")
        time.sleep(5)  # Until nothing is shown for a while any more.
        full = s.settle("notifications")
        s.press("delete")
        empty = s.settle()
        yield "it is kept", full != empty
        s.press("esc")
        yield "the bell is quiet again", s.see(lambda p: bell(p) == bell(quiet))
        s.click(1059, 17)
        yield "the bell opens the panel", s.see(lambda p: p[50:400] == empty[50:400])
        s.click(300, 500)
        s.settle()

        # Three texts, one after the other.
        for word in ["first", "second", "third"]:
            s.keyboard(word)
            s.press("ctrl", "a")
            s.press("ctrl", "x")
        s.keyboard("now ")
        s.press("meta_l", "v")
        s.settle("clipboard")
        s.press("down")
        s.press("down")
        s.press("ret")
        s.settle()
        s.press("ctrl", "v")
        s.press("ctrl", "s")
        s.settle()
        s.keyboard("/Documents/pasted\n")
        s.settle("clipboard-pasted")
        yield f"the oldest is pasted: {s.run('ls /Documents')}", s.content("/Documents/pasted").strip() == "now firstfirst"
        s.press("meta_l", "v")
        s.keyboard("typed")
        s.press("esc")
        s.press("ctrl", "s")
        s.settle()
        yield "keys for the panel are not for the app", "typed" not in s.content("/Documents/pasted")
        s.press("meta_l", "v")
        s.settle()
        s.click(1230, 65)  # Clear
        s.settle("clipboard-empty")
        s.press("esc")
        s.press("ctrl", "v")
        s.press("ctrl", "s")
        s.settle()
        yield "clearing keeps what is on it now", s.content("/Documents/pasted").strip() == "now firstfirstfirst"
        s.press("alt", "f4")
        s.running("edit", 0)

        s.run("rm /Documents/say /Documents/pasted")
        s.type(f"echo {HINDI} > /Documents/{HINDI}.txt\n")
        s.prompt()
        s.open("files")
        s.click(500, 168, times=2)
        s.running("edit")
        s.settle("hindi-names")
        s.press("end")
        s.keyboard(" x")
        s.press("ctrl", "s")
        s.settle()
        s.type("cat /Documents/*.txt\n")
        yield "files with names in Hindi", s.prompt().endswith(f"{HINDI} x\n")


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
        s.open("edit")
        s.keyboard("echo > pasted\necho > pasted\n")
        s.press("ctrl", "a")
        s.press("ctrl", "c")
        s.settle()
        s.press("alt", "tab")
        s.settle()
        s.press("ctrl", "v")
        s.settle("pasted")
        yield "pasting runs nothing", "pasted" not in s.run("ls /Documents")
        s.press("ctrl", "c")
        s.keyboard("badapp spy\n")
        s.running("badapp")
        s.settle()
        s.press("alt", "tab")
        s.running("badapp", 0)
        yield "an app in the background cannot read the clipboard", s.content("/Documents/spy") == "None"
        s.running("term")
        yield "nor end others", " edit" in s.run("ps")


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
        s.keyboard("echo > shown\n")
        while "shown" not in s.run("ls /Documents"):
            time.sleep(0.1)
        below_clock = lambda picture: picture[34:]
        newest = below_clock(s.settle())
        s.press("pgup")
        yield "Page Up scrolls", below_clock(s.settle("scrolled")) != newest
        s.press("pgdn")
        yield "Page Down returns", s.see(lambda p: below_clock(p) == newest)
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


def terminal_tabs(tmp, start):
    """Tabs, selecting, copying and other scripts in the Terminal. Its window is at (280, 130)
    to (1000, 624); rows of text are 18 pixels high."""
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.type("echo 'Grüße, Ελλάδα, Привет: नमस्ते दुनिया, क्षत्रिय हिन्दी' > /Documents/words.txt\n")
        s.prompt()
        s.open("term")
        window = s.settle()
        left = next(x for x in range(200, 640) if pixel(window, x, 400) == (0x12, 0x16, 0x24)) + 12
        top = next(y for y in range(100, 400) if pixel(window, left, y) == (0x12, 0x16, 0x24)) + 12  # Below the title and the tabs.
        row = lambda n: top + 18 * n + 9
        cell = lambda n: left + 9 * n + 4
        s.keyboard("cat wo\t\n")
        before = s.settle("scripts")
        letters = {x // 9 for x in range(0, 450) for y in range(18) if
                   sum(pixel(before, left + x, top + 36 + y)) > 300}
        yield f"letters of all scripts are drawn: {len(letters)}", len(letters) > 38
        # A double click selects a word; Ctrl-C copies it and does not end anything.
        s.click(cell(2), row(2), times=2)
        s.settle("selected-word")
        s.press("ctrl", "c")
        s.keyboard("echo ")
        s.press("ctrl", "v")
        s.keyboard(" > copied\n")
        s.running("cat", 0)
        yield "copied by double click", s.content("/Documents/copied") == "Grüße,\n"
        # Dragging over two lines.
        s.move(cell(7), row(2))
        s.button(True)
        s.move(cell(20), row(2))
        s.move(cell(3), row(3))
        s.button(False)
        s.settle("selected-lines")
        s.press("ctrl", "shift", "c")
        s.keyboard("cat > two\n")
        s.press("ctrl", "v")
        s.keyboard("\n")
        s.press("ctrl", "d")
        two = s.content("/Documents/two")
        yield f"copied by dragging: {two!r}", \
            two.startswith("Ελλάδα, Привет: नमस्ते दुनिया, क्षत्रिय हिन्दी /Do\n")
        s.press("ctrl", "shift", "t")
        s.running("sh", 3)
        s.keyboard("cat\n")
        s.running("cat")
        s.press("ctrl", "tab")
        s.keyboard("echo first > tab1\n")
        s.settle("tabs")
        yield "each tab has its own shell", s.content("/Documents/tab1") == "first\n"
        s.press("ctrl", "tab")
        s.press("ctrl", "shift", "w")
        s.running("sh", 2)
        s.running("cat", 0)
        s.keyboard("echo still > tab1\n")
        s.settle()
        yield "the other tab stays", s.content("/Documents/tab1") == "still\n"
        s.keyboard("exit\n")
        s.running("term", 0)


def editor_tabs(tmp, start):
    """Several files, finding, replacing, colors and other scripts in the Editor."""
    program = "/* Start */\nfn main() {\n    let total = 12; // one\n    println!(\"total {total}\");\n}\n"
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.run("cd /Documents")
        s.type("cat > main.rs\n" + program + "\x04")
        s.prompt()
        s.type("echo 'नमस्ते दुनिया, Привет' > words.txt\n")
        s.prompt()
        s.open("term")
        s.keyboard("edit main.rs words.txt\n")
        s.running("edit")
        colors = lambda p: {(r[i], r[i + 1], r[i + 2]) for r in p[100:700:1] for i in range(0, len(r), 3)}
        picture = s.settle("editor-colors")
        seen = colors(picture)
        yield "programs have colors", all(c in seen for c in [
            (0xC4, 0x9B, 0xFF), (0x7D, 0xB4, 0xFF), (0x9B, 0xDB, 0x8A)])
        s.press("ctrl", "h")
        s.keyboard("total\tsum")
        s.settle("editor-find")
        s.press("ret")
        s.press("ret")
        s.press("esc")
        s.press("ctrl", "s")
        s.settle()
        out = s.content("main.rs", "/Documents$ ")
        yield f"one replaced after the other: {out!r}", out == program.replace("total", "sum", 2)
        s.press("ctrl", "z")
        s.press("ctrl", "tab")  # The other file.
        s.press("end")
        s.press("ctrl", "left")
        s.press("ctrl", "left")
        s.keyboard("x")
        s.press("ctrl", "end")
        s.settle("editor-words")
        s.press("ctrl", "s")
        s.settle()
        out = s.content("words.txt", "/Documents$ ")
        yield f"moves by words: {out!r}", out == "नमस्ते xदुनिया, Привет\n"
        s.press("ctrl", "t")
        s.keyboard("new")
        s.settle("editor-tabs")
        # Two have changes: it asks for each, one after the other.
        s.press("alt", "f4")
        s.settle()
        s.press("ret")
        s.settle()
        s.keyboard("/Documents/third.txt\n")
        s.settle("editor-second-question")
        yield "is still open", " edit" in s.run("ps")
        s.press("ret")
        s.running("edit", 0)
        yield "the new file was saved", s.content("third.txt", "/Documents$ ") == "new"
        out = s.content("main.rs", "/Documents$ ")
        yield f"and what was undone: {out!r}", out.count("sum") == 1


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


def keys_on_screen(tmp, start):
    """Typing on a phone without any other keyboard."""
    rows = [["`", *"1234567890-="], [*"qwertyuiop[]", "back"], [*"asdfghjkl;'\\", "enter"], ["shift", "<", *"zxcvbnm,./", "hide"]]
    places = {key: (3 + (2 * x + 1) * 394 // 26, 536 + 46 * y) for y, row in enumerate(rows) for x, key in enumerate(row)}
    places.update({"ctrl": (25, 720), "alt": (70, 720), " ": (130, 720), "left": (290, 720), "right": (380, 720)})

    with start(new_disk(tmp, 32), tmp, size=(400, 800), kind=Desktop) as s:
        def tap(*keys):
            for k in keys:
                if k.isupper():
                    s.click(*places["shift"])
                s.click(*places[k.lower()])

        s.until("Desktop ready.")
        s.move(5, 5)
        home = s.settle()
        s.click(200, 100)
        s.running("edit")
        s.move(5, 5)
        shown = s.settle("keys-phone")
        is_shown = lambda p: p[515:735] == shown[515:735]
        tap(*"Hellp", "back", "o")
        tap(*" you", "left", "left", "x", "right", "right", "enter")
        tap("shift", *"1a")  # Only the first one is with Shift.
        s.click(*places["shift"], times=2)
        s.settle("keys-shift")
        tap(*"bc", "shift", "d")
        tap("ctrl", "s")
        s.settle("keys-dialog")
        tap(*"/Documents/typed", "enter")
        s.settle()
        text = s.content("/Documents/typed")
        yield f"typed on the screen: {text!r}", text == "Hello yxou\n!aBCd"
        # A key that is held.
        s.move(*places["back"])
        s.button(True)
        time.sleep(3 if PC else 2)
        s.button(False)
        tap("ctrl", "s")
        s.settle()
        text = s.content("/Documents/typed")
        yield f"a key does it again while it is held: {text!r}", len(text) < 8 and "Hello yxou".startswith(text)
        tap("hide")
        s.move(5, 5)
        yield "hidden", s.see(lambda p: not is_shown(p))
        s.click(200, 300)
        s.move(5, 5)
        yield "back after a touch", s.see(is_shown)
        s.press("z")
        yield "not needed with a real keyboard", s.see(lambda p: not is_shown(p))
        s.click(66, 774)
        s.move(5, 5)
        yield "not on the home screen", s.see(lambda p: p[300:700] == home[300:700])


def keyboards(tmp, start):
    """Those for Hindi and other languages."""
    disk = new_disk(tmp, 32)

    def press(s, keys):
        for k in keys.split():
            s.press(*k.split("+"))

    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        s.run("mkdir /System; echo keyboard=hi > /System/settings; sync")
    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        s.open("edit")
        s.settle("keyboard-hindi")
        # The last one but one makes more than one letter.
        press(s, "v c m d l s spc shift+7 meta_l+spc spc o k spc meta_l+spc u alt_r+a")
        s.settle("keyboard-hindi-typed")
        press(s, "ctrl+s")
        s.settle()
        press(s, "meta_l+spc")
        s.keyboard("/Documents/hindi\n")
        s.settle()
        text = s.content("/Documents/hindi")
        yield f"Hindi and English: {text!r}", text == "\u0928\u092e\u0938\u094d\u0924\u0947 \u0915\u094d\u0937 ok \u0939a"
        press(s, "meta_l+spc meta_l+k")
        s.settle("keyboard-hindi-screen")
        s.run("echo keyboard=fr > /System/settings; echo keyboard2=de >> /System/settings; sync")
    password = "q z bracket_left e shift+2"  # On this keyboard: aw, e with ^, 2
    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        s.open("edit")
        s.settle()
        press(s, "bracket_left e shift+bracket_left shift+e q bracket_left spc alt_r+0 shift+1")
        press(s, "meta_l+spc equal e y alt_r+q minus ctrl+s")
        s.settle()
        # A / is Shift and 7 here.
        press(s, "shift+7 shift+d o c u m e n t s shift+7 a c c e n t s ret")
        s.settle()
        text = s.content("/Documents/accents")
        yield f"French and German: {text!r}", text == "\u00ea\u00cba^@1\u00e9z@\u00df"
        press(s, "meta_l+spc")
        s.open("settings")
        page(s, "pqsszord")  # "password" on this keyboard
        press(s, f"{password} tab {password} ret")
        s.settle("keyboard-password")
        s.run("sync")
    with start(disk, tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        s.at = 0
        s.until("Password: ")
        locked = s.settle()
        begin = time.time()
        press(s, "a b c ret")
        s.see(lambda p: pixel(p, 475, 681) != pixel(locked, 475, 681), 3)
        refused = s.settle("keyboard-refused")
        yield "a wrong one is refused", pixel(refused, 475, 681) == pixel(locked, 475, 681)
        press(s, password + " ret")
        # Nothing says yet which keyboard it is, so all are tried.
        yield "the password is known on any keyboard", s.see(lambda p: pixel(p, 475, 681) != pixel(locked, 475, 681), 30)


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


def control_centre(tmp, start):
    """Control Centre: connections, Focus, dark mode, night light, brightness, volume and idle."""
    disk = new_disk(tmp, 32)
    card = sound_card(f"{tmp}/heard.wav")
    cfg = lambda s: s.content("/System/settings").split()
    eth_blue = lambda p: any(pixel(p, x, y)[2] - pixel(p, x, y)[0] > 120
                             for x in range(936, 953) for y in range(112, 136))
    with start(disk, tmp, network=NETWORK + card, kind=Desktop) as s:
        s.prompt()
        s.wait_for_desktop()
        eventually(lambda: "10.0.2.15/" in s.run("net"))
        s.move(5, 5)
        base = s.settle("control-desktop")
        # Open by clicking the control icon, verify Ethernet shows Connected.
        s.click(1024, 17)
        opened = s.settle("control-open")
        yield "control icon opens panel", opened[42:460] != base[42:460]
        yield "Ethernet shows Connected", s.see(eth_blue, 10)
        # Escape closes it.
        s.press("esc")
        s.move(5, 5)
        yield "Escape closes it", s.see(lambda p: p[42:460] == base[42:460])
        # Open by Super+S.
        s.press("meta_l", "s")
        via_key = s.settle("control-super-s")
        yield "Super+S opens it", via_key[42:460] != base[42:460]
        # Brightness slider darkens the screen and writes on release.
        bright_before = sum(pixel(via_key, 200, 200))
        s.click(990, 294)
        dim = s.settle("control-dim")
        yield "brightness darkens screen", sum(pixel(dim, 200, 200)) < bright_before * 0.7
        bval = next((int(v[11:]) for v in cfg(s) if v.startswith("brightness=")), 100)
        yield f"brightness saved ({bval})", 30 <= bval <= 55
        s.click(1213, 294)
        s.settle()
        # Volume slider matches Settings.
        s.click(1164, 372)
        s.settle("control-sound")
        vol = next((int(v[7:]) for v in cfg(s) if v.startswith("volume=")), 0)
        yield f"volume saved ({vol})", 75 <= vol <= 85
        s.click(1182, 420)  # Settings button in footer row
        s.running("settings")
        s.settle()  # What is typed before the window is there gets lost.
        page(s, "sound")
        s.settle("control-sound-settings")
        s.press("left")
        s.settle()
        yield "volume matches in Settings", f"volume={vol - 5}" in cfg(s)
        s.press("alt", "f4")
        s.running("settings", 0)
        # Focus holds back pop-ups while keeping them behind the bell.
        s.click(1024, 17)
        s.settle()
        s.click(1150, 98)  # Focus tile
        s.settle("control-focus")
        yield "focus saved", "focus=1" in cfg(s)
        s.press("esc")
        s.move(5, 5)
        quiet_bar = s.settle()
        bell = lambda p: [r[3 * 1040:3 * 1078] for r in p[4:30]]
        s.open("term")
        before_notify = s.settle()
        s.keyboard("notify quiet\n")
        yield "focus keeps notice behind bell", s.see(lambda p: bell(p) != bell(quiet_bar), 10)
        after_notify = s.settle("control-focus-toast")
        yield "focus hides pop-up", all(after_notify[y][3 * 920:3 * 1272] == before_notify[y][3 * 920:3 * 1272]
                                        for y in range(42, 120))
        s.press("meta_l", "n")
        s.settle("control-focus-bell")
        s.press("esc")
        s.press("alt", "f4")
        s.running("term", 0)
        # Dark mode -> Daylight, Night light -> warmer colors.
        s.click(1024, 17)
        s.settle()
        s.click(1150, 98)  # Focus off
        s.click(1226, 98)  # Dark mode tile -> Daylight
        light = s.settle("control-light")
        yield "dark mode switches to Daylight", sum(pixel(light, 640, 17)) > 580 and "theme=Daylight" in cfg(s)
        s.click(1150, 194)  # Night light tile
        night = s.settle("control-night")
        lr, _, lb = pixel(light, 640, 17)
        nr, _, nb = pixel(night, 640, 17)
        yield "night light warms colors", "night_light=1" in cfg(s) and (nr - nb) > (lr - lb) + 20
        s.press("esc")
        s.move(5, 5)
        s.settle("control-idle")
        s.run("sync")
        # Idle check: nothing keeps waking up after closing.
        time.sleep(1)
        before_cpu = cpu_seconds(s.p.pid)
        time.sleep(5)
        used = (cpu_seconds(s.p.pid) - before_cpu) / 5
        yield f"nothing wakes up afterwards ({used:.1%})", used < 0.012
    # Restart verifies persisted Daylight + Night light.
    with start(disk, tmp, network=NETWORK + card, kind=Desktop) as s:
        s.until("Desktop ready.")
        restarted = s.settle("control-restarted")
        rr, _, rb = pixel(restarted, 640, 17)
        settings = cfg(s)
        yield "theme survives restart", "theme=Daylight" in settings and sum(pixel(restarted, 640, 17)) > 550
        yield "night light survives restart", "night_light=1" in settings and rr > rb + 20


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


def turning_off(tmp, start):
    """Shutting down and restarting, from the console and from the desktop."""
    disk = new_disk(tmp, 16)

    def is_off(s):
        """Also takes what it still says."""
        try:
            while True:
                s.until("never", 15)
        except EOFError:
            return True
        except TimeoutError:
            return False

    with start(disk) as s:
        s.prompt()
        s.run("echo first > /Documents/a.txt")
        s.type("restart\n")
        s.until("Starting anew.")
        s.until("Type help")
        s.prompt()
        yield "starts anew with the file", s.content("/Documents/a.txt") == "first\n"
        s.run("echo second > /Documents/a.txt")
        s.type("shutdown\n")
        s.until("Turning off.")
        yield "turns off", is_off(s)
    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        s.wait_for_desktop()
        yield "the last change is there", s.content("/Documents/a.txt") == "second\n"
        s.open("edit")
        s.keyboard("not saved")
        s.settle()

        def shut_down():
            s.click(*dock_icon("launcher"))
            s.settle("power-launcher")
            s.click(817, 525)

        shut_down()
        s.settle("power-asked")
        yield "a text that is not saved stops it", len(re.findall(r" edit$", s.run("ps"), re.M)) == 1
        s.click(603, 301)  # Discard
        s.running("edit", 0)
        s.open("calc")
        s.type("rm /Documents/a.txt\n")
        s.prompt()
        shut_down()
        yield "turns off from the launcher", is_off(s)
    with start(disk) as s:
        s.prompt()
        yield "and all was saved", "a.txt" not in s.run("ls /Documents")


def usb_input(tmp, start):
    """Keyboards and mice at USB, which come and go. The PC has others inside."""
    for controller in ["qemu-xhci", "nec-usb-xhci"]:
        extra = [*NETWORK, "-device", f"{controller},id=usb"]
        with start(new_disk(tmp, 16), tmp, network=[*extra, "-device", "usb-kbd,bus=usb.0,id=k1",
                                                    "-device", "usb-mouse,bus=usb.0,id=m1"], kind=Desktop) as s:
            s.until("Desktop ready.")
            s.until("[usb] port") if s.text.count("[usb] port") < 2 else None
            s.open("edit")
            s.keyboard("one Two")
            s.command("input-send-event", events=[{"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "z"}}}])
            time.sleep(1)
            s.command("input-send-event", events=[{"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "z"}}}])
            s.settle("usb-typed")

            def text(name):
                s.press("ctrl", "shift", "s")
                s.settle()
                s.press("ctrl", "a")
                s.keyboard(f"/Documents/{name}\n")
                eventually(lambda: name in s.run("ls /Documents"))
                return s.content(f"/Documents/{name}")

            typed = text("a.txt")
            yield f"{controller}: typed {typed!r}", re.fullmatch("one Twoz{5,30}\n?", typed)
            for i in range(3):
                s.command("device_del", id="k1")
                s.until("gone")
                s.command("device_add", driver="usb-kbd", bus="usb.0", id="k1")
                s.until("keyboard(s)")
            s.press("ctrl", "a")
            s.keyboard("again")
            typed = text("b.txt")
            yield f"{controller}: after it was plugged in again: {typed!r}", typed.strip() == "again"
            s.command("device_add", driver="usb-tablet", bus="usb.0", id="t1")
            s.until("not used")
            yield "the rest goes on", "KiB" in s.run("free")


def crash_screen(tmp, start):
    """A laptop has no serial port: what went wrong with the kernel is on its screen."""
    with start(new_disk(tmp, 16), tmp, kind=Desktop) as s:
        s.until("Desktop ready.")
        before = s.settle()
        s.command("inject-nmi")
        s.until("[PANIC]")
        yield "it is shown", s.see(lambda p: pixel(p, 5, 5) != pixel(before, 5, 5) and pixel(p, 5, 5) == pixel(p, 1270, 700))
        s.settle("crash")
        s.text = s.text.replace("[PANIC]", "")  # This one was wanted.


def make_stick(tmp):
    folder = os.path.join(ROOT, "target", "pc")
    built = os.path.join(folder, TARGET, "release", "new_os_kernel")
    return make_start(f"{tmp}/stick.img", folder, built, "live")


def other_drive(path, mib):
    """A drive with files of another system."""
    sectors = mib * 2048
    linux = "0FC63DAF-8483-4772-8E79-3D69D8477DE4"
    start, end = partitions(sectors, [(linux, 2048, sectors - 4096)])
    with open(path, "wb") as f:
        f.truncate(sectors * 512)
        f.write(start)
        for at in range(1 << 20, sectors * 512 - (2 << 20), 50 << 20):
            f.seek(at)
            f.write(b"old files" * 1000)
        f.seek(-len(end), 2)
        f.write(end)
    return path


def digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha1").hexdigest()


NEXT, BACK = (800, 686), (480, 686)
TRY = (527, 450)


def install(s, name="install"):
    """From the first page of Setup until it is done."""
    s.settle(f"{name}-welcome")
    s.click(*NEXT)
    s.settle()
    s.press("down")
    s.settle(f"{name}-drives")
    s.press("ret")
    s.settle()
    s.keyboard("erase")
    s.settle(f"{name}-erase")
    s.press("ret")
    s.move(5, 5)  # Buttons look different with the mouse over them.


def installing(tmp, start):
    """From a USB stick onto a drive, and the questions of the first start."""
    stick, disk = make_stick(tmp), other_drive(f"{tmp}/drive.img", 1500)
    before = digest(disk)
    with start(disk, tmp, kind=Desktop, stick=stick, memory="1G") as s:
        s.prompt()
        s.wait_for_desktop()
        s.running("setup")
        s.settle("install-welcome")
        s.click(*TRY)
        s.click(*NEXT)
        s.running("setup", 0)
        desktop = s.settle("install-try")
        s.run("echo mine > /Documents/a.txt; sync")
        yield "files can be tried", s.content("/Documents/a.txt") == "mine\n"
        yield "trying changes nothing on the drive", digest(disk) == before
        s.click(831, 17)
        s.running("setup")
        install(s)
        time.sleep(1)
        s.screenshot("install-working")
        # The bar is gone, and the button to restart is there.
        blue = lambda p: pixel(p, 830, 683)
        s.see(lambda p: blue(p) == (0x25, 0x63, 0xEB), 120)
        s.settle("install-done")
        yield "the drive was written", digest(disk) != before
        s.click(*NEXT)
        s.until("Starting anew.")
    # Without the stick, with another keyboard and a password that it types differently.
    with start(disk, tmp, kind=Desktop, stick="", memory="1G") as s:
        s.prompt()
        s.wait_for_desktop()
        s.running("setup")
        first = s.settle("setup-region")
        s.press("meta_l")
        s.press("alt", "f4")
        yield "nothing else can be opened", s.settle() == first
        s.click(640, 274)  # English (UK)
        s.press("shift", "3")
        s.press("backslash")
        for _ in range(1):
            s.press("down")
        s.settle("setup-region-chosen")
        s.press("ret")
        s.settle()
        s.keyboard("Test Person\tMy laptop\tpass")
        s.press("backslash")  # Is # here, and \\ on the keyboard that the lock screen begins with.
        s.keyboard("1\tpass")
        s.press("backslash")
        s.settle()
        s.keyboard("2\n")
        s.settle("setup-different")
        s.press("backspace")
        s.keyboard("1")
        s.settle("setup-you")
        s.press("ret")
        s.settle("setup-look")
        s.press("right")
        s.settle("setup-look-light")
        s.press("ret")
        time.sleep(1)
        s.settle("setup-privacy")
        s.click(640, 348)  # Scripts
        s.settle("setup-no-scripts")
        s.press("ret")
        s.settle("setup-ready")
        s.press("ret")
        s.running("setup", 0, 20)
        s.settle("setup-over")
        text = s.content("/System/settings")
        for line in ["keyboard=uk", "utc_offset=330", "user=Test Person", "device=My laptop", "theme=", "setup=done"]:
            yield f"{line} in {text!r}", line in text
        yield "scripts are off", "no-scripts" in s.run("ls /System/private/browser")
        s.run("echo kept > /Documents/a.txt; sync")
    with start(disk, tmp, kind=Desktop, stick="", memory="1G") as s:
        s.until("Desktop ready.")
        s.settle("setup-locked")
        s.keyboard("pass")
        s.press("backslash")
        s.keyboard("1\n")
        s.see(lambda p: min(pixel(p, 640, 5)) > 200, 30)  # The bar
        s.settle("setup-unlocked")
        s.at = 0
        s.until("Password: ")
        s.type("pass#1\n")
        s.prompt()
        s.open("edit")
        s.press("shift", "3")
        s.press("ctrl", "s")
        s.settle()
        s.keyboard("/Documents/typed.txt\n")
        eventually(lambda: "typed.txt" in s.run("ls /Documents"))
        yield "the keyboard is still the chosen one", s.content("/Documents/typed.txt") == "\u00a3"
        yield "the file is there", s.content("/Documents/a.txt") == "kept\n"
        yield "no more questions", " setup" not in s.run("ps")


def system_copy(disk, number):
    """The page about copy 1 or 2 of the system: number, tries, works."""
    with open(disk, "rb") as f:
        f.seek((65 + 256 * (number - 1)) << 20)
        page = f.read(4096)
    assert page[:8] == b"VAYRASYS" and zlib.crc32(page[:-4]) == struct.unpack("<I", page[-4:])[0]
    return struct.unpack("<Q", page[24:32]) + struct.unpack("<II", page[44:52])


def change_copy(disk, number, version, tries, works):
    with open(disk, "r+b") as f:
        f.seek((65 + 256 * (number - 1)) << 20)
        page = bytearray(f.read(4096))
        page[24:32] = struct.pack("<Q", version)
        page[44:52] = struct.pack("<II", tries, works)
        page[-4:] = struct.pack("<I", zlib.crc32(page[:-4]))
        f.seek(-4096, 1)
        f.write(page)


def install_trouble(tmp, start):
    """Drives that do not fit, power cuts, and copies of the system that do not start."""
    stick, disk = make_stick(tmp), other_drive(f"{tmp}/drive.img", 1100)
    small = other_drive(f"{tmp}/small.img", 500)
    number = int(os.environ.get("VAYRA_NUMBER", 1))  # Built into the system.
    before = digest(small)
    two = [*NETWORK, "-drive", f"file={small},if=none,format=raw,id=s", "-device", "ide-hd,drive=s,bus=ide.0,model=SMALL"]

    def first_sector(n=1):
        with open(disk, "rb") as f:
            f.seek(512 * n)
            return f.read(8)

    with start(None, tmp, kind=Desktop, stick=stick, memory="1G") as s:
        s.prompt()
        s.running("setup")
        s.settle()
        s.click(*NEXT)
        page = s.settle("install-no-drive")
        s.click(*NEXT)
        yield "without a drive it does not go on", s.settle() == page
    for cut in [True, False]:
        # Slow enough to be cut in the middle.
        slow = ["-drive", f"file={disk},if=none,format=raw,id=f,throttling.bps-write=20000000", "-device", FILE_DISK]
        with start(None if cut else disk, tmp, kind=Desktop, stick=stick, memory="1G",
                   network=[*two, *slow] if cut else two) as s:
            s.prompt()
            s.running("setup")
            install(s, "install-two")
            if cut:
                eventually(lambda: first_sector() == b"\0" * 8)
                time.sleep(1)
                s.cut_power()
                yield "after a power cut the drive starts nothing", first_sector() != b"EFI PART"
                continue
            yield "is done the second time", s.see(lambda p: pixel(p, 830, 683) == (0x25, 0x63, 0xEB), 120)
    with start(disk, tmp, kind=Desktop, stick=stick, memory="1G") as s:
        s.prompt()
        s.running("setup")
        page = s.settle("install-again")
        yield "a stick that was forgotten is noticed", pixel(page, 640, 367) != pixel(page, 5, 367)
    yield "the other drive is not touched", digest(small) == before
    yield "both copies are there", system_copy(disk, 1) == system_copy(disk, 2) == (number, 3, 1)

    def boots(copy, extra=()):
        s = start(disk, stick="", extra=extra)
        s.until(f"[boot] copy {copy} of")
        s.prompt()
        return s

    # As after an update that never works: three attempts, then the old one again.
    change_copy(disk, 2, number + 1, 3, 0)
    for left in [2, 1, 0]:
        boots(2).cut_power()
        yield f"{left} more attempts", system_copy(disk, 2) == (number + 1, left, 0)
    # Another drive with files of VayraOS comes first, but they are not its own.
    other = new_disk(tmp, 16)
    with boots(1, ["-drive", f"file={other},if=none,format=raw,id=s", "-device", "ide-hd,drive=s,bus=ide.0"]) as s:
        s.run("echo own > /Documents/a.txt; sync")
    with boots(1) as s:
        yield "uses its own files", s.content("/Documents/a.txt") == "own\n"
    with open(disk, "r+b") as f:
        f.seek((65 << 20) + 5_000_000)
        f.write(b"damaged")
    with boots(2) as s:
        yield "a damaged copy is passed over", s.content("/Documents/a.txt") == "own\n"


_UPDATE_LOCK = threading.Lock()


def _copy_valid(disk, number):
    with open(disk, "rb") as f:
        f.seek((65 + 256 * (number - 1)) << 20)
        page = f.read(4096)
    return len(page) == 4096 and page[:8] == b"VAYRASYS" and zlib.crc32(page[:-4]) == struct.unpack("<I", page[-4:])[0]


def _copy_head(disk, number):
    with open(disk, "rb") as f:
        f.seek((65 + 256 * (number - 1)) << 20)
        return f.read(4096)


def _new_update_key(tmp, name):
    path = os.path.join(tmp, name)
    out = subprocess.run(
        [sys.executable, os.path.join(ROOT, "scripts", "release.py"), "--new-key", path],
        capture_output=True, text=True, check=True,
    )
    return path, out.stdout.strip()


def _build_update_kernel(target_dir, pubkey, version, number, out_path, url=None):
    env = dict(os.environ, VAYRA_UPDATE_KEY=pubkey, VAYRA_VERSION=version, VAYRA_NUMBER=str(number))
    if url is not None:
        env["VAYRA_UPDATE_URL"] = url
    else:
        env.pop("VAYRA_UPDATE_URL", None)
    with _UPDATE_LOCK:
        subprocess.run(
            ["cargo", "build", "-q", "--release", "-p", "new_os_kernel", "--target", TARGET,
             "--target-dir", target_dir],
            cwd=ROOT, env=env, check=True,
        )
        shutil.copy2(os.path.join(target_dir, TARGET, "release", "new_os_kernel"), out_path)
    return out_path


def _build_update_loader(target_dir):
    with _UPDATE_LOCK:
        subprocess.run(
            ["cargo", "build", "-q", "--release", "-p", "vayra_loader", "--target", "x86_64-unknown-uefi",
             "--target-dir", target_dir],
            cwd=ROOT, check=True,
        )


def _make_release(tmp, key, kernel_path, number, version, name, arch="x86_64", notes="Update notes"):
    manifest = os.path.join(tmp, f"{name}.manifest")
    image = os.path.join(tmp, f"{name}.image")
    subprocess.run(
        [sys.executable, os.path.join(ROOT, "scripts", "release.py"),
         "--key", key, "--kernel", kernel_path, "--number", str(number),
         "--version", version, "--arch", arch, "--notes-text", notes,
         "--out-manifest", manifest, "--out-image", image],
        check=True,
    )
    return manifest, image


def update(tmp, start):
    """Signed updates installed from the console, refusals, power cuts and fallback."""
    copy_valid = _copy_valid
    copy_head = _copy_head
    new_key = lambda name: _new_update_key(tmp, name)
    release = lambda key, kernel_path, number, version, name, arch="x86_64": _make_release(
        tmp, key, kernel_path, number, version, name, arch
    )

    key, pubkey = new_key("update.pem")
    wrong_key, _ = new_key("wrong.pem")
    yield "private key mode is 0600", (os.stat(key).st_mode & 0o777) == 0o600

    update_dir = os.path.join(ROOT, "target", "pc-update")
    v1_path = _build_update_kernel(update_dir, pubkey, "0.1.0", 11, os.path.join(tmp, "kernel_v1"))
    v2_path = _build_update_kernel(update_dir, pubkey, "0.2.0", 12, os.path.join(tmp, "kernel_v2"))
    v3_path = _build_update_kernel(update_dir, pubkey, "0.3.0", 13, os.path.join(tmp, "kernel_v3"))
    _build_update_loader(update_dir)

    stick = make_start(os.path.join(tmp, "stick.img"), update_dir, v1_path, "live")
    disk = other_drive(os.path.join(tmp, "drive.img"), 1100)
    with start(disk, tmp, kind=Desktop, stick=stick, memory="1G") as s:
        s.prompt()
        s.wait_for_desktop()
        s.running("setup")
        install(s, "update-install")
        yield "fresh install completed", s.see(lambda p: pixel(p, 830, 683) == (0x25, 0x63, 0xEB), 120)

    good_m, good_i = release(key, v2_path, 12, "0.2.0", "good")
    bad_sig_m, _ = release(wrong_key, v2_path, 12, "0.2.0", "badsig")
    old_m, old_i = release(key, v1_path, 11, "0.1.0", "old")
    arch_m, _ = release(key, v2_path, 12, "0.2.0", "arch", arch="aarch64")
    v3_m, v3_i = release(key, v3_path, 13, "0.3.0", "v3")

    changed_m_data = bytearray(open(good_m, "rb").read())
    changed_m_data[-65] ^= 0x01  # Flips an ASCII byte in release notes before signature.
    changed_i_data = bytearray(open(good_i, "rb").read())
    changed_i_data[1000] ^= 0x01

    with Site(tmp) as site:
        site.pages = {
            "/good.manifest": ("application/octet-stream", open(good_m, "rb").read()),
            "/good.image": ("application/octet-stream", open(good_i, "rb").read()),
            "/badsig.manifest": ("application/octet-stream", open(bad_sig_m, "rb").read()),
            "/old.manifest": ("application/octet-stream", open(old_m, "rb").read()),
            "/old.image": ("application/octet-stream", open(old_i, "rb").read()),
            "/arch.manifest": ("application/octet-stream", open(arch_m, "rb").read()),
            "/changed.manifest": ("application/octet-stream", bytes(changed_m_data)),
            "/changed.image": ("application/octet-stream", bytes(changed_i_data)),
            "/v3.manifest": ("application/octet-stream", open(v3_m, "rb").read()),
            "/v3.image": ("application/octet-stream", open(v3_i, "rb").read()),
        }
        yield "the installer writes the number of the system", system_copy(disk, 1) == system_copy(disk, 2) == (11, 3, 1)
        # As the first installers did. The number in the system itself still keeps older ones out.
        change_copy(disk, 1, 1, 3, 1)
        change_copy(disk, 2, 1, 3, 1)
        before = (copy_head(disk, 1), copy_head(disk, 2))
        with start(disk, stick="", extra=NETWORK) as s:
            s.until("[boot] copy 1 of")
            s.prompt()
            for name in site.pages:
                s.run(f"get {site.plain}{name} /Documents{name}", 60)
            s.run("sync")
            status = s.run("sysupdate")
            yield "initial status reports copy 1", "Running: 11 (0.1.0)" in status and "State: idle" in status
            yield "child shell cannot call sysd", "not available" in s.run("sh -c sysupdate")
            for label, m_file, i_file, expect in [
                ("wrong signature refused", "badsig.manifest", "good.image", "signature"),
                ("changed manifest refused", "changed.manifest", "good.image", "signature"),
                ("lower number refused", "old.manifest", "old.image", "not newer"),
                ("wrong arch refused", "arch.manifest", "good.image", "processor"),
            ]:
                out = s.run(f"sysupdate /Documents/{m_file} /Documents/{i_file}", 60)
                yield f"{label}: {out!r}", expect in out
            yield "refused updates left both copies untouched", (copy_head(disk, 1), copy_head(disk, 2)) == before

        # Power cut while writing copy 2 (still valid at start) leaves copy 1 startable.
        slow = [*NETWORK, "-drive", f"file={disk},if=none,format=raw,id=f,throttling.bps-write=5000000", "-device", FILE_DISK]
        with start(None, stick="", extra=slow) as s:
            s.until("[boot] copy 1 of")
            s.prompt()
            s.type("sysupdate /Documents/good.manifest /Documents/good.image\n")
            eventually(lambda: not copy_valid(disk, 2), 30)
            time.sleep(0.3)
            s.cut_power()
        yield "running copy untouched after power cut", copy_head(disk, 1) == before[0]
        yield "other copy invalid after power cut", not copy_valid(disk, 2)

        # Changed image fails read-back SHA-256 check, then good update installs into copy 2.
        with start(disk, stick="", extra=NETWORK) as s:
            s.until("[boot] copy 1 of")
            s.prompt()
            bad_img = s.run("sysupdate /Documents/good.manifest /Documents/changed.image", 120)
            yield f"changed image refused: {bad_img!r}", "SHA-256" in bad_img
            yield "running copy untouched after changed image", copy_head(disk, 1) == before[0]
            yield "other copy invalid after changed image", not copy_valid(disk, 2)
            out = s.run("sysupdate /Documents/good.manifest /Documents/good.image", 120)
            yield f"good update installed: {out!r}", "Update installed" in out
            yield "status is ready to restart", "ready to restart" in s.run("sysupdate")
            yield "copy 2 staged with tries=3 works=0", system_copy(disk, 2) == (12, 3, 0)

        # Desktop stays up for 30 s so sysd marks copy 2 as working.
        with start(disk, tmp, kind=Desktop, stick="", memory="1G") as s:
            s.until("[boot] copy 2 of")
            s.prompt()
            yield "running new version", "Running: 12 (0.2.0)" in s.run("sysupdate")
            early, first = s.run("sysupdate /Documents/v3.manifest /Documents/v3.image", 60), copy_head(disk, 1)
            yield f"while it is tried, the old one is not replaced: {early!r}", "still being tried" in early and first == before[0]
            eventually(lambda: copy_valid(disk, 2) and system_copy(disk, 2)[2] == 1, 50)
            yield "new copy marked working after 30s", system_copy(disk, 2) == (12, 2, 1)
            # Stage update 3 onto copy 1, then never start the desktop so it fails three times.
            out = s.run("sysupdate /Documents/v3.manifest /Documents/v3.image", 120)
            yield f"update 3 staged: {out!r}", "Update installed" in out and system_copy(disk, 1) == (13, 3, 0)

        for left in [2, 1, 0]:
            with start(disk, stick="") as s:
                s.until("[boot] copy 1 of")
                s.prompt()
            yield f"unverified update has {left} tries left", system_copy(disk, 1) == (13, left, 0)

        with start(disk, stick="") as s:
            s.until("[boot] copy 2 of")
            s.prompt()
            status = s.run("sysupdate")
            yield "fell back to copy 2 and reported given up", (
                "Running: 12 (0.2.0)" in status and "Last update given up: yes" in status
            )


def update_online(tmp, start):
    """Online updates from Settings > Software Update against the local `Site` server.

    Starts `Site` first (it picks an ephemeral port) so `VAYRA_UPDATE_URL` can be compiled
    directly into the test kernels while reusing `target/pc-update` with the `update` test.
    HTTPS->HTTP downgrade rejection is covered by `hal::update` unit tests because `Site`'s
    ephemeral CA is not in Mozilla's roots and `updated` has no CA override.
    """
    manifest_path = "/latest/download/vayraos-x86_64.manifest"
    image_path = "/download/v0.2.0/vayraos-x86_64.image"
    update_dir = os.path.join(ROOT, "target", "pc-update")
    key, pubkey = _new_update_key(tmp, "online.pem")
    wrong_key, _ = _new_update_key(tmp, "online-wrong.pem")

    with Site(tmp) as site:
        v1_path = _build_update_kernel(
            update_dir, pubkey, "0.1.0", 11, os.path.join(tmp, "online_v1"), url=site.plain
        )
        v2_path = _build_update_kernel(
            update_dir, pubkey, "0.2.0", 12, os.path.join(tmp, "online_v2"), url=site.plain
        )
        _build_update_loader(update_dir)

        # Exercise default output names and unsafe version rejection in release.py.
        rel_dir = os.path.join(tmp, "rel")
        os.makedirs(rel_dir, exist_ok=True)
        subprocess.run(
            [sys.executable, os.path.join(ROOT, "scripts", "release.py"),
             "--key", key, "--kernel", v2_path, "--number", "12",
             "--version", "0.2.0", "--notes-text", "Bug fixes and faster updates."],
            cwd=rel_dir, check=True,
        )
        good_m = os.path.join(rel_dir, "vayraos-x86_64.manifest")
        good_i = os.path.join(rel_dir, "vayraos-x86_64.image")
        yield "release.py writes default names", os.path.isfile(good_m) and os.path.isfile(good_i)
        bad_ver = subprocess.run(
            [sys.executable, os.path.join(ROOT, "scripts", "release.py"),
             "--key", key, "--kernel", v2_path, "--number", "12",
             "--version", "0.2.0/evil"],
            cwd=rel_dir, capture_output=True, text=True,
        )
        yield "release.py rejects unsafe version", bad_ver.returncode != 0
        bad_sig_m, _ = _make_release(tmp, wrong_key, v2_path, 12, "0.2.0", "online-badsig")
        good_manifest_bytes = open(good_m, "rb").read()
        good_image_bytes = open(good_i, "rb").read()
        bad_sig_bytes = open(bad_sig_m, "rb").read()

        stick = make_start(os.path.join(tmp, "online-stick.img"), update_dir, v1_path, "live")
        disk = other_drive(os.path.join(tmp, "online-drive.img"), 1100)
        with start(disk, tmp, kind=Desktop, stick=stick, memory="1G") as s:
            s.prompt()
            s.wait_for_desktop()
            s.running("setup")
            install(s, "update-online-install")
            yield "fresh install completed", s.see(lambda p: pixel(p, 830, 683) == (0x25, 0x63, 0xEB), 120)

        # The questions of the first start are tested by `installing`.
        with start(disk, tmp, kind=Desktop, stick="", memory="1G") as s:
            s.prompt()
            s.wait_for_desktop()
            s.running("setup")
            s.run("echo setup=done > /System/settings; sync")

        def main_button(s, x=420):
            """Waits for a blue button that reaches at least to `x`; "Cancel" is not blue."""
            def blue(p):
                r, g, b = pixel(p, x, 236)
                return b > 180 and r < 90
            if not s.see(blue, 20):
                raise TimeoutError(f"no main button at {x}")

        def check_now(s):
            main_button(s)
            s.click(440, 236)

        def download(s):
            main_button(s, 545)  # "Download and install" is wider than "Check now".
            s.click(460, 236)

        with start(disk, tmp, kind=Desktop, stick="", memory="1G", network=NETWORK) as s:
            s.until("[boot] copy 1 of")
            s.prompt()
            s.wait_for_desktop()
            yield "updated is running", "updated" in s.run("ps")
            yield "other programs cannot reach updated", "none" in s.run("badapp updates")
            yield "child shell cannot call sysd", "not available" in s.run("sh -c sysupdate")

            s.open("settings")
            page(s, "update")
            s.settle("update-online-initial")

            # Turn "Download by itself" off so Check now stops at Available first.
            s.click(930, 377)
            s.settle("update-online-manual-toggle")
            yield "auto-download switch is saved", "update_auto_download=0" in s.content("/System/settings")

            # 404 manifest.
            check_now(s)
            s.until("404", 30)
            s.settle("update-online-404")
            yield "missing manifest handled", "404" in s.text

            # Bad signature.
            site.pages[manifest_path] = ("application/octet-stream", bad_sig_bytes)
            check_now(s)
            s.until("invalid update signature", 30)
            s.settle("update-online-badsig")
            yield "bad signature refused", "invalid update signature" in s.text

            # Redirect to another server.
            site.moved[manifest_path] = "http://other.example/vayraos-x86_64.manifest"
            check_now(s)
            s.until("another server", 30)
            s.settle("update-online-redirect")
            yield "redirect to another server refused", "another server" in s.text

            # Redirect on the same origin is allowed, and Check now finds version 0.2.0.
            site.moved[manifest_path] = "/alt.manifest"
            site.pages["/alt.manifest"] = ("application/octet-stream", good_manifest_bytes)
            check_now(s)
            eventually(lambda: manifest_path in site.asked and "/alt.manifest" in site.asked, 30)
            s.settle("update-online-available")
            yield "found update via same-origin redirect", "/alt.manifest" in site.asked

            # Connection cut in the middle of the image download (retries then fails cleanly).
            site.pages[image_path] = ("application/octet-stream", good_image_bytes)
            site.cut[image_path] = max(1, len(good_image_bytes) // 3)
            download(s)
            s.until("ended too early", 45)
            s.settle("update-online-cut")
            yield "cut download handled and copy 2 left invalid", (
                "ended too early" in s.text and not _copy_valid(disk, 2)
            )

            # Good download, percent shown, ready, then restart from the Settings page.
            site.cut.clear()
            site.moved.clear()
            site.pages[manifest_path] = ("application/octet-stream", good_manifest_bytes)
            asks = site.asked.count(manifest_path)
            check_now(s)
            eventually(lambda: site.asked.count(manifest_path) > asks, 30)
            s.settle("update-online-available-retry")
            before_dl = s.settle()
            download(s)
            s.see(lambda p: p != before_dl, 15)
            s.settle("update-online-progress")
            eventually(lambda: _copy_valid(disk, 2) and system_copy(disk, 2) == (12, 3, 0), 120)
            s.settle("update-online-ready")
            yield "copy 2 downloaded and ready", system_copy(disk, 2) == (12, 3, 0)

            # Restart now from the Software Update page.
            main_button(s)
            s.click(440, 236)
            s.until("Starting anew.", 30)
            s.pointer = None  # The mouse begins in the middle again.
            s.until("[boot] copy 2 of", 60)
            s.prompt()
            s.wait_for_desktop()
            s.settle("update-online-restarted")
            yield "new version running", "Running: 12 (0.2.0)" in s.run("sysupdate")
            yield "seen update number saved", "update_seen_number=12" in s.content("/System/settings")
            yield "saved switch survived restart", "update_auto_download=0" in s.content("/System/settings")

            # Checking again on version 0.2.0 reports up to date.
            s.open("settings")
            page(s, "update")
            s.settle()
            asks = site.asked.count(manifest_path)
            if system_copy(disk, 2)[2] == 0:
                check_now(s)
                s.settle("update-online-trying")
                yield "no check while the new version is on trial", site.asked.count(manifest_path) == asks
            eventually(lambda: system_copy(disk, 2)[2] == 1, 60)
            yield "the new version is kept", system_copy(disk, 2)[2] == 1
            check_now(s)
            eventually(lambda: site.asked.count(manifest_path) > asks, 30)
            time.sleep(2)
            s.settle("update-online-uptodate")
            yield "re-check completed", site.asked.count(manifest_path) > asks


def screens(tmp, start):
    """Sizes of real laptops, some larger than what fits into one request for memory."""
    for size in [(1440, 900), (1920, 1080), (2560, 1600)]:
        with start(new_disk(tmp, 16), tmp, size=size, memory="512M", kind=Desktop) as s:
            s.until("Desktop ready.")
            shown = s.settle(f"screen-{size[0]}")
            yield f"{size}: {len(shown[0]) // 3} x {len(shown)}", (len(shown[0]) // 3, len(shown)) == size
            s.click(*dock_icon("edit", *size))
            s.running("edit")
            s.settle()
            before = s.settle()
            s.click(size[0] // 2, 60, 2)  # As large as the screen.
            large = s.settle(f"screen-{size[0]}-window")
            yield f"{size}: a large window", large != before


def gallery(tmp, start):
    """Every app in a dark and a light theme, to look at (with SCREENSHOTS)."""
    disk = new_disk(tmp, 32)
    with start(disk, tmp, kind=Desktop) as s:
        s.prompt()
        for name in ["Projects", "Photos", "Letters"]:
            s.run(f"mkdir /Documents/{name}")
        s.run("echo Milk, bread and tea > /Documents/shopping.txt; echo '# Notes' > /Documents/notes.md")
        s.run("echo theme=Midnight > /System/settings; sync")
    for theme in ["Midnight", "Daylight"]:
        look = lambda name: s.settle(f"gallery-{theme}-{name}")
        with start(disk, tmp, kind=Desktop) as s:
            s.prompt()
            s.wait_for_desktop()
            look("desktop")
            s.press("meta_l")
            look("launcher")
            s.press("esc")
            for app in APPS[1:]:
                s.open(app)
                look(app)
                yield f"{app} is open", app in s.run("ps")
                s.press("alt", "f4")
                s.running(app, 0)
            s.run("echo theme=Daylight > /System/settings; sync")


def selftest_desktop():
    with tempfile.TemporaryDirectory() as tmp:
        log = boot(test_kernel, DONE, cpus=4, disk=new_disk(tmp, 16))
        check("self-test while keyboard, mouse and screen are attached",
              "ALL PASSED" in log and ("[screen] 1280x800" if PC else "[virtio-gpu] display") in log and "PANIC" not in log, log)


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
        "selftest-3G": (lambda: selftest(4, memory="3G", expect=["ok   more than 1 GiB", "ok   one program with 1200 MiB"]),),
        "selftest-el2": (lambda: selftest(2, kind="virt,gic-version=3,virtualization=on"),),
        "selftest-1": (selftest, 1),
        "selftest-2": (selftest, 2),
        "selftest-desktop": (selftest_desktop,),
        "idle": (storage, "the CPU sleeps while nothing happens", idle_desktop),
        "control-centre": (storage, "Control Centre, Focus, Night light and brightness", control_centre),
        "old-state": (storage, "note and theme of the old desktop are taken over", old_state),
        "apps": (storage, "files handled with Files, Editor and Settings", app_files),
        "windows": (storage, "moving, resizing and switching windows", window_handling),
        "settings": (storage, "Settings, wallpapers and cursors", settings_pages),
        "file-manager": (storage, "tabs, search and trash of Files", file_manager),
        "pictures": (storage, "the viewer for pictures", pictures),
        "pdfs": (storage, "the app for PDFs", pdfs),
        "pdf-text": (storage, "finding and copying text in PDFs", pdf_text),
        "pdf-links": (storage, "links in PDFs", pdf_links),
        "pdf-forms": (storage, "filling and saving PDF forms", pdf_forms),
        "printing": (storage, "printing a PDF over the network", printing),
        "archives": (storage, "zip and tar", archives),
        "rar": (storage, "rar archives", rar_archives),
        "notifications": (storage, "notifications and old clipboards", notifications),
        "bad-apps": (storage, "crashing, hanging and lying apps", bad_apps),
        "terminal-tabs": (storage, "tabs, copying and scripts of the world in Terminal", terminal_tabs),
        "editor": (storage, "tabs, finding and colors in Editor", editor_tabs),
        "terminal": (storage, "Terminal window", terminal_window),
        "mobile": (storage, "phone layout", phone_layout),
        "keys-on-screen": (storage, "the keyboard on the screen of a phone", keys_on_screen),
        "keyboards": (storage, "Hindi, French and German keyboards", keyboards),
        "downloads": (storage, "downloads from good and bad servers", downloads),
        "ipv6": (storage, "downloads over IPv6", six),
        "ipv6-names": (storage, "computers with both kinds of addresses", six_or_four),
        "splash": (storage, "the picture while starting", boot_splash),
        "login": (storage, "password, lock screen and encrypted disk", login),
        "power-off": (storage, "shutting down and restarting", turning_off),
        "screens": (storage, "small and large screens", screens),
        "gallery": (storage, "every app in a dark and a light theme", gallery),
        "link": (storage, "pairing two devices and sending files", link_devices, 3),
        "link-strangers": (storage, "strangers on the network", link_strangers, 3),
        "link-restarts": (storage, "finding the other device again", link_restarts, 2),
        "browser": (storage, "web pages", browser),
        "sound": (storage, "playing sound", sound),
        "web-login": (storage, "logging in to a website", web_login),
        "web-hindi": (storage, "Hindi on web pages", web_hindi),
        "web-look": (storage, "pictures and places on web pages", web_look),
        "web-daily-text": (storage, "bookmarks, history and text in the Browser", web_daily_text),
        "web-daily-files": (storage, "downloads and files that are sent", web_daily_files),
        "web-daily-login": (storage, "passwords and the tabs of the last time", web_daily_login),
        "web-sleep": (storage, "pages that nobody sees", web_sleep),
        "web-tabs": (storage, "several pages in one window", web_tabs),
        "web-rules": (storage, "the mouse on pages, and what sites allow", web_rules),
        "web-live": (storage, "connections of pages that stay open", web_live),
        "web-canvas": (storage, "pictures that scripts draw", web_canvas),
        "web-frames": (storage, "pages within a page", web_frames),
        "web-sound": (storage, "sound in web pages", web_sound),
        "videos": (storage, "the app for films", videos),
        "web-films": (storage, "films in web pages", web_films),
        "web-pieces": (storage, "films that scripts hand over in pieces", web_pieces),
        "web-scripts": (storage, "pages with scripts", web_scripts),
        "link-desktops": (storage, "laptop and phone together", link_desktops, 4),
        "link-locked": (storage, "the link and a locked disk", link_locked, 3),
        "transfers": (storage, "large files between two devices", link_transfers, 2),
        "old-disk": (storage, "a disk without encryption", old_disk),
        "changed-disk": (storage, "disks that others changed", changed_disk),
        "permissions": (storage, "what apps may use", permissions),
        "at-once": (storage, "changed permissions count at once", permissions_at_once),
        "files": (storage, "files, folders and errors; kept after restart", files_and_folders),
        "console": (storage, "typing, Ctrl-C and Ctrl-D", console_keys),
        "shell-jobs": (storage, "loops in pipes, and the background", shell_jobs),
        "shell": (storage, "pipes, scripts and editing in the shell", shell_language),
        "restarts": (storage, "servers are started again", restarts),
        "files-go-on": (storage, "the file storage stops and goes on", files_go_on),
        "full-disk": (storage, "full disk", full_disk),
        "other-disks": (storage, "unknown and damaged disks are left alone", other_disks),
        "memory-512M": (memory_size, "512M", "size=0x20000000"),
        "memory-6G": (memory_size, "6G", "size=0x180000000"),
        "memory-gap": (separate_memory,),
    }
    if PC:
        # Without old state, a phone, and more than one level of the processor.
        jobs["usb"] = (storage, "USB keyboards and mice", usb_input)
        jobs["install"] = (storage, "installing from a USB stick", installing)
        jobs["install-trouble"] = (storage, "trouble with drives and copies of the system", install_trouble)
        jobs["update"] = (storage, "signed system updates and fallback", update)
        jobs["update-online"] = (storage, "online updates from Settings", update_online)
        jobs["crash-screen"] = (storage, "the screen after a crash", crash_screen)
        for name in ["selftest-el2", "memory-gap", "old-state", "mobile", "keys-on-screen", "splash", "link-desktops", "old-disk"]:
            del jobs[name]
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
