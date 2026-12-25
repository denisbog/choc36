# choc36 firmware — Miryoku over USB and BLE (Rust + embassy)

Firmware for one half of the 3×5+3 split Choc keyboard in this repository
(MINI nRF52840, XIAO pinout, 4×5 COL2ROW matrix, hot-swap Choc sockets).

* **Both halves run the same firmware**; `--features right` mirrors the base
  tables and the thumb taps.  Each half enumerates as its own USB HID keyboard
  (+ mouse), so either half works on its own, and both can be plugged in at the
  same time.
* **Layout**: Miryoku (Colemak-DH base) — home-row mods, thumb layer-taps,
  Nav / Mouse / Media / Num / Sym / Fun / Button layers, clipboard keys, mouse
  emulation.  The key data is generated from Miryoku's own layer file, not
  retyped by hand (see [Layout data](#layout-data)).
* **Update path**: UF2 over the module's USB bootloader (DFU), no programmer
  needed.  `fw/memory.x` links the application at `0x27000`, where the
  bootloader expects it.

```
firmware/
├── build.sh                  build both halves -> dist/choc36-{left,right}.uf2
├── core/                     miryoku-core: keymap tables + engine (no_std, host-testable)
│   ├── src/tables.rs         GENERATED layer data
│   ├── src/keymap.rs         layer <-> physical key mapping, thumb behaviour
│   ├── src/engine.rs         layer stack, tap-hold, HID report building
│   └── tests/engine.rs       behaviour tests (cargo test)
├── fw/                       the binary: matrix scan, USB HID, BLE, DFU
│   ├── src/main.rs           scan loop, USB HID, the sleep triggers
│   ├── src/led.rs            status LED: RGB patterns, colour = meaning
│   ├── src/power.rs          light/deep sleep + the any-key wake-up arming
│   ├── src/battery.rs        cell voltage, low warning, over-discharge cutoff
│   └── src/ble.rs            BLE HID, pairing/bonds, split link
├── tools/gen_tables.py       Miryoku layer data -> core/src/tables.rs
└── tools/uf2.py              raw binary -> UF2
```

## Architecture

A ten-page tour of how the firmware is put together — boot chain, the executor
and its tasks, the scan → engine → output path, the BLE stack (controller, GATT,
bonds, split link), USB, power, the LED language, the flash map, the build
matrix, and the constraints that look incidental but are not:

```sh
typst compile docs/architecture.typ   # -> docs/architecture.pdf
```

The source is [`docs/architecture.typ`](docs/architecture.typ) (Typst, so the
diagrams and the syntax-highlighted snippets stay in the same file as the prose
and the diff of a change is readable).  The other write-ups are
[`docs/system-off-wake.md`](docs/system-off-wake.md) (why the radio must be shut
down before `SYSTEMOFF`) and [`docs/windows-hid.md`](docs/windows-hid.md) (what
Windows' HOGP silently requires).

## Hardware

| signal | nRF pin | XIAO pad | notes |
|---|---|---|---|
| COL0 | P0.02 | D0 | matrix column, pinky column of the half |
| COL1 | P0.03 | D1 | |
| COL2 | P0.28 | D2 | also thumb column (outer) |
| COL3 | P0.29 | D3 | also thumb column (middle) |
| COL4 | P0.04 | D4 | also thumb column (inner) |
| ROW0 | P1.12 | D7 | top row |
| ROW1 | P1.13 | D8 | home row |
| ROW2 | P1.14 | D9 | bottom row |
| ROW3 | P1.15 | D10 | thumbs |
| VBAT_EN | P0.14 | — | module's `READ_BAT_ENABLE`, held LOW: enables the battery divider |
| VBAT | P0.31 | — | AIN7, module's battery divider (1 M / 510 k) → SAADC |
| CHG_STAT | P0.17 | — | charger's `~CHG`, open drain: LOW while the cell is charging.  Also drives the module's own red charge LED |
| LED_R / LED_G / LED_B | P0.26 / P0.30 / P0.06 | — | RGB status LED, common anode: LOW = lit.  See [LED status](#led-status) |
| (spare) | P0.05 | D5 | free analog pin, for an external battery divider on modules without one |

Diodes are **COL2ROW** (anode on the switch/column side, cathode on the row),
so the matrix is scanned by driving one column **high** at a time and reading
the rows (inputs with pull-**down**).  If no key ever registers, the diodes are
populated the other way round — flip `Pull::Down`/`is_high` in `fw/src/main.rs`
(`// COL2ROW` block).

The right half is the same PCB flipped left-to-right: matrix column 0 stays the
pinky column and the thumb cluster stays on the inner side, which is why the
firmware only needs the `right` feature.

## Build

```sh
rustup target add thumbv7em-none-eabihf
./build.sh              # both halves -> dist/choc36-left.uf2, dist/choc36-right.uf2
./build.sh left         # only one half
CHORDAL_HOLD=1 ./build.sh              # home-row mods chord at once, chords only
                                       # across the halves (QMK chordal hold)
HOLD_ON_OTHER_KEY_PRESS=1 ./build.sh   # ... with any key, same hand included
CHORDAL_HOLD=1 ./build.sh              # ... and decide on release (that is the
                                       # default): a quick roll types both characters,
                                       # in order, chords stay cross-hand
HOLD_TRIGGER_ON_RELEASE=0 ./build.sh    # the old press-time behaviour
```

Manual build:

```sh
cd fw
cargo build --release                  # left half (defaults: usb-log +
                                       # hold-trigger-on-release)
cargo build --release --features right # right half
cargo build --release --no-default-features --features usb-log
                                       # ... with the old press-time tap/hold
arm-none-eabi-objcopy -O binary \
    ../target/thumbv7em-none-eabihf/release/choc36-fw /tmp/fw.bin
python3 ../tools/uf2.py /tmp/fw.bin /tmp/fw.uf2
```

The image is ~26 KB (flash), ~3 KB RAM.

## Flash / DFU

The Seeed/Adafruit bootloader on the module is a UF2 device.  One command does
the whole thing over the cable, no button press:

```sh
./tools/flash.sh right          # build + reset + write + verify
./tools/flash.sh left --no-build
```

It builds `dist/choc36-<half>-ble.uf2`, asks the running firmware for the
bootloader, waits for the `XIAO-SENSE` volume, mounts it, writes with
`dd … oflag=direct`, waits for the volume to vanish (the bootloader accepted the
image) and then checks that `1209:0001 choc36 keyboard (<half>)` came back.

How the reset over USB works (`fw/src/usb_dfu.rs`), while the half runs the
application:

* **`printf DFU > /dev/ttyACMx`** — the CDC serial (the second USB interface,
  see [Logging over USB](#logging-over-usb)) doubles as a control channel: the
  firmware sees `DFU`, writes `GPREGRET = 0x57` and resets.
* **1200-baud touch** — `stty -F /dev/ttyACMx 1200` then closing the port (the
  Arduino/Adafruit convention) does the same, so generic tooling works too.
* **`printf RESET > /dev/ttyACMx`** — a plain cold start of the *application*
  (not DFU).  The BOOT key cannot do this while a host is present — there it
  means DFU — and pulling the cable is the only other way, so this is how you
  re-run boot, bonding or a leaking-layer report without touching the board.

All of them end in the same `enter_bootloader()` the key combo and the fault
handlers use, so the board can never end up dark.  Two qualifications:

* **Only the half that was pressed acts.** In split mode the peer's matrix is fed
  into the same engine (that is the point — a thumb on one hand changes the other
  hand's keys), so the request carries the half it came from (`Engine::take_boot
  -> Option<Side>`); the other half logs and ignores it.  Pressing `BOOT` on the
  right half boots the right half.
* **With no USB host present** (running on the battery) a boot request does a
  plain `SCB::sys_reset()` instead of entering DFU — the UF2 bootloader would
  have nothing to talk to and would sit there as a dead keyboard until the cable
  is plugged in.  VBUS alone is not enough: a charger puts VBUS on the connector
  without being a host, so enumeration is required too.  The application comes
  straight back, and the request can be repeated once the cable is in.  Before the bootloader drop, or if the firmware is wedged, the old ways
still work:

* double-tap the module's **reset** button, or
* hold the **bottom-outer pinky** (`Z` / `/`, the Button layer) and press the
  **top inner-index key** (`B` / `J`).

Then copy the image yourself if you want:

```sh
cp dist/choc36-left-ble.uf2 /media/$USER/XIAO-SENSE/
```

The same route works for the bootloader's serial/BLE DFU; the UF2 file is just
a container for `payload at 0x27000` (family `0xADA52840`).  Note that `dd`'s
final `fsync` reporting `EIO` is normal: the bootloader re-enumerates as soon as
the last block lands.

### Logging over USB

The firmware has a second USB interface, a CDC-ACM serial (`/dev/ttyACM1` or
whatever is free), that carries the `defmt` frames — no debug probe needed:

```sh
ls -l /dev/serial/by-id/                      # find the choc36 port
cd firmware
defmt-print -e target/thumbv7em-none-eabihf/release/choc36-fw \
    serial --path /dev/ttyACM1
```

`defmt-print` decodes against the ELF of the image that is *actually running*, so
rebuild after switching halves (`build.sh` leaves the `<half>` you built last in
`target/`).  The logger copies each frame into a queue and drops frames when the
host is not reading, so logging can never stall scanning or USB HID.

The interface is built by default (`usb-log` feature).  For a probe session use
`cargo build --release --no-default-features --features
right,ble,rtt-log,hold-trigger-on-release` and
`probe-rs run` instead — RTT and the USB serial are mutually exclusive (defmt has
exactly one global logger).

### SWD / probe-rs

`probe-rs run --release` from `fw/` flashes over SWD and streams the `defmt` logs
over RTT — useful while working on the firmware.  Note that the UF2 bootloader
validates the application against a record it keeps for itself, and an SWD flash
does not update that record: after `probe-rs download` the bootloader usually
*refuses* the application and comes up in DFU mode.  Flashing the `.uf2` once
fixes the record (and is the recommended way to flash).

### LED status

The module's **RGB LED** (`P0.26` red, `P0.30` green, `P0.06` blue — inside the
XIAO module, not a part on the PCB) is the firmware's only output.  It is decoded
in one place, `fw/src/led.rs`, on two axes so that it reads from across the desk
and does not depend on telling red from green:

* **colour is the meaning** — blue = radio (advertising, link lost), cyan =
  securing the link, green = success/alive, yellow = low cell, red = fault,
  white = going to sleep;
* **rhythm is the urgency** — slow blink = waiting, double blink = right now,
  fast triple = shutting down.

| LED | meaning | cause |
|---|---|---|
| **R → G → B once at boot** | self test, 100 ms each: every die and every pin works (a dead channel is otherwise invisible until its colour is needed) | `led.self_test()`, before USB comes up |
| **red / yellow / green, steady** | the **charge level** while a cable is in: red = cell under 3700 mV, yellow = under 4050 mV, green = above (full, and also "USB configured, typing works"; a half with no cell fitted shows the same green) | VBUS present (`POWER.USBREGSTATUS.VBUSDETECT`) — the module's charger status is *not* routed to the MCU here, see below |
| **blue, 500 ms blink** | BLE build, no central connected: advertising and waiting for a host.  It stops after `BLE_STATUS_BLINK_MS` = 30 s so a wireless half does not burn power on a status light | `now_ms < 30_000` and neither USB nor a BLE link |
| **cyan, fast double blink** | a central connected and the link is still being secured (first pairing) | `CONFIGURED`-independent: a `GattConnectionEvent` right after connect |
| **green, two pulses** | **paired** — bond stored, or the stored bond re-encrypted on a reconnect | `PairingComplete` / `Encrypted` |
| **blue, one short flash** | the Bluetooth link ended | disconnect |
| **red, double blink twice** | fault: pairing failed, or the bond store could not be read | `PairingFailed`, unreadable bond store |
| **dark** | nothing to show: no USB host, no BLE central connected and the 30 s advertising blink is over — or the firmware never got past clock/`embassy_nrf::init` on a USB-only build | normal on battery; on a USB-only build a permanently dark LED after flashing means a boot problem (`set-vtor`, or an image not linked at `0x27000`) |
| **white, fading 300/200/100 ms** | entering the **light sleep** (two idle minutes) | `power::light_sleep` |
| **white, one long pulse (1 s)** | entering **System OFF** (ten more idle minutes, or the cutoff) | `power::sleep` |
| **green, one short flick** | woke from the light sleep: alive, and that key press is being typed | `power::LightExit::Key` |
| **yellow, one short flash every 5 s** | **battery low**: the cell read ≤ `WARN_MV` (3600 mV).  Keep typing, charge or replace the cell | `battery::State::Low` |
| **red, three fast blinks (120 ms on/off), then dark** | **battery at the cut-off**: three consecutive readings at ≤ `CUTOFF_MV` (3450 mV), the MCU is entering **System OFF** (~1.5 µA).  Press any key to wake it; if the cell is still empty it blinks and shuts down again | `battery::State::Critical` |

The two sleep indications are the only ones that **block** the scan loop: the
fade has to play out while nothing else drives the pins.  White is suppressed
while the cell is `Low`/`Critical` — all three dies at once is the one pattern
that can dip a flat cell's rail, and the yellow/red pattern already says what is
happening.  And a half that is charging does **not** go to light sleep: the gauge
is the point of the light then, and that half is on USB power anyway.

**Two lights on a cable, not one — and the MCU cannot see the charger.** The
module has a three-in-one RGB LED (all three dies verified on hardware: red
P0.26, green P0.30, blue P0.06, common anode), *plus* its own red 0402 **charge**
LED, wired by the charger itself:

```text
LGS4056H (DFN8 2x2, the module's charger)
  CE   <- USB+          DONE -> not connected anywhere
  CHRG -> NPD5 cathode  NPD5 = 0402 red LED, anode via CDR7 2k to USB+
```

So that LED — not `P0.17`, which is floating on this module — is the "current is
flowing" indicator, and the RGB light is the level.  Because no MCU pin ever sees
`CHRG`, the gauge is **steady colour only**: there is no "blinking while
charging" on this hardware.  `battery::Charger` still reads `P0.17` and blinks on
modules that do route `~CHG` there (Seeed XIAO); on this one it reads HIGH, which
is why the charge rows above say "steady".

The gauge itself is deliberately coarse: while charging, the cell *terminal*
voltage sits well above its resting voltage (3.7 V of charge reads ~3.9 V at
100 mA, and the constant-voltage phase holds 4.2 V long before the charge
terminates), so treat the colour as "roughly how far along", never as a percentage.
The BLE battery level (`BLE: battery 3814 mV, 51 %`) has the same bias while the
cable is in; it is honest only with the cable out.

**Dimming.** The dies are not driven from plain GPIOs: they are three channels of
`PWM0` at 1 kHz (`SimplePwm` in `led.rs`), each lit die at `BRIGHTNESS` =
200/1000 = **20 % duty**.  Full drive is ~13 mA per die and blinding on a desk,
and yellow/cyan/white light three dies at once, so a fixed fraction keeps every
colour the same intensity — raise `BRIGHTNESS` for a brighter light or drop it to
~100 at night, nothing else changes.  The PWM is `park`ed (dies dark, counter
stopped) before a light sleep, since a running counter would cost ~10 µA against
a 3 µA stage; the first colour after waking re-enables it.

Worth knowing when reading the LED:

* **Hysteresis.** `Low` is sticky: it clears only when a reading reaches
  `RECOVER_MV` (3700 mV — what the charge rail does the moment USB is plugged
  in), on a fresh boot (`Unknown`), or during the first three fast readings after
  boot.  So a half can blink "low" at 3677 mV because it dipped below 3600 mV
  earlier; it is not recomputed from the current value alone.
* **Dark also means asleep.** After two idle minutes the half fades the LED out
  white (300/200/100 ms) and starts its light sleep — LED out, advertisement
  off, USB and RAM kept; it flickers green when a key brings it back.  Ten
  minutes later it enters System OFF (a last long white pulse) and the USB
  device goes away too.  Any key press brings
  it back (see
  [Idle sleep](#idle-sleep-light-2-min-then-deep-10-min)).
* **USB wins over the link state** for a healthy battery: green, steady.  Only a
  battery warning outranks it, and a one-shot event blink (paired, fault) is
  allowed to finish first: `led.animating` keeps the level state off the LED
  until then, or the confirmation would be cut short a millisecond later.
* **"USB configured" alone is not enough**: the firmware lies to the embassy USB
  driver (`SoftwareVbusDetect`, because the hardware detector wants the
  `POWER_CLOCK` interrupt that MPSL owns), so `CONFIGURED` stays true after the
  cable is pulled.  `POWER.USBREGSTATUS.VBUSDETECT` is polled for the truth, and
  the LED/routing follow *that* — a half on battery goes dark instead of burning
  mA on an LED, and stops routing reports at a host that is no longer there.
  The log says `USB: no VBUS, running on the battery` / `USB: VBUS present and
  configured, wired host` when it changes.
* **A connected central makes the LED dark** in the BLE build (green pulses at
  connect, then nothing), and a half that is
  muted because the *other* half is typing looks the same as an idle one — the
  LED says nothing about the split link.  Check that from the host side instead:
  if the serving half still advertises (`bluetoothctl scan on` shows
  `choc36 right`), the split link is down.
* **A cell is fitted now** (both halves, 2025-11-15), so `ModuleDivider` really
  measures the cell.  **While USB is plugged in the reading tracks the charge
  rail, not the resting cell**: measured against a bench meter, left 3766 mV
  (firmware) vs 3710 mV (cell) and right 3863 vs 3800, i.e. a consistent
  +56…+63 mV while charging.  The *difference* between the halves survives
  (97 mV firmware vs 90 mV meter), so the divider ratio and the SAADC maths hold
  — with 1 % resistors a 1 M/510 k divider's ratio alone can be off by ~±2 %
  (±55 mV at 3.7 V) and the charging drop adds the rest.  `SOURCE =
  ModuleDivider` is therefore correct and needs no calibration.  To compare with
  a meter, unplug the cable and read the BLE Battery Service (`0xFF21`, see
  § "Bluetooth") — that is the resting cell voltage.

### Which half is which (mirrored typing)

The two halves are the same PCB and the same firmware source; the only difference
is `--features right`, which selects the right hand's tables (and the USB product
name).  If typing comes out **mirrored** — the right hand's keys produce the left
hand's characters — the two images are on the wrong halves.  The physical right
half must run `dist/choc36-right-ble.uf2`.  To fix it without guessing, flash one
half with the *other* image (the name in `lsusb`/`/dev/serial/by-id` belongs to
the **firmware**, not to the board, so it swaps with it):

```sh
./tools/flash.sh left  dist/choc36-right-ble.uf2 --no-build   # the half whose USB name says "left"
./tools/flash.sh right dist/choc36-left-ble.uf2  --no-build   # the half whose USB name says "right"
```

To *identify* the physical sides without guessing: unplug one half, note which
`/dev/ttyACM*` disappears (its `ID_MODEL` names the firmware, not the board), plug
it back in and compare `/dev/serial/by-path/` — the port that stayed present the
whole time is the half that was not unplugged.  That is how the 2025-11-15 mix-up
was found and fixed: both halves had been flashed with the other's image, which
shows up as *mirrored typing* (each hand producing the other hand's characters)
and nothing else.

Everything else — matrix, diodes, link, sleep — is identical on both.

## Battery monitoring and cutoff

`fw/src/battery.rs` samples the cell every 30 s (every 2 s for the first three
readings after boot) and parks the MCU in **System OFF** (~1.5 µA) before the
cell is damaged.  The on-board charger only protects against *over*charge; the
3.3 V regulator drops out around 3.4 V, so without this the nRF happily drains a
Li-ion cell to 0 V, which is where the fire risk on the *next* charge comes
from.

| threshold | value | action |
|---|---|---|
| `WARN_MV` | 3600 mV | LED blinks briefly every 5 s, keyboard keeps working |
| `CUTOFF_MV` | 3450 mV, 3 readings in a row | three fast blinks, then System OFF |
| `RECOVER_MV` | 3700 mV | clears a low reading; the charger rail jumps above this the moment USB is plugged in |

Details worth knowing:

* **Sense source** (`battery::SOURCE`, default `ModuleDivider`): the XIAO-style
  module carries `BAT+ --1 M-- P0.31 --510 k-- GND`, switched by P0.14
  (`READ_BAT_ENABLE`, active low).  The firmware holds P0.14 low for its whole
  lifetime and enables the SAADC only for the ~1 ms of a reading, so the
  divider costs 2.3 µA and the ADC costs nothing between samples.
  `SOURCE = ExternalDivider` switches to a divider wired to D5 (P0.05) for
  modules that have none.
* **Unreadable is safe**: readings outside 2.0–4.6 V (no divider, no cell, a
  clamped pin) are ignored and the log says
  `battery voltage unreadable ... cutoff disabled`.  The keyboard never shuts
  down because of a bogus measurement.
* **Wake-up**: a key press is the primary source — the matrix is re-armed by
  `power::arm_key_wakeup` (columns as pulled-up inputs with `SENSE=LOW`, rows
  driven low), which makes any key pull a column low and assert `DETECT`; the
  naive columns-up/rows-down arrangement only reaches ~1.9 V on the column and
  is inside the undefined input band.  `DETECT` is *level triggered and
  latched*, so the arming must not happen with a key already held (the wake-up
  would be spent before the core stops): `power::sleep` re-checks the matrix
  with the arming in place and refuses to power down, `battery::cutoff` logs
  the held key and shuts down anyway.  `power::system_off` otherwise writes
  nothing but `GPREGRET2` and the `SYSTEMOFF` task: a VBUS wake does exist on
  the nRF52840 (`POWER`'s detector, `RESETREAS.VBUS`), but arming it through
  `POWER.INTENSET` is **not** done here — an attempt at it was in the image
  after which both halves stopped waking, so it stays out until it can be
  tested on its own.  On wake the firmware boots normally, re-measures, and
  goes straight back to sleep if the cell is still empty; if USB was plugged in
  meanwhile the charge rail reads high and it stays on.  Both stages of the
  [idle sleep](#idle-sleep-light-2-min-then-deep-10-min) below use the same
  arming and parking code.
* The cutoff is skipped while the reading is above `RECOVER_MV`, which is the
  normal case on USB, so a half on a charger is never cut off.

To see it work: run `probe-rs run --release` (RTT) and watch
`battery 3987 mV` lines; to force the cutoff without draining a cell, raise
`CUTOFF_MV` above the current reading, flash, and watch the blinks and the
`over-discharge protection, entering system OFF` log line — then press a key to
come back.

## Idle sleep: light (2 min) then deep (10 min)

`fw/src/power.rs`.  Two stages, because the cheap stage has a price the other
one does not:

| stage | when | what stops | what a key press costs |
|---|---|---|---|
| **light sleep** | 2 min without a key change (`LIGHT_SLEEP_AFTER_MS`), never while VBUS is present (the charge gauge needs the scan loop) | matrix scan, LED, BLE advertising (when unlinked), the split-link retry | nothing: the scan resumes in a few ms and **the key is typed** |
| **deep sleep** | 10 more min in light sleep (`DEEP_SLEEP_AFTER_MS`), i.e. 12 min idle | everything: System OFF, ~1.5 µA | a full boot (~0.3–1 s), and the waking press is swallowed (a cable in the socket works too: VBUS wake) |

**Light sleep** keeps RAM, the layer stack, USB and any live link.  The matrix
is re-armed for passive sensing (columns pulled up with `SENSE=LOW`, rows driven
low — the same arming deep sleep uses) and the half waits on GPIOTE's **PORT
event** instead of a reset, so `light_sleep()` returns `LightExit::Key` and the
caller simply resumes its scan loop: the key press is debounced and reported
like any other.  A key on the *other* half wakes it too
(`split_client` → `power::wake_from_light_sleep`), because the linked half is
the one that types.  Cost: the executor's own timers, ~3 µA with nothing
linked, more if a BLE link is up (the radio still has 15–30 ms connection
events).

**Deep sleep**: release everything the engine holds (`release_hand`, both hands
in split mode), let the releases out, close **every** link (host *and* split —
`ble::request_sleep` is issued unconditionally and the loop waits for both
`CONNECTED` and `SPLIT_UP` to clear), drop the advertising set, shut the radio
down, drop the USB pull-up, arm the key wake-up, stamp `GPREGRET2` and enter
System OFF.  A key press then boots the firmware from the top: bond restored
from flash, USB re-enumerated, advertising again.  Nothing is retained: layers
start at `Base` and the BLE host has to reconnect.

**The radio has to be shut down before `SYSTEMOFF`**, and that was a real bug
(full write-up, with Nordic's references: [`docs/system-off-wake.md`](docs/system-off-wake.md)):
with the SoftDevice Controller/MPSL still enabled, the nRF52840 sometimes does
not wake from System OFF on `DETECT` at all (Nordic's fix is `sdc_disable` +
`mpsl_uninit` first, which is also what `Drop for MultiprotocolServiceLayer`
does).  The controller keeps the radio, `TIMER0`, `RTC0` and the clock request
alive, so which of them happens to be mid-flight when the core stops decides
the outcome — random, and almost always the **left** half, because the left half
is the split central: it holds an outgoing link and runs an 8 s scan every 3 s,
and the old teardown only closed links when the *host* link was up, so the split
link (and its radio) was guaranteed to be live.  Symptom: the half goes dark and
no key press brings it back, only a reset.  `power::sleep` now logs the hand-off
before the point of no return:

```
power: controller disabled, MPSL goes down next          # sdc_disable() == 0
power: sdc_disable failed (<code>): … wake-up is unproven # a role was still live
```

`disable_controller()` runs while the host can still read the log (followed by a
20 ms flush); `stop_bluetooth()` (`mpsl_uninit`) runs with interrupts masked,
because MPSL's handlers (`RADIO`, `TIMER0`, `RTC0`, `CLOCK_POWER`) are still in
the vector table.  Nothing may touch the stack after that, which is why `sleep()`
and `battery::cutoff()` are past every `await` at that point.

What counts as activity: a debounced matrix change on this half *or* on the
split peer.  Neither stage is entered while a key or a mouse button is down
(both arm the level-triggered `DETECT`, which would wake the half straight
back), and a half with **VBUS present never sleeps**: the status LED is showing
the charge level then, and the scan loop is what animates it, so sleeping would
freeze the gauge two minutes after plugging in, and a wired half stays
reachable.  (`power::SLEEP_ON_USB` is the old knob for that decision; it is now
`false` and unused, kept as documentation.)

**`DETECT` is a latch, not an edge.**  Arming the wake-up while a column is
already low spends it: the half boots straight back out of System OFF (or, if
the latch never drops, never answers a key again — it looks like "went to deep
sleep without enabling the wake-up events").  The last matrix check before
System OFF was a second and a half old (BLE teardown plus the white pulse) and
the matrix is not scanned meanwhile, so `power::sleep` arms first and then reads
the pin levels, returning `false` instead of powering down when anything is
still low; the scan loop logs `staying awake: a key is down at power-down time`
and carries on.  That check is **reads only** — the pin configuration and the
`EVENTS_PORT` clear that System OFF inherits are exactly the ones that were
there before — because an extra write to the wake path is precisely what this
firmware cannot afford to get wrong.

Log, in order:

```
light sleep: no key press for 120000 ms, scan and advertising parked (deep sleep in 600 s)
BLE: light sleep, advertising paused
light sleep over: a key press woke the half (and is typed)
   ... or, ten minutes later ...
light sleep over: 600 s without a key, powering down
no key press for 720000 ms: deep sleep
BLE: closing the link for sleep / BLE: disconnected / BLE: sleeping, advertising stopped
deep sleep: System OFF, the next key press boots the half again
```

and the boot after a deep sleep says why it is running — `woke from deep sleep
(the key press booted the half, it did not type)` or `woke from the battery
cutoff: check the cell before trusting it`, from `GPREGRET2` (RAM does not
survive System OFF; `GPREGRET` is the UF2 bootloader's `0x57`).  Without that
line it was a power-up or a reflash.  Every boot also logs `reset reason
0x…`, the raw `RESETREAS`: bit 16 means it came back from System OFF through
`DETECT` (a key), bit 26 through VBUS (the cable).  That is how a half that
"did not wake" is told apart from one that woke and then died.

To try it without waiting, build with the test-only `fast-sleep` feature, which
drops the timers to 15 s / 45 s (`LIGHT_SLEEP_AFTER_MS` / `DEEP_SLEEP_AFTER_MS`):

```sh
cd firmware && FEATURES=fast-sleep ./build.sh both ble   # dist/choc36-*-ble.uf2
```

Add `sleep-on-usb` (`FEATURES=fast-sleep,sleep-on-usb`) and the half sleeps even
with the cable in, which is the only way to watch a whole cycle in
`defmt-print` — a wired half otherwise never sleeps, and the cable that carries
the log is what keeps it awake.  The half really does enter System OFF then, so
it comes back by a key press (or the reset button), not by the host.

Then flash, stop typing, and watch the LED go dark, the advertisement stop
(`bluetoothctl scan on` no longer shows the half) and — after the second timeout
— the USB device disappear.  Never ship that image: a keyboard that sleeps a
minute into a pause is unusable.

Verified on both halves (2025-11-14): the light stage enters and reports, the
advertisement stops, and the deep stage reproduces the earlier behaviour
(`BLE: closing the link for sleep` → `BLE: disconnected` → `idle … sleeping
(System OFF)`, device gone from USB, key press boots it back).

## Layout

Each half shows one **layer view** at a time.  Columns are pinky → ring →
middle → index → inner index (matrix columns 0…4); rows are top, home, bottom.
Both halves produce the same output for the same layer.

Base layer (Colemak Mod-DH, `G/` = hold GUI, tap …):

```
LEFT                                        RIGHT
Q    W    F    P    B                '    Y    U    L    J
G/A  A/R  C/S  S/T  G                G/O  A/I  C/E  S/N  M
Z*   RA/X C    D    V                /*   RA/. ,    H    K

* hold = Button layer
```

```
NAV (middle thumb)         NUM (inner thumb)        SYM (outer thumb)
UNDO SDEL C+INS S+INS REDO   [  7  8  9  ]            {  &  *  (  }
 ·    →    ↑    ↓    ←       ;  4  5  6  =            :  $  %  ^  +
INS  END  PGUP PGDN HOME     `  1  2  3  \            ~  !  @  #  |
```

```
BUTTON (hold the bottom-outer pinky)
UNDO SDEL C+INS S+INS BOOT*      * = DFU bootloader
G    A    C    S    ·
UNDO SDEL C+INS S+INS REDO
```

The Media layer (hold the **outer thumb**, left half) carries the main half's
explicit output-select keys, all in the inner-index column: top row `USB`,
home row `PAIR1`, bottom row `PAIR2` (see "Two hosts on the main half" under
Bluetooth).

Holding the Button layer turns the three thumbs into the remaining layers:

```
MOUSE (Button + outer thumb)   FUN (Button + inner thumb)   MEDIA (Button + middle thumb)
UNDO SDEL C+INS S+INS REDO     F12 F7 F8 F9 PSCRN            ·    ·    ·    ·    ·
·    →M   ↑M   ↓M   ←M         F11 F4 F5 F6 SLCK            ·    NEXT VOL+ VOL- PREV
·    →W   ↑W   ↓W   ←W         F10 F1 F2 F3 PAUSE           ·    ·    ·    ·    ·
```

### One mapping: faithful Miryoku

`miryoku_core` implements Miryoku as upstream defines it -- two hands, each with
its own layer content, and a **thumb on one hand activating a layer for the other
hand**.  The layer data is generated from Miryoku's own
`MIRYOKU_ALTERNATIVES_*` macros (`tools/gen_tables.py`), and so is the thumb row:
`U_LT(U_MEDIA, ESC)` / `U_LT(U_NAV, SPACE)` / `U_LT(U_MOUSE, TAB)` on the left,
`U_LT(U_SYM, RET)` / `U_LT(U_NUM, BSPC)` / `U_LT(U_FUN, DEL)` on the right.

```rust
let mut engine = Engine::new();
engine.key(now_ms, Side::Left, row, col, pressed); // events are per hand
engine.release_hand(Side::Right);                 // peer vanished: drop its keys
```

There is deliberately **no single-half mapping**.  A half whose peer is missing
(the other half flat, switched off, or being reflashed) keeps its own keys --
letters, home-row mods, the `Button` layer and `BOOT` -- but loses the layer
content that lives on the other hand: no digits, no symbols, no arrows until the
link is back.  That is the honest consequence of Miryoku's cross-hand design; the
LED/log says `split link down: this half keeps only its own keys`.

`cargo test` covers the mapping: Colemak-DH per hand, tap vs. hold, fast-roll
safety, cross-hand home-row mods (`Ctrl` on the left + a key on the right), each
thumb layer landing on the *other* hand, `Button`, mouse, media, bootloader key
and peer-loss safety — and, with the tap-hold features on, what each one does to
a roll and to a nested tap (18 tests default, 21 with `chordal-hold`, 22 with
`hold-trigger-on-release`, 25 with both).  `cargo run -p miryoku-core --example
split_map` prints the whole map.

### Thumbs

| thumb | tap (left / right) | hold (left / right) |
|---|---|---|
| outer (matrix col 2) | `Esc` / `Del` | **Media** / **Fun** |
| middle (matrix col 3) | `Spc` / `Bksp` | **Nav** / **Num** |
| inner (matrix col 4) | `Tab` / `Enter` | **Mouse** / **Sym** |

A hold becomes active as soon as another key is pressed, or after 200 ms
(`TAPPING_TERM_MS`); a shorter press emits the tap key.  Home-row mods become
active only after the tapping term, so fast typing does not produce stray
chords.  Two optional build flags change that, and a third — **on by default** —
moves the decision itself to the release order (a layer hold always resolves on
the other press, it has to: the layer must be up before the next key is looked
up, unless that one is on and the roll was a tap):

| flag | behaviour |
|---|---|
| `CHORDAL_HOLD=1` | a home-row mod resolves as soon as a key on the **other half** goes down: `Ctrl` left + `M` right chords at once, while a same-hand roll (`The`, `she`, `is`) keeps its letter.  The one to prefer with `HOLD_TRIGGER_ON_RELEASE`. |
| `HOLD_ON_OTHER_KEY_PRESS=1` | the blunter QMK option, any key resolves it: chords everywhere, at the price of the tap letter of a home-row key you roll over. |
| `HOLD_TRIGGER_ON_RELEASE` (**on by default**) | the press decides nothing: the key that interrupted a dual-role key is **held back**, and the decision moves to the release order (QMK's `PERMISSIVE_HOLD` plus the key-event delay its default mode already has; ZMK's `balanced` + `hold-trigger-on-release`).  A quick roll — thumb down, letter down, **thumb up**, letter up — then types *both*: `Spc` and the letter, in order, where the flags above lose the `Spc` and type the layer's `Left`.  A nested tap (letter released before the thumb) still chords.  Costs up to 200 ms of lag on a key pressed while a thumb is still undecided, so use it with `CHORDAL_HOLD=1`.  `HOLD_TRIGGER_ON_RELEASE=0` builds the press-time behaviour instead. |

All three are cargo features (`chordal-hold`, `hold-on-other-key-press`,
`hold-trigger-on-release`) forwarded to `miryoku-core`.  `hold-trigger-on-release`
is in the firmware's `default` set, so a plain `./build.sh` (or `cargo build`)
ships it; `HOLD_TRIGGER_ON_RELEASE=0 ./build.sh` — or
`--no-default-features --features usb-log` on a manual build — drops it.
With it, the release order
takes over the decision timing, `CHORDAL_HOLD` still restricts *which* chords
become holds, and a chord that needs no tap-hold at all — same-finger ones like
`Ctrl+C` — goes through the `Nav` layer's plain mods instead.

The held-back keys live in an 8-slot queue (`DEFERRED` in
`core/src/engine.rs`); if it ever fills, the extra key is dispatched at once
instead — the order degrades, no keypress is lost.  A half that disappears takes
its queued keys with it.

`cargo run --example probe` prints the HID reports for the roll, the nested tap
and the tap-then-hold cases, for whichever flags the build has.

## Differences from Miryoku (and why)

Miryoku assumes both halves are one keyboard: a thumb on the left hand activates
a layer for the **right** hand.  Without a link between the halves that would
leave a single half unable to reach navigation, numbers or symbols, so:

1. **Every layer shows the hand that carries its functions** — `Nav`/`Mouse`/
   `Media` use the right-hand table, `Num`/`Sym`/`Fun` the left-hand one, and
   both halves render identically (`Layer::table` in `core/src/keymap.rs`).
2. **The thumb assignments of both hands are merged**: `Sym`/`Nav`/`Num` on
   outer/middle/inner, plus `Mouse`/`Media`/`Fun` while the Button layer is
   held.  All 8 layers are reachable from either half.
3. **Only the thumb that holds a layer keeps selecting it.**  The other two
   show that layer's own Miryoku thumb key, so `Num` is a numpad with `0` and
   `.` on the thumbs, `Nav` gives `Del`/`Ret`, `Mouse` gives left/right click
   and `Sym` gives `)`/`_`.  `-` is the one numpad key Miryoku only has on the
   thumb that holds the layer, so the generated `Num` table carries it on the
   bottom-left key instead (`tools/gen_tables.py` → `OVERRIDES`).

   The layer thumbs come straight from the generated tables
   (`core/src/keymap.rs` → `Engine::action_for`), so they match Miryoku's
   own `NUM`/`NAV`/`MOUSE` thumb rows; only the one action of the holding thumb
   is unavailable, because that thumb is the layer switch.
4. **Same-hand "feature" keys** (`Extra`, `Tap`, the `to_*` layer keys, RGB and
   BLE-profile keys) are no-ops — they need the other half or hardware this
   board does not have.  `U_BOOT` is mapped to the DFU entry described above,
   and on the left half's Media layer the inner-index column is mapped to
   `Action::SelectOutput`: top `out_usb()`, home/bottom `pair1()`/`pair2()`
   (see "Two hosts on the main half" under Bluetooth).
5. **No BLE split yet.**  Both halves are independent USB keyboards; hold a
   thumb on one half and only that half changes layer.  The engine keeps the
   layer stack separate from the key tables, so a split protocol (ZMK-style
   layer-state broadcast over BLE) can be added later without touching the
   layout data.

Everything else — Colemak-DH alphas, mirrored home-row mods, clipboard keys,
numpad/symbol/F-key placement, mouse movement and wheel — is Miryoku's own
data, generated from upstream.

## Bluetooth (HID over GATT)

`--features ble` adds a BLE HID keyboard/mouse to a half, so each half works
wirelessly on its own:

```sh
./build.sh both ble        # -> dist/choc36-{left,right}-ble.uf2
```

* Stack: Nordic **SoftDevice Controller** (`nrf-sdc`, which brings MPSL) under
  **trouble-host** for the HID-over-GATT layer.  MPSL/SDC take `RTC0`,
  `TIMER0`, `TEMP`, `RADIO`, `POWER_CLOCK`, `SWI0_EGU0`, a set of PPI channels
  and `RNG`; the matrix, USB and the `embassy-time` driver (RTC1) are untouched.
* GATT: the HID service (0x1812) with HID information, the report map (the same
  descriptor as USB, so report IDs 1 = keyboard and 2 = mouse), protocol mode,
  control point and one notifying input report per ID.
* Advertising: connectable, name `choc36 left` / `choc36 right`, appearance
  keyboard, HID service UUID in the advert.  Address is a fixed random address
  per half (no static-random cycling yet).
* **Output selection**: reports go to BLE while a central is connected; USB
  when no central is connected but the USB host has configured the device.  So
  one image works wired (charging) and wireless; while a BLE central is linked,
  the cable does not type (see the `Output Toggle` note in `TASKS.md`).
* **Two hosts on the main half** (the left one, the split central that types):
  it can be paired to **two devices** and switch between them without
  re-pairing.  Both bonds live in the flash store side by side (one entry per
  peer address, each record carrying its `pair` number, see below), each
  connection is served by its own task sharing one GATT server
  (`peripheral_count(2)`, `CONNECTIONS_MAX = 4` with the split link and
  headroom, `#[gatt_server(connections_max = 2)]`, `pool_size = HOST_SLOTS` on the
  per-connection tasks), and HID reports go to the **active** host only (a
  single dispatcher task is the one consumer of the report channel — it is MPMC
  with competing receivers, so per-connection consumers would split the
  reports).  A new connection becomes active only when none is (or when a
  pending switch names it); when the active one disconnects, the other takes
  over.  **Advertising runs only while a host slot is free and either no host
  is linked or a switch is pending** — the pairing/reconnect window; while a
  single host is linked and no switch is pending, the radio stays quiet.  The
  output target is selected explicitly with the **Media**-layer keys (outer
  thumb, left half; the inner-index column, mapped via `OVERRIDES_LEFT` to
  `Action::SelectOutput`): **top row = USB** (reports go to the USB host even
  while a BLE host is linked — and with no BLE host at all, the half is
  already advertising, so pressing a pair key while plugged into USB opens the
  pairing window for that pair), **home row = PAIR1**, **bottom row = PAIR2**
  (white LED blinks once / twice; one blue blink for USB).  Selecting a pair
  makes that pair's device active by bonded address (persisted per bond
  record): if it is already connected the switch is an immediate `ACTIVE_HOST`
  flip — no link is ever dropped for a switch; otherwise the half advertises
  (up to 30 s) until that device connects from its stored bond — no
  re-pairing either way.
  Log lines: `BLE: active host -> slot … (pair …)`, `BLE: pair … requested; advertising for its device`,
  `BLE: active host falls back to slot …`, `BLE: host switch timed out; …`.  The right half is
  unchanged: one connection at a time, because its one free peripheral slot is
  what the split link needs.
* **Real-time split**: the trouble host runner and `mpsl.run()` run as their own
  `embassy_executor` tasks, not joined with the 1 kHz matrix scan and the USB
  futures.  USBD is moved to the lowest interrupt priority so its handler cannot
  delay MPSL's `RADIO`/`TIMER0`/`RTC0` handlers.
* **Link setup**: the controller uses a 251-byte L2CAP MTU and 4/4 TX/RX queues;
  after connecting, a background task requests 15–30 ms connection intervals
  with a 4 s supervision timeout (L2CAP peripheral path, 2 s timeout).
* **Pairing and encryption** (this is what makes HOGP hosts accept the
  keyboard): every HID characteristic is `permissions(encrypted)` and the two
  `2908` report-reference descriptors are `read = encrypted`, so a central pairs
  on first use.  The half is Just Works (`IoCapabilities::NoInputNoOutput`) and
  bondable; a Linux host does it with `bluetoothctl pair <addr>` (or the
  desktop's Bluetooth panel) and then gets `choc36 right Keyboard` /
  `… Mouse` input nodes from the kernel's HOGP/uhid support.
  Without encryption BlueZ does *not* read or subscribe at all — it drops the
  link with HCI status `0x05` (authentication failure) and reports the aborted
  GATT operation as ATT `0x0e`, which is what used to look like a broken
  attribute server.
* **Bonds are kept in flash, one entry per peer**: two 4 KB pages at
  `0xE0000..0xE2000` (just below the UF2 bootloader) hold postcard-serialised
  `BondInformation` records in a `sequential-storage` map over
  `nrf_sdc::mpsl::Flash`, keyed by the peer's 7-byte identity address
  (`Address::to_bytes`).  So a paired host reconnects and re-encrypts after a
  power cycle *and* after a UF2 update (the bootloader only rewrites the
  application region), and the half can be bonded to a host **and** to the other
  half at the same time (`HostResources::BONDS` = 10 in RAM).
  * The key used to be a single `()`, i.e. one bond in total: any second central
    that paired (a phone, or the peer half) evicted the previous bond, and the
    next connect from that host died in SMP — the host reports
    `le-connection-abort-by-local`, `ServicesResolved` never becomes true, and
    `bluetoothctl pair` answers `AlreadyExists`.  Fixed; records written by the
    old image are migrated at boot (`migrated the old single-slot bond to a
    per-peer entry`), so no re-pairing is needed.
  * `GattConnectionEvent::BondLost` (the peer started re-pairing, or encryption
    with our key failed) marks the bond stale; it is deleted from RAM and flash
    only when the attempt ends without a new bond, because a successful re-pair
    overwrites the same entry.
* **Battery Service** (`0x180F`): the standard state-of-charge characteristic
  (`0x2A19`, `read`+`notify`) fed from `battery::millivolts`, plus a **vendor
  characteristic `0xFF21`** carrying the raw SAADC reading in millivolts (little
  endian) — the percentage alone cannot answer "is the cell really 3.7 V / is the
  divider right".  Both are updated from the 30 s battery sample and notified to a
  subscribed central on every sample; Linux exposes the level as
  `org.bluez.Battery1.Percentage` (upower/desktop indicators pick it up), and the
  voltage can be read straight out of `gdbus`:

  ```sh
  dev=/org/bluez/hci0/dev_FF_E4_05_08_8F_FF
  svc=$(gdbus call --system --dest org.bluez --object-path / \
        --method org.freedesktop.DBus.ObjectManager.GetManagedObjects \
        | tr ',' '\n' | grep -B1 -m1 "0000ff21" | grep -o "/org/bluez/hci0/[^']*char[0-9a-f]*")
  gdbus call --system --dest org.bluez --object-path "$svc" \
        --method org.bluez.GattCharacteristic1.ReadValue '{}'     # e.g. ([byte 0xb6, 0x0e],) = 3766 mV
  gdbus call --system --dest org.bluez --object-path "$dev" \
        --method org.freedesktop.DBus.Properties.Get org.bluez.Battery1 Percentage
  ```

  The percentage is a straight line from 3.40 V (`CUTOFF_MV`, 0 %) to 4.20 V
  (100 %), i.e. a "full / half / empty" indicator, not a fuel gauge.
* **Security RNG**: `trouble-host` 0.8.0 seeds its security manager with a
  constant, so `vendor/trouble-host` (wired in with `[patch.crates-io]`, see
  `vendor/trouble-host/PATCHES.md`) makes `Stack::set_random_generator_seed`
  public; the firmware seeds it with 32 bytes from `LeRand` (the controller's
  hardware RNG) before anything can connect.  Drop the patch once upstream
  exposes the same API.
* For battery operation: nothing busy-waits (the executor sleeps when idle), the
  LED goes dark once a central is connected, and the BLE build no longer resets
  into the bootloader when USB stays unconfigured (the USB-only build does).
  Connection interval tuning is just the 15–30 ms request above; peripheral
  latency is still to do.

### Windows

Windows works, but it needs two things in the HID service that Linux, Android
and macOS do not insist on -- and it fails **silently** without either, so both
are worth knowing about before touching this code:

* **the report characteristics must be `read, notify`**, not `notify` alone.
  Windows' HOGP reads each report's current value while it sets the collection
  up; if that read fails it still creates the HID device, still binds `kbdhid`,
  reports no error anywhere -- and never subscribes to a single report, so every
  keystroke is dropped (`notify_raw` returns `Ok(())` regardless, so the log looks
  healthy).  Zephyr and ZMK declare `READ | NOTIFY` for the same reason.
* **the advertisement must carry `Appearance`** (AD type `0x19`, `0x03C1` = HID
  keyboard).  Since ~Sept 2023 Windows 11 filters devices without it out of the
  pairing UI, which shows up as "could not pair" and a red blink.

Two durability facts about Windows also shape the code: it writes the CCCD values
once, at pairing, and never again (so they are stored next to the bond and
restored on connect), and it caches the whole GATT database per device *address*
and does not re-discover on a reconnect (so after changing the attribute table,
remove the device in Windows and pair again).

[`docs/windows-hid.md`](docs/windows-hid.md) has the details, the table of what
was ruled out on the way, and the log lines to look at.

### Linux

Nothing extra is needed for BlueZ: a clean host (`bluetoothctl remove <addr>`,
so there is no stale bond or GATT cache) pairs, encrypts and subscribes, and the
kernel binds HOGP through uhid — `choc36 left Keyboard` / `… Mouse` show up in
`/proc/bus/input/devices`, **not** in `/dev/input/by-id/` (a BLE device has no
USB bus to build that name from).

The trap worth knowing: a connect attempt against a half that is *not
advertising* (light sleep, two idle minutes on battery) does not fail fast, and
cancelling it leaves a pending `le_create_conn` in the host adapter.  From then
on everything fails — `AuthenticationRejected` on `pair`, `InProgress` on
`scan on`, `Input/output error` on `connect` — while the firmware logs nothing at
all, which reads exactly like a broken image.  Cycle the adapter, then press a
key on the half first:

```sh
bluetoothctl power off; sleep 2; bluetoothctl power on
bluetoothctl pair FF:E4:05:08:8F:FF
```

[`docs/linux-hid.md`](docs/linux-hid.md) has the measured sequence and the
symptom table.

### Testing the BLE image

```sh
bluetoothctl scan on                 # "choc36 left" / "choc36 right" appear
bluetoothctl connect <addr>          # subscribes to the input reports
sudo evtest /dev/input/eventX        # keys should arrive here
```

### Checking that BLE typing works (and the `by-id` trap)

A BLE HID device is created by BlueZ through `uhid`, so it has **no**
`/dev/input/by-id/…` entry (there is no USB bus or serial to build the name
from).  Look in `/proc/bus/input/devices` instead:

```sh
grep -A6 'choc36' /proc/bus/input/devices
# N: Name="choc36 left Keyboard"
# S: Sysfs=/devices/virtual/misc/uhid/0005:0000:0000.000A/input/input32
# H: Handlers=sysrq kbd event27
sudo evtest /dev/input/event27
```

If the two nodes are missing while `bluetoothctl info <addr>` still says
`Connected: yes` + `ServicesResolved: yes`, the usual cause is a bond mismatch
between host and keyboard (the link dies during SMP before the HID service is
subscribed): `bluetoothctl remove <addr>` and pair again.  `hidp` is *not*
involved — that module is for classic HIDP (an AnnePro2 and friends); HOGP goes
through BlueZ + `uhid`.

On hardware the stack comes up, the HID service is discovered and the link now
stays up (the first BLE image dropped right after service discovery).  The
fixes are the spawned BLE tasks, the USBD interrupt priority, the larger L2CAP
buffers and the connection-parameter request; the left half runs that image.
HID notifications are still blocked on this host: BlueZ reads/CCCD writes fail
with ATT `0x0e`, so use a phone/tablet or wait for the GATT fix.  See
[`TASKS.md`](TASKS.md) for the hardware log, the `0x0e` debug steps and the DFU
checklist used for every firmware change.

## Bluetooth split link

The halves are two independent BLE devices, but Miryoku needs them to behave as
one keyboard — a thumb on the right hand has to change the *left* hand's keys
(hold `Num` with a right thumb, type the digits with the left hand).  The link
that does it is a private GATT service (`ff10`, characteristic `ff11`, plaintext;
see `fw/src/ble.rs`):

* The **left** half is the split **central**: it connects to the right half's
  fixed address, subscribes to its matrix state and feeds it into its own engine
  as `Side::Right`.  It is therefore the half that types, for both halves.
* The **right** half serves the characteristic: every change of its 18-bit matrix
  is notified to the peer.  While a peer is subscribed it is **muted** — no USB
  and no BLE HID output — so nothing is typed twice.
* Link down (peer off, out of range, already connected to a host) ⇒ each half
  keeps its own keys and releases whatever the peer was holding.  The layout is
  Miryoku, so "its own keys" means letters, mods, `Button` and `BOOT` — the layer
  content on the missing hand (digits, symbols, arrows) is unavailable until the
  link is back.  The log says `split link down: this half keeps only its own
  keys`.

Requirements and limits of this first version:

* Both halves must be powered at the same time, and the right half must not be
  connected to a host over BLE: it has one connection slot, which the split
  needs.  Cable-connected halves (as during development) are fine — USB HID is
  not a BLE connection.
* The split characteristic is **encrypted** (`permissions(encrypted)`, like the
  HID one): the left half pairs with the right one on first use (Just Works,
  bondable, stored in the same per-peer flash map) and every later link is one
  LTK handshake.  This is somebody's keystrokes, so a plaintext stream that
  anything in range could read or inject was not acceptable.
* `sdc::Mem` had to grow to 16 KB for two peripheral connections plus the
  central role; a smaller buffer silently failed to boot (the panic handler
  dropped into the UF2 bootloader, which looked like a rejected image).

## Boot details worth knowing

* **`cortex-m-rt` must be built with the `set-vtor` feature** (`fw/Cargo.toml`).
  The UF2 bootloader jumps into the application *without* setting `SCB.VTOR`,
  so without that feature every interrupt is fetched from the bootloader's
  vector table at address 0: the USB interrupt never reaches this firmware, the
  core ends up executing bootloader code and the device never enumerates.  This
  was the reason the first builds looked "dead" even though the firmware ran.
* **The 32 MHz crystal is started with a bounded wait** instead of
  `HfclkSource::ExternalXtal`, so a failing crystal cannot hang the boot before
  USB or the DFU fallback exist.  USB needs the crystal; `init` then leaves the
  clock alone (`HfclkSource::Internal`).
* **`SoftwareVbusDetect`** is used instead of the hardware VBUS detector: the
  board is always USB-powered, and the hardware path can leave the USB pull-up
  disabled if `USBREGSTATUS`/`OUTPUTRDY` misbehaves.
* **Self-recovery:** a panic, a hard fault, or 10 s without the host configuring
  the device makes the firmware write `GPREGRET = 0x57` and reset into the UF2
  bootloader, so the board can never end up dark and unflashable.  The faulting
  PC/LR are parked in `FAULT_PC`/`FAULT_LR` and can be read over SWD
  (`probe-rs read --chip nRF52840_xxAA b32 <addr> 1`).
* **Clean DFU reboot:** the UF2 bootloader can hand over with `POWER`'s USB
  VBUS interrupts still enabled and pending.  `clear_stale_power_events()`
  disables them, clears the events, and resets USBD before the driver starts;
  without it the board could stay dark after a UF2 update until a debugger
  reset (in the BLE build the stale event livelocked MPSL's shared
  `CLOCK_POWER` interrupt).
* **Scan pacing** uses `embassy-time` on the RTC1 driver (1 ms per matrix scan,
  ~1 kHz measured).  Reports are pushed into an `embassy-sync` channel and
  written by a separate future, so a stalled USB host never blocks scanning.

## Tests

The whole layout/layer/tap-hold logic is a `no_std` library, so it is tested on
the host:

```sh
cd core && cargo test
```

The tests cover Colemak-DH output per hand, tap vs. hold on home-row mods,
fast-roll behaviour, every thumb layer, the Button modifier, mouse movement,
and the bootloader key.

## Layout data

`core/src/tables.rs` is generated from Miryoku's canonical layer file:

```sh
cd firmware
curl -LO https://raw.githubusercontent.com/manna-harbour/miryoku_zmk/master/miryoku/miryoku_babel/miryoku_layer_alternatives.h
python3 tools/gen_tables.py miryoku_layer_alternatives.h > core/src/tables.rs
```

`--nav=vi` (the default) selects Miryoku's `MIRYOKU_NAV=VI` option: the
navigation cluster (Nav, Mouse, Media) sits one key towards the inner index, so
the arrows land on vim's `hjkl` — home row `·` `→` `↑` `↓` `←` from the pinky to
the inner index, bottom row `Ins End PgUp PgDn Home`.  `--nav=default` uses
upstream's "inverted T" instead:

```sh
python3 tools/gen_tables.py --nav=default miryoku_layer_alternatives.h > core/src/tables.rs
```

Edit `tools/gen_tables.py` to switch the base alphas, the clipboard variant
(`MIRYOKU_CLIPBOARD_MAC` / `_WIN`) or to add a layer, then regenerate.

## Troubleshooting

| symptom | cause |
|---|---|
| no USB device at all, LED dark | `set-vtor` missing from `cortex-m-rt`, or the image is not linked at `0x27000` |
| no USB device, LED blinking | host side: try another port/cable; check `dmesg` |
| board comes up as a `XIAO-SENSE` drive instead of a keyboard | bootloader rejected the app record: flash the `.uf2` (see [SWD / probe-rs](#swd--probe-rs)) |
| USB device appears, no keys | diode orientation (see [Hardware](#hardware)); check `ROW*` pull direction |
| some keys dead | a column or row net unsoldered: `../tools/measure_fp.py` and the schematic give the pad |
| wrong key for the same physical position | wrong `SIDE`: rebuild with `--features right` |
| half locks up when unplugged from a host | none: reports are queued and dropped, scanning never blocks on USB |
| BLE link drops right after connecting, ATT `0x0e` on every read | the link is not encrypted: pair the device (BLE HID is `permissions(encrypted)`), otherwise BlueZ refuses GATT work and drops with HCI `0x05` |
| log says `Long term key request reply failed, no long term key` | the host kept its bond but the half has none (fresh or wiped bond store): unpair on the host (`bluetoothctl remove <addr>`) and pair again |
| paired, but no `choc36 …` input node appears | the host's HOGP plugin did not bind: check `ServicesResolved`, re-pair, or restart `bluetoothd` |
| Windows: "could not pair", LED blue → red → blue | the advertisement has no `Appearance` (AD `0x19`): Windows 11 filters the device out of the pairing UI without it (see [`docs/windows-hid.md`](docs/windows-hid.md)) |
| Windows: pairs, `HID Keyboard Device` present and healthy, nothing types | the HID report characteristics are `notify` only.  Windows reads each report's value while setting the collection up, silently gives up when that read fails, and never subscribes -- the report characteristics must be `read, notify` (see [`docs/windows-hid.md`](docs/windows-hid.md)) |
| Windows: types, then stops after a power cycle or a reflash | the host does not re-write the CCCDs on a reconnect, and the half lost them with the reboot: they are stored next to the bond and restored at connect (`save_cccd`/`restore_cccd`); the boot log says `restored the host's saved subscriptions` when that works |
| Linux: `pair` fails with `AuthenticationRejected`, then `scan on` says `InProgress` and `connect` says `Input/output error` | not the keyboard: an earlier connect attempt was cancelled (typically against a half that was not advertising), leaving a pending `le_create_conn` in the host adapter.  `bluetoothctl power off; sleep 2; bluetoothctl power on`, wake the half with a key press, pair again (see [`docs/linux-hid.md`](docs/linux-hid.md)) |
| Linux: nothing types on the cable while the half is paired over BLE | by design: a connected central wins over USB (see [Bluetooth](#bluetooth-hid-over-gatt)) — disconnect or unpair to type over the cable |
