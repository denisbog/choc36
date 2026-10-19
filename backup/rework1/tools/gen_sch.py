#!/usr/bin/env python3
"""Generate keyboard_pcb.kicad_sch : split (left+right) wireless Choc keyboard.

Matrix: 4 rows x 6 cols, COL2ROW diodes.
  ROW0: K01..K05        ROW1: K11..K15
  ROW2: K21..K25        ROW3: K30..K32  (thumbs, columns 2,3,4)
Controller: MINI nRF52840 (XIAO form factor, 14 pin DIP footprint).
"""
import uuid, os, re, sys

ROOT = "0f5b9a52-6d1e-4a2e-9d70-1c2e1c4d5a01"
PROJ = "keyboard_pcb"
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "keyboard_pcb.kicad_sch")
LIBSYM = os.path.join(HERE, "..", "keyboard_parts.kicad_sym")
SYSPATH = "/usr/share/kicad/symbols"

# ---------------------------------------------------------------- helpers
_uuid_n = 0
def U():
    global _uuid_n
    _uuid_n += 1
    return str(uuid.uuid5(uuid.UUID(ROOT), "obj%d" % _uuid_n))

def fmt(v):
    s = ("%.4f" % v).rstrip("0").rstrip(".")
    return s if s not in ("-0", "") else "0"

def num(v):
    return fmt(round(v, 4))

def extract_symbol(text, name):
    key = '(symbol "%s"' % name
    i = text.index(key)
    d = 0
    j = i
    while True:
        c = text[j]
        if c == '(':
            d += 1
        elif c == ')':
            d -= 1
            if d == 0:
                break
        j += 1
    return text[i:j + 1]

def lib_symbol(libfile, name, fully="%s:%s"):
    txt = extract_symbol(open(libfile).read(), name)
    # rename top-level symbol
    txt = txt.replace('(symbol "%s"' % name, '(symbol "%s"' % (fully % (os.path.basename(libfile).split('.')[0], name)), 1)
    return txt

# ---------------------------------------------------------------- symbols
def keysw_symbol():
    return '''(symbol "keyboard_parts:KEYSW"
			(pin_names
				(offset 0)
			)
			(exclude_from_sim no)
			(in_bom yes)
			(on_board yes)
			(in_pos_files yes)
			(duplicate_pin_numbers_are_jumpers no)
			(property "Reference" "K"
				(at 0 2.54 0)
				(show_name no)
				(do_not_autoplace no)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Value" "KEYSW"
				(at 0 -2.54 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Footprint" "keyboard_parts:Kailh_PG1350_THT"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Datasheet" ""
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Description" "Kailh Choc PG1350 keyswitch"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(symbol "KEYSW_0_1"
				(circle
					(center -1.27 0)
					(radius 0.508)
					(stroke
						(width 0.1524)
						(type default)
					)
					(fill
						(type none)
					)
				)
				(circle
					(center 1.27 0)
					(radius 0.508)
					(stroke
						(width 0.1524)
						(type default)
					)
					(fill
						(type none)
					)
				)
				(polyline
					(pts
						(xy -0.889 0.889) (xy 1.651 2.286)
					)
					(stroke
						(width 0.1524)
						(type default)
					)
					(fill
						(type none)
					)
				)
			)
			(symbol "KEYSW_1_1"
				(pin passive line
					(at 3.81 0 180)
					(length 2.54)
					(name "")
					(number "1"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
				)
				(pin passive line
					(at -3.81 0 0)
					(length 2.54)
					(name "")
					(number "2"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
				)
			)
			(embedded_fonts no)
		)'''

