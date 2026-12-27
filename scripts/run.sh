#!/bin/bash
# Builds VayraOS and starts it in a QEMU window (macOS).
#   vayraos_data.img   your files; created on first use
#   vayraos_disk.img   note and theme of the first version; only read, if it exists
# Override with DATA=path, STATE=path, DISPLAY_TYPE=none. LAYOUT=phone shows the phone layout.
set -euo pipefail
cd "$(dirname "$0")/.."

DATA=${DATA:-vayraos_data.img}
STATE=${STATE:-vayraos_disk.img}

cargo build -q --release -p new_os_kernel --target aarch64-unknown-none

if [ ! -e "$DATA" ]; then
    echo "Creating $DATA (64 MiB) for your files"
    truncate -s 64M "$DATA"
fi
state_disk=()
if [ -e "$STATE" ]; then
    state_disk=(-drive "file=$STATE,if=none,format=raw,id=state,readonly=on" -device virtio-blk-device,drive=state)
fi

size=xres=1280,yres=720
if [ "${LAYOUT:-laptop}" = phone ]; then
    size=xres=400,yres=800
fi

exec qemu-system-aarch64 -machine virt,gic-version=3 -global virtio-mmio.force-legacy=false \
    -rtc base=localtime -cpu cortex-a57 -smp 4 -m 128M -display "${DISPLAY_TYPE:-cocoa}" -serial stdio \
    -device "virtio-gpu-device,$size" -device virtio-keyboard-device -device virtio-tablet-device \
    -drive "file=$DATA,if=none,format=raw,id=data" -device virtio-blk-device,drive=data \
    ${state_disk[@]+"${state_disk[@]}"} \
    -netdev user,id=n0 -device virtio-net-device,netdev=n0,mac=52:54:00:00:00:02 \
    -kernel target/aarch64-unknown-none/release/new_os_kernel
