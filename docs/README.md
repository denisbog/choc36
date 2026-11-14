# Split Choc keyboard — MINI nRF52840, BLE, reversible half

This is a **restart from `start_source/`** (the original RP2040 / TRRS board).
The outline and **all 18 key positions are unchanged**; only the electronics
were replaced.

```
keyboard_pcb.kicad_sch   schematic blueprint (ONE half, ERC clean)
keyboard_pcb.kicad_pcb   PCB blueprint (ONE half, placed, NOT routed)
keyboard_pcb.kicad_pro   project settings / net classes / DRC severities
keyboard_parts.kicad_sym project symbols (KEYSW, MINI_nRF52840)
keyboard_parts.pretty/   project footprints
docs/README.md           this file
docs/schematic.pdf       printable schematic
tools/gen_lib.py         writes the project symbol lib + socket footprint
tools/gen_sch.py         writes the schematic
tools/gen_pcb.py         writes the PCB placement
firmware/                Rust + embassy firmware: Miryoku over USB HID (§6)
start_source/            pristine original files (do not edit)
backup/rework1/          the previous (RP2040→nRF52, THT switch) attempt
```

The **right half is the same PCB flipped over** — see §3. Order two boards.

---

## 1. What changed from `start_source`

| original | now |
|---|---|
| RP2040 Pico | **MINI nRF52840** (18×21 mm, XIAO 2×7 pinout), 2×7 THT headers |
| directly wired keys, no diodes | **4×5 matrix, one 1N4148W SMD per key, COL2ROW** |
| Kailh Choc switch soldered into THT pads | **Kailh low-profile hot-swap socket** on the back, switch snaps in from the front |
| TRRS cable between halves | **BLE split** — no cable, the module's own USB-C is used for charging and flashing only |
| no battery | JST-PH 1S LiPo + slide switch + two solder pads |
| 21 key symbols, 18 footprints | **18 keys**, schematic and PCB agree |

---

## 2. Electrical design (one half)

* 18 keys: 3 rows × 5 columns + 3 thumbs (K01…K05 / K11…K15 / K21…K25 /
  K30…K32), 4×5 matrix, **COL2ROW** (anode at the switch, cathode to the row).
* Controller **U1 = MINI nRF52840**.

| U1 pad | XIAO name | nRF pin | net |
|---:|---|---|---|
| 1 | D0 | P0.02 | COL0 |
| 2 | D1 | P0.03 | COL1 |
| 3 | D2 | P0.28 | COL2 (K30) |
| 4 | D3 | P0.29 | COL3 (K31) |
| 5 | D4 | P0.04 | COL4 (K32) |
| 6 | D5 | P0.05 | unused (NC) |
| 7 | D6 | P1.11 | unused (NC) |
| 8 | D7 | P1.12 | ROW0 |
| 9 | D8 | P1.13 | ROW1 |
| 10 | D9 | P1.14 | ROW2 |
| 11 | D10 | P1.15 | ROW3 (thumbs) |
| 12 | 3V3 | — | NC |
| 13 | GND | — | GND |
| 14 | 5V | — | NC |

Power: `J1` JST-PH → `SW1` slide switch → `J2` solder pads → two wires to the
module's **B+ / B−** pads. The XIAO footprint does not bring the battery out to
the headers, so a short wire is required.

Deep-discharge protection is in the **firmware**, not on the PCB: the module
carries its own battery divider (`BAT+ –1 M– P0.31 –510 k– GND`, gated by
P0.14), and `firmware/fw/src/battery.rs` samples it, warns on the LED below
3.6 V and puts the MCU into System OFF below 3.45 V — see §6 and
`firmware/README.md` ("Battery monitoring and cutoff"). A 1S protection board
is still the only thing that protects against a short circuit; the firmware
only stops the slow death by over-discharge.

### Schematic blueprint

