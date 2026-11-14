#!/bin/sh
# Flash one half over the USB cable, with no button press.
#
#   ./tools/flash.sh right                 # build + flash dist/choc36-right-ble.uf2
#   ./tools/flash.sh left --no-build       # flash the image that is already built
#   ./tools/flash.sh right dist/foo.uf2    # flash a specific image
#
# The whole scenario, in order:
#
#   1. build the image (`./build.sh <half> ble`), unless `--no-build`
#   2. put the half into the UF2 bootloader over USB: `printf DFU > /dev/ttyACMx`
#      (1200-baud touch as a fallback, `stty -F /dev/ttyACMx 1200`)
#   3. wait for the `XIAO-SENSE`/`NRF52BOOT` volume, mount it with udisks
#   4. write with `dd … oflag=direct` (a buffered `cp` that is interrupted
#      leaves a complete-looking file the bootloader ignores)
#   5. wait for the volume to disappear (the bootloader accepted the image)
#   6. verify the application came back on USB as `1209:0001`
#
# Step 2 needs firmware that has the `usb_dfu` watchdog (this revision or later).
# An older image, or a half that is wedged, still needs one reset-button
# double-tap — after that the cable alone is enough.
set -eu

cd "$(dirname "$0")/.."

half=right
image=""
build=yes
for arg in "$@"; do
    case "$arg" in
        left|right) half=$arg ;;
        --no-build) build=no ;;
        -h|--help) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) image=$arg ;;
    esac
done
[ -n "$image" ] || image="dist/choc36-$half-ble.uf2"

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

# ---------------------------------------------------------------- helpers

volume_label() {
    ls /dev/disk/by-label/ 2>/dev/null | grep -E '^(XIAO-SENSE|NRF52BOOT)$' | head -n1 || true
}

# The half's CDC-ACM port: any ttyACM* on USB VID 1209 (pid.codes), PID 0001
# whose product string names the half we want.  Both halves can be plugged in at
# the same time, and asking the *wrong* one for the bootloader would reset it.
find_port() {
    want_half=$1
    for t in /dev/ttyACM*; do
        [ -e "$t" ] || continue
        props=$(udevadm info -q property -n "$t" 2>/dev/null || true)
        case "$props" in
            *ID_VENDOR_ID=1209*)
                case "$props" in
                    *ID_MODEL_ID=0001*_${want_half}_*) printf '%s\n' "$t"; return 0 ;;
                esac
                ;;
        esac
    done
    return 1
}

wait_for_volume() {
    i=0
    while [ "$i" -lt "${1:-20}" ]; do
        [ -n "$(volume_label)" ] && return 0
        i=$((i + 1))
        sleep 0.5
    done
    return 1
}

wait_for_volume_gone() {
    gone_label=$1
    i=0
    while [ "$i" -lt 480 ]; do
        [ -e "/dev/disk/by-label/$gone_label" ] || return 0
        i=$((i + 1))
        sleep 0.5
    done
    return 1
}

# ---------------------------------------------------------------- 1. build

if [ "$build" = yes ]; then
    say "==> building $half half (BLE image)"
    ./build.sh "$half" ble >/dev/null
fi

[ -f "$image" ] || die "no such image: $image (build it first)"
say "==> image: $image ($(stat -c%s "$image") bytes)"

# ---------------------------------------------------------------- 2. DFU

# A half that was just reset by hand may already be sitting in the bootloader.
wait_for_volume 6 || true