def mcu_symbol():
    # 14 pin MINI nRF52840 (XIAO pinout). left: D0..D6, right: D7..D10,3V3,GND,5V
    defs = [("D0", 1, "P0.02"), ("D1", 2, "P0.03"), ("D2", 3, "P0.28"),
            ("D3", 4, "P0.29"), ("D4", 5, "P0.04"), ("D5", 6, "P0.05"),
            ("D6", 7, "P1.11")]
    rdefs = [("D7", 8, "P1.12"), ("D8", 9, "P1.13"), ("D9", 10, "P1.14"),
             ("D10", 11, "P1.15"), ("3V3", 12, "3V3_OUT"), ("GND", 13, "GND"),
             ("5V", 14, "VBUS")]
    pins = []
    for i, (nm, no, alt) in enumerate(defs):
        y = 7.62 - i * 2.54
        pins.append(f'''				(pin bidirectional line
					(at -12.7 {num(y)} 0)
					(length 3.81)
					(name "{nm}"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
					(number "{no}"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
				)''')
    for i, (nm, no, alt) in enumerate(rdefs):
        y = 7.62 - i * 2.54
        typ = "power_out" if nm in ("3V3",) else ("power_in" if nm in ("GND", "5V") else "bidirectional")
        pins.append(f'''				(pin {typ} line
					(at 12.7 {num(y)} 180)
					(length 3.81)
					(name "{nm}"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
					(number "{no}"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
				)''')
    body = "\n".join(pins)
    return f'''(symbol "keyboard_parts:MINI_nRF52840"
			(pin_names
				(offset 1.016)
			)
			(exclude_from_sim no)
			(in_bom yes)
			(on_board yes)
			(in_pos_files yes)
			(duplicate_pin_numbers_are_jumpers no)
			(property "Reference" "U"
				(at 0 13.97 0)
				(show_name no)
				(do_not_autoplace no)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Value" "MINI_nRF52840"
				(at 0 -13.97 0)
				(show_name no)
				(do_not_autoplace no)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Footprint" "keyboard_parts:MINI_nRF52840"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Datasheet" "https://wiki.seeedstudio.com/XIAO_BLE/"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Description" "MINI nRF52840 development board, BT5.0, 18x21mm, XIAO pinout"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(symbol "MINI_nRF52840_0_1"
				(rectangle
					(start -8.89 11.43)
					(end 8.89 -11.43)
					(stroke
						(width 0.254)
						(type default)
					)
					(fill
						(type background)
					)
				)
			)
			(symbol "MINI_nRF52840_1_1"
{body}
			)
			(embedded_fonts no)
		)'''



def usbc_symbol():
    pins = [("VBUS", "A4"), ("VBUS", "A9"), ("VBUS", "B4"), ("VBUS", "B9"),
            ("D+", "A6"), ("D+", "B6"), ("D-", "A7"), ("D-", "B7"),
            ("CC1", "A5"), ("CC2", "B5"), ("SBU1", "A8"), ("SBU2", "B8"),
            ("GND", "A1"), ("GND", "A12"), ("GND", "B1"), ("GND", "B12"),
            ("SHIELD", "S")]
    out = []
    for i, (nm, no) in enumerate(pins):
        y = 8.89 - 1.27 * i
        out.append(f'''				(pin passive line
					(at -15.24 {num(y)} 0)
					(length 5.08)
					(name "{nm}"
						(effects
							(font
								(size 1.0 1.0)
							)
						)
					)
					(number "{no}"
						(effects
							(font
								(size 1.0 1.0)
							)
						)
					)
				)''')
    body = "\n".join(out)
    return f'''(symbol "keyboard_parts:USB_C_16P"
			(pin_names
				(offset 1.016)
			)
			(exclude_from_sim no)
			(in_bom yes)
			(on_board yes)
			(in_pos_files yes)
			(duplicate_pin_numbers_are_jumpers no)
			(property "Reference" "J"
				(at -12.7 12.7 0)
				(show_name no)
				(do_not_autoplace no)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Value" "USB_C"
				(at 0 -17.78 0)
				(show_name no)
				(do_not_autoplace no)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Footprint" "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Datasheet" "~"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Description" "USB-C 16 pin receptacle used as inter-half link"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(symbol "USB_C_16P_0_1"
				(rectangle
					(start -10.16 10.16)
					(end 10.16 -16.51)
					(stroke
						(width 0.254)
						(type default)
					)
					(fill
						(type background)
					)
				)
			)
			(symbol "USB_C_16P_1_1"
{body}
			)
			(embedded_fonts no)
		)'''

