# Split ergonomic Choc keyboard — wireless, MINI nRF52840, two halves

This folder now contains a **complete schematic for both halves** of the keyboard,
a **placed PCB for both halves**, and the notes needed to build, flash and order it.

```
keyboard_pcb.kicad_sch   schematic: left half + right half (A3), ERC clean
keyboard_pcb.kicad_pcb   PCB: both halves, all footprints placed (routing TODO, see §8)
keyboard_pcb.kicad_pro   project settings / net classes
keyboard_parts.pretty/   project footprints (switch, module, battery pads, M2 hole)
keyboard_parts.kicad_sym project symbols
docs/schematic.pdf       printable schematic
tools/gen_sch.py         generator of the schematic (rerun after edits)
tools/gen_pcb.py         generator of the PCB placement
```

The original files are preserved in `backup/`.

---

## 1. Controller board — what to buy (aliexpress.ru)

The requested board is the **“MINI NRF52840 Development Board BT5.0 Bluetooth Module
MCU Main Control Board 18 × 21 MM QSPI Flash TYPE-C”** (UICPAL store).

* AliExpress item: `1005008563470913` — e.g.
  <https://aliexpress.ru/item/1005008563470913.html>
  (same item as <https://www.aliexpress.com/item/1005008563470913.html>)
* Price: roughly **$6–8 / ≈600–800 ₽** per board, 1–2 pcs per lot. Order **2**.
* 18 × 21 mm, USB-C, QSPI flash, nRF52840, **XIAO-compatible 2 × 7 pin, 2.54 mm**
  pinout (17.8 mm row spacing), plus 7 extra I/O pads on the back.
* Recommended purchase: the **“Super nRF52840 / Super-nRF52840”** clone, which is the
  same XIAO form factor (open source, same footprint) — sold by several stores.
* **Caveat:** early 2025 batches of this board have the **B+/B− battery pads swapped on
  the silkscreen**; later batches are fixed. Always check the battery polarity with a
  multimeter before soldering (see §5).

Search terms that work on aliexpress.ru:
`MINI NRF52840 18x21`, `Super nRF52840 XIAO`, `Seeed XIAO nRF52840`, `nRF52840 SuperMini`.

| Pin | XIAO name | nRF52840 pin | used here |
|-----|-----------|--------------|-----------|
| 1 | D0 | P0.02 | matrix **COL0** (rows 0–2) |
| 2 | D1 | P0.03 | matrix **COL1** |
| 3 | D2 | P0.28 | matrix **COL2** (+ thumb 1) |
| 4 | D3 | P0.29 | matrix **COL3** (+ thumb 2) |
| 5 | D4 | P0.04 | matrix **COL4** (+ thumb 3) |
| 6 | D5 | P0.05 (clones: P0.05/P1.11) | **UART RX** of the USB-C link |
| 7 | D6 | P1.11 (some clones P0.11) | **UART TX** of the USB-C link |
| 8 | D7 | P1.12 | matrix **ROW0** |
| 9 | D8 | P1.13 | matrix **ROW1** |
| 10 | D9 | P1.14 | matrix **ROW2** |
| 11 | D10 | P1.15 | matrix **ROW3** (thumbs) |
| 12 | 3V3 | 3V3 out | not used |
| 13 | GND | GND | ground |
| 14 | 5V | VBUS | not used |

The matrix uses 9 of the 11 side-header GPIOs, so **no back-side pads have to be
soldered** — the module can simply be socketed in two 1×7 female headers.

Alternative controllers that fit the same design idea: **SuperMini nRF52840**
(Pro Micro/nice!nano footprint, ~$3–5, battery pads on the bottom edge, ZMK board
`nice_nano_v2`) — it is easier for keyboards, but needs a different footprint.

---

## 2. Electrical design

**One half (identical for left and right, the two halves are separate boards):**

* 15 finger keys in 5 columns × 3 rows + **3 thumb keys** = **18 keys**
  (K01…K05 / K11…K15 / K21…K25 / K30…K32)
* **4 × 5 matrix**, one 1N4148 diode per key, **COL2ROW** (anode at the switch,
  cathode to the row). 18 diodes per half.
* MINI nRF52840 module on 2 × 7 headers.
* 1S LiPo battery on a **JST-PH** connector → **slide switch** → two solder pads
  (`J3`/`J4`) that are wired to the module's **B+ / B−** battery pads with two short
  wires (the XIAO form factor does not break the battery out to the headers).
* **USB-C link between the halves** (`J5`/`J6`, HRO TYPE-C-31-M-12, 16 pin):
  * `GND` + `SBU`-free **UART on D+/D−** (A6/B6 and A7/B7 tied, so the cable can be
    plugged in either way),
  * **VBUS and CC are not connected** — this is a data-only link, not a USB port;
    each half is charged through its own module's USB-C.
  * Firmware: the central half sends on D+ and receives on D−, the peripheral the
    other way round (same as a TRRS split).
* Separate grounds `GND_L` / `GND_R`: the halves are two independent PCBs, so their
  grounds are intentionally not merged in the netlist.

```
COL0 ─┬── K01 ─D01─ ROW0        thumb1 K30 ─D30─ ROW3
      ├── K11 ─D11─ ROW1        thumb2 K31 ─D31─ ROW3
      └── K21 ─D21─ ROW2        thumb3 K32 ─D32─ ROW3
COL1 … COL4 identical (K02/K12/K22 … K05/K15/K25)
```

---

## 3. Bill of materials (per half, ×2 for the keyboard)

| Qty | Part | Notes / hand-soldering |
|----:|------|------------------------|
| 1 | MINI nRF52840 / Super-nRF52840, 18 × 21 mm | socketed, 2 × 1×7 female headers 2.54 mm |
| 2 | 1×7 pin header 2.54 mm (female) | or solder the module directly |
| 18 | Kailh **Choc PG1350** switch | 2 through-hole pins each (no hot-swap sockets needed) |
| 18 | **1N4148** diode, DO-35 through-hole | easiest option, fits in the gaps |
| 1 | **JST-PH 2.0** 2-pin connector, THT | battery |
| 1 | Slide switch **C&K OS102011MS2Q** or SS12D00 equivalent, THT | power |
| 1 | HRO **TYPE-C-31-M-12** 16-pin USB-C receptacle | the only fine-pitch part (0.5 mm) |
| – | 2 short wires | J3/J4 → module B+ / B− |
| 4 | M2 mounting holes (2.2 mm) | in the PCB; add screws/standoffs |
| 1 | 1S LiPo 3.7 V, 301230… 110 mAh | with JST-PH plug |

Everything except the USB-C receptacle is through-hole or 1206-size — chosen for
hand soldering. The module itself is never soldered if headers are used.

---

## 4. Firmware (ZMK)

* Board: nRF52840 module with the XIAO bootloader. Use the ZMK board
  `seeed_xiao_nrf52840` (community module) or the `nice_nano`/`supermini` variant that
  matches the bootloader on your clone.
* Shield: 4 rows × 5 columns, `diode-direction = "col2row"`.
* Matrix pins (same for both halves):
  `col-gpios = <&gpio0 2>, <&gpio0 3>, <&gpio0 28>, <&gpio0 29>, <&gpio0 4>;`
  `row-gpios = <&gpio1 12>, <&gpio1 13>, <&gpio1 14>, <&gpio1 15>;`
  (D6/D5 = P1.11/P0.05 are only used for the wired link.)
* Split: `CONFIG_ZMK_SPLIT=y`, `CONFIG_ZMK_SPLIT_ROLE_CENTRAL` on the central half.
  For the USB-C cable link use `zmk,split-peripheral` with UART on D6/D5, or run
  both halves wireless over BLE (the USB-C link is optional).
* Key map: rows 0–2 are the finger rows, row 3 is the thumb row (columns 2, 3, 4).

---

## 5. Assembly notes

1. Solder the 18 diodes (check the band = cathode = row side, silk shows the band).
2. Solder the 18 switches — 2 pins each; insert the switch, solder, clip.
3. Solder the JST-PH, the slide switch and the USB-C receptacle.
4. Solder the two 1×7 female headers (or the module directly).
5. **Battery:** solder two wires from `J3.1`/`J3.2` to the module's **B+ / B−** pads.
   **Measure the module's battery pads with a multimeter first** — some batches have
   the polarity silk swapped. Red = B+, black = B−.
6. Plug in the battery, switch on, check 3.3 V on the module's 3V3 pad.

---

## 6. Ordering at PCBWay

Upload the Gerbers of `keyboard_pcb.kicad_pcb` (File → Fabrication Outputs → Gerbers,
or `kicad-cli pcb export gerbers`). Recommended parameters:

* 2 layers, 1.6 mm, FR4, HASL (lead-free), 1 oz copper
* min track 0.2 mm / min clearance 0.15 mm (the board is designed to these)
* surface finish: HASL is fine; ENIG is nicer for the USB-C pads
* **two separate boards in one file** → PCBWay's “multi-design” option; they are
  separated by 10 mm and will be routed apart. If the quote complains, split the file
  into left/right (delete the other half) and order 2 pcs.
* the board outline is irregular; “no panelization” is fine.

---

## 7. Differences from the original design

| Original | Now |
|---|---|
| RP2040 Pico, direct-wired keys (21 GPIO) | MINI nRF52840, 4 × 5 matrix with diodes (9 GPIO) |
| TRRS jack for the split link | **USB-C link** (GND + UART) |
| only one half | **both halves** in one PCB (mirrored) |
| hot-swap sockets + THT pads | pure THT switch pins (simplest to solder) |
| 3 extra keys in the schematic (K00/K10/K20) that had no footprint | schematic and PCB now agree: 18 keys per half |
| no battery / power switch | JST-PH battery + slide switch |
| — | 4 M2 mounting holes per half |

---

## 8. PCB status — what is done and what is left

**Done:** both half outlines, every footprint (18 switches, 18 diodes, module,
USB-C, JST, switch, battery pads, mounting holes) placed with correct nets, and the
netlist is generated from the schematic so the two files are in sync. The board has
no copper shorts and no DRC clearance/hole errors (the remaining DRC messages are
silkscreen/courtyard warnings and the USB-C footprint's double VBUS pads).

**Not done: the copper routing.** The generator contains complete routing code for
the key matrix (`ROUTE_MATRIX`) and for the controller fan-out / battery area
(`ROUTE_FAN`) in `tools/gen_pcb.py`, but the dense controller area (a 21 × 17.8 mm
module with 2.54 mm pads squeezed into the original Pico area) could not be finished
without clearance violations. Set the flags at the top of `tools/gen_pcb.py` to
`True` to regenerate the partial routing, then finish it interactively in KiCad.
Remaining connections to route (per half):

1. `COL0…COL4` (module pins 1–5) → column bus ends
2. `ROW0…ROW3` (module pins 8–11) → row bus ends
3. `GND` (pin 13) → JST pin 2, battery-pad pin 2, USB-C GND/shield
4. `D+ / D−` (pins 6/7) → USB-C A6/B6 and A7/B7
5. `BAT_P` (JST pin 1) → switch pin 3, switch pin 2 → battery pad pin 1
6. two short wires from the battery pads to the module's B+/B− (not on the PCB)

Because the controller is much smaller than the Pico, there is plenty of free space in
the controller area (the lower-right of each half) — use 0.25 mm tracks, 0.3/0.6 mm vias,
and a GND zone on the back layer if you like.
