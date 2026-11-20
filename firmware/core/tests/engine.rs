//! Behaviour tests for the Miryoku engine.
//!
//! These run on the host (`cargo test -p miryoku-core`) and encode the layout
//! contract documented in `firmware/README.md`.

use miryoku_core::engine::{TAPPING_TERM_MS, MOUSE_REPEAT_MS, MOUSE_STEP};
use miryoku_core::keymap::{COLS, Layer, Mode, Side, THUMB_COLS};
use miryoku_core::{Engine, KeyboardReport, Report};

// HID usages used by the tests.
const A: u8 = 0x04;
const H: u8 = 0x0B;
const J: u8 = 0x0D;
const Q: u8 = 0x14;
const S: u8 = 0x16;
const N7: u8 = 0x24;
const LEFT: u8 = 0x50;
const DOWN: u8 = 0x51;
const RIGHT: u8 = 0x4F;
const UP: u8 = 0x52;
const ESC: u8 = 0x29;
const SPACE: u8 = 0x2C;

const MOD_LGUI: u8 = 0x08;
const MOD_LSFT: u8 = 0x02;

/// Press and release a key inside one "instant" and return the queued
/// keyboard reports.
fn tap(e: &mut Engine, now: u32, row: usize, col: usize) -> Vec<KeyboardReport> {
    press(e, now, row, col, true);
    press(e, now + 5, row, col, false);
    keyboard_reports(e)
}

fn keyboard_reports(e: &mut Engine) -> Vec<KeyboardReport> {
    let mut out = Vec::new();
    while let Some(r) = e.next_report() {
        if let Report::Keyboard(k) = r {
            out.push(k);
        }
    }
    out
}

/// The last keyboard report of the queue, or the empty report if nothing was
/// queued.
fn last(e: &mut Engine) -> KeyboardReport {
    keyboard_reports(e).pop().unwrap_or_default()
}

/// Last Consumer Control usage emitted (0 if none), draining the queue.
fn consumer(e: &mut Engine) -> u16 {
    let mut out = 0;
    while let Some(r) = e.next_report() {
        if let Report::Consumer(c) = r {
            out = c.usage;
        }
    }
    out
}

fn thumb(e: &mut Engine, now: u32, which: usize, pressed: bool) {
    press(e, now, 3, THUMB_COLS[which], pressed);
}

fn new(side: Side) -> Engine {
    Engine::new(Mode::Solo(side))
}

fn new_split() -> Engine {
    Engine::new(Mode::Split)
}

/// Press/release a key on the half this (solo) engine belongs to; for split
/// engines the default hand is the left one.
fn press(e: &mut Engine, now: u32, row: usize, col: usize, down: bool) {
    let hand = match e.mode() {
        Mode::Solo(side) => side,
        Mode::Split => Side::Left,
    };
    e.key(now, hand, row, col, down);
}

#[test]
fn base_layer_is_colemak_dh() {
    let mut e = new(Side::Left);
    // left hand top row: Q W F P B
    let top = tap(&mut e, 0, 0, 0);
    assert_eq!(top[0].keys[0], Q);
    // right hand pinky of the top row is the apostrophe
    let mut e = new(Side::Right);
    let r = tap(&mut e, 0, 0, 0);
    assert_eq!(r[0].keys[0], 0x34); // ' (SQT)
    // ... and the right hand inner index of the top row is J
    let r = tap(&mut e, 0, 0, 4);
    assert_eq!(r[0].keys[0], J);
}

#[test]
fn tap_of_dual_role_key_emits_the_key() {
    let mut e = new(Side::Left);
    let reports = tap(&mut e, 0, 1, 0); // A (mod-tap super)
    assert_eq!(reports.len(), 2, "expected press + release reports");
    assert_eq!(reports[0].keys[0], A);
    assert_eq!(reports[0].mods, 0);
    assert!(reports[1].is_empty());
    assert_eq!(e.layer(), Layer::Base);
}

