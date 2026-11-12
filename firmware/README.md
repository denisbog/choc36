# choc36 firmware — Miryoku over USB (Rust + embassy)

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
├── fw/                       the binary: matrix scan, USB HID, bootloader entry
├── tools/gen_tables.py       Miryoku layer data -> core/src/tables.rs
└── tools/uf2.py              raw binary -> UF2
```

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
```

Manual build:

```sh
cd fw
cargo build --release                  # left half
cargo build --release --features right # right half
arm-none-eabi-objcopy -O binary \
    ../target/thumbv7em-none-eabihf/release/choc36-fw /tmp/fw.bin
python3 ../tools/uf2.py /tmp/fw.bin /tmp/fw.uf2
```

The image is ~26 KB (flash), ~3 KB RAM.

## Flash / DFU

The Seeed/Adafruit bootloader on the module is a UF2 device:

1. Put the module in bootloader mode:
   * double-tap its **reset** button, **or**
   * from the keyboard: hold the **bottom-outer pinky** (`Z` / `/`, the Button
     layer) and press the **top inner-index key** (`B` / `J`) — the firmware
     writes `GPREGRET = 0x57` and resets.
2. A USB drive appears (`XIAO-SENSE` / `NRF52BOOT`).
3. Copy the image:

```sh
cp dist/choc36-left.uf2 /media/$USER/XIAO-SENSE/
```

The same route works for the bootloader's serial/BLE DFU; the UF2 file is just
a container for `payload at 0x27000` (family `0xADA52840`).

### SWD / probe-rs

`probe-rs run --release` from `fw/` flashes over SWD and streams the `defmt` logs
over RTT — useful while working on the firmware.  Note that the UF2 bootloader
validates the application against a record it keeps for itself, and an SWD flash
does not update that record: after `probe-rs download` the bootloader usually
*refuses* the application and comes up in DFU mode.  Flashing the `.uf2` once
fixes the record (and is the recommended way to flash).

### LED status

The module's red LED (`P0.26`, inside the XIAO) is the only status output:

| LED | meaning |
|---|---|
| off | the firmware did not get past clock/`embassy_nrf::init` |
| blinking (2 Hz) | running, but the host has not configured the USB device |
| on | USB configured — typing works |

> The `0x27000` offset is not optional: the bootloader keeps the MBR + S140
> softdevice below it.  Flashing an image linked at `0x0` leaves the board dead
> until the bootloader is re-flashed.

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
 →    ↑    ↓    ←    ·       ;  4  5  6  =            :  $  %  ^  +
END  PGUP PGDN HOME INS      `  1  2  3  \            ~  !  @  #  |
```

```
BUTTON (hold the bottom-outer pinky)
UNDO SDEL C+INS S+INS BOOT*      * = DFU bootloader
G    A    C    S    ·
UNDO SDEL C+INS S+INS REDO
```

Holding the Button layer turns the three thumbs into the remaining layers:

```
MOUSE (Button + outer thumb)   FUN (Button + inner thumb)   MEDIA (Button + middle thumb)
UNDO SDEL C+INS S+INS REDO     F12 F7 F8 F9 PSCRN            ·    ·    ·    ·    ·
→M   ↑M   ↓M   ←M   ·          F11 F4 F5 F6 SLCK            NEXT VOL+ VOL- PREV ·
→W   ↑W   ↓W   ←W   ·          F10 F1 F2 F3 PAUSE           ·    ·    ·    ·    ·
```

### Two engine modes: solo and split

`miryoku_core` has both mappings, selected at runtime (`keymap::Mode`):

| mode | mapping | when |
|---|---|---|
| `Mode::Solo(side)` | a half renders every layer with the hand that carries its functions, and its thumbs select `Sym`/`Nav`/`Num` (`+ Mouse`/`Media`/`Fun` with `Button` held) | one half on its own over USB |
| `Mode::Split` | faithful Miryoku: each hand shows its own layer content and the thumbs are Miryoku's own (`Media`/`Nav`/`Mouse` left, `Fun`/`Num`/`Sym` right), so a thumb on one hand changes the *other* hand's keys | both halves linked |

```rust
let mut engine = Engine::new(Mode::Solo(Side::Left));
engine.key(now_ms, Side::Left, row, col, pressed); // events are per hand
engine.release_hand(Side::Right);                 // peer vanished
engine.set_mode(Mode::Split);                     // peer connected
```

`cargo test` covers both modes (19 tests): Colemak-DH per hand, tap vs. hold,
fast-roll safety, every thumb layer, `Button`, mouse, bootloader key, and in
split mode cross-hand home-row mods (`Ctrl` on the left + a key on the right),
per-hand layer content and peer-loss safety.

### Thumbs

| thumb | tap (left / right) | hold |
|---|---|---|
| outer (matrix col 2) | `Esc` / `Del` | **Sym**, or **Mouse** with Button held |
| middle (matrix col 3) | `Spc` / `Bksp` | **Nav**, or **Media** with Button held |
| inner (matrix col 4) | `Tab` / `Enter` | **Num**, or **Fun** with Button held |

A hold becomes active as soon as another key is pressed, or after 200 ms
(`TAPPING_TERM_MS`); a shorter press emits the tap key.  Home-row mods become
active only after the tapping term, so fast typing does not produce stray
chords (`PERMISSIVE_HOLD` in `core/src/engine.rs` flips that).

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
3. **Same-hand "feature" keys** (`Extra`, `Tap`, the `to_*` layer keys, RGB and
   BLE-profile keys) are no-ops — they need the other half or hardware this
   board does not have.  `U_BOOT` is mapped to the DFU entry described above.
4. **No BLE split yet.**  Both halves are independent USB keyboards; hold a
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
* **Output selection**: while the USB host has the device configured, reports
  go to USB; otherwise to BLE if a central is connected.  So one image works
  wired (charging) and wireless.
* Pairing: no encryption is requested on the HID characteristics yet, so a
  Linux host connects without pairing (`bluetoothctl connect <addr>`); bonds
  live in RAM only, so after a power cycle the host has to reconnect.  For
  macOS/Windows (and to persist bonds) the next step is `permissions(encrypted)`
  plus bond storage in flash — the trouble example shows the
  `sequential-storage` pattern, `nrf-sdc`'s `mpsl::Flash` can host it.
* For battery operation: nothing busy-waits (the executor sleeps when idle), but
  connection interval / power tuning is not done yet.

### Testing the BLE image

```sh
bluetoothctl scan on                 # "choc36 left" / "choc36 right" appear
bluetoothctl connect <addr>          # subscribes to the input reports
sudo evtest /dev/input/eventX        # keys should arrive here
```

On hardware the stack comes up and the HID service is discovered, but the link
drops right after service discovery — see [`TASKS.md`](TASKS.md) for the state,
the hypotheses to try next and the DFU checklist used for every firmware
change.

## Bluetooth split (future)

The engine already supports the other half of the picture: `Mode::Split` with
two-hand events (`engine.key(now, hand, row, col, pressed)`), faithful Miryoku
thumbs and cross-hand mods.  Adding a split link later means notifying the
peripheral half's 18-bit key state over a second characteristic and feeding it
to the central half's engine with `Side::Right`, switching `Mode::Solo` →
`Mode::Split` on connect and back (plus `release_hand`) on disconnect.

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
