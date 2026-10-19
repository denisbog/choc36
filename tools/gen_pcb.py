#!/usr/bin/env python3
"""Generate keyboard_pcb.kicad_pcb — placement blueprint of ONE reversible half.

* outline and mounting holes are taken from the ORIGINAL board
  (start_source/keyboard_pcb.kicad_pcb)
* the 18 keys keep the original positions/rotations
* A side (F.Cu)  : switch bodies only
* B side (B.Cu)  : hot-swap sockets (both-side pads live in the key footprint)
                   + one 1N4148W SMD per key
* controller U1 and the power parts are THT, so the board can be flipped and
  populated from the other face for the right hand.  U1 stays on the top face
  in both builds: plug the module into the 2x7 headers from the up side.
* NO tracks and NO zones are generated: position/route in KiCad.

Nets are the same names as in keyboard_pcb.kicad_sch
(export: kicad-cli sch export netlist ...), so "Update PCB from Schematic"
keeps working.

Run:  python3 tools/gen_pcb.py
"""
import os
import sys

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
PRJ = os.path.dirname(HERE)
BASE = os.path.join(PRJ, "start_source", "keyboard_pcb.kicad_pcb")
OUT = os.path.join(PRJ, "keyboard_pcb.kicad_pcb")
LIBDIR = os.path.join(PRJ, "keyboard_parts.pretty")
STOCK = "/usr/share/kicad/footprints"

HOTSWAP = "Kailh_Hot_Swap_Socket_Low_Profile_MX_Switch_1350"

# 4-layer board with In1.Cu / In2.Cu as GND planes and a copper keepout under
# the module antenna (the antenna is at the LEFT end of U1, USB is on the right).
GROUND_PLANES = True
ANTENNA_KEEPOUT = (176.0, 68.0, 187.0, 92.0)   # x1, y1, x2, y2
STACKUP_4L = """\t\t(stackup
\t\t\t(layer "F.SilkS"
\t\t\t\t(type "Top Silk Screen")
\t\t\t)
\t\t\t(layer "F.Paste"
\t\t\t\t(type "Top Solder Paste")
\t\t\t)
\t\t\t(layer "F.Mask"
\t\t\t\t(type "Top Solder Mask")
\t\t\t\t(thickness 0.01)
\t\t\t)
\t\t\t(layer "F.Cu"
\t\t\t\t(type "copper")
\t\t\t\t(thickness 0.035)
\t\t\t)
\t\t\t(layer "dielectric 1"
\t\t\t\t(type "prepreg")
\t\t\t\t(thickness 0.2)
\t\t\t\t(material "FR4")
\t\t\t\t(epsilon_r 4.5)
\t\t\t\t(loss_tangent 0.02)
\t\t\t)
\t\t\t(layer "In1.Cu"
\t\t\t\t(type "copper")
\t\t\t\t(thickness 0.035)
\t\t\t)
\t\t\t(layer "dielectric 2"
\t\t\t\t(type "core")
\t\t\t\t(thickness 1.065)
\t\t\t\t(material "FR4")
\t\t\t\t(epsilon_r 4.5)
\t\t\t\t(loss_tangent 0.02)
\t\t\t)
\t\t\t(layer "In2.Cu"
\t\t\t\t(type "copper")
\t\t\t\t(thickness 0.035)
\t\t\t)
\t\t\t(layer "dielectric 3"
\t\t\t\t(type "prepreg")
\t\t\t\t(thickness 0.2)
\t\t\t\t(material "FR4")
\t\t\t\t(epsilon_r 4.5)
\t\t\t\t(loss_tangent 0.02)
\t\t\t)
\t\t\t(layer "B.Cu"
\t\t\t\t(type "copper")
\t\t\t\t(thickness 0.035)
\t\t\t)
\t\t\t(layer "B.Mask"
\t\t\t\t(type "Bottom Solder Mask")
\t\t\t\t(thickness 0.01)
\t\t\t)
\t\t\t(layer "B.Paste"
\t\t\t\t(type "Bottom Solder Paste")
\t\t\t)
\t\t\t(layer "B.SilkS"
\t\t\t\t(type "Bottom Silk Screen")
\t\t\t)
\t\t\t(copper_finish "None")
\t\t\t(dielectric_constraints no)
\t\t)"""