The schematic is deliberately drawn as a **blueprint**: every symbol pin leaves
on a 5.08 mm stub that ends in a net label (`COL0…`, `ROW0…`, `BAT_P`,
`BAT_SW`, `GND`). Nothing depends on a long wire, so you can drag symbols
around and re-wire as you like. `kicad-cli sch erc` reports **0 violations**.

---

## 3. A side / B side and reversibility

```
A side (F.Cu) : 18 Choc switch bodies + MINI nRF52840 (headers/module)
B side (B.Cu) : 18 hot-swap sockets, 18 diodes, JST, slide switch,
                battery pads
```

The key footprint
`keyboard_parts:Kailh_Hot_Swap_Socket_Low_Profile_MX_Switch_1350`
contains **no plated switch pads** — the switch pins pass through clearance
holes into the socket. It has:

* the reversible PG1350 hole pattern (the switch can be mirrored front/back),
* socket **SMD pads on B.Cu** (what you populate for the left half),
* the x-mirrored socket **SMD pads on F.Cu** (what you populate when the same
  board is flipped and used as the right half).

So **one PCB serves both hands**:

1. Left half: switches + controller on the A side, sockets + diodes + power
   parts on B.
2. Right half: take an identical PCB, flip it over, and populate the other
   face. The key pattern is automatically the mirror image. The socket pads
   already exist on that face.

The **diode footprint is 1N4148W (SOD-123 / 1206 pads) with a small plated
through pad at each terminal** (`keyboard_parts:D_1N4148W_SMD`), so both copper
sides are electrically connected by the plated barrel. The diode is soldered on
whichever face ends up underneath; no extra vias are needed. The 0.4 mm hole
sits under the terminal — add a little extra solder with the iron.

The **controller stays on the up side in both builds**: the 2×7 header holes
are plated through and the pin functions do not change when the module is
plugged in from the other face. The footprint carries the D0…D10 / 3V3 /
GND / 5V and USB / ANTENNA labels on **both** silkscreens, at the real pad
positions (the back labels are mirrored text, not mirrored positions).

The antenna is at the **left end** of U1 (x ≈ 181.5), 21 mm from the right
board edge, and it stays there in both builds. Do **not** rotate the module
180°: that would put the antenna at the right edge and swap the pin nets.
A second set of holes cannot encode that rotation — the 2×7 grid maps onto
itself under a 180° turn, so the "new" holes would coincide with the old ones.
Rotated mounting would need jumper-selected nets, not extra holes.

If you would rather make two *different* boards (a dedicated left and a
dedicated right), mirror the finished left half in KiCad (`Select all` →
`Flip` is not enough for tracks; use the PCB editor's mirror/duplicate at the
end). The single-board flip above is the cheaper route.

---

## 4. Key positions (original, unchanged)

| key | x | y | rot | matrix |
|---|---:|---:|---:|---|
| K01 | 92 | 70 | 0 | C0 R0 |
| K02 | 110 | 58 | 0 | C1 R0 |
| K03 | 128 | 53 | 0 | C2 R0 |
| K04 | 146 | 58 | 0 | C3 R0 |
| K05 | 164 | 60 | 0 | C4 R0 |
| K11 | 92 | 87 | 0 | C0 R1 |
| K12 | 110 | 75 | 0 | C1 R1 |
| K13 | 128 | 70 | 0 | C2 R1 |
| K14 | 146 | 75 | 0 | C3 R1 |
| K15 | 164 | 77 | 0 | C4 R1 |
| K21 | 92 | 104 | 0 | C0 R2 |
| K22 | 110 | 92 | 0 | C1 R2 |
| K23 | 128 | 87 | 0 | C2 R2 |
| K24 | 146 | 92 | 0 | C3 R2 |
| K25 | 164 | 94 | 0 | C4 R2 |
| K30 | 141 | 113 | 5 | C2 R3 |
| K31 | 163 | 114 | -10 | C3 R3 |
| K32 | 184 | 121 | -25 | C4 R3 |

