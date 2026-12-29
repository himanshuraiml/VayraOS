#!/usr/bin/env python3
"""A network switch for QEMU machines, so that they can reach each other and the internet.

Usage: scripts/switch.py SOCKET
run.sh does it. Goes on in the background until the last machine is gone; does nothing if
there is one already.

Every machine has two cables to it: its network card, and its own QEMU user network, which
is the way to the internet and gives out addresses. Only one of these is used at a time.
A plain QEMU hub does not work: the user network also answers what is for other machines.
"""
import os, socket, sys, threading, time

BROADCAST = 1  # This bit of the first byte of an address: for everyone.


class Switch:
    def __init__(self, path):
        self.path = path
        self.lock = threading.Lock()
        self.cards, self.uplinks = [], []
        self.where = {}  # Address -> port
        self.passed, self.cut = 0, False
        self.wait = 0  # Seconds for each large frame: a slow cable.
        self.listeners = [self.listen(path, self.cards), self.listen(path + ".up", self.uplinks)]

    def listen(self, path, ports):
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(path)
        listener.listen()
        threading.Thread(target=self.accept, args=(listener, ports), daemon=True).start()
        return listener

    def accept(self, listener, ports):
        while True:
            try:
                port = listener.accept()[0]
            except OSError:
                return
            with self.lock:
                ports.append(port)
            threading.Thread(target=self.serve, args=(port, ports), daemon=True).start()

    def serve(self, port, ports):
        data = b""
        try:
            while new := port.recv(1 << 16):
                data += new
                # Each frame follows its length.
                while len(data) >= 4 and len(data) >= (end := 4 + int.from_bytes(data[:4], "big")):
                    self.forward(port, data[:end])
                    data = data[end:]
        except OSError:
            pass
        with self.lock:
            ports.remove(port)
            self.where = {a: p for a, p in self.where.items() if p is not port}
        port.close()

    def forward(self, port, frame):
        to, sender = frame[4:10], frame[10:16]
        if self.wait and len(frame) > 1000:
            time.sleep(self.wait)
        with self.lock:
            connected = self.cards + self.uplinks[:1]
            if len(frame) < 18 or self.cut or port not in connected:
                return
            self.passed += len(frame)
            self.where[sender] = port
            if to[0] & BROADCAST:
                targets = [p for p in connected if p is not port]
            else:
                # Unknown ones get nothing: everybody asks for an address first.
                targets = [p for p in [self.where.get(to)] if p and p is not port]
        for p in targets:
            try:
                p.sendall(frame)
            except OSError:
                pass

    def close(self):
        for listener, path in zip(self.listeners, [self.path, self.path + ".up"]):
            listener.close()
            os.unlink(path)


def cables(path, mac, options=""):
    """QEMU options that connect a machine."""
    stream = "stream,server=off,addr.type=unix,addr.path=" + path
    return ["-netdev", f"{stream},id=card", "-device", f"virtio-net-device,netdev=card,mac={mac}",
            "-netdev", f"user,id=user{options}", "-netdev", f"{stream}.up,id=up",
            "-netdev", "hubport,id=h1,hubid=1,netdev=user", "-netdev", "hubport,id=h2,hubid=1,netdev=up"]


def is_running(path):
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(path)
        return True
    except OSError:
        return False


if __name__ == "__main__":
    path = sys.argv[1]
    if is_running(path):
        sys.exit()
    for old in (path, path + ".up"):  # Of one that could not end properly.
        if os.path.exists(old):
            os.unlink(old)
    ready, tell = os.pipe()
    if os.fork():
        os.close(tell)
        sys.exit(os.read(ready, 1) != b"y")
    os.setsid()  # Ctrl-C in one machine's terminal must not end the network of the other.
    switch = Switch(path)
    os.write(tell, b"y")
    os.close(tell)
    nothing = os.open(os.devnull, os.O_RDWR)
    for stream in range(3):
        os.dup2(nothing, stream)
    empty = 0
    while empty < 10:
        time.sleep(1)
        empty = 0 if switch.cards else empty + 1
    switch.close()
