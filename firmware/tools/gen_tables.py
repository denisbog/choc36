#!/usr/bin/env python3
"""Generate core/src/tables.rs from the Miryoku ZMK layer data.

Miryoku publishes one canonical, machine-generated description of the layout as
a set of `MIRYOKU_ALTERNATIVES_*` macros (40 bindings per layer: 3 rows of
10 keys, left hand first, plus a row of 10 thumb positions).

usage:
  curl -LO https://raw.githubusercontent.com/manna-harbour/miryoku_zmk/master/miryoku/miryoku_babel/miryoku_layer_alternatives.h
  python3 tools/gen_tables.py miryoku_layer_alternatives.h > core/src/tables.rs
  python3 tools/gen_tables.py --nav=default miryoku_layer_alternatives.h > core/src/tables.rs

`--nav` selects Miryoku's `MIRYOKU_NAV` option: `vi` (the default here) uses the
`NAV_VI`/`MOUSE_VI`/`MEDIA_VI` macros, which move the navigation cluster one key
towards the inner index so the arrows sit where vim's `hjkl` are; `default`
(the upstream "inverted T") uses the plain macros.

Only the layers this firmware implements are emitted.  Each layer becomes two
hand tables of 3 rows x 5 columns (rows top/home/bottom, columns pinky ->
index -> inner index).  The thumb row is not part of a hand table: this
keyboard drives its three thumb keys from `keymap::THUMB_*` instead, because a
single half does not have the other half's thumbs.
"""
import re
import sys

# ---------------------------------------------------------------- HID usages
LETTERS = {c: 0x04 + i for i, c in enumerate("ABCDEFGHIJKLMNOPQRSTUVWXYZ")}
DIGITS = {"N%d" % i: 0x1E + i - 1 for i in range(1, 10)}
DIGITS["N0"] = 0x27

PLAIN = dict(LETTERS, **DIGITS)
PLAIN.update({
    "RET": 0x28, "ENTER": 0x28, "ESC": 0x29, "BSPC": 0x2A, "TAB": 0x2B,
    "SPACE": 0x2C, "MINUS": 0x2D, "EQUAL": 0x2E, "LBKT": 0x2F, "RBKT": 0x30,
    "BSLH": 0x31, "SEMI": 0x33, "SQT": 0x34, "GRAVE": 0x35, "COMMA": 0x36,
    "DOT": 0x37, "SLASH": 0x38, "CAPS": 0x39, "CAPSLOCK": 0x39,
    "F1": 0x3A, "F2": 0x3B, "F3": 0x3C, "F4": 0x3D, "F5": 0x3E, "F6": 0x3F,
    "F7": 0x40, "F8": 0x41, "F9": 0x42, "F10": 0x43, "F11": 0x44, "F12": 0x45,
    "PSCRN": 0x46, "SLCK": 0x47, "PAUSE_BREAK": 0x48, "INS": 0x49, "HOME": 0x4A,
    "PG_UP": 0x4B, "DEL": 0x4C, "END": 0x4D, "PG_DN": 0x4E, "RIGHT": 0x4F,
    "LEFT": 0x50, "DOWN": 0x51, "UP": 0x52, "K_APP": 0x65,
    # "Again"/"Undo" etc. exist on the keyboard page (0x07) and work on Linux,
    # macOS and Windows for the clipboard actions Miryoku expects.
    "K_AGAIN": 0x79, "K_UNDO": 0x7A, "K_CUT": 0x7B, "K_COPY": 0x7C,
    "K_PASTE": 0x7D, "K_MUTE": 0x7F,
    "K_MUTE": 0x7F,
})

# Consumer Control usages (usage page 0x0C).  These cannot be keyboard usages --
# a keyboard report has no place for them, so they get their own HID report.
CONSUMER = {
    "C_VOL_UP": 0x00E9, "C_VOL_DN": 0x00EA, "C_MUTE": 0x00E2,
    "C_PP": 0x00CD, "C_NEXT": 0x00B5, "C_PREV": 0x00B6, "C_STOP": 0x00B7,
}