Diodes sit on B, 7.8 mm above each key center (clear of all socket pads).
Mounting holes: 7, at the original positions except the one that used to be at
(101, 78.5) — it landed on a hot-swap pad, so it was moved to (101, 84.5).

---

## 5. BOM per half

| qty | part | notes |
|---:|---|---|
| 1 | MINI nRF52840 (XIAO 2×7 pinout) | module, socketed |
| 1 | 2×7 female header, 2.54 mm | solder on the up side of the PCB |
| 18 | Kailh **Choc PG1350 / low-profile MX** switch | snaps into the socket |
| 18 | **Kailh Low Profile 1350 hot-swap socket** | SMD, soldered on B |
| 18 | **1N4148W, SOD-123 SMD** (a 1206 part also fits the pads) | soldered on B (or F for the flipped half) |
| 1 | JST-PH 2.0 mm 2-pin, THT | battery |
| 1 | slide switch C&K OS102011MS2Q (or SS12D00) | power |
| 1 | 1S LiPo 3.7 V (301230…110 mAh) | with JST-PH plug |
| 2 | wires | J2 → module B+ / B− |
| – | M2 screws/standoffs | 2.2 mm holes |

Order **2 PCBs** for the two halves.

---

## 6. Firmware — Rust + embassy, Miryoku over USB and BLE

`firmware/` implements the keyboard: a `no_std`/embassy nRF52840 firmware that
speaks **USB HID (keyboard + mouse)** and implements the
[Miryoku](https://github.com/manna-harbour/miryoku) layout
(Colemak-DH base, home-row mods, thumb layer-taps, Nav / Mouse / Media / Num /
Sym / Fun / Button, clipboard keys, mouse emulation).

```sh
cd firmware && ./build.sh          # USB-only -> dist/choc36-{left,right}.uf2
cd firmware && ./build.sh both ble # + BLE HID -> dist/choc36-{left,right}-ble.uf2
```

Flash by copying the `.uf2` onto the module's bootloader drive (double-tap
reset, or hold Button + top inner-index key); `firmware/fw/memory.x` keeps the
application at `0x27000` so the UF2/DFU bootloader stays intact.  Full details,
layer maps and the deliberate single-half deviations from Miryoku are in
`firmware/README.md`.

Both halves run the same firmware (`--features right` for the right one) and
each is an independent USB + BLE HID keyboard, so either half works on its own.
The `ble` image advertises as `choc36 left` / `choc36 right`; the link now
stays up after discovery, but HID notifications are still being debugged on
BlueZ (`firmware/TASKS.md`).  The **BLE split** between the halves (one half
forwarding keys to the other) is not implemented yet.

The matrix, for reference:

```c
col-gpios = <&gpio0 2>, <&gpio0 3>, <&gpio0 28>, <&gpio0 29>, <&gpio0 4>;
row-gpios = <&gpio1 12>, <&gpio1 13>, <&gpio1 14>, <&gpio1 15>;
diode-direction = "col2row";   /* anode on the switch/column, cathode on the row */
```

* Rows 0–2 are the finger rows, row 3 is the thumb row (columns 2, 3, 4).
* Key map equivalent for ZMK: `firmware/core/src/tables.rs` holds the same
  Miryoku data, generated from Miryoku's own `miryoku_layer_alternatives.h`
  (`firmware/tools/gen_tables.py`).

---

## 7. Assembly

1. Solder the 18 hot-swap sockets on the **B side** (same pads that are visible
   from B; the F-side pads stay empty for the left build).
2. Solder the 18 SMD diodes on the **B side**, band = cathode = row side
   (SOD-123, or a 1206 part — the pads accept both). The pads are plated
   through, so the same pads work when the board is flipped.
3. Solder J1 (JST), SW1 (slide switch), J2 (battery pads) on B.
4. Solder the 2×7 female header on the **A side** and plug in the module
   (or solder the module directly). The module stays on the up side in both
   builds — the plated 2×7 holes work from either face.
