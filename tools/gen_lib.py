#!/usr/bin/env python3
"""Generate the project library assets.

  keyboard_parts.kicad_sym
      KEYSW          3x5+3 matrix switch symbol
      MINI_nRF52840  2x7 (14 pin) XIAO-format controller
  keyboard_parts.pretty/Kailh_Hot_Swap_Socket_Low_Profile_MX_Switch_1350.kicad_mod
      Reversible low-profile (Choc PG1350 / MX low profile) hot-swap socket.
      * switch body sits on ONE side of the PCB (no plated switch pads)
      * socket SMD pads exist on BOTH sides, x-mirrored, so the same PCB can
        be used for the other hand by flipping it
      * hole pattern supports the switch mounted front or back (mirrored)

Run once, or after changing the symbols.  Everything is deterministic.
"""
import os
import re
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
PRJ = os.path.dirname(HERE)
LIB = os.path.join(PRJ, "keyboard_parts.kicad_sym")
FPDIR = os.path.join(PRJ, "keyboard_parts.pretty")
HOTSWAP = "Kailh_Hot_Swap_Socket_Low_Profile_MX_Switch_1350"

ROOT = uuid.UUID("6f0b2f5e-3c55-4c61-9d1f-1a2b3c4d5e6f")
_n = 0


def U():
    global _n
    _n += 1
    return str(uuid.uuid5(ROOT, "lib%d" % _n))


def num(v):
    s = ("%.4f" % v).rstrip("0").rstrip(".")
    return s if s not in ("-0", "") else "0"


def block(text, name):
    key = '(symbol "%s"' % name
    i = text.index(key)
    d = 0
    for j in range(i, len(text)):
        if text[j] == "(":
            d += 1
        elif text[j] == ")":
            d -= 1
            if d == 0:
                return text[i:j + 1]
    raise ValueError(name)


# ---------------------------------------------------------------- symbols
def make_symlib():
    text = open(LIB).read()
    keysw = block(text, "KEYSW")
    mcu = block(text, "MINI_nRF52840")

    keysw = keysw.replace(
        '(property "Footprint" "keyboard_parts:Kailh_PG1350_THT"',
        '(property "Footprint" "keyboard_parts:%s"' % HOTSWAP, 1)
    keysw = keysw.replace(
        '(property "Description" "Kailh Choc PG1350 keyswitch"',
        '(property "Description" "Kailh Choc PG1350 / low-profile MX switch, '
        'hot-swap socket on the opposite PCB side"', 1)

    # 3V3 / 5V are not used: make them passive so ERC does not ask for a
    # power source on a deliberately unconnected pin.
    mcu = re.sub(r"\(pin power_out line(\s*\(at 12\.7 -2\.54 180\))",
                 r"(pin passive line\1", mcu)
    mcu = re.sub(r"\(pin power_in line(\s*\(at 12\.7 -7\.62 180\))",
                 r"(pin passive line\1", mcu)

    body = ('(kicad_symbol_lib\n'
            '\t(version 20251024)\n'
            '\t(generator "eeschema")\n'
            '\t(generator_version "10.0")\n')
    for s in (keysw, mcu):
        body += "\t" + s.replace("\n", "\n\t").rstrip() + "\n"
    body += ")\n"
    open(LIB, "w").write(body)
    print("wrote", LIB)


# ---------------------------------------------------------------- footprint
def pad(kind, shape, at, size, drill=None, layers=None, extra=""):
    p = ['\t\t(pad "%s" %s %s' % (kind, shape[0], shape[1])]
    p.append('\t\t\t(at %s %s)' % (num(at[0]), num(at[1])))
    p.append('\t\t\t(size %s %s)' % (num(size[0]), num(size[1])))
    if drill is not None:
        p.append('\t\t\t(drill %s)' % num(drill))
    if layers:
        p.append('\t\t\t(layers %s)' % " ".join('"%s"' % l for l in layers))
    if extra:
        p.append(extra)
    p.append('\t\t\t(uuid "%s")' % U())
    p.append('\t\t)')
    return "\n".join(p)


def line(x1, y1, x2, y2, layer, w=0.15):
    return ('\t\t(fp_line\n'
            '\t\t\t(start %s %s)\n\t\t\t(end %s %s)\n'
            '\t\t\t(stroke (width %s) (type solid))\n'
            '\t\t\t(layer "%s")\n'
            '\t\t\t(uuid "%s")\n\t\t)'
            % (num(x1), num(y1), num(x2), num(y2), num(w), layer, U()))


