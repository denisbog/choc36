#!/usr/bin/env python3
"""Generate keyboard_pcb.kicad_pcb : two mirrored halves.

Footprints are placed first, then every track is generated from the *actual*
pad positions (so mirrored/rotated footprints are handled correctly).
Nets come from the netlist exported from keyboard_pcb.kicad_sch.
"""
import math
import os
import re
import sys

import pcbnew

HERE = os.path.dirname(os.path.abspath(__file__))
PRJ = os.path.join(HERE, "..")
BASE = "/tmp/kb_base.kicad_pcb"
NETLIST = "/tmp/kb_netlist.net"
SCH = os.path.join(PRJ, "keyboard_pcb.kicad_sch")
OUT = os.path.join(PRJ, "keyboard_pcb.kicad_pcb")
LIBDIR = os.path.join(PRJ, "keyboard_parts.pretty")
STOCK = "/usr/share/kicad/footprints"
MC = 415.6
ROUTE_MATRIX = False  # key-matrix routing generated but kept off (see docs/README.md)
ROUTE_FAN = False     # module fan + battery/USB-C area (route by hand in KiCad)

mm = pcbnew.FromMM
def V(x, y):
    return pcbnew.VECTOR2I(int(round(mm(x))), int(round(mm(y))))
def P(v):
    return (pcbnew.ToMM(v.x), pcbnew.ToMM(v.y))

# ---------------------------------------------------------------- netlist / uuids
def parse_netlist(path):
    s = open(path).read()
    out = {}
    for m in re.finditer(r'\(net\n\t\t\t\(code "\d+"\)\n\t\t\t\(name "([^"]*)"\)(.*?)\n\t\t\)\n', s, re.S):
        for n in re.finditer(r'\(node\n\t\t\t\t\(ref "([^"]*)"\)\n\t\t\t\t\(pin "([^"]*)"\)', m.group(2)):
            out[(n.group(1), n.group(2))] = m.group(1)
    return out
NET = parse_netlist(NETLIST)

def parse_symbol_uuids(path):
    s = open(path).read()
    out = {}
    for m in re.finditer(r'\n\t\(symbol\n(.*?)\n\t\)\n', s, re.S):
        u = re.search(r'\(uuid "([0-9a-f-]+)"\)', m.group(1))
        r = re.search(r'\(property "Reference" "([^"]*)"', m.group(1))
        if u and r:
            out[r.group(1)] = u.group(1)
    return out
UIDS = parse_symbol_uuids(SCH)

# ---------------------------------------------------------------- geometry data
KEYS = {
    "K01": (92, 70, 0), "K02": (110, 58, 0), "K03": (128, 53, 0), "K04": (146, 58, 0), "K05": (164, 60, 0),
    "K11": (92, 87, 0), "K12": (110, 75, 0), "K13": (128, 70, 0), "K14": (146, 75, 0), "K15": (164, 77, 0),
    "K21": (92, 104, 0), "K22": (110, 92, 0), "K23": (128, 87, 0), "K24": (146, 92, 0), "K25": (164, 94, 0),
    "K30": (141, 113, 5), "K31": (163, 114, -10), "K32": (184, 121, -25),
}
THUMB_DIODE = {"K30": (150.86, 116.81), "K31": (172.75, 115.81), "K32": (191.8, 123.81)}
HOLES = [(84.0, 72.0), (84.0, 88.0), (84.0, 104.0), (196.0, 68.0)]
U1_AT = (192.2, 82.0, 0)
SW1_AT = (191.0, 108.5, 0)
J1_AT = (181.0, 113.0, 0)
J3_AT = (186.0, 57.0, 0)
J5_AT = (197.36, 59.0, 270)

def sub_ref(ref):
    if ref[0] in ("K", "D"):
        return "%s%d%d" % (ref[0], int(ref[1]) + 6, int(ref[2:]))
    m = {"U1": "U2", "SW1": "SW2", "J1": "J2", "J3": "J4", "J5": "J6"}
    if ref in m:
        return m[ref]
    if ref.startswith("H"):
        return "H%d" % (int(ref[1:]) + 7)
    return ref

def rotl(rot, x, y):
    r = math.radians(rot)
    return (x * math.cos(r) + y * math.sin(r), -x * math.sin(r) + y * math.cos(r))