# ref: (x, y, rotation, matrix column, matrix row)  -- original coordinates
KEYS = {
    "K01": (92, 70, 0, 0, 0), "K02": (110, 58, 0, 1, 0),
    "K03": (128, 53, 0, 2, 0), "K04": (146, 58, 0, 3, 0),
    "K05": (164, 60, 0, 4, 0),
    "K11": (92, 87, 0, 0, 1), "K12": (110, 75, 0, 1, 1),
    "K13": (128, 70, 0, 2, 1), "K14": (146, 75, 0, 3, 1),
    "K15": (164, 77, 0, 4, 1),
    "K21": (92, 104, 0, 0, 2), "K22": (110, 92, 0, 1, 2),
    "K23": (128, 87, 0, 2, 2), "K24": (146, 92, 0, 3, 2),
    "K25": (164, 94, 0, 4, 2),
    "K30": (141, 113, 5, 2, 3), "K31": (163, 114, -10, 3, 3),
    "K32": (184, 121, -25, 4, 3),
}

# original mounting holes (the source file had duplicated references)
HOLES = [(119.4, 61.0), (174.5, 67.0), (83.0, 78.5), (83.0, 95.5),
         (101.0, 84.5), (103.2, 107.6), (176.8, 107.6)]
# the original hole at (101, 78.5) sits exactly on a hot-swap pad now and was
# moved 6 mm down

# diode body position; user can move these before routing.
# All diodes sit on the B side, just "above" their key (toward the previous
# row), which is the only band that stays clear of the socket pads.
DIODE_DY = -7.8

U1_AT = (191.0, 80.0, 0)
J1_AT = (193.0, 108.0, 0)        # JST-PH battery connector
SW1_AT = (188.0, 99.0, 0)        # slide switch
J2_AT = (193.0, 52.0, 0)         # BAT_PADS (wire to module B+/B-)

mm = pcbnew.FromMM


def V(x, y):
    return pcbnew.VECTOR2I(int(round(mm(x))), int(round(mm(y))))


def P(v):
    return (pcbnew.ToMM(v.x), pcbnew.ToMM(v.y))


def net_name(n):
    return n if n == "GND" else "/" + n


# ------------------------------------------------------------------ base
board = pcbnew.LoadBoard(BASE)
if board is None:
    sys.exit("cannot load %s" % BASE)
if GROUND_PLANES:
    board.SetCopperLayerCount(4)

_keep = []                       # pcbnew SWIG needs the removed objects alive
_fps = list(board.GetFootprints())
_keep.extend(_fps)
for fp in _fps:
    board.Remove(fp)
_trs = list(board.GetTracks())
_keep.extend(_trs)
for t in _trs:
    board.Remove(t)
_zns = list(board.Zones())
_keep.extend(_zns)
for z in _zns:
    board.Remove(z)

# keep only the outline
_draws = list(board.GetDrawings())
_keep.extend(_draws)
for d in _draws:
    if d.GetLayer() != pcbnew.Edge_Cuts:
        board.Remove(d)

# the source outline has a detached 0.8 mm stub on the left edge -> remove
# every edge segment whose two ends are not shared with any other edge
_edges = [d for d in board.GetDrawings() if d.GetLayer() == pcbnew.Edge_Cuts]
_ends = {}
for d in _edges:
    for p in (d.GetStart(), d.GetEnd()):
        k = (p.x, p.y)
        _ends[k] = _ends.get(k, 0) + 1
for d in _edges:
    if (_ends[(d.GetStart().x, d.GetStart().y)] == 1
            and _ends[(d.GetEnd().x, d.GetEnd().y)] == 1):
        board.Remove(d)
# ------------------------------------------------------------------ nets
netobj = {}
for n in ["COL0", "COL1", "COL2", "COL3", "COL4",
          "ROW0", "ROW1", "ROW2", "ROW3",
          "BAT_P", "BAT_SW", "GND"]:
    ni = pcbnew.NETINFO_ITEM(board, net_name(n))
    board.Add(ni)
    netobj[net_name(n)] = ni
for ref in KEYS:
    n = net_name("Net-(%s-A)" % ("D" + ref[1:]))
    ni = pcbnew.NETINFO_ITEM(board, n)
    board.Add(ni)
    netobj[n] = ni


# ------------------------------------------------------------------ footprints
def load_fp(lib, name):
    d = LIBDIR if lib == "keyboard_parts" else os.path.join(STOCK, lib + ".pretty")
    fp = pcbnew.FootprintLoad(d, name)
    if fp is None:
        sys.exit("missing footprint %s:%s" % (lib, name))
    return fp