#[test]
fn home_row_mod_holds_after_tapping_term() {
    let mut e = new(Side::Left);
    press(&mut e, 0, 1, 2, true); // S = ctrl
    e.tick(TAPPING_TERM_MS);
    // Ctrl is down on its own...
    assert_eq!(e.keyboard().mods, 0x01);
    // ...and the next key is chorded with it.
    let r = tap(&mut e, TAPPING_TERM_MS + 10, 1, 1); // H (colemak-dh: right hand? no, left home row col 1 = R)
    assert_eq!(r[0].mods, 0x01);
    press(&mut e, TAPPING_TERM_MS + 20, 1, 2, false);
    assert_eq!(last(&mut e).mods, 0);
}

#[test]
fn fast_roll_does_not_trigger_the_modifier() {
    // Press S, press A before the tapping term, release both: both are tapped.
    let mut e = new(Side::Left);
    press(&mut e, 0, 1, 2, true); // S (ctrl mod-tap)
    let r = tap(&mut e, 40, 0, 0); // Q while S is still held
    assert_eq!(r[0].mods, 0, "interrupt must not activate the modifier");
    assert_eq!(r[0].keys[0], Q);
    press(&mut e, 60, 1, 2, false);
    // The S tap is emitted on release: one report with S, one empty one.
    let r = keyboard_reports(&mut e);
    let tap = r[r.len() - 2];
    assert_eq!(tap.keys[0], S);
    assert_eq!(tap.mods, 0);
    assert!(r.last().unwrap().is_empty());
}

#[test]
fn thumb_hold_selects_nav_and_layer_keys_follow() {
    let mut e = new(Side::Left);
    thumb(&mut e, 0, 1, true); // middle thumb = Nav
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Nav);
    // Nav view is the right-hand table with `MIRYOKU_NAV=VI`: the cluster sits
    // one key towards the inner index, so the home row reads
    // (pinky -> inner) none, Right, Up, Down, Left.
    assert_eq!(tap(&mut e, 210, 1, 1)[0].keys[0], RIGHT);
    assert_eq!(tap(&mut e, 220, 1, 2)[0].keys[0], UP);
    assert_eq!(tap(&mut e, 230, 1, 3)[0].keys[0], DOWN);
    assert_eq!(tap(&mut e, 240, 1, 4)[0].keys[0], LEFT);
    thumb(&mut e, 300, 1, false);
    assert_eq!(e.layer(), Layer::Base);
    assert_eq!(tap(&mut e, 320, 1, 0)[0].keys[0], A);
}

#[test]
fn thumb_tap_is_its_base_key() {
    let mut e = new(Side::Left);
    let r = tap(&mut e, 0, 3, THUMB_COLS[1]); // Space
    assert_eq!(r[0].keys[0], SPACE);
    assert_eq!(e.layer(), Layer::Base);

    let mut e = new(Side::Right);
    let r = tap(&mut e, 0, 3, THUMB_COLS[0]); // Delete on the right half
    assert_eq!(r[0].keys[0], 0x4C);

    let mut e = new(Side::Left);
    let r = tap(&mut e, 0, 3, THUMB_COLS[0]); // Esc on the left half
    assert_eq!(r[0].keys[0], ESC);
}

#[test]
fn number_layer_types_digits() {
    let mut e = new(Side::Left);
    thumb(&mut e, 0, 2, true); // inner thumb = Num
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Num);
    // Miryoku numpad: top row inner-index column is 7.
    assert_eq!(tap(&mut e, 210, 0, 1)[0].keys[0], N7);
}

#[test]
fn symbols_layer_needs_shift() {
    let mut e = new(Side::Left);
    thumb(&mut e, 0, 0, true); // outer thumb = Sym
    e.tick(TAPPING_TERM_MS);
    let r = tap(&mut e, 210, 1, 0); // ':' = shift+semi
    assert_eq!(r[0].keys[0], 0x33);
    assert_eq!(r[0].mods, MOD_LSFT);
}

#[test]
fn button_layer_reaches_the_other_three_layers() {
    // Hold the bottom-outer pinky (Button), then the middle thumb = Media.
    let mut e = new(Side::Left);
    press(&mut e, 0, 2, 0, true);
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Button);
    thumb(&mut e, 220, 1, true);
    e.tick(220 + TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Media);
    // Media view (MIRYOKU_NAV=VI): home row = next / vol+ / vol- / prev.
    // Volume is a Consumer Control usage, i.e. its own HID report.
    press(&mut e, 430, 1, 2, true); // volume up
    assert_eq!(consumer(&mut e), 0x00E9);
    press(&mut e, 440, 1, 2, false);
    assert_eq!(consumer(&mut e), 0);
    thumb(&mut e, 460, 1, false);
    assert_eq!(e.layer(), Layer::Button);
    press(&mut e, 500, 2, 0, false);
    assert_eq!(e.layer(), Layer::Base);
}