def text(kind, value, at, layer, size=1.0, mirror=False, hide=False):
    body = ('\t\t(fp_text %s "%s"\n\t\t\t(at %s %s 0)\n\t\t\t(layer "%s")%s\n'
            '\t\t\t(effects\n\t\t\t\t(font (size %s %s) (thickness 0.15))'
            '%s\n\t\t\t)\n\t\t\t(uuid "%s")\n\t\t)'
            % (kind, value, num(at[0]), num(at[1]), layer,
               "\n\t\t\t(hide yes)" if hide else "",
               num(size), num(size),
               "\n\t\t\t\t(justify mirror)" if mirror else "", U()))
    return body


# ---------------------------------------------------------------- copper clip
# The socket pads sit close to the 3 mm switch-pin clearance holes; their
# corners would fall inside the drill (DRC hole_clearance, and the drill cuts a
# copper sliver).  KiCad has no boolean edit for pads, so the generator emits
# those pads as *custom polygon* pads: the roundrect minus every hole disc grown
# by the hole-clearance rule.  Same pad number/net/layers/paste, only the copper
# that fell into the hole is gone.
CLIP_CLEARANCE = 0.25  # board setup: hole clearance
CLIP_MARGIN = 0.01     # covers polygon tessellation error
CLIP_QUAD = 48         # circle segments per quadrant

SOCKET_PAD = 2.6
SOCKET_RRATIO = 0.2

# (x, y, drill) of the non-plated holes of the reversible PG1350 pattern:
#   central 3.43 boss, +/-5.5 side pegs, pin clearance holes for both mirrored
#   switch orientations, and the 0.99 locating pegs.
HOLES = [
    (0, 0, 3.429),
    (0, 5.95, 3),
    (-5, 3.75, 3),
    (5, 3.75, 3),
    (-5.5, 0, 1.7018),
    (5.5, 0, 1.7018),
    (-5.22, -4.2, 0.9906),
    (5.22, -4.2, 0.9906),
]


def clip_roundrect(at, size, rratio, holes=HOLES,
                   clearance=CLIP_CLEARANCE + CLIP_MARGIN):
    """rounded-rect centred on `at` minus every hole disc, or None if clean."""
    try:
        from shapely.geometry import Point, box
        from shapely.ops import unary_union
    except ImportError:
        return None
    r = min(rratio * size, size / 2)
    poly = (box(at[0] - size / 2, at[1] - size / 2, at[0] + size / 2, at[1] + size / 2)
            .buffer(-r, join_style=2).buffer(r, join_style=1, quad_segs=CLIP_QUAD))
    discs = [Point(hx, hy).buffer(d / 2 + clearance, quad_segs=CLIP_QUAD)
             for hx, hy, d in holes]
    clash = unary_union([d for d in discs if poly.intersects(d)])
    if clash.is_empty:
        return None
    got = poly.difference(clash)
    if got.is_empty or got.geom_type != "Polygon":
        return None
    return [(x - at[0], y - at[1]) for x, y in got.exterior.coords]


def custom_pad(kind, at, layers, poly):
    """custom polygon pad; `poly` is in pad-local coordinates"""
    pts = "\n".join("\t\t\t\t\t\t(xy %s %s)" % (num(x), num(y)) for x, y in poly)
    p = ['\t\t(pad "%s" smd custom' % kind,
         '\t\t\t(at %s %s)' % (num(at[0]), num(at[1])),
         '\t\t\t(size 0.2 0.2)',
         '\t\t\t(layers %s)' % " ".join('"%s"' % l for l in layers),
         '\t\t\t(options\n\t\t\t\t(clearance outline)\n\t\t\t\t(anchor rect)\n\t\t\t)',
         '\t\t\t(primitives\n\t\t\t\t(gr_poly\n\t\t\t\t\t(pts\n%s\n\t\t\t\t\t)\n'
         '\t\t\t\t\t(width 0)\n\t\t\t\t\t(fill yes)\n\t\t\t\t)\n\t\t\t)' % pts,
         '\t\t\t(uuid "%s")' % U(),
         '\t\t)']
    return "\n".join(p)