def gnd_symbol(name):
    return f'''(symbol "keyboard_parts:{name}"
			(power global)
			(pin_numbers
				(hide yes)
			)
			(pin_names
				(offset 0)
				(hide yes)
			)
			(exclude_from_sim no)
			(in_bom yes)
			(on_board yes)
			(in_pos_files yes)
			(duplicate_pin_numbers_are_jumpers no)
			(property "Reference" "#PWR"
				(at 0 -6.35 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Value" "{name}"
				(at 0 -3.81 0)
				(show_name no)
				(do_not_autoplace no)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Footprint" ""
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Datasheet" ""
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(property "Description" "Separate ground of one keyboard half"
				(at 0 0 0)
				(show_name no)
				(do_not_autoplace no)
				(hide yes)
				(effects
					(font
						(size 1.27 1.27)
					)
				)
			)
			(symbol "{name}_0_1"
				(polyline
					(pts
						(xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)
					)
					(stroke
						(width 0)
						(type default)
					)
					(fill
						(type none)
					)
				)
			)
			(symbol "{name}_1_1"
				(pin power_in line
					(at 0 0 270)
					(length 0)
					(hide yes)
					(name "{name}"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
					(number "1"
						(effects
							(font
								(size 1.27 1.27)
							)
						)
					)
				)
			)
			(embedded_fonts no)
		)'''