5. Wire `J2.1 → U1 B+`, `J2.2 → U1 B−`. **Measure the module's battery pads
   first** — some batches have the B+/B− silkscreen swapped.
6. Snap the switches into the sockets from the A side.
7. For the right half repeat on a second PCB, mirroring your build: switches
   on the face that ends up on top, sockets/diodes/power on the underside.

---

## 8. Ground planes / stackup

`tools/gen_pcb.py` starts with:

```python
GROUND_PLANES = True
ANTENNA_KEEPOUT = (176.0, 68.0, 187.0, 92.0)
```

With it enabled:

* the board is **4 layers**, ~1.6 mm:
  `F.Cu 0.035 | prepreg 0.20 | In1.Cu 0.035 | core 1.065 | In2.Cu 0.035 | prepreg 0.20 | B.Cu 0.035`
  (+ 2 × 0.01 mm solder mask);
* **In1.Cu and In2.Cu are filled with GND zones** — 0.25 mm clearance / min
  width, thermal reliefs. All GND pads are THT (`U1.13`, `J1.2`, `J2.2`), so
  their barrels tie both planes together;
* **antenna keepout**: copper pour is forbidden on all four copper layers in
  `x 176…187, y 68…92` (the **left** end of U1 is the antenna, USB is on the
  right edge). Tracks/pads are still allowed, only the pour is excluded;
* zones are filled by the generator (`ZONE_FILLER`). After moving parts in the
  GUI run **Edit → Fill All Zones (B)**;
* Gerbers automatically include `In1_Cu` / `In2_Cu`; order **4 layers, 1.6 mm**.

Set `GROUND_PLANES = False` to go back to the 2-layer version.

---

## 9. PCB status

* ERC: **0 violations**.
* Schematic parity (PCB ↔ schematic): **0 issues**.
* DRC: no shorts. The board is intentionally **unrouted**, so DRC reports the
  unrouted ratsnest (`unconnected_items`, 92 items; the inner GND planes already
  tie the GND pads together) — that is what you route.
* The reversible hot-swap footprint puts the socket pads close to the 3 mm
  switch-pin clearance holes; their corners fell inside the drill (DRC
  `hole_clearance`, and the drill would cut a copper sliver). KiCad has no
  boolean edit for pads, so `tools/gen_lib.py` now emits those two pads as
  **custom polygon** pads: the roundrect minus every hole disc grown by the
  0.25 mm hole clearance. Pad number, net, layers, paste and mask are
  unchanged; ≤ 0.5 mm² of copper per pad is gone (6.53 → 6.02 mm²).
  `hole_clearance` 36 → **0**, `solder_mask_bridge` 36 → **0**, no new
  violations, 0 unconnected, ERC 0, parity 0. Regenerating the library keeps
  the clipped pads, so no manual step is needed.
* The board in this repo was patched once with the same geometry
  (`tools/clip_pads.py keyboard_pcb.kicad_pcb --apply`): only the 36 offending
  pad blocks changed — 1 188 of 19 717 lines — no tracks, zones, uuids or
  placement were touched. The `.kicad_pro` still demotes `hole_clearance` to a
  warning, which is harmless now.
* `tools/clip_pads.py` stays useful for other footprints/boards (needs
  `shapely`): `--verify` only lists the intruding pads, `--ref K14` limits the
  run, `--clearance` overrides the 0.25 mm rule, and a `.bak` is written
  before saving.
* The remaining silk/courtyard warnings come from the diodes sitting close to
  the switch footprint (they are on B, under the key flange) — move them a
  little if you prefer a tidier silkscreen.

Regenerate after changing placement:

```sh
python3 tools/gen_sch.py     # schematic
python3 tools/gen_pcb.py     # PCB placement (keeps the original outline)
kicad-cli sch erc keyboard_pcb.kicad_sch
kicad-cli pcb drc keyboard_pcb.kicad_pcb
```
