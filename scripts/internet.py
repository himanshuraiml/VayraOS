"""A small internet for the tests, with IPv4, IPv6 or both. One machine is connected to it. Every
address exists: web servers there answer with the address they were asked at, unless it is in
`silent` or `closed`. `names` says what the name server knows: name -> (addresses of IPv4, of IPv6),
or None instead of one of them if it never answers."""
import os, socket, struct, threading, time
from ipaddress import ip_address

MAC = bytes.fromhex("020000000001")
ROUTER4, ROUTER6 = ip_address("10.9.0.1"), ip_address("fe80::1")
GUEST4 = ip_address("10.9.0.15")
PREFIX, NAMES6 = ip_address("2001:db8:5::"), ip_address("2001:db8:5::53")
SYN, FIN, RST, ACK = 2, 1, 4, 16


def checksum(data):
    data += bytes(len(data) % 2)
    s = sum(struct.unpack(f">{len(data) // 2}H", data))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


class Internet:
    def __init__(self, path, four=True, six=True):
        self.path, self.four, self.six = path, four, six
        self.names, self.silent, self.closed = {}, set(), set()
        self.guest6 = None
        self.port = None
        self.lock = threading.Lock()
        self.seen = []  # What the machine sent: (time, kind, about what)
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(path)
        self.listener.listen()
        threading.Thread(target=self.serve, daemon=True).start()

    def cable(self):
        """QEMU options for the machine."""
        return ["-netdev", f"stream,server=off,addr.type=unix,addr.path={self.path},id=n", "-device", "virtio-net-device,netdev=n"]

    def close(self):
        self.listener.close()
        os.unlink(self.path)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def note(self, kind, about=None):
        self.seen.append((time.time(), kind, about))

    def when(self, kind, about=None):
        return next((t for t, k, a in self.seen if (k, a) == (kind, about)), None)

    def serve(self):
        while True:
            try:
                self.port = self.listener.accept()[0]
            except OSError:
                return
            data = b""
            try:
                while new := self.port.recv(1 << 16):
                    data += new
                    while len(data) >= 4 and len(data) >= (end := 4 + int.from_bytes(data[:4], "big")):
                        self.frame(data[4:end])
                        data = data[end:]
            except OSError:
                pass

    def send(self, to, kind, packet):
        frame = (to + MAC + struct.pack(">H", kind) + packet).ljust(60, b"\0")
        with self.lock:
            self.port.sendall(struct.pack(">I", len(frame)) + frame)

    def send_ip(self, source, to, protocol, content, hops=64, mac=None):
        """`content` with a checksum of 0, which is filled in."""
        at = {1: 2, 6: 16, 17: 6, 58: 2}[protocol]
        pseudo = source.packed + to.packed + struct.pack(">II", len(content), protocol)
        check = checksum((b"" if protocol == 1 else pseudo) + content)
        content = content[:at] + struct.pack(">H", check) + content[at + 2:]
        if source.version == 6:
            head = struct.pack(">IHBB", 6 << 28, len(content), protocol, hops)
            return self.send(mac or self.guest, 0x86DD, head + source.packed + to.packed + content)
        head = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(content), 0, 0, hops, protocol, 0) + source.packed + to.packed
        self.send(mac or self.guest, 0x0800, head[:10] + struct.pack(">H", checksum(head)) + head[12:] + content)

    def frame(self, f):
        self.guest = f[6:12]
        kind, p = int.from_bytes(f[12:14], "big"), f[14:]
        if kind == 0x0806 and self.four and p[7] == 1 and ip_address(p[24:28]) != GUEST4:
            self.send(self.guest, 0x0806, p[:7] + b"\2" + MAC + p[24:28] + p[8:18])
        elif kind == 0x0800 and self.four:
            self.packet(ip_address(p[12:16]), ip_address(p[16:20]), p[9], p[(p[0] & 15) * 4:int.from_bytes(p[2:4], "big")])
        elif kind == 0x86DD and self.six:
            protocol, content = p[6], p[40:40 + int.from_bytes(p[4:6], "big")]
            if protocol == 0:
                protocol, content = content[0], content[8:]
            self.packet(ip_address(p[8:24]), ip_address(p[24:40]), protocol, content)

    def packet(self, source, to, protocol, c):
        if protocol == 58:
            self.neighbours(source, c)
        elif protocol == 17 and c[2:4] == b"\0\x43":
            self.dhcp(c[8:])
        elif protocol == 17 and c[2:4] == b"\0\x35":
            if answer := self.look_up(c[8:]):
                self.send_ip(to, source, 17, struct.pack(">HHHH", 53, int.from_bytes(c[:2], "big"), 8 + len(answer), 0) + answer)
        elif protocol == 6:
            self.tcp(source, to, c)

    def neighbours(self, source, c):
        if c[0] == 133:
            self.note("routers?")
            self.advise()
        elif c[0] == 135 and not source.is_unspecified:
            target = ip_address(c[8:24])
            if target != self.guest6 and target.packed[8:] != source.packed[8:]:
                self.send_ip(target, source, 58, struct.pack(">BBHI", 136, 0, 0, 0x60000000) + target.packed + b"\2\1" + MAC, 255)
        elif c[0] == 136:
            self.note("here", str(ip_address(c[8:24])))
        elif c[0] == 143:
            self.note("group", (c[8], str(ip_address(c[12:28]))))

    def advise(self, lifetime=1800, valid=86400):
        prefix = struct.pack(">BBBBIII", 3, 4, 64, 0xC0, valid, valid, 0) + PREFIX.packed
        names = struct.pack(">BBHI", 25, 3, 0, 1800) + NAMES6.packed
        content = struct.pack(">BBHBBHII", 134, 0, 0, 64, 0, lifetime, 0, 0) + prefix + names
        self.send_ip(ROUTER6, ip_address("ff02::1"), 58, content, 255, bytes.fromhex("333300000001"))

    def ask_for_groups(self):
        content = struct.pack(">BBHHH", 130, 0, 0, 1000, 0) + bytes(20)
        to = ip_address("ff02::1")
        check = checksum(ROUTER6.packed + to.packed + struct.pack(">II", len(content), 58) + content)
        content = b"\x3A\0\5\2\0\0\1\0" + content[:2] + struct.pack(">H", check) + content[4:]
        head = struct.pack(">IHBB", 6 << 28, len(content), 0, 1)
        self.send(bytes.fromhex("333300000001"), 0x86DD, head + ROUTER6.packed + to.packed + content)

    def dhcp(self, c):
        end, options = 240, {}
        while c[end] != 255:
            options[c[end]] = c[end + 2:end + 2 + c[end + 1]]
            end += 2 + c[end + 1]
        kind = {b"\1": 2, b"\3": 5}.get(options.get(53))
        if not kind:
            return
        own, day = ROUTER4.packed, struct.pack(">I", 86400)
        answer = b"\2" + c[1:16] + GUEST4.packed + own + bytes(4) + c[28:236] + c[236:240]
        for number, value in (53, bytes([kind])), (54, own), (51, day), (1, b"\xFF\xFF\xFF\0"), (3, own), (6, own):
            answer += bytes([number, len(value)]) + value
        answer += b"\xFF"
        self.send_ip(ROUTER4, GUEST4, 17, struct.pack(">HHHH", 67, 68, 8 + len(answer), 0) + answer)

    def look_up(self, q):
        at, parts = 12, []
        while q[at]:
            parts.append(q[at + 1:at + 1 + q[at]].decode())
            at += 1 + q[at]
        name, kind = ".".join(parts), int.from_bytes(q[at + 1:at + 3], "big")
        self.note("name", (name, kind))
        known = self.names.get(name, ([], []))[kind == 28]
        if known is None:
            return None
        found = [ip_address(a).packed for a in known]
        answers = b"".join(struct.pack(">HHHIH", 0xC00C, kind, 1, 60, len(a)) + a for a in found)
        return q[:2] + struct.pack(">HHHHH", 0x8180 if name in self.names else 0x8183, 1, len(found), 0, 0) + q[12:at + 5] + answers

    def tcp(self, source, to, c):
        here, there, number, wanted, size, flags = struct.unpack(">HHIIBB", c[:14])
        data = c[(size >> 4) * 4:]
        if to.version == 6:
            self.guest6 = source
        if flags & RST:
            return self.note("reset", there)
        if flags & (SYN | ACK) == SYN | ACK:
            return self.note("welcome", there)
        if flags & SYN:
            self.note("connect", str(to))
        if str(to) in self.silent:
            return

        def say(flags, number, wanted, data=b""):
            self.send_ip(to, source, 6, struct.pack(">HHIIBBHHH", there, here, number, wanted, 5 << 4, flags, 60000, 0, 0) + data)

        if str(to) in self.closed:
            return say(RST | ACK, 0, number + 1)
        if flags & SYN:
            return say(SYN | ACK, 1000, number + 1)
        if data:
            text = f"reached {to}\n"
            answer = f"HTTP/1.1 200 OK\r\nContent-Length: {len(text)}\r\nConnection: close\r\n\r\n{text}".encode()
            return say(ACK | FIN, wanted, number + len(data), answer)
        if flags & FIN:
            say(ACK, wanted, number + 1)

    def visit(self, port, to):
        """Somebody from far away begins a connection to the machine."""
        source = ip_address("2001:db8:9::9" if to.version == 6 else "198.51.100.9")
        self.send_ip(source, to, 6, struct.pack(">HHIIBBHHH", 40000, port, 7, 0, 5 << 4, SYN, 60000, 0, 0))
