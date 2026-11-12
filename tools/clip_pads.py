#!/usr/bin/env python3
"""Clip SMD pads back from holes they intrude into (NPTH switch clearances etc).

KiCad has no boolean-edit tool for pads, so this rewrites each offending pad as
a *custom polygon* pad: the pad's real copper shape minus every hole circle grown
by the hole-clearance rule.  Pad number, net, layers, paste and mask are kept, so
assembly is unaffected -- only the copper that fell into the drill is removed.

The base shape is KiCad's own effective pad polygon, so any pad shape and any
footprint rotation is handled correctly.

usage:
  python3 tools/clip_pads.py keyboard_pcb.kicad_pcb                 # report
  python3 tools/clip_pads.py keyboard_pcb.kicad_pcb --apply         # write
  python3 tools/clip_pads.py keyboard_pcb.kicad_pcb --verify        # measure only
  python3 tools/clip_pads.py keyboard_parts.pretty/Kailh_*.kicad_mod --apply
  ... --clearance 0.25 --ref K14,K15
"""
import argparse
import math
import shutil
import sys
from pathlib import Path

import pcbnew

try:
    from shapely.geometry import Point, Polygon
    from shapely.ops import unary_union
except ImportError:  # pragma: no cover
    sys.exit("needs shapely:  pip install shapely")

MM = pcbnew.FromMM
TOMM = pcbnew.ToMM
MARGIN = 0.01  # extra hole clearance so tessellation error cannot bite
QUAD = 48


# --------------------------------------------------------------------------- #
def polyset_to_shapely(ps):
    """SHAPE_POLY_SET (any frame) -> shapely Polygon/MultiPolygon"""
    polys = []
    for i in range(ps.OutlineCount()):
        chain = ps.Outline(i)
        pts = [(TOMM(chain.CPoint(j).x), TOMM(chain.CPoint(j).y))
               for j in range(chain.PointCount())]
        if len(pts) >= 3:
            polys.append(Polygon(pts).buffer(0))
    if not polys:
        return None
    return unary_union(polys)


def pad_shape(pad, layer):
    ps = pcbnew.SHAPE_POLY_SET()
    pad.TransformShapeToPolygon(ps, layer, 0, MM(0.001), pcbnew.ERROR_INSIDE)
    return polyset_to_shapely(ps)


def copper_layer(pad):
    """the single copper layer an SMD pad lives on"""
    ls = pad.GetLayerSet()
    return pcbnew.F_Cu if ls.Contains(pcbnew.F_Cu) else pcbnew.B_Cu


def hole_disc(pad, clearance):
    """hole of `pad` as a shapely disc, in board coordinates"""
    r = TOMM(pad.GetDrillSize().x) / 2 + clearance
    p = pad.GetPosition()
    return Point(TOMM(p.x), TOMM(p.y)).buffer(r, quad_segs=QUAD)


def to_pad_frame(poly, pad):
    """board coords -> pad-local coords (what custom pad primitives store)"""
    a = pad.GetOrientation().AsRadians()  # KiCad draws primitives rotated by -orientation
    ca, sa = math.cos(a), math.sin(a)
    px, py = TOMM(pad.GetPosition().x), TOMM(pad.GetPosition().y)

    def tf(pts):
        return [((x - px) * ca - (y - py) * sa, (x - px) * sa + (y - py) * ca)
                for x, y in pts]

    ext = tf(list(poly.exterior.coords))
    ints = [tf(list(r.coords)) for r in poly.interiors]
    return ext, ints


def set_custom_pad(pad, layer, poly):
    ext, ints = to_pad_frame(poly, pad)
    ps = pcbnew.SHAPE_POLY_SET()
    ps.NewOutline()
    for x, y in ext:
        ps.Append(pcbnew.VECTOR2I(MM(x), MM(y)))
    for ring in ints:  # pads with a hole in the copper are legal
        ps.NewHole()
        for x, y in ring:
            ps.Append(pcbnew.VECTOR2I(MM(x), MM(y)))
    pad.SetShape(pcbnew.PAD_SHAPE_CUSTOM)
    pad.SetAnchorPadShape(layer, pcbnew.PAD_SHAPE_RECT)
    pad.SetSize(pcbnew.VECTOR2I(MM(0.2), MM(0.2)))
    pad.DeletePrimitivesList()
    pad.AddPrimitivePoly(layer, ps, 0, True)