# ---------------------------------------------------------------- board + outline
base = pcbnew.LoadBoard(BASE)
if base is None:
    sys.exit("cannot load base board")
board = pcbnew.BOARD()
board.SetFileName(OUT)
OUTLINE = []
for d in base.GetDrawings():
    if d.GetLayer() != pcbnew.Edge_Cuts:
        continue
    OUTLINE.append((d.GetShape(), d.GetWidth(),
                    P(d.GetStart()), P(d.GetArcMid()), P(d.GetEnd())))

def add_outline(mirror):
    for shape, width, st, mid, en in OUTLINE:
        if mirror:
            st = (MC - st[0], st[1]); mid = (MC - mid[0], mid[1]); en = (MC - en[0], en[1])
        sh = pcbnew.PCB_SHAPE(board)
        sh.SetShape(shape)
        sh.SetLayer(pcbnew.Edge_Cuts)
        sh.SetWidth(width)
        if shape == pcbnew.SHAPE_T_ARC:
            sh.SetArcGeometry(V(*st), V(*mid), V(*en))
        else:
            sh.SetStart(V(*st)); sh.SetEnd(V(*en))
        board.Add(sh)

add_outline(False)
add_outline(True)

netobj = {}
for n in sorted(set(NET.values())):
    ni = pcbnew.NETINFO_ITEM(board, n)
    board.Add(ni)
    netobj[n] = ni

# ---------------------------------------------------------------- footprints
def load_fp(lib, name):
    d = LIBDIR if lib == "keyboard_parts" else os.path.join(STOCK, lib + ".pretty")
    return pcbnew.FootprintLoad(d, name)

def place(lib, name, ref, value, x, y, rot, hide_text=False):
    fp = load_fp(lib, name)
    fp.SetReference(ref)
    fp.SetValue(value)
    fp.SetPosition(V(x, y))
    fp.SetOrientationDegrees(rot)
    fp.SetPath(pcbnew.KIID_PATH("/" + UIDS[ref]) if ref in UIDS else pcbnew.KIID_PATH(""))
    if hide_text:
        fp.Reference().SetVisible(False)
        fp.Value().SetVisible(False)
    board.Add(fp)
    for p in fp.Pads():
        num = p.GetNumber()
        if num and (ref, num) in NET:
            p.SetNet(netobj[NET[(ref, num)]])
        else:
            p.SetNetCode(0)
    return fp

def diode_at(ref):
    """diode footprint position/rot for a key (cathode = pad1)."""
    if ref in THUMB_DIODE:
        return THUMB_DIODE[ref], 90.0
    kx, ky, _ = KEYS[ref]
    return (kx + 9.9, ky - 3.81), 270.0

for ref, (x, y, rot) in KEYS.items():
    place("keyboard_parts", "Kailh_PG1350_THT", ref, "KEYSW", x, y, rot)
    dp, drot = diode_at(ref)
    place("Diode_THT", "D_DO-35_SOD27_P7.62mm_Horizontal", "D" + ref[1:], "1N4148", *dp, rot=drot, hide_text=True)
place("keyboard_parts", "MINI_nRF52840", "U1", "MINI nRF52840", *U1_AT)
place("Button_Switch_THT", "SW_Slide_SPDT_Straight_CK_OS102011MS2Q", "SW1", "Power", *SW1_AT)
place("Connector_JST", "JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical", "J1", "Battery", *J1_AT)
place("keyboard_parts", "BAT_PADS", "J3", "BAT_PADS", *J3_AT)
place("Connector_USB", "USB_C_Receptacle_HRO_TYPE-C-31-M-12", "J5", "USB_C link", *J5_AT)
for i, (hx, hy) in enumerate(HOLES):
    place("keyboard_parts", "MountingHole_2.2mm_M2-8mm", "H%d" % (i + 1), "MountingHole", hx, hy, 0, hide_text=True)

# right half
for ref, (x, y, rot) in KEYS.items():
    place("keyboard_parts", "Kailh_PG1350_THT", sub_ref(ref), "KEYSW", MC - x, y, -rot)
    dp, drot = diode_at(ref)
    place("Diode_THT", "D_DO-35_SOD27_P7.62mm_Horizontal", sub_ref("D" + ref[1:]), "1N4148",
          MC - dp[0], dp[1], rot=drot, hide_text=True)