/// The thumbs that do not hold the current layer show that layer's own Miryoku
/// thumb key; only the holder keeps selecting.  That is what makes `Num` a
/// numpad: `.` and `0` are on the thumbs (Miryoku `NUM_LEFT` thumbs are
/// `.`, `0`, `-`).
#[test]
fn num_layer_thumbs_are_a_numpad() {
    const DOT: u8 = 0x37;
    const N0: u8 = 0x27;

    let mut e = new(Side::Left);
    thumb(&mut e, 0, 2, true); // inner thumb holds Num
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Num);

    assert_eq!(tap(&mut e, 210, 3, THUMB_COLS[0])[0].keys[0], DOT);
    assert_eq!(tap(&mut e, 240, 3, THUMB_COLS[1])[0].keys[0], N0);

    // The holding thumb still selects the layer, so the numpad stays up.
    thumb(&mut e, 300, 2, false);
    assert_eq!(e.layer(), Layer::Base);
}

/// `MIRYOKU_NAV=VI` (Miryoku's vim order, shifted one key towards the inner
/// index): home row Left Down Up Right, bottom row Home PgDn PgUp End Ins.
#[test]
fn nav_layer_is_miryoku_vi_variant() {
    const INS: u8 = 0x49;
    const HOME: u8 = 0x4A;
    const PGUP: u8 = 0x4B;
    const PGDN: u8 = 0x4E;
    const END: u8 = 0x4D;

    let mut e = new_split();
    // hold Nav with the left hand's middle thumb, use the right hand's keys
    e.key(0, Side::Left, 3, THUMB_COLS[1], true);
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Nav);

    let right = |e: &mut Engine, now: u32, col: usize| {
        e.key(now, Side::Right, 1, col, true);
        let pressed = keyboard_reports(e).last().map(|r| r.keys[0]);
        e.key(now + 5, Side::Right, 1, col, false);
        keyboard_reports(e);
        pressed
    };
    assert_eq!(right(&mut e, 100, 4), Some(LEFT), "inner index = left");
    assert_eq!(right(&mut e, 120, 3), Some(DOWN), "index = down");
    assert_eq!(right(&mut e, 140, 2), Some(UP), "middle = up");
    assert_eq!(right(&mut e, 160, 1), Some(RIGHT), "ring = right");

    let bottom = |e: &mut Engine, now: u32, col: usize| {
        e.key(now, Side::Right, 2, col, true);
        let pressed = keyboard_reports(e).last().map(|r| r.keys[0]);
        e.key(now + 5, Side::Right, 2, col, false);
        keyboard_reports(e);
        pressed
    };
    assert_eq!(bottom(&mut e, 200, 0), Some(INS));
    assert_eq!(bottom(&mut e, 220, 1), Some(END));
    assert_eq!(bottom(&mut e, 240, 2), Some(PGUP));
    assert_eq!(bottom(&mut e, 260, 3), Some(PGDN));
    assert_eq!(bottom(&mut e, 280, 4), Some(HOME));
}

/// With both halves linked the numpad is exactly Miryoku's: the right hand holds
/// `Num` and the left hand types the digits, with `.`, `0` and `-` on the left
/// thumbs (none of them is spent on the layer switch).
#[test]
fn split_numpad_uses_the_left_thumbs() {
    const DOT: u8 = 0x37;
    const N0: u8 = 0x27;
    const MINUS: u8 = 0x2D;

    let mut e = new_split();
    // right hand, middle thumb holds Num (Miryoku: U_LT(U_NUM, BSPC))
    e.key(0, Side::Right, 3, THUMB_COLS[1], true);
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Num);

    // left hand: digits on the matrix, `.`, `0`, `-` on the three thumbs
    assert_eq!(tap(&mut e, 210, 0, 1)[0].keys[0], N7);
    assert_eq!(tap(&mut e, 220, 3, THUMB_COLS[0])[0].keys[0], DOT);
    assert_eq!(tap(&mut e, 230, 3, THUMB_COLS[1])[0].keys[0], N0);
    assert_eq!(tap(&mut e, 240, 3, THUMB_COLS[2])[0].keys[0], MINUS);

    // ... and the right hand's own keys are the NUM layer's (no digits there)
    e.key(300, Side::Right, 3, THUMB_COLS[1], false);
    assert_eq!(e.layer(), Layer::Base);
}

