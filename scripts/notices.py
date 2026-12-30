#!/usr/bin/env python3
"""Writes third-party licence notices for the PC build of VayraOS.

Usage:
  scripts/notices.py [OUT]    (default: target/THIRD-PARTY-NOTICES.txt)

Respects VAYRA_WITHOUT (same values as kernel/build.rs: "h264", "h265").
Fails if any shipped Rust package has no licence identifier or no licence text,
unless listed in EXCEPTIONS with a reason.
"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_OUT = os.path.join(ROOT, "target", "THIRD-PARTY-NOTICES.txt")
CODECS = ("h264", "h265")

# Packages allowed to lack a licence identifier or licence file:
#   ("name", "version"): "reason"
EXCEPTIONS = {
    ("defmt", "0.3.101"): "only passes on defmt 1, whose licence texts are included",
}

STANDARD_LICENSES = {
    "MIT",
    "MIT-0",
    "ISC",
    "Zlib",
    "0BSD",
    "Unlicense",
}

LICENSE_PREFIXES = (
    "license",
    "licence",
    "copying",
    "notice",
    "unlicense",
    "copyright",
    "patents",
    "authors",  # r-efi has its licence text there.
)

MPL2_NOTICE = """This Source Code Form is subject to the terms of the Mozilla Public
License, v. 2.0. If a copy of the MPL was not distributed with this
file, You can obtain one at https://mozilla.org/MPL/2.0/.

Source files covered by MPL-2.0 are included in this repository (and
must remain available in source form together with any modifications)."""

SYMPHONIA_NOTICE = """Symphonia
Copyright (c) 2019-2022 The Project Symphonia Developers.

""" + MPL2_NOTICE + """

Derived from codebooks.rs in Symphonia 0.5.4 (media/src/aac_codes.rs)."""

PSL_NOTICE = """Public Suffix List (hal/src/suffixes.txt, used by hal/src/cookies.rs)
Source: https://publicsuffix.org/list/public_suffix_list.dat