if [ -z "$(volume_label)" ]; then
    if port=$(find_port "$half"); then
        say "==> asking $port for the bootloader (DFU)"
        # The firmware resets itself on seeing this; the write may fail with
        # EIO because the device disappears while the port is still open.
        if ! err=$(printf DFU > "$port" 2>&1); then
            say "    writing to $port failed: $err"
            say "    (a program holding the port, e.g. defmt-print, must be stopped first)"
        fi
        if ! wait_for_volume 12; then
            say "==> no bootloader after the DFU command, trying a 1200-baud touch"
            if ! err=$(stty -F "$port" 1200 2>&1); then
                say "    1200-baud touch failed: $err"
            fi
        fi
    else
        say "==> no choc36 USB serial port (half unplugged, or firmware without usb_dfu)"
    fi
    if ! wait_for_volume 12; then
        # Transition case: the running image has no USB reset, or the half is
        # wedged.  One button press is still needed, then never again.
        say ""
        say "==> the half did not take the USB reset request."
        say "    Double-tap its reset button now (only needed for an image built"
        say "    before fw/src/usb_dfu.rs existed); waiting up to 2 minutes ..."
        wait_for_volume 240 || die "no bootloader drive appeared; check the cable and the board"
    fi
fi

label=$(volume_label)
dev=$(readlink -f "/dev/disk/by-label/$label")
say "==> bootloader drive: $label ($dev)"

# ---------------------------------------------------------------- 3./4. write

# A mount left over from a previous cycle (the device vanished while the volume
# was still mounted) would shadow the new one: drop it first.
if findmnt -n "$dev" >/dev/null 2>&1; then
    udisksctl unmount -b "$dev" >/dev/null 2>&1 || true
fi

udisksctl mount -b "$dev" 2>&1 | sed 's/^/    /' || true
mnt=$(lsblk -no MOUNTPOINT "$dev" | head -n1)
[ -n "$mnt" ] || die "could not mount $dev (is udisks/polkit unhappy?)"
# The bootloader tells us its own flash layout; useful before reserving any
# flash for bond storage.
[ -f "$mnt/INFO_UF2.TXT" ] && sed 's/^/    /' "$mnt/INFO_UF2.TXT"

say "==> writing $(basename "$image") to $mnt"

# The bootloader re-enumerates as soon as the last block lands, so dd's final
# fsync reports EIO even though the image was taken -- that is the signal the
# bootloader acts on, and the volume check below is what decides success.
#
# `oflag=direct` keeps the image out of the page cache, but the FAT *metadata*
# (the directory entry with the file size) is metadata and still goes through
# it: if the bootloader resets before that is flushed, the volume holds a
# truncated file and the bootloader ignores it.  `conv=fsync` flushes metadata
# as part of the write, and unmounting straight afterwards gives the host a last
# chance to write it while the device is still there (instead of the kernel
# complaining "unable to read boot sector to mark fs as dirty" after the reset).
dd if="$image" of="$mnt/$(basename "$image")" bs=32k oflag=direct conv=fsync status=none 2>/dev/null \
    || say "    (bootloader took the last block and reset - expected)"
sync || true
udisksctl unmount -b "$dev" >/dev/null 2>&1 || true

# ---------------------------------------------------------------- 5. verify

say "==> waiting for the bootloader to accept the image (~50 s for a 300 kB UF2)"
wait_for_volume_gone "$label" || die "the volume is still there; the bootloader did not take the image"

say "==> waiting for the $half half to come back"
i=0
while [ "$i" -lt 60 ]; do
    # Match the product string, not just "some choc36": with both halves plugged
    # in, the other one is always there and would make a failed flash look fine.
    product=""
    for d in /sys/bus/usb/devices/*/; do
        [ "$(cat "$d/idVendor" 2>/dev/null)" = 1209 ] || continue
        [ "$(cat "$d/idProduct" 2>/dev/null)" = 0001 ] || continue
        candidate=$(cat "$d/product" 2>/dev/null || true)
        case "$candidate" in
            *"$half"*) product=$candidate; break ;;
        esac
    done
    if [ -n "$product" ]; then
        say "==> up again: $product"
        port=$(find_port "$half" 2>/dev/null || true)
        [ -n "$port" ] && say "    serial log: defmt-print -e target/thumbv7em-none-eabihf/release/choc36-fw serial --path $port"
        exit 0
    fi
    i=$((i + 1))
    sleep 0.5
done
die "the image was written but no 1209:0001 device came back - replug the half (it is in DFU, so flash again)"