# ---------------------------------------------------------------- sheet writer
class Sheet:
    def __init__(self):
        self.items = []
        self.libs = {}
        self.comps = []

    def add(self, s):
        self.items.append(s)

    def wire(self, pts):
        for a, b in zip(pts, pts[1:]):
            p = "(xy %s %s) (xy %s %s)" % (num(a[0]), num(a[1]), num(b[0]), num(b[1]))
            self.add("\t(wire\n\t\t(pts\n\t\t\t%s\n\t\t)\n\t\t(stroke\n\t\t\t(width 0)\n\t\t\t(type default)\n\t\t)\n\t\t(uuid \"%s\")\n\t)\n" % (p, U()))

    def label(self, text, x, y, rot=0, justify="left bottom"):
        self.add('''\t(label "%s"
\t\t(at %s %s %s)
\t\t(fields_autoplaced yes)
\t\t(effects
\t\t\t(font
\t\t\t\t(size 1.27 1.27)
\t\t\t)
\t\t\t(justify %s)
\t\t)
\t\t(uuid "%s")
\t)
''' % (text, num(x), num(y), rot, justify, U()))

    def junction(self, x, y):
        self.add('\t(junction\n\t\t(at %s %s)\n\t\t(diameter 0)\n\t\t(color 0 0 0 0)\n\t\t(uuid "%s")\n\t)\n' % (num(x), num(y), U()))

    def nc(self, x, y):
        self.add('\t(no_connect\n\t\t(at %s %s)\n\t\t(uuid "%s")\n\t)\n' % (num(x), num(y), U()))

    def text(self, txt, x, y, size=1.27):
        self.add('''\t(text "%s"
\t\t(at %s %s 0)
\t\t(effects
\t\t\t(font
\t\t\t\t(size %s %s)
\t\t\t)
\t\t)
\t\t(uuid "%s")
\t)
''' % (txt, num(x), num(y), num(size), num(size), U()))

    def symbol(self, lib_id, ref, value, x, y, rot=0, footprint="", pins=(), extra_props=(), power=False, hide_ref=False, hide_value=False, value_dy=2.54):
        self.libs[lib_id] = None  # filled later
        p = ["\t(symbol"]
        p.append('\t\t(lib_id "%s")' % lib_id)
        p.append('\t\t(at %s %s %s)' % (num(x), num(y), rot))
        p.append('\t\t(unit 1)')
        p.append('\t\t(body_style 1)')
        p.append('\t\t(exclude_from_sim no)')
        p.append('\t\t(in_bom yes)' if not power else '\t\t(in_bom no)')
        p.append('\t\t(on_board yes)' if not power else '\t\t(on_board no)')
        p.append('\t\t(in_pos_files yes)')
        p.append('\t\t(dnp no)')
        p.append('\t\t(uuid "%s")' % U())
        rx, ry = x, y - 2.54
        p.append('''\t\t(property "Reference" "%s"
\t\t\t(at %s %s 0)
\t\t\t(show_name no)
\t\t\t(do_not_autoplace no)
\t\t\t(effects
\t\t\t\t(font
\t\t\t\t\t(size 1.27 1.27)
\t\t\t\t)%s
\t\t\t)
\t\t)''' % (ref, num(rx), num(ry), "\n\t\t\t\t(hide yes)" if (hide_ref or power) else ""))
        p.append('''\t\t(property "Value" "%s"
\t\t\t(at %s %s 0)
\t\t\t(show_name no)
\t\t\t(do_not_autoplace no)
\t\t\t(effects
\t\t\t\t(font
\t\t\t\t\t(size 1.27 1.27)
\t\t\t\t)%s
\t\t\t)
\t\t)''' % (value, num(x), num(y + value_dy if not power else y + 3.0), "\n\t\t\t\t(hide yes)" if (power or hide_value) else ""))
        fp = footprint
        p.append('''\t\t(property "Footprint" "%s"
\t\t\t(at %s %s 0)
\t\t\t(show_name no)
\t\t\t(do_not_autoplace no)
\t\t\t(hide yes)
\t\t\t(effects
\t\t\t\t(font
\t\t\t\t\t(size 1.27 1.27)
\t\t\t\t)
\t\t\t)
\t\t)''' % (fp, num(x), num(y)))
        p.append('''\t\t(property "Datasheet" ""
\t\t\t(at %s %s 0)
\t\t\t(show_name no)
\t\t\t(do_not_autoplace no)
\t\t\t(hide yes)
\t\t\t(effects
\t\t\t\t(font
\t\t\t\t\t(size 1.27 1.27)
\t\t\t\t)
\t\t\t)
\t\t)''' % (num(x), num(y)))
        for nm, val in extra_props:
            p.append('''\t\t(property "%s" "%s"
\t\t\t(at %s %s 0)
\t\t\t(show_name no)
\t\t\t(do_not_autoplace no)
\t\t\t(hide yes)
\t\t\t(effects
\t\t\t\t(font
\t\t\t\t\t(size 1.27 1.27)
\t\t\t\t)
\t\t\t)
\t\t)''' % (nm, val, num(x), num(y)))
        for pn in pins:
            p.append('\t\t(pin "%s"\n\t\t\t(uuid "%s")\n\t\t)' % (pn, U()))
        p.append('''\t\t(instances
\t\t\t(project "%s"
\t\t\t\t(path "/%s"
\t\t\t\t\t(reference "%s")
\t\t\t\t\t(unit 1)
\t\t\t\t)
\t\t\t)
\t\t)''' % (PROJ, ROOT, ref))
        p.append('\t)')
        self.add("\n".join(p) + "\n")

# ---------------------------------------------------------------- build
S = Sheet()