place("keyboard_parts", "MINI_nRF52840", "U2", "MINI nRF52840", MC - U1_AT[0], U1_AT[1], 180)
place("Button_Switch_THT", "SW_Slide_SPDT_Straight_CK_OS102011MS2Q", "SW2", "Power", MC - SW1_AT[0], SW1_AT[1], 0)
place("Connector_JST", "JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical", "J2", "Battery", 238.0, 113.0, 0)
place("keyboard_parts", "BAT_PADS", "J4", "BAT_PADS", 229.6, 57.0, 180)
place("Connector_USB", "USB_C_Receptacle_HRO_TYPE-C-31-M-12", "J6", "USB_C link", MC - J5_AT[0], J5_AT[1], 90)
for i, (hx, hy) in enumerate(HOLES):
    place("keyboard_parts", "MountingHole_2.2mm_M2-8mm", "H%d" % (i + 8), "MountingHole", MC - hx, hy, 0, hide_text=True)

# ---------------------------------------------------------------- routing helpers
def padpos(ref, num):
    fp = board.FindFootprintByReference(ref)
    for p in fp.Pads():
        if p.GetNumber() == str(num):
            return P(p.GetPosition())
    raise KeyError((ref, num))

def add_track(net, layer, width, a, b):
    if abs(a[0] - b[0]) < 1e-6 and abs(a[1] - b[1]) < 1e-6:
        return
    t = pcbnew.PCB_TRACK(board)
    t.SetStart(V(*a)); t.SetEnd(V(*b))
    t.SetWidth(mm(width))
    t.SetLayer(pcbnew.F_Cu if layer == "F" else pcbnew.B_Cu)
    t.SetNet(netobj[net])
    board.Add(t)

def poly(net, layer, width, pts):
    for a, b in zip(pts, pts[1:]):
        add_track(net, layer, width, a, b)

def add_via(net, pos, drill=0.25, size=0.5):
    v = pcbnew.PCB_VIA(board)
    v.SetPosition(V(*pos)); v.SetDrill(mm(drill)); v.SetWidth(mm(size))
    v.SetLayerPair(pcbnew.F_Cu, pcbnew.B_Cu); v.SetNet(netobj[net])
    board.Add(v)

# ---------------------------------------------------------------- matrix routing
CATH = {}
AN = {}

def matrix(side):
    pre = side
    ends = {}
    for ref, (kx, ky, rot) in KEYS.items():
        rref = ref if side == "L" else sub_ref(ref)
        kxp = kx if side == "L" else MC - kx
        dref = "D" + rref[1:]
        p1, p2 = padpos(rref, 1), padpos(rref, 2)
        an, ct = padpos(dref, 2), padpos(dref, 1)
        CATH[dref] = ct; AN[dref] = an
        col = int(ref[2]) - 1 if ref not in ("K30", "K31", "K32") else {"K30": 2, "K31": 3, "K32": 4}[ref]
        row = int(ref[1])
        if ref not in ("K30", "K31", "K32"):
            bx = (kxp + 11.1) if col < 4 else (176.6 if side == "L" else 243.0)
            poly("/%s_COL%d" % (pre, col), "F", 0.25, [p2, (p2[0], ky + 2.3), (bx, ky + 2.3)])
            poly(NET[(dref, "2")], "B", 0.25, [an, (an[0], ky + 6.5), (p1[0], ky + 6.5), p1])
    for c in range(5):
        kx = KEYS["K0%d" % (c + 1)][0]
        kxp = kx if side == "L" else MC - kx
        xb = kxp + 11.1 if c < 4 else (176.6 if side == "L" else 243.0)
        ys = sorted([KEYS["K%d%d" % (r, c + 1)][1] + 2.3 for r in range(3)])
        net = "/%s_COL%d" % (pre, c)
        poly(net, "F", 0.25, [(xb, ys[0]), (xb, ys[-1])])
        tt = [104.0, 103.4, 102.8, 102.2, 101.6][c]
        if abs(tt - ys[-1]) > 0.01:
            poly(net, "F", 0.25, [(xb, min(ys[-1], tt)), (xb, max(ys[-1], tt))])
    for r in range(3):
        net = "/%s_ROW%d" % (pre, r)
        pts = []
        for c in range(5):
            ref = "K%d%d" % (r, c + 1)
            rref = ref if side == "L" else sub_ref(ref)
            ct = CATH["D" + rref[1:]]
            ky = KEYS[ref][1]
            kxp = KEYS[ref][0] if side == "L" else MC - KEYS[ref][0]
            by = ky - 9.0                     # bus line, clear of switch leg holes
            if c == 0:
                pts += [ct, (ct[0], by)]
            else:
                step = kxp - 18 + 11.35
                pts += [(step, pts[-1][1]), (step, by), (ct[0], by), ct]
        endx = 175.35 if side == "L" else MC - 175.35
        pts.append((endx, pts[-1][1]))
        poly(net, "B", 0.25, pts)
        ends[r] = (endx, pts[-1][1])
    return ends

