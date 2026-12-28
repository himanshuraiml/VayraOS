#!/bin/bash
# Builds VayraOS and starts it in a QEMU window (macOS).
#   scripts/run.sh                 the laptop
#   LAYOUT=phone scripts/run.sh    the phone; both can run at the same time and be paired
#   vayraos_data.img   your files; created on first use
#   vayraos_phone.img  those of the phone
#   vayraos_disk.img   note and theme of the first version; only read, if it exists
# Override with DATA=path, STATE=path, DISPLAY_TYPE=none, SOUND=none, MEMORY=512M,
# ACCEL=tcg (emulates the processor: slow, but works on every computer).
set -euo pipefail
cd "$(dirname "$0")/.."

size=xres=1280,yres=720
disk=vayraos_data.img
if [ "${LAYOUT:-laptop}" = phone ]; then
    size=xres=400,yres=800
    disk=vayraos_phone.img
fi
DATA=${DATA:-$disk}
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

# Machines with different disks are different computers, also on the network.
number=$(printf %s "$DATA" | cksum | cut -d ' ' -f 1)
mac=$(printf '52:54:00:%02x:%02x:%02x' $((number >> 16 & 255)) $((number >> 8 & 255)) $((number & 255)))
switch=${TMPDIR:-/tmp}/vayraos-network
if python3 scripts/switch.py "$switch"; then
    stream=stream,server=off,addr.type=unix,addr.path=$switch
    network=(-netdev "$stream,id=n0" -netdev user,id=user -netdev "$stream.up,id=up"
        -netdev hubport,id=h1,hubid=1,netdev=user -netdev hubport,id=h2,hubid=1,netdev=up)
else
    echo "Without python3 the machines cannot reach each other, only the internet."
    network=(-netdev user,id=n0)
fi

# Minutes from UTC, for a new system; can be changed in Settings.
offset=$(date +%z)
zone=$((${offset:0:1}(10#${offset:1:2} * 60 + 10#${offset:3:2})))

# Macs with an Apple processor can run VayraOS directly on it.
if [ -z "${ACCEL:-}" ]; then
    ACCEL=tcg
    if [ "$(uname -m)" = arm64 ] && [ "$(sysctl -n kern.hv_support 2>/dev/null)" = 1 ]; then
        ACCEL=hvf
    fi
fi
cpu=cortex-a57
if [ "$ACCEL" != tcg ]; then cpu=host; fi

exec qemu-system-aarch64 -machine virt,gic-version=3 -global virtio-mmio.force-legacy=false \
    -rtc base=utc -append "tz=$zone" -accel "$ACCEL" -cpu "$cpu" -smp 4 -m "${MEMORY:-4G}" -display "${DISPLAY_TYPE:-cocoa}" -serial stdio \
    -device "virtio-gpu-device,$size" -device virtio-keyboard-device -device virtio-tablet-device \
    -drive "file=$DATA,if=none,format=raw,id=data" -device virtio-blk-device,drive=data \
    ${state_disk[@]+"${state_disk[@]}"} \
    "${network[@]}" -device "virtio-net-device,netdev=n0,mac=$mac" \
    -device virtio-rng-device \
    -audiodev "${SOUND:-coreaudio},id=sound" -device virtio-sound-device,audiodev=sound \
    -kernel target/aarch64-unknown-none/release/new_os_kernel \
    2> >(grep -v 'hub 1 with no nics' >&2)
