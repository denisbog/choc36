#!/usr/bin/env python3
"""Generate keyboard_pcb.kicad_sch — schematic blueprint of ONE keyboard half.

Design
  * 18 keys: 3 rows x 5 columns + 3 thumb keys -> 4 x 5 matrix
  * one 1N4148W SMD per key, COL2ROW (anode at the switch, cathode to the row)
  * MINI nRF52840 (2 x 7, XIAO pinout) controller
  * JST-PH 1S LiPo + slide switch + two solder pads for the module BAT+/BAT-
  * BLE split: there is NO data cable between the halves, the module's own
    USB-C is used for charging/flashing only.

The schematic is drawn as a *blueprint*: every symbol pin leaves on a short
stub that ends in a net label, so symbols can be dragged around freely.  The
right half is electrically identical.

Run:  python3 tools/gen_sch.py
"""
import os
import re
import sys
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
PRJ = os.path.dirname(HERE)
OUT = os.path.join(PRJ, "keyboard_pcb.kicad_sch")
LIBSYM = os.path.join(PRJ, "keyboard_parts.kicad_sym")
SYSPATH = "/usr/share/kicad/symbols"

PROJ = "keyboard_pcb"
ROOT = "b7f3c0de-9a51-4c1a-8f10-2b6c7d8e9f01"

HOTSWAP = "keyboard_parts:Kailh_Hot_Swap_Socket_Low_Profile_MX_Switch_1350"
DIODE = "keyboard_parts:D_1N4148W_SMD"

_uuid_n = 0


def U():
    global _uuid_n
    _uuid_n += 1
    return str(uuid.uuid5(uuid.UUID(ROOT), "sch%d" % _uuid_n))


def fmt(v):
    s = ("%.4f" % v).rstrip("0").rstrip(".")
    return s if s not in ("-0", "") else "0"


def num(v):
    return fmt(round(v, 4))


# ------------------------------------------------------------------ keys
# ref: (grid column, matrix row)  — the PCB keeps the original coordinates
KEYS = [
    ("K01", 0, 0), ("K02", 1, 0), ("K03", 2, 0), ("K04", 3, 0), ("K05", 4, 0),
    ("K11", 0, 1), ("K12", 1, 1), ("K13", 2, 1), ("K14", 3, 1), ("K15", 4, 1),
    ("K21", 0, 2), ("K22", 1, 2), ("K23", 2, 2), ("K24", 3, 2), ("K25", 4, 2),
    ("K30", 2, 3), ("K31", 3, 3), ("K32", 4, 3),
]


def dref(ref):
    return "D" + ref[1:]


# ------------------------------------------------------------------ s-expr
def extract(text, name):
    key = '(symbol "%s"' % name
    i = text.index(key)
    depth = 0
    for j in range(i, len(text)):
        c = text[j]
        if c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
            if depth == 0:
                return text[i:j + 1]
    raise ValueError(name)


def lib_symbol(libfile, name, libname):
    txt = extract(open(libfile).read(), name)
    return txt.replace('(symbol "%s"' % name,
                       '(symbol "%s:%s"' % (libname, name), 1)