def half(prefix, xoff, uref, jref, swref, bref, holes, pwr, rbase, h0, usbref):
    """one keyboard half: matrix + controller + battery + USB-C link."""
    x0 = 7.62 + xoff
    y0 = 33.02
    gnd = "keyboard_parts:GND_L" if prefix == "L" else "keyboard_parts:GND_R"
    gval = "GND_L" if prefix == "L" else "GND_R"

    def cx(c):
        return x0 + c * 20.32

    def ry(r):
        return y0 + r * 20.32

    def kref(r, c, t):
        return "%s%d%d" % (t, rbase[r], c + 1)
    keys = []
    for r in range(3):
        for c in range(5):
            keys.append((r, c, kref(r, c, "K"), kref(r, c, "D")))
    for i, c in enumerate((2, 3, 4)):
        t = "K%d%d" % (rbase[3], i)
        keys.append((3, c, t, "D" + t[1:]))

    # ---- column lines, split at every switch pin2
    for c in range(5):
        x = cx(c)
        ys = [ry(0) - 5.08]
        for (r, cc, ref, dref) in keys:
            if cc == c:
                ys.append(ry(r) - 5.08)
        for i in range(len(ys) - 1):
            S.wire([(x, ys[i]), (x, ys[i + 1])])
        S.wire([(x, ry(0) - 5.08), (x, ry(0) - 8.89)])
        S.label("%s_COL%d" % (prefix, c), x, ry(0) - 8.89)

    # ---- row lines
    for r in range(4):
        y = ry(r)
        xs = 2.54 + xoff
        xe = cx(4) + 15.24
        S.wire([(xs, y), (xe, y)])
        S.label("%s_ROW%d" % (prefix, r), xs, y)

    # ---- keys + diodes
    for (r, c, ref, dref) in keys:
        x, y = cx(c), ry(r)
        S.symbol("keyboard_parts:KEYSW", ref, "KEYSW", x + 3.81, y - 5.08, 0,
                 "keyboard_parts:Kailh_PG1350_THT", ("1", "2"), hide_value=True)
        S.symbol("Device:D", dref, "1N4148", x + 11.43, y - 5.08, 180,
                 "Diode_THT:D_DO-35_SOD27_P7.62mm_Horizontal", ("1", "2"), hide_value=True)
        S.wire([(x + 15.24, y - 5.08), (x + 15.24, y)])
        S.junction(x + 15.24, y)

    # ---- controller
    ux, uy = x0 + 86.36, 152.4
    S.symbol("keyboard_parts:MINI_nRF52840", uref, "MINI nRF52840", ux, uy, 0,
             "keyboard_parts:MINI_nRF52840", [str(i) for i in range(1, 15)], value_dy=15.24)
    # D0..D4 = COL0..COL4, wired to pads 5,4,3,2,1 (reverse order: eases PCB fan-out)
    for i in range(5):
        px, py = ux - 12.7, uy - 7.62 + i * 2.54
        S.wire([(px, py), (px - 5.08, py)])
        S.label("%s_COL%d" % (prefix, i), px - 5.08, py)
    for i, nm in ((5, "DP"), (6, "DN")):                # D5, D6 -> UART link
        px, py = ux - 12.7, uy - 7.62 + i * 2.54
        S.wire([(px, py), (px - 5.08, py)])
        S.label("%s_%s" % (prefix, nm), px - 5.08, py)
    for i in range(4):                                  # D7..D10 -> ROW0..ROW3
        px, py = ux + 12.7, uy - 7.62 + i * 2.54
        S.wire([(px, py), (px + 5.08, py)])
        S.label("%s_ROW%d" % (prefix, i), px + 5.08, py)
    S.nc(ux + 12.7, uy - 7.62 + 4 * 2.54)               # 3V3
    S.nc(ux + 12.7, uy - 7.62 + 6 * 2.54)               # 5V - not used
    # GND
    gx, gy = ux + 12.7, uy - 7.62 + 5 * 2.54
    S.wire([(gx, gy), (gx + 3.81, gy), (gx + 3.81, gy + 6.35)])
    S.symbol(gnd, pwr[0], gval, gx + 3.81, gy + 6.35, 0, "", ("1",), power=True)
    S.wire([(gx + 3.81, gy + 6.35), (gx + 7.62, gy + 6.35)])
    S.symbol("power:PWR_FLAG", pwr[1], "PWR_FLAG", gx + 7.62, gy + 6.35, 0, "", ("1",), power=True)

    # ---- battery, switch, battery wire pads
    bx, by = x0 + 62.23, 177.8
    S.symbol("Connector_Generic:Conn_01x02", jref, "Battery", bx, by, 0,
             "Connector_JST:JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical", ("1", "2"), value_dy=5.08)
    S.wire([(bx - 5.08, by), (bx - 10.16, by)])
    S.label("%s_BAT_P" % prefix, bx - 10.16, by)
    S.wire([(bx - 5.08, by + 2.54), (bx - 12.7, by + 2.54), (bx - 12.7, by + 8.89)])
    S.symbol(gnd, pwr[2], gval, bx - 12.7, by + 8.89, 0, "", ("1",), power=True)

    sx, sy = bx + 16.51, by + 2.54
    S.symbol("Switch:SW_SPDT", swref, "Power", sx, sy, 180,
             "Button_Switch_THT:SW_Slide_SPDT_Straight_CK_OS102011MS2Q", ("1", "2", "3"), value_dy=7.62)
    S.wire([(bx - 5.08, by), (sx - 5.08, by)])
    S.nc(sx - 5.08, by + 5.08)
    tx, ty = bx + 38.1, by + 2.54
    S.symbol("Connector_Generic:Conn_01x02", bref, "BAT_PADS", tx, ty, 0,
             "keyboard_parts:BAT_PADS", ("1", "2"), value_dy=5.08)
    S.wire([(sx + 5.08, by + 2.54), (tx - 5.08, ty)])
    S.wire([(tx - 5.08, ty + 2.54), (tx + 2.54, ty + 2.54), (tx + 2.54, ty + 7.62)])
    S.symbol(gnd, pwr[3], gval, tx + 2.54, ty + 7.62, 0, "", ("1",), power=True)
    S.text("solder wire: %s.1 -> module B+" % bref, tx + 2.54, ty + 11.43, 1.0)
    S.text("solder wire: %s.2 -> module B-" % bref, tx + 2.54, ty + 13.03, 1.0)

    # ---- USB-C link to the other half
    jx, jy = x0 + 25.0, 196.0
    S.symbol("keyboard_parts:USB_C_16P", usbref, "USB_C link", jx, jy, 0,
             "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12",
             ("A1", "A4", "A5", "A6", "A7", "A8", "A9", "A12", "B1", "B4", "B5", "B6", "B7", "B8", "B9", "B12", "S"),
             value_dy=20.32)
    px = jx - 15.24

    def pin_y(i):
        return jy - 8.89 + 1.27 * i

    # pin order in the symbol: VBUS x4, D+ x2, D- x2, CC1/CC2, SBU1/SBU2, GND x4, SHIELD
    pintab = [(None, "A4"), (None, "A9"), (None, "B4"), (None, "B9"),
              ("DP", "A6"), ("DP", "B6"),
              ("DN", "A7"), ("DN", "B7"),
              (None, "A5"), (None, "B5"),
              (None, "A8"), (None, "B8"),
              ("GND", "A1"), ("GND", "A12"), ("GND", "B1"), ("GND", "B12"),
              ("GND", "S")]
    for i, (kind, num) in enumerate(pintab):
        y = pin_y(i)
        if kind is None:
            S.nc(px, y)
            continue
        S.wire([(px, y), (px - 5.08, y)])
        if kind == "GND":
            S.label("GND_%s" % prefix, px - 5.08, y)
        else:
            S.label("%s_%s" % (prefix, kind), px - 5.08, y)
    S.text("USB-C link to the other half", jx - 5.08, jy + 20.32, 1.1)
    S.text("GND + UART (D+/D-) only, no VBUS", jx - 5.08, jy + 21.9, 1.0)
    S.text("(not a USB port: CC/SBU unconnected)", jx - 5.08, jy + 23.5, 1.0)

    # ---- mounting holes
    for i, (hx, hy) in enumerate(holes):
        S.symbol("Mechanical:MountingHole", "H%d" % (h0 + i), "MountingHole", hx, hy, 0,
                 "keyboard_parts:MountingHole_2.2mm_M2-8mm", (), hide_value=True)

