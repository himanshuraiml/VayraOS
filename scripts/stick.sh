#!/bin/bash
# Makes the image for a USB stick from which an Intel or AMD laptop can try and install
# VayraOS:
#   scripts/stick.sh          makes target/vayraos_stick.img and says how to go on
#   scripts/stick.sh release  also builds target/publish/vayraos-VERSION-x86_64-usb.img.gz,
#                             copies THIRD-PARTY-NOTICES.txt and writes SHA256SUMS
# It writes to no stick itself, because the wrong drive would be erased.
set -euo pipefail
cd "$(dirname "$0")/.."

mode="${1:-}"
if [ "$mode" = release ]; then
    if [ -z "${VAYRA_UPDATE_KEY:-}" ] || [ -z "${VAYRA_VERSION:-}" ]; then
        echo "scripts/stick.sh release needs VAYRA_UPDATE_KEY and VAYRA_VERSION." >&2
        exit 1
    fi
    case "$VAYRA_VERSION" in
        *[!A-Za-z0-9._-]*)
            echo "VAYRA_VERSION may only contain letters, digits, '.', '_' and '-'." >&2
            exit 1
            ;;
    esac
fi

image=target/vayraos_stick.img
cargo build -q --release -p new_os_kernel --target x86_64-unknown-none --target-dir target/pc
cargo build -q --release -p vayra_loader --target x86_64-unknown-uefi --target-dir target/pc
if [ "$mode" = release ]; then
    cargo run -q --release --target-dir target/pc -p new_os_hal --example pc_image -- "$image" \
        target/pc/x86_64-unknown-uefi/release/vayra_loader.efi \
        target/pc/x86_64-unknown-none/release/new_os_kernel live
    # Not target/release: Cargo puts its own files there.
    out_dir=target/publish
    mkdir -p "$out_dir"
    release_img="$out_dir/vayraos-$VAYRA_VERSION-x86_64-usb.img.gz"
    gzip -9 -n -c "$image" > "$release_img"
    notices=target/THIRD-PARTY-NOTICES.txt
    python3 scripts/notices.py "$notices"
    cp "$notices" "$out_dir/THIRD-PARTY-NOTICES.txt"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256_cmd="sha256sum"
    else
        sha256_cmd="shasum -a 256"
    fi
    (
        cd "$out_dir"
        rm -f SHA256SUMS
        for f in *; do
            [ -f "$f" ] && [ "$f" != SHA256SUMS ] || continue
            $sha256_cmd "$f"
        done > SHA256SUMS
    )
    echo "Made $release_img, $out_dir/THIRD-PARTY-NOTICES.txt and $out_dir/SHA256SUMS."
    exit 0
fi

cargo run -q --release -p new_os_hal --example pc_image -- "$image" \
    target/pc/x86_64-unknown-uefi/release/vayra_loader.efi \
    target/pc/x86_64-unknown-none/release/new_os_kernel live

if [ "$mode" != quiet ]; then
    cat <<END
Made $image ($(du -m "$image" | cut -f 1) MB).

Write it to a USB stick with a program such as balenaEtcher: choose the image, then the
stick. Everything on the stick is erased.

On the laptop:
  1. Turn "Secure Boot" off in the settings of the firmware (BIOS), and set the SATA mode to AHCI.
  2. Start from the stick: often F12, F9 or Esc right after turning it on.
END
fi