# ------------------------------------------------------------------ sheet
class Sheet:
    def __init__(self):
        self.items = []
        self.libs = set()

    def add(self, s):
        self.items.append(s)

    def wire(self, pts):
        for a, b in zip(pts, pts[1:]):
            self.add(
                "\t(wire\n\t\t(pts\n\t\t\t(xy %s %s) (xy %s %s)\n\t\t)\n"
                "\t\t(stroke\n\t\t\t(width 0)\n\t\t\t(type default)\n\t\t)\n"
                "\t\t(uuid \"%s\")\n\t)\n"
                % (num(a[0]), num(a[1]), num(b[0]), num(b[1]), U()))

    def label(self, text, x, y, rot=0, justify="left bottom"):
        self.add(
            '\t(label "%s"\n\t\t(at %s %s %s)\n\t\t(fields_autoplaced yes)\n'
            '\t\t(effects\n\t\t\t(font\n\t\t\t\t(size 1.27 1.27)\n\t\t\t)\n'
            '\t\t\t(justify %s)\n\t\t)\n\t\t(uuid "%s")\n\t)\n'
            % (text, num(x), num(y), rot, justify, U()))

    def junction(self, x, y):
        self.add('\t(junction\n\t\t(at %s %s)\n\t\t(diameter 0)\n'
                 '\t\t(color 0 0 0 0)\n\t\t(uuid "%s")\n\t)\n'
                 % (num(x), num(y), U()))

    def nc(self, x, y):
        self.add('\t(no_connect\n\t\t(at %s %s)\n\t\t(uuid "%s")\n\t)\n'
                 % (num(x), num(y), U()))

    def text(self, txt, x, y, size=1.27):
        self.add('\t(text "%s"\n\t\t(at %s %s 0)\n\t\t(effects\n\t\t\t(font\n'
                 '\t\t\t\t(size %s %s)\n\t\t\t)\n\t\t\t(justify left)\n'
                 '\t\t)\n\t\t(uuid "%s")\n\t)\n'
                 % (txt, num(x), num(y), num(size), num(size), U()))

    def sym(self, lib_id, ref, value, x, y, rot=0, footprint="", pins=(),
            power=False, hide_value=False, value_dy=2.54):
        self.libs.add(lib_id)
        p = ["\t(symbol", '\t\t(lib_id "%s")' % lib_id,
             "\t\t(at %s %s %s)" % (num(x), num(y), rot),
             "\t\t(unit 1)", "\t\t(body_style 1)",
             "\t\t(exclude_from_sim no)",
             "\t\t(in_bom yes)" if not power else "\t\t(in_bom no)",
             "\t\t(on_board yes)" if not power else "\t\t(on_board no)",
             "\t\t(in_pos_files yes)", "\t\t(dnp no)",
             '\t\t(uuid "%s")' % U()]
        hide_ref = power
        p.append('\t\t(property "Reference" "%s"\n\t\t\t(at %s %s 0)\n'
                 '\t\t\t(show_name no)\n\t\t\t(do_not_autoplace no)\n'
                 '\t\t\t(effects\n\t\t\t\t(font\n\t\t\t\t\t(size 1.27 1.27)\n'
                 '\t\t\t\t)%s\n\t\t\t)\n\t\t)'
                 % (ref, num(x), num(y - 2.54),
                    "\n\t\t\t\t(hide yes)" if hide_ref else ""))
        vy = y + 3.0 if power else y + value_dy
        p.append('\t\t(property "Value" "%s"\n\t\t\t(at %s %s 0)\n'
                 '\t\t\t(show_name no)\n\t\t\t(do_not_autoplace no)\n'
                 '\t\t\t(effects\n\t\t\t\t(font\n\t\t\t\t\t(size 1.27 1.27)\n'
                 '\t\t\t\t)%s\n\t\t\t)\n\t\t)'
                 % (value, num(x), num(vy),
                    "\n\t\t\t\t(hide yes)" if (power or hide_value) else ""))
        p.append('\t\t(property "Footprint" "%s"\n\t\t\t(at %s %s 0)\n'
                 '\t\t\t(show_name no)\n\t\t\t(do_not_autoplace no)\n'
                 '\t\t\t(hide yes)\n\t\t\t(effects\n\t\t\t\t(font\n'
                 '\t\t\t\t\t(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t)\n\t\t)'
                 % (footprint, num(x), num(y)))
        p.append('\t\t(property "Datasheet" ""\n\t\t\t(at %s %s 0)\n'
                 '\t\t\t(show_name no)\n\t\t\t(do_not_autoplace no)\n'
                 '\t\t\t(hide yes)\n\t\t\t(effects\n\t\t\t\t(font\n'
                 '\t\t\t\t\t(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t)\n\t\t)'
                 % (num(x), num(y)))
        for pn in pins:
            p.append('\t\t(pin "%s"\n\t\t\t(uuid "%s")\n\t\t)' % (pn, U()))
        p.append('\t\t(instances\n\t\t\t(project "%s"\n\t\t\t\t(path "/%s"\n'
                 '\t\t\t\t\t(reference "%s")\n\t\t\t\t\t(unit 1)\n'
                 '\t\t\t\t)\n\t\t\t)\n\t\t)' % (PROJ, ROOT, ref))
        p.append("\t)")
        self.add("\n".join(p) + "\n")


S = Sheet()

# ------------------------------------------------------------------ geometry
X0, Y0 = 35.56, 66.04
DX, DY = 27.94, 25.4


def gx(col):
    return X0 + col * DX


def gy(row):
    return Y0 + row * DY


STUB = 5.08