# symbols that need an implicit shift: key -> (base key, shift)
SHIFTED = {
    "EXCL": "N1", "AT": "N2", "HASH": "N3", "DLLR": "N4", "PRCNT": "N5",
    "CARET": "N6", "AMPS": "N7", "ASTRK": "N8", "LPAR": "N9", "RPAR": "N0",
    "UNDER": "MINUS", "PLUS": "EQUAL", "LBRC": "LBKT", "RBRC": "RBKT",
    "PIPE": "BSLH", "COLON": "SEMI", "DQT": "SQT", "TILDE": "GRAVE",
    "LT": "COMMA", "GT": "DOT", "QMARK": "SLASH",
}

MODS = {
    "LCTRL": "MOD_LCTRL", "LSHFT": "MOD_LSFT", "LSFT": "MOD_LSFT",
    "LALT": "MOD_LALT", "LGUI": "MOD_LGUI", "LCMD": "MOD_LGUI",
    "RCTRL": "MOD_RCTRL", "RSHFT": "MOD_RSFT", "RSFT": "MOD_RSFT",
    "RALT": "MOD_RALT", "RGUI": "MOD_RGUI", "RCMD": "MOD_RGUI",
}

# `MIRYOKU_NAV` variants: layer name -> macro suffix.
NAV_VARIANTS = {"vi": "_VI", "default": ""}
NAV_VARIANT = "vi"

LAYERS = {
    "BASE": "Base", "NAV": "Nav", "MOUSE": "Mouse", "MEDIA": "Media",
    "NUM": "Num", "SYM": "Sym", "FUN": "Fun", "BUTTON": "Button",
}

MOUSE = {
    "U_MS_L": "MoveLeft", "U_MS_R": "MoveRight", "U_MS_U": "MoveUp",
    "U_MS_D": "MoveDown", "U_WH_L": "WheelLeft", "U_WH_R": "WheelRight",
    "U_WH_U": "WheelUp", "U_WH_D": "WheelDown",
    "U_BTN1": "Btn(1)", "U_BTN2": "Btn(2)", "U_BTN3": "Btn(3)",
}

# Miryoku's default clipboard macros (miryoku_clipboard.h): the "Again"/"Undo"
# keycodes, with the unix-style Shift+Del / Ctrl+Ins / Shift+Ins fallbacks for
# Cut / Copy / Paste.  Change this block for the MAC or WIN variants.
CLIPBOARD = {
    "U_UND": "k(0x7A)",          # Undo
    "U_RDO": "k(0x79)",          # Again / Redo
    "U_CUT": "sk(0x4C)",         # Shift+Delete
    "U_CPY": "ck(0x49)",         # Ctrl+Insert
    "U_PST": "ssk(0x49)",        # Shift+Insert
}

# (layer, row, col) -> Rust expression, applied to both hand tables after
# generation.  The bottom-outer pinky holds the Button layer; while it is down
# the innermost top-row key enters the UF2/DFU bootloader (Miryoku puts its
# bootloader key on a key that is only reachable with a layer held, for the same
# "never hit it by accident" reason).
OVERRIDES = {("BUTTON", 0, 4): "boot()"}

# Left-half-only overrides.  The Media layer (outer thumb on the base layer,
# left half only) carries the main half's output-select keys, all in the
# inner-index column: top row = USB host, home row = paired host 1, bottom
# row = paired host 2 (two-device pairing, see fw/src/ble.rs).
OVERRIDES_LEFT = {("MEDIA", 0, 4): "out_usb()", ("MEDIA", 1, 4): "pair1()", ("MEDIA", 2, 4): "pair2()"}

