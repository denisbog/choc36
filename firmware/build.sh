#!/bin/sh
# Build the firmware for both halves and wrap it in UF2 images.
#
#   ./build.sh              both halves, USB HID only
#   ./build.sh left         only the left half
#   ./build.sh right        only the right half
#   ./build.sh both ble     both halves with Bluetooth HID as well
#
# Environment (with several set, chordal-hold decides the same-hand cases and
# hold-trigger-on-release takes over the decision timing):
#   HOLD_TRIGGER_ON_RELEASE     **on by default**: hold the interrupting key back
#                               and decide on the release order (QMK's
#                               PERMISSIVE_HOLD + its event delay): a quick roll
#                               keeps *both* characters, in order (Spc then the
#                               next letter), a nested tap still chords.  Costs up
#                               to 200 ms of lag on a key pressed while a thumb is
#                               undecided.  HOLD_TRIGGER_ON_RELEASE=0 builds the
#                               press-time behaviour instead.
#   CHORDAL_HOLD=1              QMK's chordal hold: a home-row mod resolves as
#                               soon as a key on the *other* half goes down, so
#                               Ctrl+<key> chords skip the 200 ms tapping term
#                               while a same-hand roll keeps its letter.
#   HOLD_ON_OTHER_KEY_PRESS=1   The blunter QMK option: any key resolves the
#                               mod-tap, same hand included (costs the tap letter
#                               of a rolled-over home-row key).
# See core/src/engine.rs for the three constants and their trade-off.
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

# Optional engine feature, from the environment (see the header).  Prints the
# cargo feature for a 1/0 value, so a typo cannot silently build the default; a
# failed command substitution aborts the script under `set -e`.
env_feature() {
    case "$3" in
        1 | yes | true | on) echo "$2" ;;
        0 | no | false | off | "") ;;
        *)
            echo "$1: expected 0 or 1, got '$3'" >&2
            exit 2
            ;;
    esac
}
chordal=$(env_feature CHORDAL_HOLD chordal-hold "${CHORDAL_HOLD:-0}")
hokp=$(env_feature HOLD_ON_OTHER_KEY_PRESS hold-on-other-key-press "${HOLD_ON_OTHER_KEY_PRESS:-0}")
# On unless asked for the old press-time behaviour (see the header).
htr=$(env_feature HOLD_TRIGGER_ON_RELEASE hold-trigger-on-release "${HOLD_TRIGGER_ON_RELEASE:-1}")
# Extra cargo features, space- or comma-separated, e.g. FEATURES=fast-sleep to
# get the short (15 s / 45 s) idle timers for a sleep/wake test.
extra=$(printf '%s' "${FEATURES:-}" | tr ' ,' '\n\n' | sed '/^$/d' | tr '\n' ',')

build_half() {
    half=$1
    # Explicit feature list: `--no-default-features` below, so that
    # HOLD_TRIGGER_ON_RELEASE=0 can actually drop a default feature (`usb-log`
    # is what the UF2 always carries; `cargo build` alone gets the defaults).
    feature="usb-log"
    [ "$half" = right ] && feature="usb-log,right"
    suffix=""
    if [ "${2:-}" = ble ]; then
        feature="${feature:+$feature,}ble"
        suffix="-ble"
    fi
    note=""
    for f in "$chordal" "$hokp" "$htr"; do
        [ -n "$f" ] || continue
        feature="${feature:+$feature,}$f"
        note="$note ($f)"
    done
    if [ -n "$extra" ]; then
        feature="${feature:+$feature,}${extra%,}"
        note="$note ($extra)"
    fi

    echo "==> building $half half${suffix}${note}"
    ( cd fw && cargo build --release --no-default-features --features "$feature" )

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