""" + MPL2_NOTICE

# Files and directories copied into this repository.
# Entries with "codec" are omitted when that codec is in VAYRA_WITHOUT.
COPIED_ITEMS = [
    {
        "name": "QuickJS-ng (script/quickjs)",
        "version": "0.19.0",
        "license": "MIT",
        "source": "https://github.com/quickjs-ng/quickjs",
        "files": ["script/quickjs/LICENSE"],
    },
    {
        "name": "dav1d (video/dav1d)",
        "version": "1.6.0",
        "license": "BSD-2-Clause",
        "source": "https://code.videolan.org/videolan/dav1d",
        "files": ["video/dav1d/LICENSE"],
    },
    {
        "name": "libvpx (video/libvpx)",
        "version": "1.17.0",
        "license": "BSD-3-Clause AND WebM-Patent-Grant",
        "source": "https://chromium.googlesource.com/webm/libvpx",
        "files": ["video/libvpx/LICENSE", "video/libvpx/PATENTS"],
    },
    {
        "name": "rust_h265 (video/h265)",
        "version": "0.5.0",
        "license": "MIT OR Apache-2.0",
        "source": "https://github.com/roticv/rust_h265",
        "files": ["video/h265/LICENSE-MIT", "video/h265/LICENSE-APACHE"],
        "codec": "h265",
        "note": "H.265 patents apply; see docs/CODECS.md.",
    },
    {
        "name": "libopus (opus/libopus)",
        "version": "1.6.1",
        "license": "BSD-3-Clause",
        "source": "https://github.com/xiph/opus",
        "files": ["opus/libopus/COPYING"],
    },
    {
        "name": "libarchive (rar/libarchive)",
        "version": "3.8.12",
        "license": "BSD-2-Clause AND Public-Domain AND (CC0-1.0 OR OpenSSL OR Apache-2.0)",
        "source": "https://github.com/libarchive/libarchive",
        "files": ["rar/libarchive/LICENSE"],
        "note": "archive_ppmd7.c is public domain; archive_blake2*.{c,h} are CC0-1.0 / OpenSSL / Apache-2.0.",
    },
    {
        "name": "hayro (pdf/hayro)",
        "version": "0.10.0",
        "license": "Apache-2.0 OR MIT",
        "source": "https://github.com/LaurenzV/hayro",
        "files": ["pdf/hayro/LICENSE-APACHE", "pdf/hayro/LICENSE-MIT"],
    },
    {
        "name": "hayro-interpret (pdf/hayro-interpret)",
        "version": "0.10.0",
        "license": "Apache-2.0 OR MIT",
        "source": "https://github.com/LaurenzV/hayro",
        "files": ["pdf/hayro-interpret/LICENSE-APACHE", "pdf/hayro-interpret/LICENSE-MIT"],
    },
    {
        "name": "CGATS001Compat-v2-micro.icc lookup table (pdf/hayro-interpret/assets/cmyk.bin)",
        "version": "from Compact ICC Profiles",
        "license": "CC0-1.0",
        "source": "https://github.com/LaurenzV/hayro",
        "files": ["pdf/hayro-interpret/assets/CGATS_LICENSE.txt"],
    },
    {
        "name": "hayro-font (pdf/hayro-font)",
        "version": "0.6.0",
        "license": "Apache-2.0 OR MIT",
        "source": "https://github.com/LaurenzV/hayro",
        "files": ["pdf/hayro-font/LICENSE-APACHE", "pdf/hayro-font/LICENSE-MIT"],
    },
    {
        "name": "PDFium / Foxit Standard 14 fonts (pdf/hayro-font/assets/*.pfb)",
        "version": "from PDFium (2014)",
        "license": "BSD-3-Clause",
        "source": "https://pdfium.googlesource.com/pdfium",
        "files": ["pdf/hayro-font/assets/LICENSE_FOXIT"],
    },
    {
        "name": "hayro-cmap (pdf/hayro-cmap)",
        "version": "0.1.2",
        "license": "Apache-2.0 OR MIT",
        "source": "https://github.com/LaurenzV/hayro",
        "files": ["pdf/hayro-cmap/LICENSE-APACHE", "pdf/hayro-cmap/LICENSE-MIT"],
    },
    {
        "name": "Adobe CMap resources (pdf/hayro-cmap/assets/cmaps.brotli)",
        "version": "1990-2023",
        "license": "BSD-3-Clause",
        "source": "https://github.com/LaurenzV/cmap-resources/tree/hayro",
        "files": ["pdf/hayro-cmap/assets/LICENSE.txt"],
    },
    {
        "name": "image-webp (picture/src/webp)",
        "version": "0.2.4",
        "license": "MIT OR Apache-2.0",
        "source": "https://github.com/image-rs/image-webp",
        "files": ["picture/src/webp/LICENSE-APACHE", "picture/src/webp/LICENSE-MIT"],
    },
    {
        "name": "Liberation Sans and Liberation Mono fonts (user/fonts)",
        "version": "2.1.5",
        "license": "OFL-1.1",
        "source": "https://github.com/liberationfonts/liberation-fonts",
        "files": ["user/fonts/LICENSE-Liberation.txt"],
        "note": "Reserved Font Names: Arimo, Tinos, Cousine, Liberation.",
    },
    {
        "name": "DejaVu Sans and DejaVu Sans Mono fonts (user/fonts)",
        "version": "DejaVu",
        "license": "Bitstream-Vera AND Arev AND Public-Domain",
        "source": "https://dejavu-fonts.github.io/",
        "files": ["user/fonts/LICENSE-DejaVu.txt"],
        "note": "Reserved Font Names: Bitstream, Vera, Tavmjong Bah, Arev.",
    },
    {
        "name": "Noto Sans Devanagari font (user/fonts)",
        "version": "2022",
        "license": "OFL-1.1",
        "source": "https://github.com/notofonts/devanagari",
        "files": ["user/fonts/LICENSE-NotoDevanagari.txt"],
    },
    {
        "name": "Symphonia AAC code tables (media/src/aac_codes.rs)",
        "version": "0.5.4",
        "license": "MPL-2.0",
        "source": "https://github.com/pdeljanov/Symphonia",
        "inline_text": SYMPHONIA_NOTICE,
    },
    {
        "name": "Public Suffix List (hal/src/suffixes.txt, used by hal/src/cookies.rs)",
        "version": "snapshot",
        "license": "MPL-2.0",
        "source": "https://publicsuffix.org/list/public_suffix_list.dat",
        "inline_text": PSL_NOTICE,
    },
]


def parse_without():
    raw = os.environ.get("VAYRA_WITHOUT", "")
    without = [part for part in re.split(r"[\s,]+", raw.strip()) if part]
    bad = [w for w in without if w not in CODECS]
    if bad:
        sys.exit(f"VAYRA_WITHOUT can only name {list(CODECS)}, got {bad}")
    return set(without)


def is_standard_token(token):
    token = token.strip()
    if not token:
        return True
    parts = re.split(r"\s+WITH\s+", token, maxsplit=1, flags=re.IGNORECASE)
    base = parts[0].strip()
    exc = parts[1].strip() if len(parts) > 1 else None
    if exc and exc != "LLVM-exception":
        return False
    return (
        base in STANDARD_LICENSES
        or base == "Apache-2.0"
        or base.startswith("BSD-")
        or base.startswith("Unicode-")
    )


def non_standard_parts(expr):
    if not expr:
        return ["(missing)"]
    cleaned = expr.replace("(", " ").replace(")", " ")
    parts = re.split(r"\s+(?:OR|AND)\s+|\s*/\s*", cleaned)
    return [p.strip() for p in parts if p.strip() and not is_standard_token(p)]


def run_metadata(manifest_path, target, features=None):
    cmd = [
        "cargo",
        "metadata",
        "--format-version=1",
        "--locked",
        "--filter-platform",
        target,
        "--manifest-path",
        manifest_path,
    ]
    if features is not None:
        cmd.append("--no-default-features")
        if features:
            cmd.extend(["--features", ",".join(features)])
    result = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if result.returncode != 0:
        sys.stderr.write(result.stderr)
        sys.exit(f"cargo metadata failed for {manifest_path} ({target})")
    return json.loads(result.stdout)


def is_repo_crate(pkg, repo_real):
    if pkg.get("source") is not None:
        return False
    manifest = os.path.realpath(pkg.get("manifest_path") or "")
    try:
        return os.path.commonpath([repo_real, manifest]) == repo_real
    except ValueError:
        return False


def is_proc_macro_only(pkg):
    lib_kinds = [
        k
        for t in (pkg.get("targets") or [])
        for k in (t.get("kind") or [])
        if k not in ("custom-build", "test", "bench", "example", "bin")
    ]
    return bool(lib_kinds) and all(k == "proc-macro" for k in lib_kinds)


def collect_deps(meta, root_names, repo_real):
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    workspace_ids = set(meta.get("workspace_members", []))

    roots = []
    if meta["resolve"].get("root") and root_names is None:
        roots.append(meta["resolve"]["root"])
    else:
        for pid in workspace_ids:
            pkg = packages.get(pid)
            if pkg and pkg["name"] in root_names:
                roots.append(pid)
    if not roots:
        sys.exit(f"could not find root package(s): {root_names}")

    seen = set()
    external = {}
    queue = list(roots)
    while queue:
        pid = queue.pop()
        if pid in seen:
            continue
        seen.add(pid)
        pkg = packages.get(pid)
        if not pkg:
            continue
        if is_proc_macro_only(pkg):
            continue
        if not is_repo_crate(pkg, repo_real):
            external[(pkg["name"], pkg["version"])] = pkg
        node = nodes.get(pid)
        if not node:
            continue
        for dep in node.get("deps", []):
            kinds = dep.get("dep_kinds", [])
            # Only follow normal runtime dependencies, never build- or dev-only ones.
            if kinds and not any(dk.get("kind") is None for dk in kinds):
                continue
            queue.append(dep["pkg"])
    return external


def source_address(pkg):
    if pkg.get("repository"):
        return pkg["repository"]
    if pkg.get("homepage"):
        return pkg["homepage"]
    src = pkg.get("source") or ""
    if "crates.io" in src:
        return f"https://crates.io/crates/{pkg['name']}/{pkg['version']}"
    return src or "(unknown)"


def read_text(path):
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        return f.read().replace("\r\n", "\n").replace("\r", "\n").strip()


def find_license_files(pkg):
    pkg_dir = os.path.dirname(pkg["manifest_path"])
    found = []
    lf = pkg.get("license_file")
    if lf:
        candidate = os.path.join(pkg_dir, lf)
        if os.path.isfile(candidate):
            found.append(candidate)
    try:
        entries = sorted(os.listdir(pkg_dir))
    except OSError:
        entries = []
    for name in entries:
        full = os.path.join(pkg_dir, name)
        if not os.path.isfile(full):
            continue
        low = name.lower()
        if low.startswith(LICENSE_PREFIXES) and full not in found:
            found.append(full)
    return found


class TextStore:
    """Stores each identical licence text once and returns a short label."""

    def __init__(self):
        self._by_hash = {}
        self.items = []

    def add(self, text):
        normalized = text.strip()
        digest = hashlib.sha256(normalized.encode("utf-8")).hexdigest()
        if digest not in self._by_hash:
            label = f"T{len(self.items) + 1}"
            self._by_hash[digest] = label
            self.items.append((label, normalized))
        return self._by_hash[digest]


def main():
    parser = argparse.ArgumentParser(description="Generate third-party licence notices for the PC build.")
    parser.add_argument("output", nargs="?", default=DEFAULT_OUT, help="output file path")
    args = parser.parse_args()

    without = parse_without()
    codecs = [c for c in CODECS if c not in without]
    repo_real = os.path.realpath(ROOT)

    root_manifest = os.path.join(ROOT, "Cargo.toml")
    user_manifest = os.path.join(ROOT, "user", "Cargo.toml")

    kernel_meta = run_metadata(root_manifest, "x86_64-unknown-none")
    loader_meta = run_metadata(root_manifest, "x86_64-unknown-uefi")
    user_meta = run_metadata(user_manifest, "x86_64-unknown-linux-musl", features=codecs)

    packages = {}
    packages.update(collect_deps(kernel_meta, {"new_os_kernel"}, repo_real))
    packages.update(collect_deps(loader_meta, {"vayra_loader"}, repo_real))
    packages.update(collect_deps(user_meta, None, repo_real))

    texts = TextStore()
    errors = []
    rust_entries = []
    webpki_labels = []

    for (name, version) in sorted(packages.keys()):
        pkg = packages[(name, version)]
        exc_reason = EXCEPTIONS.get((name, version))
        lic = pkg.get("license")
        files = find_license_files(pkg)
        if not lic and not exc_reason:
            errors.append(f"{name} {version}: missing licence identifier")
        if not files and not exc_reason:
            errors.append(f"{name} {version}: no licence text file found in {os.path.dirname(pkg['manifest_path'])}")
        labels = []
        for path in files:
            label = texts.add(read_text(path))
            if label not in labels:
                labels.append(label)
        if name == "webpki-roots":
            webpki_labels = list(labels)
        rust_entries.append({
            "name": name,
            "version": version,
            "license": lic or "(none)",
            "source": source_address(pkg),
            "labels": labels,
            "exception": exc_reason,
        })

    copied_entries = []
    for item in COPIED_ITEMS:
        if item.get("codec") in without:
            continue
        labels = []
        for rel in item.get("files", []):
            full = os.path.join(ROOT, rel)
            if not os.path.isfile(full):
                errors.append(f"{item['name']}: missing licence file {rel}")
                continue
            label = texts.add(read_text(full))
            if label not in labels:
                labels.append(label)
        if "inline_text" in item:
            label = texts.add(item["inline_text"])
            if label not in labels:
                labels.append(label)
        copied_entries.append({
            "name": item["name"],
            "version": item["version"],
            "license": item["license"],
            "source": item["source"],
            "labels": labels,
            "note": item.get("note"),
        })

    # Explicitly record the CDLA-Permissive-2.0 root certificate data bundled by webpki-roots.
    if webpki_labels:
        copied_entries.append({
            "name": "webpki-roots CA root certificate data",
            "version": next((e["version"] for e in rust_entries if e["name"] == "webpki-roots"), ""),
            "license": "CDLA-Permissive-2.0",
            "source": "https://github.com/rustls/webpki-roots",
            "labels": webpki_labels,
            "note": "Bundled via the webpki-roots crate; Mozilla root program trust store.",
        })

    if errors:
        sys.stderr.write("Missing licence information:\n")
        for err in errors:
            sys.stderr.write(f"  - {err}\n")
        sys.exit(1)

    flagged = []
    for entry in rust_entries + copied_entries:
        bad = non_standard_parts(entry["license"])
        if bad:
            flagged.append((entry, bad))

    out_lines = [
        "VayraOS Third-Party Notices (PC x86_64 build)",
        "=" * 45,
        "",
        f"Codecs included: {', '.join(codecs) if codecs else 'none'}",
    ]
    if without:
        out_lines.append(f"Codecs excluded (VAYRA_WITHOUT): {', '.join(sorted(without))}")
    out_lines.extend([
        "",
        "Licences outside MIT, BSD, Apache-2.0, ISC, Zlib, 0BSD, Unicode, Unlicense",
        "-" * 75,
    ])
    if flagged:
        for entry, bad in flagged:
            ver = f" {entry['version']}" if entry["version"] else ""
            out_lines.append(f"- {entry['name']}{ver}: {entry['license']}  [flagged: {', '.join(bad)}]")
            if entry.get("note"):
                out_lines.append(f"    Note: {entry['note']}")
    else:
        out_lines.append("(none)")

    out_lines.extend([
        "",
        "1. Rust packages in kernel, loader and user programs",
        "-" * 52,
    ])
    for entry in rust_entries:
        refs = ", ".join(entry["labels"]) if entry["labels"] else "none"
        out_lines.append(f"- {entry['name']} {entry['version']}")
        out_lines.append(f"    Licence: {entry['license']}")
        out_lines.append(f"    Source:  {entry['source']}")
        out_lines.append(f"    Text:    {refs}")
        if entry["exception"]:
            out_lines.append(f"    Exception reason: {entry['exception']}")

    out_lines.extend([
        "",
        "2. Code and data copied into this repository",
        "-" * 44,
    ])
    for entry in copied_entries:
        refs = ", ".join(entry["labels"]) if entry["labels"] else "none"
        ver = f" {entry['version']}" if entry["version"] else ""
        out_lines.append(f"- {entry['name']}{ver}")
        out_lines.append(f"    Licence: {entry['license']}")
        out_lines.append(f"    Source:  {entry['source']}")
        out_lines.append(f"    Text:    {refs}")
        if entry.get("note"):
            out_lines.append(f"    Note:    {entry['note']}")

    out_lines.extend([
        "",
        "3. Licence texts (each unique text listed once)",
        "-" * 46,
    ])
    for label, text in texts.items:
        out_lines.extend([
            "",
            f"=== {label} ===",
            text,
        ])
    out_lines.append("")

    out_dir = os.path.dirname(os.path.abspath(args.output))
    os.makedirs(out_dir, exist_ok=True)
    with open(args.output, "w", encoding="utf-8") as f:
        f.write("\n".join(out_lines))
    print(f"Wrote {args.output} ({len(rust_entries)} Rust crates, {len(copied_entries)} copied items, {len(texts.items)} unique texts).")


if __name__ == "__main__":
    main()