# Same-hand "features" keys: unreachable on a single half (they only make sense
# while the other half is present), and the layers they select are not
# implemented, so they become no-ops.
NOOP = {"U_NA", "U_NU", "U_NP", "U_NU", "U_EP_TOG", "u_out_tog", "u_caps_word"}


def usage(tok):
    """HID usage of a Miryoku key name (unshifted)."""
    tok = tok.strip()
    if tok in PLAIN:
        return PLAIN[tok]
    if tok in SHIFTED:
        return PLAIN[SHIFTED[tok]]
    raise SystemExit("unknown key name: %r" % tok)


def keycode(tok):
    tok = tok.strip()
    if tok in MODS:                      # bare modifier key (&kp LGUI)
        return "modk(%s)" % MODS[tok]
    if tok in CONSUMER:                  # volume / transport: usage page 0x0C
        return "cons(0x%04X)" % CONSUMER[tok]
    return ("sk(0x%02X)" if tok.strip() in SHIFTED else "k(0x%02X)") % usage(tok)


def bind(tok):
    """One `MIRYOKU_ALTERNATIVES_*` binding -> Rust expression."""
    tok = tok.strip()
    if tok in CLIPBOARD:
        return CLIPBOARD[tok]
    if tok in MOUSE:
        return "mse(MouseAction::%s)" % MOUSE[tok]
    if tok in NOOP:
        return "none()"
    if tok.startswith("&u_") and tok not in CLIPBOARD:
        return "none()"          # u_caps_word and friends: not implemented
    if tok.startswith(("U_RGB_", "u_bt_sel_", "u_out_")):
        return "none()"          # no RGB / no BLE profiles on this firmware
    if tok == "U_BOOT":
        return "boot()"

    m = re.fullmatch(r"&kp\s+(\S+)", tok)
    if m:
        return keycode(m.group(1))
    m = re.fullmatch(r"U_MT\s*\(\s*([A-Z]+)\s*,\s*(\S+)\s*\)", tok)
    if m:
        if m.group(1) not in MODS:
            raise SystemExit("unknown mod " + m.group(1))
        return "mt(%s, 0x%02X)" % (MODS[m.group(1)], usage(m.group(2)))
    m = re.fullmatch(r"U_LT\s*\(\s*U_([A-Z]+)\s*,\s*(\S+)\s*\)", tok)
    if m:
        if m.group(1) not in LAYERS:
            raise SystemExit("unknown layer " + m.group(1))
        return "lt(Layer::%s, 0x%02X)" % (LAYERS[m.group(1)], usage(m.group(2)))
    m = re.fullmatch(r"&u_to_U_([A-Z]+)", tok)
    if m:
        layer = LAYERS.get(m.group(1))
        return "lay(Layer::%s)" % layer if layer else "none()"
    m = re.fullmatch(r"&mo\s*\(\s*U_([A-Z]+)\s*\)", tok)
    if m:
        if m.group(1) not in LAYERS:
            raise SystemExit("unknown layer " + m.group(1))
        return "lay(Layer::%s)" % LAYERS[m.group(1)]
    raise SystemExit("unhandled binding: %r" % tok)


def split_bindings(body):
    """Split a macro body on top-level commas (U_MT(LGUI, Q) has one inside)."""
    out, cur, depth = [], "", 0
    for ch in body:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            out.append(cur)
            cur = ""
        else:
            cur += ch
    out.append(cur)
    return [re.sub(r"\\", "", t).strip() for t in out if t.strip()]


def parse(path):
    txt = open(path).read()
    out = {}
    for name, body in re.findall(
            r"^#define MIRYOKU_ALTERNATIVES_([A-Z0-9_]+)\s*\\\n(.*?)(?=\n\n|\n#define|\Z)",
            txt, re.S | re.M):
        toks = split_bindings(body)
        if len(toks) == 40:
            out[name] = toks
    return out