# --------------------------------------------------------------------------- #
def process(container, clearance, refs=None, apply=False, verify=False):
    fps = container.GetFootprints() if isinstance(container, pcbnew.BOARD) else [container]
    clipped = worst = 0
    for fp in fps:
        if refs and str(fp.GetReference()) not in refs:
            continue
        pads = list(fp.Pads())
        holes = [p for p in pads
                 if p.GetAttribute() == pcbnew.PAD_ATTRIB_NPTH or p.GetDrillSize().x > 0]
        if not holes:
            continue
        for pad in pads:
            if pad.GetAttribute() != pcbnew.PAD_ATTRIB_SMD:
                continue
            layer = copper_layer(pad)
            base = pad_shape(pad, layer)
            if base is None or base.is_empty:
                continue
            discs = [hole_disc(h, clearance + MARGIN) for h in holes if h is not pad]
            clash = unary_union([d for d in discs if base.intersects(d)])
            if clash.is_empty:
                continue
            got = base.difference(clash)
            if got.is_empty or base.area - got.area < 1e-3:
                continue  # only touching the clearance boundary: already clean
            if got.is_empty or got.geom_type != "Polygon":
                print(f"  !! {fp.GetReference()} pad {pad.GetNumber()}: {got.geom_type}, skipped")
                continue
            worst = max(worst, base.area - got.area)
            if verify:
                clipped += 1
                print(f"  {str(fp.GetReference()):>4} pad {str(pad.GetNumber()):<3}"
                      f"{'F' if layer == pcbnew.F_Cu else 'B'} "
                      f"needs {base.area - got.area:5.3f} mm2 removed")
                continue
            clipped += 1
            print(f"  {str(fp.GetReference()):>4} pad {str(pad.GetNumber()):<3}"
                  f"{'F' if layer == pcbnew.F_Cu else 'B'} "
                  f"@({TOMM(pad.GetPosition().x):7.3f},{TOMM(pad.GetPosition().y):7.3f}) "
                  f"{base.area:5.2f} -> {got.area:5.2f} mm2")
            if apply:
                set_custom_pad(pad, layer, got)
    return clipped, worst


def board_clearance(board):
    ds = board.GetDesignSettings()
    for attr in ("m_HoleClearance",):
        v = getattr(ds, attr, None)
        if isinstance(v, int) and v > 0:
            return TOMM(v)
    return 0.25


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("file")
    ap.add_argument("--apply", action="store_true", help="write the file (default: report)")
    ap.add_argument("--verify", action="store_true", help="only list pads that intrude")
    ap.add_argument("--clearance", type=float, default=None,
                    help="hole clearance in mm (default: board setting, else 0.25)")
    ap.add_argument("--ref", default=None, help="comma separated footprint refs")
    args = ap.parse_args()

    path = Path(args.file)
    refs = set(args.ref.split(",")) if args.ref else None
    if path.suffix == ".kicad_pcb":
        obj = pcbnew.LoadBoard(str(path))
        clr = args.clearance if args.clearance is not None else board_clearance(obj)
    elif path.suffix == ".kicad_mod":
        obj = pcbnew.FootprintLoad(str(path.parent), path.stem)
        clr = 0.25 if args.clearance is None else args.clearance
    else:
        sys.exit("expected a .kicad_pcb or .kicad_mod file")

    print(f"{path}: hole clearance {clr:.3f} mm (+{MARGIN} mm margin)")
    n, worst = process(obj, clr, refs, args.apply, args.verify)
    if args.apply and n:
        bak = path.with_suffix(path.suffix + ".bak")
        shutil.copy2(path, bak)
        if path.suffix == ".kicad_pcb":
            pcbnew.SaveBoard(str(path), obj)
        else:
            pcbnew.FootprintSave(str(path.parent), obj)
        print(f"backup: {bak}")
    verb = "intruding" if args.verify else ("clipped" if args.apply else "would clip")
    print(f"{verb} {n} pad(s), max copper removed {worst:.3f} mm2")


if __name__ == "__main__":
    main()
