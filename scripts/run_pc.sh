#!/bin/bash
# Builds VayraOS for Intel and AMD, and starts it in an emulated laptop with a SATA drive:
#   scripts/run_pc.sh stick    starts from the USB stick, to try or install VayraOS; "Restart"
#                              takes the stick out and goes on from the drive
#   scripts/run_pc.sh          starts what is installed on the drive
#   vayraos_pc.img             that drive: 8 GB, but takes only the space that is used
# The processor is emulated on a Mac with an Apple processor: much slower than a laptop.
# Override with DATA=path, DISPLAY_TYPE=none, MEMORY=1G.
set -euo pipefail
cd "$(dirname "$0")/.."

DATA=${DATA:-vayraos_pc.img}
if [ ! -e "$DATA" ]; then
    echo "Creating $DATA, an empty drive"
    truncate -s 8G "$DATA"
fi
stick=()
end=()
if [ "${1:-}" = stick ]; then
    scripts/stick.sh quiet
    stick=(-drive if=none,id=stick,format=raw,snapshot=on,file=target/vayraos_stick.img
        -device usb-storage,drive=stick,bootindex=0)
    end=(-no-reboot)
fi

program=$(readlink -f "$(command -v qemu-system-x86_64)")
firmware=$(dirname "$(dirname "$program")")/share/qemu
settings=$(mktemp)
log=$(mktemp)
trap 'rm -f "$settings" "$log"' EXIT
cat "$firmware/edk2-i386-vars.fd" > "$settings"
accel=tcg
if [ "$(uname -m)" = x86_64 ] && [ "$(uname)" = Darwin ]; then accel=hvf; fi

qemu-system-x86_64 -machine q35 -accel "$accel" -cpu max -smp 4 -m "${MEMORY:-2G}" \
    -display "${DISPLAY_TYPE:-cocoa}" -chardev "stdio,id=console,logfile=$log" -serial chardev:console \
    ${end[@]+"${end[@]}"} -vga none -device VGA,xres=1280,yres=720 \
    -drive "if=pflash,format=raw,unit=0,readonly=on,file=$firmware/edk2-x86_64-code.fd" \
    -drive "if=pflash,format=raw,unit=1,file=$settings" \
    -device qemu-xhci ${stick[@]+"${stick[@]}"} \
    -drive "file=$DATA,if=none,format=raw,id=data" -device ide-hd,drive=data,bus=ide.0,bootindex=1 \
    -audiodev "${SOUND:-coreaudio},id=sound" -device ich9-intel-hda -device hda-output,audiodev=sound \
    -netdev user,id=n -device e1000e,netdev=n

if [ ${#stick[@]} -gt 0 ] && grep -aq "Starting anew." "$log"; then
    echo "The stick was taken out. Starting from the drive."
    DATA=$DATA scripts/run_pc.sh
fi