def place(lib, name, ref, value, x, y, rot, back=False, pads=()):
    """Place a footprint.

    back=False: normal placement on the top (A) side.
    back=True : mirrored x and moved to the bottom (B) side, so the part is
                accessible from the B side for the left build.
    pads: iterable of (pad number, net name or None)
    """
    fp = load_fp(lib, name)
    fp.SetReference(ref)
    fp.SetValue(value)
    fp.SetPosition(V(x, y))
    fp.SetOrientationDegrees(180 - rot if back else rot)
    board.Add(fp)
    if back:
        fp.Flip(fp.GetPosition(), False)
    fp.SetPosition(V(x, y))
    for pn, net in pads:
        for p in fp.Pads():
            if p.GetNumber() == str(pn):
                if net:
                    p.SetNet(netobj[net])
                else:
                    p.SetNetCode(0)
    for p in fp.Pads():
        if not p.GetNumber():
            p.SetNetCode(0)
    return fp


def diode_at(ref):
    x, y, rot = KEYS[ref][:3]
    return (x - 3.81, y + DIODE_DY), 0


# keys: switch body on A, socket pads on both sides (same footprint)
for ref, (x, y, rot, col, row) in KEYS.items():
    d = "D" + ref[1:]
    place("keyboard_parts", HOTSWAP, ref, "KEYSW", x, y, rot, back=False,
          pads=[(1, net_name("Net-(%s-A)" % d)),
                (2, net_name("COL%d" % col))])

# diodes on B, anode -> switch, cathode -> row
for ref in KEYS:
    d = "D" + ref[1:]
    (dx, dy), drot = diode_at(ref)
    place("keyboard_parts", "D_1N4148W_SMD", d, "1N4148W",
          dx, dy, drot, back=True,
          pads=[(1, net_name("ROW%d" % KEYS[ref][4])),
                (2, net_name("Net-(%s-A)" % d))])

# controller on the TOP (A) side: 2x7 plated through holes, the module can be
# plugged in from the up side for both halves
upads = [(i, net_name("COL%d" % (i - 1))) for i in range(1, 6)]
upads += [(i, net_name("ROW%d" % (i - 8))) for i in range(8, 12)]
upads += [(13, "GND")]
place("keyboard_parts", "MINI_nRF52840", "U1", "MINI nRF52840",
      U1_AT[0], U1_AT[1], U1_AT[2], back=False, pads=upads)

# power parts on the B side
place("Connector_JST", "JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical", "J1",
      "BATTERY", J1_AT[0], J1_AT[1], J1_AT[2], back=True,
      pads=[(1, net_name("BAT_P")), (2, "GND")])
place("Button_Switch_THT", "SW_Slide_SPDT_Straight_CK_OS102011MS2Q", "SW1",
      "POWER", SW1_AT[0], SW1_AT[1], SW1_AT[2], back=True,
      pads=[(1, net_name("BAT_SW")), (2, net_name("BAT_P")), (3, None)])
place("keyboard_parts", "BAT_PADS", "J2", "BAT_PADS",
      J2_AT[0], J2_AT[1], J2_AT[2], back=True,
      pads=[(1, net_name("BAT_SW")), (2, "GND")])

# mounting holes (NPTH, usable from both sides)
for i, (hx, hy) in enumerate(HOLES):
    fp = place("keyboard_parts", "MountingHole_2.2mm_M2-8mm", "H%d" % (i + 1),
               "MountingHole", hx, hy, 0)
    fp.Reference().SetVisible(False)
    fp.Value().SetVisible(False)

# ------------------------------------------------------------------ silk
def pcb_text(txt, x, y, size, layer):
    t = pcbnew.PCB_TEXT(board)
    t.SetText(txt)
    t.SetLayer(layer)
    t.SetPosition(V(x, y))
    t.SetTextSize(pcbnew.VECTOR2I(mm(size), mm(size)))
    t.SetTextThickness(mm(0.15 * size))
    if layer == pcbnew.B_SilkS:
        t.SetMirrored(True)
    board.Add(t)


pcb_text("A SIDE: switches + controller U1", 100.0, 47.0, 1.8, pcbnew.F_SilkS)
pcb_text("B SIDE: hot-swap sockets, diodes, battery, power switch", 100.0, 50.5, 1.5,
         pcbnew.B_SilkS)
pcb_text("REVERSIBLE HALF - flip the PCB for the right hand", 100.0, 54.0, 1.3,
         pcbnew.F_SilkS)