# ------------------------------------------------------------------ matrix
for ref, col, row in KEYS:
    x, y = gx(col), gy(row)
    sx, sy = x + 3.81, y - STUB          # switch symbol anchor
    S.sym("keyboard_parts:KEYSW", ref, "KEYSW", sx, sy, 0, HOTSWAP,
          ("1", "2"), hide_value=True)
    # switch pin2 (left) -> COL label
    S.wire([(x, sy), (x - STUB, sy)])
    S.label("COL%d" % col, x - STUB, sy, 0, "right bottom")
    # diode: anode (pin2) on switch pin1, cathode (pin1) -> ROW label
    dx, dy = sx + 7.62, sy               # diode anchor (rot 180)
    S.sym("Device:D", dref(ref), "1N4148W", dx, dy, 180, DIODE,
          ("1", "2"), hide_value=True)
    kx = dx + 3.81
    S.wire([(kx, dy), (kx, dy + STUB)])
    S.label("ROW%d" % row, kx, dy + STUB, 0, "left top")

# ------------------------------------------------------------------ controller
UX, UY = 233.68, 91.44
S.sym("keyboard_parts:MINI_nRF52840", "U1", "MINI nRF52840", UX, UY, 0,
      "keyboard_parts:MINI_nRF52840", [str(i) for i in range(1, 15)],
      value_dy=15.24)
# left pins: D0..D6 = numbers 1..7
for i in range(7):
    px, py = UX - 12.7, UY - 7.62 + i * 2.54
    if i < 5:
        S.wire([(px, py), (px - STUB, py)])
        S.label("COL%d" % i, px - STUB, py, 0, "right bottom")
    else:
        S.nc(px, py)
# right pins: D7..D10, 3V3, GND, 5V = numbers 8..14
for i in range(7):
    px, py = UX + 12.7, UY - 7.62 + i * 2.54
    if i < 4:
        S.wire([(px, py), (px + STUB, py)])
        S.label("ROW%d" % i, px + STUB, py, 0, "left bottom")
    elif i == 5:                                     # GND
        S.wire([(px, py), (px + 6.35, py)])
        S.sym("power:GND", "#PWR01", "GND", px + 6.35, py, 0, "", ("1",),
              power=True)
    else:
        S.nc(px, py)

# GND / PWR_FLAG pair
S.sym("power:GND", "#PWR02", "GND", 261.62, 127.0, 0, "", ("1",), power=True)
S.wire([(261.62, 127.0), (261.62, 121.92)])
S.sym("power:PWR_FLAG", "#FLG01", "PWR_FLAG", 261.62, 121.92, 0, "", ("1",),
      power=True)

# ------------------------------------------------------------------ battery
JX, JY = 190.5, 149.86
S.sym("Connector_Generic:Conn_01x02", "J1", "BATTERY", JX, JY, 0,
      "Connector_JST:JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical", ("1", "2"),
      value_dy=6.35)
S.wire([(JX - STUB, JY), (JX - 2 * STUB, JY)])
S.label("BAT_P", JX - 2 * STUB, JY, 0, "right bottom")
S.wire([(JX - STUB, JY + 2.54), (JX - 2 * STUB, JY + 2.54)])
S.sym("power:GND", "#PWR03", "GND", JX - 2 * STUB, JY + 2.54, 0, "", ("1",),
      power=True)

SWX, SWY = 223.52, 149.86
S.sym("Switch:SW_SPDT", "SW1", "POWER", SWX, SWY, 0,
      "Button_Switch_THT:SW_Slide_SPDT_Straight_CK_OS102011MS2Q",
      ("1", "2", "3"), value_dy=7.62)
# pin2 (B, common) = battery +
S.wire([(SWX - STUB, SWY), (SWX - 2 * STUB, SWY)])
S.label("BAT_P", SWX - 2 * STUB, SWY, 0, "right bottom")
# pin1 (A) = switched battery +
S.wire([(SWX + STUB, SWY - 2.54), (SWX + 2 * STUB, SWY - 2.54)])
S.label("BAT_SW", SWX + 2 * STUB, SWY - 2.54, 0, "left bottom")
# pin3 (C) unused
S.nc(SWX + STUB, SWY + 2.54)

BX, BY = 251.46, 149.86
S.sym("Connector_Generic:Conn_01x02", "J2", "BAT_PADS", BX, BY, 0,
      "keyboard_parts:BAT_PADS", ("1", "2"), value_dy=6.35)
