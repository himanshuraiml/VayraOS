#!/usr/bin/env python3
"""Creates a signing key or builds a signed VayraOS update manifest and image.

Usage:
  scripts/release.py --new-key PATH
  scripts/release.py --key KEY.pem --kernel KERNEL --number N --version VER \
      [--notes FILE | --notes-text TEXT] [--arch x86_64|aarch64] \
      [--out-manifest vayraos-x86_64.manifest] [--out-image vayraos-x86_64.image]
"""
import argparse
import hashlib
import os
import re
import struct
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MAGIC = b"VAYRAUPD"
FORMAT_VERSION = 1
DOMAIN = b"VayraOS update manifest v1\0"
ARCHS = {"x86_64": 1, "aarch64": 2}
MAX_VERSION_LEN = 32
MAX_NOTES_LEN = 8 * 1024
SIGNATURE_LEN = 64
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")


def is_inside_repo(path):
    repo = os.path.realpath(ROOT)
    target = os.path.realpath(os.path.abspath(path))
    try:
        return os.path.commonpath([repo, target]) == repo
    except ValueError:
        return False


def create_key(path):
    if is_inside_repo(path):
        sys.exit("refusing to write a private key inside the repository")
    if os.path.lexists(path) or os.path.lexists(os.path.realpath(os.path.abspath(path))):
        sys.exit(f"refusing to overwrite existing path: {path}")
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    fd = os.open(path, flags, 0o600)
    try:
        with os.fdopen(fd, "wb") as f:
            subprocess.run(
                ["openssl", "genpkey", "-algorithm", "ED25519"],
                stdout=f,
                check=True,
            )
    except Exception:
        try:
            os.unlink(path)
        except OSError:
            pass
        raise
    os.chmod(path, 0o600)
    pub_der = subprocess.run(
        ["openssl", "pkey", "-in", path, "-pubout", "-outform", "DER"],
        stdout=subprocess.PIPE,
        check=True,
    ).stdout
    if len(pub_der) != len(ED25519_SPKI_PREFIX) + 32 or not pub_der.startswith(ED25519_SPKI_PREFIX):
        sys.exit("unexpected Ed25519 public key format from openssl")
    print(pub_der[len(ED25519_SPKI_PREFIX):].hex())


def build_release(args):
    if not (1 <= args.number <= (1 << 64) - 1):
        sys.exit("release number must fit in 1..=u64::MAX")
    ver_bytes = args.version.encode("ascii", errors="strict")
    if not (1 <= len(ver_bytes) <= MAX_VERSION_LEN) or not re.fullmatch(rb"[A-Za-z0-9._-]+", ver_bytes):
        sys.exit("version must be 1..=32 characters from A-Z, a-z, 0-9, '.', '-', '_'")
    if args.notes is not None and args.notes_text is not None:
        sys.exit("pass only one of --notes or --notes-text")
    if args.notes is not None:
        with open(args.notes, "rb") as f:
            notes_bytes = f.read(MAX_NOTES_LEN + 1)
    else:
        notes_bytes = (args.notes_text or "").encode("utf-8")
    try:
        notes_bytes.decode("utf-8")
    except UnicodeDecodeError:
        sys.exit("release notes must be valid UTF-8")
    if len(notes_bytes) > MAX_NOTES_LEN:
        sys.exit(f"release notes exceed {MAX_NOTES_LEN} bytes")

    if os.path.realpath(args.kernel) == os.path.realpath(args.out_image):
        sys.exit("kernel path and --out-image must be different files")

    with open(args.kernel, "rb") as f:
        numbers = set(re.findall(rb"VAYRA-NUMBER:(\d+):", f.read()))
    if numbers != {str(args.number).encode()}:
        sys.exit(f"this system was built with VAYRA_NUMBER {sorted(numbers)}, not {args.number}")

    digest = hashlib.sha256()
    image_len = 0
    with open(args.kernel, "rb") as src, open(args.out_image, "wb") as dst:
        while True:
            chunk = src.read(65536)
            if not chunk:
                break
            digest.update(chunk)
            dst.write(chunk)
            image_len += len(chunk)
    if image_len == 0:
        sys.exit("kernel image is empty")

    body = (
        MAGIC
        + struct.pack("<IIQQ", FORMAT_VERSION, ARCHS[args.arch], args.number, image_len)
        + digest.digest()
        + struct.pack("<B", len(ver_bytes))
        + ver_bytes
        + struct.pack("<H", len(notes_bytes))
        + notes_bytes
    )

    with tempfile.TemporaryDirectory() as tmp:
        msg_path = os.path.join(tmp, "msg.bin")
        sig_path = os.path.join(tmp, "sig.bin")
        with open(msg_path, "wb") as f:
            f.write(DOMAIN + body)
        subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", args.key, "-in", msg_path, "-out", sig_path],
            check=True,
        )
        with open(sig_path, "rb") as f:
            sig = f.read()
    if len(sig) != SIGNATURE_LEN:
        sys.exit(f"unexpected Ed25519 signature length: {len(sig)}")

    with open(args.out_manifest, "wb") as f:
        f.write(body + sig)


def main():
    parser = argparse.ArgumentParser(description="Create an Ed25519 release key or signed VayraOS update.")
    parser.add_argument("--new-key", metavar="PATH", help="create a new Ed25519 private key (mode 0600, outside repo)")
    parser.add_argument("--key", help="private key PEM file")
    parser.add_argument("--kernel", help="built kernel image path")
    parser.add_argument("--number", type=int, help="monotonic update number (higher is newer)")
    parser.add_argument("--version", help="version text (1..=32 chars: A-Z, a-z, 0-9, '.', '-', '_')")
    parser.add_argument("--arch", choices=sorted(ARCHS), default="x86_64", help="target architecture")
    parser.add_argument("--notes", help="UTF-8 release notes file (<= 8 KiB)")
    parser.add_argument("--notes-text", help="UTF-8 release notes text (<= 8 KiB)")
    parser.add_argument("--out-manifest", default="vayraos-x86_64.manifest", help="output manifest path")
    parser.add_argument("--out-image", default="vayraos-x86_64.image", help="output image path")
    args = parser.parse_args()

    if args.new_key is not None:
        create_key(args.new_key)
        return
    required = [args.key, args.kernel, args.number, args.version]
    if any(v is None for v in required):
        parser.error("pass --new-key PATH or all of --key, --kernel, --number, --version")
    build_release(args)


if __name__ == "__main__":
    main()