if ROUTE_MATRIX:
    END_L = matrix("L")
    END_R = matrix("R")
else:
    END_L = {0: (175.35, 0), 1: (175.35, 0), 2: (175.35, 0)}
    END_R = {0: (240.25, 0), 1: (240.25, 0), 2: (240.25, 0)}

# ---------------------------------------------------------------- thumbs
def thumb_paths(side):
    pre = side
    m = (lambda x: x) if side == "L" else (lambda x: MC - x)
    v = [0.25] if False else None
    # column stubs cross the trunk band on B.Cu
    for col, busx, bx2, pt, via1, via2, pad in (
            (2, 139.1, 137.0, (139.0, 97.5), (139.0, 97.5), (137.0, 114.0), "K30"),
            (3, 157.1, 156.2, (157.4, 97.5), (157.4, 97.5), (156.2, 113.5), "K31"),
            (4, 243.0 if side == "R" else 176.6, 175.6, None, None, None, "K32")):
        net = "/%s_COL%d" % (pre, col)
        rref = pad if side == "L" else sub_ref(pad)
        p2 = padpos(rref, 2)
        if side == "L":
            if col == 2:
                poly(net, "B", 0.25, [(139.0, 97.5), (137.0, 98.5), (137.0, 114.0)])
                add_via(net, (139.0, 97.5)); add_via(net, (137.0, 114.0))
                poly(net, "F", 0.25, [(137.0, 114.0), (137.0, 115.0), p2])
            elif col == 3:
                poly(net, "B", 0.25, [(157.4, 97.5), (154.5, 98.5), (154.5, 113.5)])
                add_via(net, (157.4, 97.5)); add_via(net, (154.5, 113.5))
                poly(net, "F", 0.25, [(154.5, 113.5), (154.5, 115.5), p2])
            else:
                poly(net, "B", 0.25, [(176.6, 96.0), (175.6, 97.0), (175.6, 116.5)])
                add_via(net, (176.6, 96.0)); add_via(net, (175.6, 116.5))
                poly(net, "F", 0.25, [(175.6, 116.5), (175.6, 120.0), p2])
        else:
            q = lambda x: MC - x
            if col == 2:
                poly(net, "B", 0.25, [(q(139.0), 97.5), (q(137.0), 98.5), (q(137.0), 114.0)])
                add_via(net, (q(139.0), 97.5)); add_via(net, (q(137.0), 114.0))
                poly(net, "F", 0.25, [(q(137.0), 114.0), (q(137.0), 115.0), p2])
            elif col == 3:
                poly(net, "B", 0.25, [(q(157.4), 97.5), (q(154.7), 98.5), (q(154.7), 113.5)])
                add_via(net, (q(157.4), 97.5)); add_via(net, (q(154.7), 113.5))
                poly(net, "F", 0.25, [(q(154.7), 113.5), (q(154.7), 115.5), p2])
            else:
                poly(net, "B", 0.25, [(q(176.6), 96.0), (q(175.6), 97.0), (q(175.6), 116.5)])
                add_via(net, (q(176.6), 96.0)); add_via(net, (q(175.6), 116.5))
                poly(net, "F", 0.25, [(q(175.6), 116.5), (q(175.6), 120.0), p2])
    # anode routes (F) for the thumbs
    def a(netref):
        return NET[(netref, "2")]
    for dref, pts in (
            ("D30", [(150.86, 109.19), (150.86, 107.0), (138.4, 107.0), (138.4, 117.0)]),
            ("D31", [(172.75, 108.19), (172.75, 106.0), (160.5, 106.0), (160.5, 118.81)]),
            ("D32", [(191.8, 116.19), (191.8, 113.0), (181.51, 113.0), (181.51, 126.35)])):
        rr = dref if side == "L" else sub_ref(dref)
        kref = "K" + rr[1:]
        p1 = padpos(kref, 1)
        poly(NET[(rr, "2")], "F", 0.25, [padpos(rr, 2)] + [(m(x), y) for x, y in pts] + [p1])
    # ROW3
    if side == "L":
        rr = "D30"
        poly("/L_ROW3", "B", 0.25, [padpos("D30", 1), (150.86, 118.2), (196.5, 118.2), padpos("D32", 1)])
        poly("/L_ROW3", "B", 0.25, [padpos("D31", 1), (172.75, 118.2)])
        add_via("/L_ROW3", (196.5, 118.2))
        poly("/L_ROW3", "F", 0.25, [(196.5, 118.2), (197.6, 117.0), (197.6, 96.0), (192.2, 96.0), (192.2, 89.62)])
    else:
        poly("/R_ROW3", "B", 0.25, [padpos("D90", 1), (MC - 150.86, 118.2), (MC - 196.5, 118.2), padpos("D92", 1)])
        poly("/R_ROW3", "B", 0.25, [padpos("D91", 1), (MC - 172.75, 118.2)])
        add_via("/R_ROW3", (MC - 196.5, 118.2))
        poly("/R_ROW3", "F", 0.25, [(MC - 196.5, 118.2), (MC - 200.0, 117.0), (MC - 200.0, 71.5),
                                    (MC - 192.2, 71.5), (MC - 192.2, 74.38)])