#[test]
fn nav_layer_free_thumbs_are_delete_and_enter() {
    const DEL: u8 = 0x4C;
    const RET: u8 = 0x28;

    let mut e = new(Side::Left);
    thumb(&mut e, 0, 1, true); // middle thumb holds Nav
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Nav);
    assert_eq!(tap(&mut e, 210, 3, THUMB_COLS[0])[0].keys[0], DEL);
    assert_eq!(tap(&mut e, 240, 3, THUMB_COLS[2])[0].keys[0], RET);
}

#[test]
fn media_layer_free_thumbs_are_mute_and_stop() {
    // Miryoku `MEDIA_RIGHT` thumbs are mute, play/pause, stop; volume lives on
    // the home row, so the two free thumbs keep mute (outer) and stop (inner).
    const MUTE: u16 = 0x00E2;
    const STOP: u16 = 0x00B7;

    let mut e = new(Side::Left);
    press(&mut e, 0, 2, 0, true); // Button
    e.tick(TAPPING_TERM_MS);
    thumb(&mut e, 210, 1, true); // middle thumb while Button = Media
    e.tick(210 + TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Media);
    consumer(&mut e);
    press(&mut e, 430, 3, THUMB_COLS[0], true); // outer thumb = mute
    assert_eq!(consumer(&mut e), MUTE);
    press(&mut e, 440, 3, THUMB_COLS[0], false);
    assert_eq!(consumer(&mut e), 0);
    press(&mut e, 460, 3, THUMB_COLS[2], true); // inner thumb = stop
    assert_eq!(consumer(&mut e), STOP);
    press(&mut e, 470, 3, THUMB_COLS[2], false);
    assert_eq!(consumer(&mut e), 0);
}

#[test]
fn mouse_layer_free_thumbs_are_left_and_right_click() {
    fn buttons(e: &mut Engine) -> u8 {
        let mut out = 0;
        while let Some(r) = e.next_report() {
            if let Report::Mouse(m) = r {
                out = m.buttons;
            }
        }
        out
    }

    let mut e = new(Side::Left);
    press(&mut e, 0, 2, 0, true); // Button
    e.tick(TAPPING_TERM_MS);
    thumb(&mut e, 210, 0, true); // outer thumb while Button = Mouse
    e.tick(210 + TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Mouse);
    buttons(&mut e);

    // Miryoku `MOUSE_RIGHT` thumbs are middle, left, right (outer -> inner).
    press(&mut e, 430, 3, THUMB_COLS[1], true);
    assert_eq!(buttons(&mut e), 0b001, "middle thumb = left click");
    press(&mut e, 440, 3, THUMB_COLS[1], false);

    press(&mut e, 460, 3, THUMB_COLS[2], true);
    assert_eq!(buttons(&mut e), 0b010, "inner thumb = right click");
    press(&mut e, 470, 3, THUMB_COLS[2], false);
    assert_eq!(buttons(&mut e), 0);
}

#[test]
fn mouse_layer_moves_the_pointer() {
    let mut e = new(Side::Left);
    press(&mut e, 0, 2, 0, true); // Button
    e.tick(TAPPING_TERM_MS);
    thumb(&mut e, 210, 0, true); // outer thumb while Button = Mouse
    e.tick(210 + TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Mouse);

    keyboard_reports(&mut e);

    press(&mut e, 430, 1, 1, true); // home row col 1 = mouse right (MOUSE_VI)
    let mut moved = None;
    while let Some(r) = e.next_report() {
        if let Report::Mouse(m) = r {
            moved = Some(m);
        }
    }
    let m = moved.expect("mouse report");
    assert_eq!(m.dx, MOUSE_STEP);

    // Holding it repeats the motion.
    e.tick(430 + MOUSE_REPEAT_MS);
    let mut repeated = false;
    while let Some(r) = e.next_report() {
        if let Report::Mouse(m) = r {
            repeated = m.dx == MOUSE_STEP;
        }
    }
    assert!(repeated, "mouse movement must repeat while held");

    press(&mut e, 500, 1, 1, false);
    let mut stopped = false;
    while let Some(r) = e.next_report() {
        if let Report::Mouse(m) = r {
            stopped = m.dx == 0;
        }
    }
    assert!(stopped, "releasing must stop the motion");
}

