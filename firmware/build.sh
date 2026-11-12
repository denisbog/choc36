#!/bin/sh
# Build the firmware for both halves and wrap it in UF2 images.
#
#   ./build.sh            both halves
#   ./build.sh left       only the left half
#   ./build.sh right      only the right half
#
# Output:
#   dist/choc36-left.uf2
#   dist/choc36-right.uf2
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
    [ "$half" = right ] && feature="--features right"

    echo "==> building $half half"
    ( cd fw && cargo build --release $feature )

    bin="$out/choc36-$half.bin"
    uf2="$out/choc36-$half.uf2"
    "$objcopy" -O binary "$ELF" "$bin"
    python3 tools/uf2.py "$bin" "$uf2"
    ls -l "$uf2"
}

case "${1:-both}" in
    left) build_half left ;;
    right) build_half right ;;
    both) build_half left; build_half right ;;
    *) echo "usage: $0 [left|right|both]" >&2; exit 2 ;;
esac

echo
echo "Done. Flash with: cp $out/choc36-<half>.uf2 /media/\$USER/<BOOTLOADER>"