pcb_text("U1: MINI nRF52840 - plated 2x7 holes, plug from the up side", 172.0, 93.0, 1.0,
         pcbnew.B_SilkS)
pcb_text("J2.1 -> U1 B+   J2.2 -> U1 B-", 168.0, 97.0, 0.9, pcbnew.B_SilkS)
pcb_text("J1: 1S LiPo JST-PH   SW1: power", 170.0, 114.0, 0.9,
         pcbnew.B_SilkS)

# ------------------------------------------------------------------ title
tb = board.GetTitleBlock()
tb.SetTitle("Split ergonomic Choc keyboard - reversible half")
tb.SetRevision("rev3.0")
tb.SetComment(0, "MINI nRF52840, BLE split, no cable between halves")
tb.SetComment(1, "18 keys, 4x5 matrix, hot-swap sockets + 1N4148W SMD on B side")
tb.SetComment(2, "Outline and key positions from the original start_source board")

# ------------------------------------------------------------------ ground planes
if GROUND_PLANES:
    bb = board.GetBoardEdgesBoundingBox()
    x0 = pcbnew.ToMM(bb.GetLeft()) + 0.5
    x1 = pcbnew.ToMM(bb.GetRight()) - 0.5
    y0 = pcbnew.ToMM(bb.GetTop()) + 0.5
    y1 = pcbnew.ToMM(bb.GetBottom()) - 0.5
    gnd = netobj["GND"]
    for layer in (pcbnew.In1_Cu, pcbnew.In2_Cu):
        z = pcbnew.ZONE(board)
        z.SetLayer(layer)
        z.SetNet(gnd)
        z.SetLocalClearance(mm(0.25))
        z.SetMinThickness(mm(0.25))
        z.SetPadConnection(pcbnew.ZONE_CONNECTION_THERMAL)
        o = z.Outline()
        o.NewOutline()
        for px, py in ((x0, y0), (x1, y0), (x1, y1), (x0, y1)):
            o.Append(mm(px), mm(py))
        board.Add(z)
    # no copper pour under the module antenna (tracks/pads still allowed)
    ko = pcbnew.ZONE(board)
    ko.SetIsRuleArea(True)
    ko.SetDoNotAllowZoneFills(True)
    ko.SetDoNotAllowTracks(False)
    ko.SetDoNotAllowVias(False)
    ko.SetDoNotAllowPads(False)
    ls = pcbnew.LSET()
    for l in (pcbnew.F_Cu, pcbnew.In1_Cu, pcbnew.In2_Cu, pcbnew.B_Cu):
        ls.AddLayer(l)
    ko.SetLayerSet(ls)
    o = ko.Outline()
    o.NewOutline()
    ax0, ay0, ax1, ay1 = ANTENNA_KEEPOUT
    for px, py in ((ax0, ay0), (ax1, ay0), (ax1, ay1), (ax0, ay1)):
        o.Append(mm(px), mm(py))
    board.Add(ko)
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    print("filled GND zones on In1.Cu / In2.Cu, antenna keepout",
          ANTENNA_KEEPOUT)

board.BuildConnectivity()
pcbnew.SaveBoard(OUT, board)
print("saved", OUT, len(board.GetFootprints()), "footprints",
      len(board.GetTracks()), "tracks/vias")

# pcbnew.SaveBoard() rewrites the project file from the base board settings;
# put the intended rules back and demote the violations that are intrinsic to
# the reversible hot-swap footprint (see docs/README.md §8).
import json
import re

if GROUND_PLANES:
    # pcbnew does not rebuild the physical stackup when the layer count
    # changes, so write the 4-layer 1.6 mm stackup explicitly.
    txt = open(OUT).read()
    txt = re.sub(r"\t\t\(stackup\n.*?\n\t\t\)", STACKUP_4L, txt,
                 count=1, flags=re.S)
    open(OUT, "w").write(txt)

pro = os.path.join(PRJ, "keyboard_pcb.kicad_pro")
d = json.load(open(pro))
ds = d["board"]["design_settings"]
ds["rules"]["min_clearance"] = 0.15
ds["rules"]["min_track_width"] = 0.2
for c in d["net_settings"]["classes"]:
    if c.get("name") == "Default":
        c["clearance"] = 0.15
        c["track_width"] = 0.2
for k in ("hole_clearance", "solder_mask_bridge", "courtyards_overlap",
          "pth_inside_courtyard", "npth_inside_courtyard"):
    ds["rule_severities"][k] = "warning"
json.dump(d, open(pro, "w"), indent=2)
print("updated", pro)