if ROUTE_MATRIX:
    thumb_paths("L")
    thumb_paths("R")

# ---------------------------------------------------------------- module fan
if not ROUTE_FAN:
    def poly(*a, **k): pass
    def add_via(*a, **k): pass
LPAD = {0: 199.82, 1: 197.28, 2: 194.74, 3: 192.20, 4: 189.66}
RPAD = {0: 215.78, 1: 218.32, 2: 220.86, 3: 223.40, 4: 225.94}
def TC(c):   return 104.5 - 0.7 * c          # trunk y
def SC(c):   return 177.0 + 0.9 * c          # strip x (left)
def HC(c):   return 67.0 + 0.9 * c           # top horizontal y (left)
def HC2(c):  return 91.0 + 0.9 * c           # top horizontal y (right)

# left: bus -> trunk(F) -> via -> strip(B) -> via -> horizontal(F) -> pad drop
for c in range(5):
    kx = KEYS["K0%d" % (c + 1)][0]
    xb = (kx + 11.1) if c < 4 else 176.6
    t, sc, h, p = TC(c), SC(c), HC(c), LPAD[c]
    poly("/L_COL%d" % c, "F", 0.25, [(xb, t), (sc, t)])
    add_via("/L_COL%d" % c, (sc, t))
    poly("/L_COL%d" % c, "B", 0.25, [(sc, t), (sc, h)])
    add_via("/L_COL%d" % c, (sc, h))
    poly("/L_COL%d" % c, "F", 0.25, [(sc, h), (p, h), (p, 74.38)])

# right: pad -> F horizontal (below module) -> via -> B strip -> via -> F trunk -> bus
for c in range(5):
    kx = KEYS["K0%d" % (c + 1)][0]
    xb = MC - ((kx + 11.1) if c < 4 else 176.6)
    t, h, p = TC(c), HC2(c), RPAD[c]
    sc = MC - SC(c)
    poly("/R_COL%d" % c, "F", 0.25, [(p, 89.62), (p, h), (sc, h)])
    add_via("/R_COL%d" % c, (sc, h))
    poly("/R_COL%d" % c, "B", 0.25, [(sc, h), (sc, t)])
    add_via("/R_COL%d" % c, (sc, t))
    poly("/R_COL%d" % c, "F", 0.25, [(sc, t), (xb, t)])