S.wire([(BX - STUB, BY), (BX - 2 * STUB, BY)])
S.label("BAT_SW", BX - 2 * STUB, BY, 0, "right bottom")
S.wire([(BX - STUB, BY + 2.54), (BX - 2 * STUB, BY + 2.54)])
S.sym("power:GND", "#PWR04", "GND", BX - 2 * STUB, BY + 2.54, 0, "", ("1",),
      power=True)

# ------------------------------------------------------------------ notes
NOTES = [
    ("A SIDE: switches + MINI nRF52840 (up side).  B SIDE: hot-swap sockets + 1N4148W SMD diodes + power parts.", 12.0, 40.64, 1.6),
    ("Right half = mirrored left half.  The socket footprint has pads on both sides, so the same PCB can also be flipped.", 12.0, 44.45, 1.2),
    ("U1: MINI nRF52840, 2x7 2.54 mm headers - plated through holes, plug the module in from the top side (either side works).", 12.0, 48.26, 1.2),
    ("BLE split: no cable between the halves.  USB-C on the module is for charging/flashing only.", 12.0, 52.07, 1.2),
    ("J2.1 -> wire -> U1 BAT+ ; J2.2 -> wire -> U1 BAT-  (measure the module pads first: some batches have the silk swapped)", 12.0, 176.0, 1.1),
    ("Matrix: COL2ROW, diodes anode=switch cathode=row. 1N4148W SOD-123.  ZMK: col-gpios P0.02 P0.03 P0.28 P0.29 P0.04 / row-gpios P1.12 P1.13 P1.14 P1.15.", 12.0, 179.5, 1.1),
    ("U1 pins: 1-5 COL0..COL4 | 6,7 D5,D6 unused | 8-11 ROW0..ROW3 | 12 3V3 | 13 GND | 14 5V", 12.0, 183.0, 1.1),
]
for txt, x, y, sz in NOTES:
    S.text(txt, x, y, sz)

# ------------------------------------------------------------------ libs
libs = {}
libs["keyboard_parts:KEYSW"] = lib_symbol(LIBSYM, "KEYSW", "keyboard_parts")
libs["keyboard_parts:MINI_nRF52840"] = lib_symbol(LIBSYM, "MINI_nRF52840",
                                                  "keyboard_parts")
libs["Device:D"] = lib_symbol(os.path.join(SYSPATH, "Device.kicad_sym"), "D",
                              "Device")
libs["Connector_Generic:Conn_01x02"] = lib_symbol(
    os.path.join(SYSPATH, "Connector_Generic.kicad_sym"), "Conn_01x02",
    "Connector_Generic")
libs["Switch:SW_SPDT"] = lib_symbol(os.path.join(SYSPATH, "Switch.kicad_sym"),
                                    "SW_SPDT", "Switch")
libs["power:GND"] = lib_symbol(os.path.join(SYSPATH, "power.kicad_sym"), "GND",
                               "power")
libs["power:PWR_FLAG"] = lib_symbol(os.path.join(SYSPATH, "power.kicad_sym"),
                                    "PWR_FLAG", "power")

missing = sorted(S.libs - set(libs))
if missing:
    sys.exit("missing lib symbols: %r" % missing)

HEAD = '''(kicad_sch
	(version 20260306)
	(generator "eeschema")
	(generator_version "10.0")
	(uuid "%s")
	(paper "A4")
	(title_block
		(title "Split ergonomic Choc keyboard - one reversible half")
		(rev "rev3.0")
		(comment 1 "Controller: MINI nRF52840 (18x21 mm, XIAO 2x7 pinout), BLE split")
		(comment 2 "18 keys: 3x5 + 3 thumbs, 4x5 matrix, COL2ROW 1N4148W (SOD-123)")
		(comment 3 "A side: switches + U1. B side: hot-swap sockets + diodes + power.")
		(comment 4 "Right half = mirrored left half (or flip the same PCB).")
	)
	(lib_symbols
''' % ROOT

parts = [HEAD]
for k in sorted(libs):
    parts.append("\t\t" + libs[k].replace("\n", "\n\t\t") + "\n")
parts.append("\t)\n")
out = "".join(parts) + "".join(S.items)
out += '''	(sheet_instances
		(path "/"
			(page "1")
		)
	)
	(embedded_fonts no)
)
'''
open(OUT, "w").write(out)
print("wrote", OUT, len(out), "bytes")