def main():
    global NAV_VARIANT
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    for a in sys.argv[1:]:
        if a.startswith("--nav="):
            NAV_VARIANT = a.split("=", 1)[1]
            if NAV_VARIANT not in NAV_VARIANTS:
                raise SystemExit("--nav must be one of: %s" % ", ".join(NAV_VARIANTS))
    if not args:
        raise SystemExit("usage: gen_tables.py [--nav=vi|default] <miryoku_layer_alternatives.h>")
    src = parse(args[0])
    if "BASE_COLEMAKDH" not in src:
        raise SystemExit("BASE_COLEMAKDH missing from %s" % sys.argv[1])

    print("// GENERATED by tools/gen_tables.py from Miryoku's"
          " miryoku_layer_alternatives.h -- do not edit.")
    print("//")
    print("// Miryoku is (c) Manna Harbour, https://github.com/manna-harbour/miryoku")
    print("// (layout data; see firmware/README.md for the generation command).")
    print()
    mods = sorted({m for m in MODS.values()})
    print("#[allow(unused_imports)] // the set of helpers depends on the layer data")
    print("use crate::action::{boot, ck, cons, k, lay, lt, modk, mse, mt, none, out_usb, pair1, pair2, sk, ssk,"
          " Action, MouseAction,")
    print("                   %s};" % ", ".join(mods))
    print("use crate::keymap::Layer;")
    print()
    print("/// One hand: three rows (top, home, bottom) x five columns (pinky ..")
    print("/// inner index), plus the three thumb keys outer .. inner.")
    print("#[derive(Clone, Copy)]")
    print("pub struct HandTable {")
    print("    pub keys: [[Action; 5]; 3],")
    print("    pub thumbs: [Action; 3],")
    print("}")
    print()
    suffix = NAV_VARIANTS[NAV_VARIANT]
    for layer, name in (("BASE", "BASE_COLEMAKDH"), ("NAV", "NAV" + suffix),
                        ("MOUSE", "MOUSE" + suffix), ("MEDIA", "MEDIA" + suffix),
                        ("NUM", "NUM"), ("SYM", "SYM"), ("FUN", "FUN"),
                        ("BUTTON", "BUTTON")):
        if name not in src:
            raise SystemExit("layer %s missing from the Miryoku header" % name)
        toks = src[name]
        rows = [toks[i * 10:(i + 1) * 10] for i in range(3)]
        left = [[bind(t) for t in r[0:5]] for r in rows]
        # The right hand of Miryoku is written inner index -> pinky; our tables
        # are pinky -> inner index on both hands.
        right = [[bind(t) for t in reversed(r[5:10])] for r in rows]
        for (lname, row, col), expr in OVERRIDES.items():
            if lname == layer:
                left[row][col] = expr
                right[row][col] = expr
        for (lname, row, col), expr in OVERRIDES_LEFT.items():
            if lname == layer:
                left[row][col] = expr
        # Thumb row: left hand = entries 2,3,4, right hand = entries 7,6,5
        # (Miryoku writes the right hand inner -> outer, our tables are
        # outer -> inner on both hands).
        thumbs_left = [bind(t) for t in toks[32:35]]
        thumbs_right = [bind(t) for t in reversed(toks[35:38])]
        for suffix, hand, thumbs in (("LEFT", left, thumbs_left),
                                     ("RIGHT", right, thumbs_right)):
            for (lname, row, col), expr in OVERRIDES.items():
                # A top-row override also lands on the matching thumb (that is
                # how BOOT gets onto the innermost thumb); a non-top-row
                # override must not touch the thumb row.
                if lname == layer and row == 0:
                    thumbs = [expr if i == col - 2 else t
                              for i, t in enumerate(thumbs)]
            print("pub static %s_%s: HandTable = HandTable {" % (layer, suffix))
            print("    keys: [")
            for row in hand:
                print("        [%s]," % ", ".join(row))
            print("    ],")
            print("    thumbs: [%s]," % ", ".join(thumbs))
            print("};")
        print()


if __name__ == "__main__":
    main()