# buses reach their trunk level
for c in range(5):
    for pre in ("L", "R"):
        kx = KEYS["K0%d" % (c + 1)][0]
        xb = (kx + 11.1) if c < 4 else 176.6
        if pre == "R":
            xb = MC - xb
        ys = sorted([KEYS["K%d%d" % (r, c + 1)][1] + 2.3 for r in range(3)])
        t = TC(c)
        if abs(t - ys[-1]) > 0.01:
            poly("/%s_COL%d" % (pre, c), "F", 0.25, [(xb, min(ys[-1], t)), (xb, max(ys[-1], t))])

# rows: B.Cu to a via left of the strip, then F.Cu to the south pads from below
ROW_L = {0: (182.0, 91.5, 184.58), 1: (182.7, 93.0, 187.12), 2: (183.4, 95.0, 189.66)}
for r in range(3):
    v, yh, p = ROW_L[r]
    via = (174.0, END_L[r][1])
    poly("/L_ROW%d" % r, "B", 0.25, [END_L[r], via])
    add_via("/L_ROW%d" % r, via)
    poly("/L_ROW%d" % r, "F", 0.25, [via, (v, via[1]), (v, yh), (p, yh), (p, 89.62)])
ROW_R = {0: ((239.0, END_R[0][1]), 239.0, 70.0, 231.02),
         1: ((240.25, END_R[1][1]), 241.0, 73.19, 228.48),
         2: ((240.25, END_R[2][1]), 239.5, 72.5, 225.94)}
poly("/R_ROW0", "B", 0.25, [END_R[0], (240.25, END_R[0][1]), (239.0, END_R[0][1])])
for r in range(3):
    via, x, yh, p = ROW_R[r]
    if r == 0:
        poly("/R_ROW0", "B", 0.25, [(239.0, END_R[0][1]), via])
    elif r == 1:
        poly("/R_ROW1", "B", 0.25, [END_R[1], via])
    else:
        poly("/R_ROW2", "B", 0.25, [END_R[2], via])
    add_via("/R_ROW%d" % r, via)
    poly("/R_ROW%d" % r, "F", 0.25, [via, (x, via[1]), (x, yh), (p, yh), (p, 74.38)])

# ---------------------------------------------------------------- battery / switch / GND / UART
# left
J1p1, J1p2 = padpos("J1", 1), padpos("J1", 2)
SW1p1, SW1p2, SW1p3 = padpos("SW1", 1), padpos("SW1", 2), padpos("SW1", 3)
J3p1, J3p2 = padpos("J3", 1), padpos("J3", 2)
poly("/L_BAT_P", "F", 0.4, [J1p1, (181.0, 120.0), (195.0, 120.0), (195.0, 108.5), SW1p3])
poly(NET[("J3", "1")], "F", 0.4, [J3p1, (190.0, 110.5), (193.0, 110.5), (193.0, 108.5), SW1p2])
poly("GND_L", "F", 0.4, [J3p2, (195.08, 113.5)])
poly("GND_L", "B", 0.4, [(197.28, 89.62), (197.28, 92.5), (202.0, 92.5), (202.0, 62.55), (199.0, 62.55)])
poly("GND_L", "B", 0.4, [(199.0, 55.5), (199.0, 62.55)])
poly("GND_L", "F", 0.4, [(201.4, 55.75), (200.9, 55.75), (200.9, 55.5), (199.0, 55.5)])
poly("GND_L", "F", 0.4, [(201.4, 62.25), (200.9, 62.25), (200.9, 62.55), (199.0, 62.55)])
add_via("GND_L", (199.0, 55.5)); add_via("GND_L", (199.0, 62.55))
poly("GND_L", "B", 0.4, [(200.0, 92.5), (200.0, 118.0), J3p2])
poly("GND_L", "B", 0.4, [J3p2, (200.0, 118.0)])
add_via("GND_L", J3p2)
poly("/L_DP", "F", 0.2, [(201.4, 58.75), (195.3, 58.75)])
poly("/L_DP", "F", 0.2, [(201.4, 59.75), (195.3, 59.75)])
add_via("/L_DP", (195.3, 58.75)); add_via("/L_DP", (195.3, 59.75))
poly("/L_DP", "B", 0.25, [(195.3, 58.75), (194.7, 59.5), (194.7, 66.0), (187.12, 66.0), (187.12, 74.38)])
poly("/L_DN", "F", 0.2, [(201.4, 58.25), (197.6, 58.25)])
poly("/L_DN", "F", 0.2, [(201.4, 59.25), (197.6, 59.25)])
add_via("/L_DN", (197.6, 58.25)); add_via("/L_DN", (197.6, 59.25))
poly("/L_DN", "B", 0.25, [(197.6, 58.25), (197.6, 64.0), (184.58, 64.0), (184.58, 74.38)])