# left half / right half (electrically identical, separate boards)
half("L", 0.0, "U1", "J1", "SW1", "J3", [(127.0 + 12.7 * i, 205.74) for i in range(7)],
     ("#PWR001", "#PWR002", "#PWR003", "#PWR004", "#PWR005", "#PWR006", "#PWR007", "#PWR008"), [0, 1, 2, 3], 1, "J5")
half("R", 205.74, "U2", "J2", "SW2", "J4", [(332.74 + 12.7 * i, 205.74) for i in range(7)],
     ("#PWR011", "#PWR012", "#PWR013", "#PWR014", "#PWR015", "#PWR016", "#PWR017", "#PWR018"), [6, 7, 8, 9], 8, "J6")

S.text("LEFT HALF - 4 rows x 5 cols matrix, COL2ROW diodes", 60.0, 19.05, 1.5)
S.text("RIGHT HALF - identical circuit, mirrored PCB", 270.0, 19.05, 1.5)
S.text("Each half is a standalone wireless board: controller + battery + power switch.", 90.0, 222.25, 1.4)
S.text("Firmware: ZMK (see docs/README.md). Matrix 4 rows x 5 cols, diodes COL2ROW (anode to switch, cathode to row).", 90.0, 226.06, 1.2)
S.text("WARNING: some batches of the MINI nRF52840 have the battery pad silk swapped (B+/B-).", 90.0, 229.87, 1.2)
S.text("Check the polarity with a multimeter before soldering the battery wire.", 90.0, 233.68, 1.2)

