#!/bin/bash
# Makes the image for a USB stick from which an Intel or AMD laptop can try and install
# VayraOS:
#   scripts/stick.sh      makes target/vayraos_stick.img and says how to go on
# It writes to no stick itself, because the wrong drive would be erased.
set -euo pipefail
cd "$(dirname "$0")/.."

image=target/vayraos_stick.img
cargo build -q --release -p new_os_kernel --target x86_64-unknown-none --target-dir target/pc
cargo build -q --release -p vayra_loader --target x86_64-unknown-uefi --target-dir target/pc
cargo run -q --release -p new_os_hal --example pc_image -- "$image" \
    target/pc/x86_64-unknown-uefi/release/vayra_loader.efi \
    target/pc/x86_64-unknown-none/release/new_os_kernel live

if [ "${1:-}" != quiet ]; then
    cat <<END
Made $image ($(du -m "$image" | cut -f 1) MB).

Write it to a USB stick with a program such as balenaEtcher: choose the image, then the
stick. Everything on the stick is erased.

On the laptop:
  1. Turn "Secure Boot" off in the settings of the firmware (BIOS), and set the SATA mode to AHCI.
  2. Start from the stick: often F12, F9 or Esc right after turning it on.
END
fi