def make_hotswap_fp():
    pads = [pad("", ("np_thru_hole", "circle"), (hx, hy), (d, d), d, ["*.Cu"])
            for hx, hy, d in HOLES]
    # socket contacts: solder a socket on the B side, or on the F side when
    # the board is flipped for the other hand.  Same pad number -> same net.
    for pn, bx, by, fx, fy in (("1", 3.275, 5.95, -3.275, 5.95),
                               ("2", -8.275, 3.75, 8.275, 3.75)):
        for at, layers in (((bx, by), ["B.Cu", "B.Paste", "B.Mask"]),
                           ((fx, fy), ["F.Cu", "F.Paste", "F.Mask"])):
            poly = clip_roundrect(at, SOCKET_PAD, SOCKET_RRATIO)
            if poly:
                pads.append(custom_pad(pn, at, layers, poly))
            else:
                pads.append(pad(pn, ("smd", "roundrect"), at,
                                (SOCKET_PAD, SOCKET_PAD), None, layers,
                                "(roundrect_rratio %s)" % num(SOCKET_RRATIO)))

    # silkscreen: switch body corners on the front, socket outline on the back
    fc = []
    for a, b in (((-7, -6), (-7, -7)), ((-7, 7), (-7, 6)), ((-7, 7), (-6, 7)),
                 ((-6, -7), (-7, -7)), ((6, 7), (7, 7)), ((7, -7), (6, -7)),
                 ((7, 7), (7, 6)), ((7, -7), (7, -6))):
        fc.append(line(a[0], a[1], b[0], b[1], "F.SilkS"))
    bc = []
    for a, b in (((-7, 5.6), (-7, 6.2)), ((1.5, 3.7), (-1, 3.7)),
                 ((-1.5, 8.2), (-2, 7.7)), ((-2, 6.7), (-2, 7.7)),
                 ((-7, 6.2), (-2.5, 6.2)), ((2, 4.2), (1.5, 3.7)),
                 ((2, 7.7), (1.5, 8.2)), ((1.5, 8.2), (-1.5, 8.2)),
                 ((-2.5, 2.2), (-2.5, 1.5)), ((-2.5, 1.5), (-7, 1.5)),
                 ((-7, 1.5), (-7, 2))):
        bc.append(line(a[0], a[1], b[0], b[1], "B.SilkS"))
    fab = []
    for a, b in (((-7.5, -7.5), (7.5, -7.5)), ((7.5, -7.5), (7.5, 7.5)),
                 ((7.5, 7.5), (-7.5, 7.5)), ((-7.5, 7.5), (-7.5, -7.5))):
        fab.append(line(a[0], a[1], b[0], b[1], "F.Fab", 0.15))
    crt = []
    for a, b in (((-8.5, -8.5), (8.5, -8.5)), ((8.5, -8.5), (8.5, 8.5)),
                 ((8.5, 8.5), (-8.5, 8.5)), ((-8.5, 8.5), (-8.5, -8.5))):
        crt.append(line(a[0], a[1], b[0], b[1], "F.CrtYd", 0.05))

    ref = ('\t\t(property "Reference" "REF**"\n'
           '\t\t\t(at 0 -9.4 0)\n\t\t\t(layer "F.SilkS")\n'
           '\t\t\t(uuid "%s")\n\t\t\t(effects\n\t\t\t\t(font (size 1 1) (thickness 0.15))\n\t\t\t)\n\t\t)'
           % U())
    val = ('\t\t(property "Value" "%s"\n'
           '\t\t\t(at 0 9.4 0)\n\t\t\t(layer "F.Fab")\n\t\t\t(hide yes)\n'
           '\t\t\t(uuid "%s")\n\t\t\t(effects\n\t\t\t\t(font (size 1 1) (thickness 0.15))\n\t\t\t)\n\t\t)'
           % (HOTSWAP, U()))

    out = ('(footprint "%s"\n'
           '\t(layer "F.Cu")\n\t(version 20240108)\n\t(generator "pcbnew")\n'
           '\t(generator_version "9.0")\n'
           '\t(descr "Reversible Kailh low-profile (Choc PG1350 / MX low profile) '
           'hot-swap socket: switch body on one side, socket pads on both sides. '
           'Flip the PCB to build the other hand.")\n'
           '\t(tags "kailh,choc,pg1350,hotswap,reversible,low-profile")\n'
           '\t(attr through_hole)\n'
           '\t(duplicate_pad_numbers_are_jumpers no)\n'
           '%s\n%s\n%s\n%s\n%s\n%s\n%s\n'
           '\t(embedded_fonts no)\n)\n'
           % (HOTSWAP, ref, val, "\n".join(fc), "\n".join(bc),
              "\n".join(fab), "\n".join(crt), "\n".join(pads)))
    path = os.path.join(FPDIR, HOTSWAP + ".kicad_mod")
    open(path, "w").write(out)
    print("wrote", path)


