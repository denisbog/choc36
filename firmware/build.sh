#!/bin/sh
# Build the firmware for both halves and wrap it in UF2 images.
#
#   ./build.sh              both halves, USB HID only
#   ./build.sh left         only the left half
#   ./build.sh right        only the right half
#   ./build.sh both ble     both halves with Bluetooth HID as well
#
# Output:
#   dist/choc36-<half>.uf2       USB HID
#   dist/choc36-<half>-ble.uf2   USB HID + BLE HID
#
# Copy the .uf2 onto the bootloader's USB drive: double-tap the module's reset
# button (or hold the Button layer + the innermost top-row key), then drag the
# file onto the "NRF52BOOT"/"XIAO-SENSE" volume.
set -eu

cd "$(dirname "$0")"
root=$(pwd)
out="$root/dist"
mkdir -p "$out"

target=thumbv7em-none-eabihf
ELF="$root/target/$target/release/choc36-fw"

# Prefer the cross toolchain's objcopy, fall back to llvm's.
objcopy=arm-none-eabi-objcopy
command -v "$objcopy" >/dev/null 2>&1 || objcopy=llvm-objcopy

build_half() {
    half=$1
    feature=""
    [ "$half" = right ] && feature="right"
    suffix=""
    if [ "${2:-}" = ble ]; then
        feature="${feature:+$feature,}ble"
        suffix="-ble"
    fi

    echo "==> building $half half${suffix}"
    ( cd fw && cargo build --release ${feature:+--features "$feature"} )

    bin="$out/choc36-$half$suffix.bin"
    uf2="$out/choc36-$half$suffix.uf2"
    "$objcopy" -O binary "$ELF" "$bin"
    python3 tools/uf2.py "$bin" "$uf2"
    ls -l "$uf2"
}

mode=${2:-usb}
case "${1:-both}" in
    left) build_half left "$mode" ;;
    right) build_half right "$mode" ;;
    both) build_half left "$mode"; build_half right "$mode" ;;
    *) echo "usage: $0 [left|right|both] [usb|ble]" >&2; exit 2 ;;
esac

echo
echo "Done. Flash with: cp $out/choc36-<half>.uf2 /media/\$USER/<BOOTLOADER>"
