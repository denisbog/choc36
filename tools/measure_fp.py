#!/usr/bin/env python3
"""Print real geometry of footprints on a board (or of a .kicad_mod file).

usage:
  python3 tools/measure_fp.py keyboard_pcb.kicad_pcb            # all footprints
  python3 tools/measure_fp.py keyboard_pcb.kicad_pcb U1         # one ref
  python3 tools/measure_fp.py keyboard_parts.pretty/MINI_nRF52840.kicad_mod
"""
import sys
import pcbnew


def extents(items):
    xs, ys = [], []
    for it in items:
        bb = it.GetBoundingBox() if hasattr(it, "GetBoundingBox") else None
        if bb is None:
            continue
        xs += [bb.GetLeft(), bb.GetRight()]
        ys += [bb.GetTop(), bb.GetBottom()]
    if not xs:
        return None
    return (min(xs), min(ys), max(xs), max(ys))


def mm(v):
    return pcbnew.ToMM(v)


def report(fp):
    name = str(fp.GetReference()) + "  " + str(fp.GetFPID().GetLibItemName())
    pos = fp.GetPosition()
    print(f"\n== {name}   at ({mm(pos.x):.3f}, {mm(pos.y):.3f}) rot {fp.GetOrientationDegrees():g}")
    print("   descr:", str(fp.GetLibDescription() or fp.GetDescription()))

    pads = list(fp.Pads())
    if pads:
        e = extents(pads)
        print(f"   pads      x {mm(e[0]):7.3f} .. {mm(e[2]):7.3f}  (span {mm(e[2]-e[0]):6.2f})")
        print(f"             y {mm(e[1]):7.3f} .. {mm(e[3]):7.3f}  (span {mm(e[3]-e[1]):6.2f})")
        # pitch detection
        xs = sorted({round(mm(p.GetPosition().x), 2) for p in pads})
        ys = sorted({round(mm(p.GetPosition().y), 2) for p in pads})
        print(f"   pad columns ({len(xs)}): {xs}")
        print(f"   pad rows    ({len(ys)}): {ys}")

    for layer, label in ((pcbnew.F_CrtYd, "courtyard"), (pcbnew.F_SilkS, "silk")):
        items = [d for d in fp.GraphicalItems() if d.GetLayer() == layer]
        e = extents(items)
        if e:
            print(f"   {label:9s} x {mm(e[0]):7.3f} .. {mm(e[2]):7.3f}  (w {mm(e[2]-e[0]):6.2f})"
                  f"   y {mm(e[1]):7.3f} .. {mm(e[3]):7.3f}  (h {mm(e[3]-e[1]):6.2f})")


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else "keyboard_pcb.kicad_pcb"
    ref = sys.argv[2] if len(sys.argv) > 2 else None
    if path.endswith(".kicad_pcb"):
        b = pcbnew.LoadBoard(path)
        for fp in b.GetFootprints():
            if ref is None or fp.GetReference() == ref:
                report(fp)
    else:
        fp = pcbnew.FootprintLoad("", path) or pcbnew.FootprintLoad(path.rsplit("/", 1)[0], path)
        report(fp)


if __name__ == "__main__":
    main()