# right
J2p1, J2p2 = padpos("J2", 1), padpos("J2", 2)
SW2p1, SW2p2, SW2p3 = padpos("SW2", 1), padpos("SW2", 2), padpos("SW2", 3)
J4p1, J4p2 = padpos("J4", 1), padpos("J4", 2)
poly("/R_BAT_P", "F", 0.4, [J2p1, (MC - 181.0, 111.5), (MC - 195.0, 111.5), (MC - 195.0, 105.5), SW2p3])
poly(NET[("J4", "1")], "F", 0.4, [J4p1, (MC - 190.0, 111.0), (MC - 193.0, 111.0), (MC - 193.0, 105.5), SW2p2])

poly("GND_R", "F", 0.4, [J2p2, (MC - 185.0, 111.5), (MC - 195.0, 111.5)])
poly("GND_R", "B", 0.4, [(MC - 197.28, 92.5), (MC - 202.0, 92.5), (MC - 202.0, 62.55), (MC - 199.0, 62.55)])
poly("GND_R", "B", 0.4, [(MC - 199.0, 55.5), (MC - 199.0, 62.55)])
poly("GND_R", "F", 0.4, [(MC - 201.4, 55.75), (MC - 200.9, 55.75), (MC - 200.9, 55.5), (MC - 199.0, 55.5)])
poly("GND_R", "F", 0.4, [(MC - 201.4, 62.25), (MC - 200.9, 62.25), (MC - 200.9, 62.55), (MC - 199.0, 62.55)])
add_via("GND_R", (MC - 199.0, 55.5)); add_via("GND_R", (MC - 199.0, 62.55))
poly("GND_R", "B", 0.4, [(MC - 200.0, 92.5), (MC - 200.0, 113.5), J4p2])
add_via("GND_R", J4p2)
poly("/R_DP", "F", 0.2, [(MC - 201.4, 59.25), (MC - 195.3, 59.25)])
poly("/R_DP", "F", 0.2, [(MC - 201.4, 58.25), (MC - 195.3, 58.25)])
add_via("/R_DP", (MC - 195.3, 59.25)); add_via("/R_DP", (MC - 195.3, 58.25))
poly("/R_DP", "B", 0.25, [(MC - 195.3, 58.25), (MC - 195.3, 59.25), (MC - 195.3, 96.0),
                          (228.48, 96.0), (228.48, 89.62)])
poly("/R_DN", "F", 0.2, [(MC - 201.4, 58.75), (MC - 197.6, 58.75)])
poly("/R_DN", "F", 0.2, [(MC - 201.4, 59.75), (MC - 197.6, 59.75)])
add_via("/R_DN", (MC - 197.6, 58.75)); add_via("/R_DN", (MC - 197.6, 59.75))
poly("/R_DN", "B", 0.25, [(MC - 197.6, 58.75), (MC - 197.6, 98.0), (231.02, 98.0), (231.02, 89.62)])

# ---------------------------------------------------------------- silk + title
TB = board.GetTitleBlock()
TB.SetTitle("Split ergonomic Choc keyboard (2 halves)")
TB.SetRevision("rev2.0")
TB.SetComment(0, "MINI nRF52840 / XIAO pinout, USB-C link between halves")
for txt, x, y, size in (("LEFT", 100, 44, 2.0), ("RIGHT", MC - 100, 44, 2.0),
                        ("USB-C LINK", 205.0, 52.0, 1.0)):
    t = pcbnew.PCB_TEXT(board)
    t.SetText(txt); t.SetLayer(pcbnew.F_SilkS)
    t.SetPosition(V(x, y))
    t.SetTextSize(pcbnew.VECTOR2I(mm(size), mm(size)))
    t.SetTextThickness(mm(0.15 * size))
    board.Add(t)

board.BuildConnectivity()
pcbnew.SaveBoard(OUT, board)
print("saved", OUT, len(board.GetFootprints()), "footprints", len(board.GetTracks()), "tracks/vias")