#[test]
fn bootloader_is_reached_from_the_button_layer() {
    let mut e = new(Side::Left);
    press(&mut e, 0, 2, 0, true); // Button
    e.tick(TAPPING_TERM_MS);
    press(&mut e, 220, 0, 4, true); // innermost top-row key
    assert_eq!(e.take_boot(), Some(Side::Left));
    assert_eq!(e.take_boot(), None, "the flag clears");
}

#[test]
fn bootloader_request_names_the_half_it_was_pressed_on() {
    // In split mode the peer's matrix is fed into the same engine, so the
    // request has to carry the half it came from -- otherwise pressing BOOT on
    // one half boots the other one.
    let mut e = new_split();
    press_on(&mut e, 0, Side::Left, 2, 0, true); // Button layer (left pinky bottom)
    e.tick(TAPPING_TERM_MS);
    press_on(&mut e, 220, Side::Right, 0, 4, true); // BOOT, top row, right half
    assert_eq!(e.take_boot(), Some(Side::Right));
    assert_eq!(e.take_boot(), None, "the flag clears");

    // ...and the same key on this half names this half.
    let mut e = new_split();
    press_on(&mut e, 0, Side::Left, 2, 0, true);
    e.tick(TAPPING_TERM_MS);
    press_on(&mut e, 220, Side::Left, 0, 4, true);
    assert_eq!(e.take_boot(), Some(Side::Left));
}

#[test]
fn every_layer_view_is_reachable() {
    // Sanity check the documented access paths on both halves.
    for side in [Side::Left, Side::Right] {
        for (thumb_index, layer) in [(0, Layer::Sym), (1, Layer::Nav), (2, Layer::Num)] {
            let mut e = new(side);
            thumb(&mut e, 0, thumb_index, true);
            e.tick(TAPPING_TERM_MS);
            assert_eq!(e.layer(), layer);
        }
        for (thumb_index, layer) in [(0, Layer::Mouse), (1, Layer::Media), (2, Layer::Fun)] {
            let mut e = new(side);
            press(&mut e, 0, 2, 0, true);
            e.tick(TAPPING_TERM_MS);
            thumb(&mut e, 210, thumb_index, true);
            e.tick(210 + TAPPING_TERM_MS);
            assert_eq!(e.layer(), layer);
        }
    }
}

#[test]
fn layer_holds_do_not_leak_between_presses() {
    let mut e = new(Side::Left);
    // Thumb down, tap a key, thumb up: back to base and nothing stuck.
    thumb(&mut e, 0, 1, true);
    tap(&mut e, 10, 1, 0);
    thumb(&mut e, 20, 1, false);
    assert_eq!(e.layer(), Layer::Base);
    assert!(e.keyboard().is_empty());
    assert_eq!(tap(&mut e, 30, 0, 1)[0].keys[0], 0x1A); // W again
}

#[test]
fn shift_modifier_direction_pads_are_consistent() {
    // Guards against a broken column mapping: col 0 is the pinky column on both
    // hands, col 4 the inner index column.
    let mut e = new(Side::Left);
    assert_eq!(tap(&mut e, 0, 1, 4)[0].keys[0], 0x0A); // G
    let mut e = new(Side::Right);
    assert_eq!(tap(&mut e, 0, 1, 4)[0].keys[0], 0x10); // M
    assert_eq!(COLS, 5);
    assert_eq!(e.mode(), Mode::Solo(Side::Right));
    // HOME row mod bits come from Miryoku's mirrored mods.
    let mut e = new(Side::Right);
    press(&mut e, 0, 1, 0, true); // O = LGUI
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.keyboard().mods, MOD_LGUI);
}

// ---------------------------------------------------------------- split mode

/// Press/release on a specific half.
fn press_on(e: &mut Engine, now: u32, hand: Side, row: usize, col: usize, down: bool) {
    e.key(now, hand, row, col, down);
}