# ---------------------------------------------------------------- lib symbols
libs = {}
libs["keyboard_parts:KEYSW"] = keysw_symbol()
libs["keyboard_parts:MINI_nRF52840"] = mcu_symbol()
libs["Device:D"] = lib_symbol(os.path.join(SYSPATH, "Device.kicad_sym"), "D")
libs["Connector_Generic:Conn_01x02"] = lib_symbol(os.path.join(SYSPATH, "Connector_Generic.kicad_sym"), "Conn_01x02")
libs["Switch:SW_SPDT"] = lib_symbol(os.path.join(SYSPATH, "Switch.kicad_sym"), "SW_SPDT")
libs["power:GND"] = lib_symbol(os.path.join(SYSPATH, "power.kicad_sym"), "GND")
libs["Mechanical:MountingHole"] = lib_symbol(os.path.join(SYSPATH, "Mechanical.kicad_sym"), "MountingHole")
libs["power:PWR_FLAG"] = lib_symbol(os.path.join(SYSPATH, "power.kicad_sym"), "PWR_FLAG")
libs["keyboard_parts:USB_C_16P"] = usbc_symbol()
libs["keyboard_parts:GND_L"] = gnd_symbol("GND_L")
libs["keyboard_parts:GND_R"] = gnd_symbol("GND_R")

missing = [k for k in S.libs if k not in libs]
if missing:
    sys.exit("missing lib symbols: %r" % missing)

HEAD = '''(kicad_sch
	(version 20260306)
	(generator "eeschema")
	(generator_version "10.0")
	(uuid "%s")
	(paper "A3")
	(title_block
		(title "Split ergonomic keyboard 3x5+3 Choc, wireless")
		(rev "rev2.0")
		(comment 1 "Controller: MINI nRF52840 Development Board BT5.0 (18x21 mm, XIAO pinout)")
		(comment 2 "Battery: 1S LiPo 3.7 V via JST-PH, slide switch in series")
		(comment 3 "Left and right halves are electrically identical, separate wireless boards")
	)
	(lib_symbols
''' % ROOT

parts = [HEAD]
for k in sorted(libs):
    parts.append("\t\t" + libs[k].replace("\n", "\n\t\t") + "\n")
parts.append("\t)\n")

# uuid registry lines come from symbol blocks already
out = "".join(parts)
out += "".join(S.items)
# sheet instances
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

# also write the local symbol library (reusable)
libtxt = '(kicad_symbol_lib\n\t(version 20251024)\n\t(generator "eeschema")\n\t(generator_version "10.0")\n'
libtxt += "\t" + keysw_symbol().replace('(symbol "keyboard_parts:KEYSW"', '(symbol "KEYSW"').replace("\n", "\n\t") + "\n"
libtxt += "\t" + mcu_symbol().replace('(symbol "keyboard_parts:MINI_nRF52840"', '(symbol "MINI_nRF52840"').replace("\n", "\n\t") + "\n"
for nm, fn in (("USB_C_16P", usbc_symbol), ("GND_L", lambda: gnd_symbol("GND_L")), ("GND_R", lambda: gnd_symbol("GND_R"))):
    libtxt += "\t" + fn().replace('(symbol "keyboard_parts:%s"' % nm, '(symbol "%s"' % nm).replace("\n", "\n\t") + "\n"
libtxt += ")\n"
open(LIBSYM, "w").write(libtxt)
print("wrote", LIBSYM)