DIODE = "D_1N4148W_SMD"


def make_diode_fp():
    """1N4148W in SOD-123 (also accepts a 1206 part) with hand-solder pads.

    Pads exist on BOTH copper sides at the same position, so the same board
    can be flipped for the other hand and the diode soldered on the face that
    ends up underneath.  Pad 1 = cathode (band), pad 2 = anode.
    """
    pads = []
    # Plated through pads: both copper sides are connected by the plated
    # barrel, so the diode can be soldered on either face without extra vias.
    # The 0.4 mm hole sits under the diode terminal; hand-solder it, or use a
    # stencil with the paste apertures (both sides have paste).
    for pn, x in (("1", -1.55), ("2", 1.55)):
        pads.append(pad(pn, ("thru_hole", "roundrect"), (x, 0), (1.3, 1.75),
                        0.4, ["*.Cu", "*.Mask", "F.Paste", "B.Paste"],
                        "(roundrect_rratio 0.192308)"))
    silk = []
    for layer in ("F.SilkS", "B.SilkS"):
        # body outline - kept clear of the pad mask openings
        silk.append(line(-2.4, -1.15, 2.4, -1.15, layer, 0.12))
        silk.append(line(-2.4, 1.15, 2.4, 1.15, layer, 0.12))
        silk.append(line(-2.4, -1.15, -2.4, 1.15, layer, 0.12))
        silk.append(line(2.4, -1.15, 2.4, 1.15, layer, 0.12))
        # cathode band, in the gap between the two pads
        silk.append(line(-0.55, -1.15, -0.55, 1.15, layer, 0.25))
    fab = []
    for l in ("F.Fab",):
        for a, b, c, d in ((-1.6, -0.8, -1.6, 0.8), (-1.6, 0.8, 1.6, 0.8),
                           (1.6, 0.8, 1.6, -0.8), (1.6, -0.8, -1.6, -0.8)):
            fab.append(line(a, b, c, d, l, 0.1))
    crt = []
    for l in ("F.CrtYd", "B.CrtYd"):
        for a, b, c, d in ((-2.5, -1.3, 2.5, -1.3), (2.5, -1.3, 2.5, 1.3),
                           (2.5, 1.3, -2.5, 1.3), (-2.5, 1.3, -2.5, -1.3)):
            crt.append(line(a, b, c, d, l, 0.05))
    ref = ('\t\t(property "Reference" "REF**"\n'
           '\t\t\t(at 0 -2.3 0)\n\t\t\t(layer "F.SilkS")\n'
           '\t\t\t(uuid "%s")\n\t\t\t(effects\n\t\t\t\t(font (size 0.8 0.8) (thickness 0.12))\n\t\t\t)\n\t\t)'
           % U())
    val = ('\t\t(property "Value" "1N4148W"\n'
           '\t\t\t(at 0 2.3 0)\n\t\t\t(layer "F.Fab")\n\t\t\t(hide yes)\n'
           '\t\t\t(uuid "%s")\n\t\t\t(effects\n\t\t\t\t(font (size 0.8 0.8) (thickness 0.12))\n\t\t\t)\n\t\t)'
           % U())
    out = ('(footprint "%s"\n'
           '\t(layer "F.Cu")\n\t(version 20240108)\n\t(generator "pcbnew")\n'
           '\t(generator_version "9.0")\n'
           '\t(descr "1N4148W small-signal diode, SOD-123 package (1206 pads). '
           'Reversible: pads on both sides, solder on the face that ends up '
           'underneath.")\n'
           '\t(tags "diode,1N4148W,SOD-123,1206,reversible")\n'
           '\t(attr smd)\n\t(duplicate_pad_numbers_are_jumpers no)\n'
           '%s\n%s\n%s\n%s\n%s\n%s\n'
           '\t(embedded_fonts no)\n)\n'
           % (DIODE, ref, val, "\n".join(silk), "\n".join(fab),
              "\n".join(crt), "\n".join(pads)))
    path = os.path.join(FPDIR, DIODE + ".kicad_mod")
    open(path, "w").write(out)
    print("wrote", path)


if __name__ == "__main__":
    make_symlib()
    make_hotswap_fp()
    make_diode_fp()