fn tap_on(e: &mut Engine, now: u32, hand: Side, row: usize, col: usize) -> Vec<KeyboardReport> {
    press_on(e, now, hand, row, col, true);
    press_on(e, now + 5, hand, row, col, false);
    keyboard_reports(e)
}

#[test]
fn split_thumb_taps_and_layers_are_faithful_miryoku() {
    // Miryoku's own thumb assignment: left Esc/Spc/Tab -> Media/Nav/Mouse,
    // right Del/Bspc/Ret -> Fun/Num/Sym.
    let mut e = new_split();
    assert_eq!(tap_on(&mut e, 0, Side::Left, 3, 3)[0].keys[0], SPACE);
    assert_eq!(tap_on(&mut e, 10, Side::Right, 3, 3)[0].keys[0], 0x2A); // bspc

    press_on(&mut e, 20, Side::Left, 3, 3, true); // hold Space = Nav
    e.tick(20 + TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Nav);
    // The *other* hand gets the arrows...
    assert_eq!(tap_on(&mut e, 300, Side::Right, 1, 2)[0].keys[0], UP);
    assert_eq!(tap_on(&mut e, 310, Side::Right, 1, 4)[0].keys[0], LEFT);
    // ...and the holding hand gets the feature column (Boot on the top pinky).
    press_on(&mut e, 320, Side::Left, 0, 0, true);
    assert_eq!(e.take_boot(), Some(Side::Left));
}

#[test]
fn split_home_row_mod_chords_across_hands() {
    // The point of a split: hold Ctrl on the left, type on the right.
    let mut e = new_split();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = ctrl mod-tap
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.keyboard().mods, 0x01);
    keyboard_reports(&mut e); // drop the "ctrl down" report
    let r = tap_on(&mut e, 220, Side::Right, 1, 4); // M on the right home row
    assert_eq!(r[0].mods, 0x01, "ctrl must apply across the split");
    assert_eq!(r[0].keys[0], 0x10);
    press_on(&mut e, 300, Side::Left, 1, 2, false);
    assert_eq!(last(&mut e).mods, 0);
}

#[test]
fn split_layers_are_independent_per_hand() {
    // Holding Num with the right thumb gives digits on the left hand, while the
    // right hand keeps its base alphas' mod-taps.
    let mut e = new_split();
    press_on(&mut e, 0, Side::Right, 3, 3, true); // middle right thumb = Num
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Num);
    keyboard_reports(&mut e);
    assert_eq!(tap_on(&mut e, 220, Side::Left, 0, 1)[0].keys[0], N7);
    // Right hand on the Num layer gets the single mods: home row is
    // LGUI LALT LCTRL LSHFT (pinky .. index).
    let r = tap_on(&mut e, 240, Side::Right, 1, 0);
    assert_eq!(r[0].mods, MOD_LGUI);
}

#[test]
fn split_peer_disappearing_releases_its_keys() {
    let mut e = new_split();
    press_on(&mut e, 0, Side::Right, 0, 0, true); // ' held on the right
    assert_eq!(e.keyboard().keys[0], 0x34);
    e.release_hand(Side::Right);
    assert!(e.keyboard().is_empty(), "no stuck keys after a peer vanishes");
}

#[test]
fn mode_switch_keeps_the_local_half_usable() {
    // A central half starts solo (host may be alone) and switches to split when
    // the peer connects.
    let mut e = new(Side::Left);
    press_on(&mut e, 0, Side::Left, 3, 3, true); // Space -> Nav (solo mapping)
    e.tick(TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Nav);
    // In solo mode the half's own home row gives arrows...
    assert_eq!(tap_on(&mut e, 220, Side::Left, 1, 1)[0].keys[0], RIGHT);
    press_on(&mut e, 300, Side::Left, 3, 3, false);

    // ...after the peer connects the same thumb shows faithful Miryoku: the
    // left hand keeps its own (feature/mod) table.
    e.set_mode(Mode::Split);
    press_on(&mut e, 400, Side::Left, 3, 3, true);
    e.tick(400 + TAPPING_TERM_MS);
    assert_eq!(e.layer(), Layer::Nav);
    let r = tap_on(&mut e, 700, Side::Left, 1, 0);
    assert_eq!(r[0].mods, MOD_LGUI, "left hand on Nav = mods, not arrows");
}
