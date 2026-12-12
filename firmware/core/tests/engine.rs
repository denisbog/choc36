//! Behaviour tests for the Miryoku engine.
//!
//! These run on the host (`cargo test -p miryoku-core`) and encode the layout
//! contract documented in `firmware/README.md`.
//!
//! The engine implements **faithful Miryoku**: two hands, each with its own
//! layer content, and a thumb on one hand activating a layer *for the other
//! hand*.  There is no single-half mapping -- a half whose peer is missing keeps
//! only its own hand's keys, which is the honest consequence of upstream's
//! design (see `examples/split_map.rs` for the printable map).

use miryoku_core::engine::{MOUSE_REPEAT_MS, MOUSE_STEP, TAPPING_TERM_MS};
use miryoku_core::keymap::{Layer, Side, COLS, THUMB_COLS};
use miryoku_core::{Engine, KeyboardReport, Output, Report};

// HID usages used by the tests.
const A: u8 = 0x04;
const E: u8 = 0x08;
const H: u8 = 0x0B;
const J: u8 = 0x0D;
const K: u8 = 0x0E;
const Q: u8 = 0x14;
const S: u8 = 0x16;
const C: u8 = 0x06;
const V: u8 = 0x19;
const Z: u8 = 0x1D;
const N7: u8 = 0x24;
const N4: u8 = 0x21;
const LEFT: u8 = 0x50;
const RIGHT: u8 = 0x4F;
const UP: u8 = 0x52;
const DOWN: u8 = 0x51;
const ESC: u8 = 0x29;
const BSPC: u8 = 0x2A;
const TAB: u8 = 0x2B;
const SPACE: u8 = 0x2C;
const ENTER: u8 = 0x28;
const DEL: u8 = 0x4C;
const LBRACKET: u8 = 0x2F; // `[`
const SQT: u8 = 0x34; // `'`

const MOD_LGUI: u8 = 0x08;
const MOD_LCTRL: u8 = 0x01;
const MOD_LSFT: u8 = 0x02;

fn new() -> Engine {
    Engine::new()
}

/// Press/release a key on a given hand; every test names the hand, because the
/// two halves mean different things.
fn press_on(e: &mut Engine, now: u32, hand: Side, row: usize, col: usize, down: bool) {
    e.key(now, hand, row, col, down);
}

fn tap_on(e: &mut Engine, now: u32, hand: Side, row: usize, col: usize) -> Vec<KeyboardReport> {
    press_on(e, now, hand, row, col, true);
    press_on(e, now + 5, hand, row, col, false);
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

/// Hold thumb `which` (0 outer, 1 middle, 2 inner) on `hand` past the tapping
/// term, so its layer is active and stays held.
fn hold_thumb(e: &mut Engine, now: u32, hand: Side, which: usize) {
    let col = THUMB_COLS[which];
    press_on(e, now, hand, 3, col, true);
    e.tick(now + TAPPING_TERM_MS + 10);
}

// ---------------------------------------------------------------- base layer

#[test]
fn base_layer_is_colemak_dh_on_both_hands() {
    let mut e = new();
    assert_eq!(tap_on(&mut e, 0, Side::Left, 0, 0)[0].keys[0], Q);
    assert_eq!(tap_on(&mut e, 10, Side::Left, 1, 0)[0].keys[0], A);
    assert_eq!(tap_on(&mut e, 20, Side::Left, 2, 0)[0].keys[0], Z);
    assert_eq!(tap_on(&mut e, 30, Side::Left, 2, 2)[0].keys[0], C);
    assert_eq!(tap_on(&mut e, 40, Side::Left, 2, 4)[0].keys[0], V);

    // The right hand is the mirrored half of the same layout.
    assert_eq!(tap_on(&mut e, 50, Side::Right, 0, 0)[0].keys[0], SQT);
    assert_eq!(tap_on(&mut e, 60, Side::Right, 0, 4)[0].keys[0], J);
    assert_eq!(tap_on(&mut e, 70, Side::Right, 1, 2)[0].keys[0], E);
    assert_eq!(tap_on(&mut e, 80, Side::Right, 2, 3)[0].keys[0], H);
    assert_eq!(tap_on(&mut e, 90, Side::Right, 2, 4)[0].keys[0], K);
}

#[test]
fn every_base_character_is_reachable_from_the_pair() {
    // What the pair types on Base must be the whole Colemak-DH alpha block plus
    // the punctuation that lives on the pinky columns.
    let mut e = new();
    let mut seen = Vec::new();
    for hand in [Side::Left, Side::Right] {
        for row in 0..3 {
            for col in 0..COLS {
                seen.extend(tap_on(&mut e, 0, hand, row, col).iter().map(|r| r.keys[0]));
            }
        }
    }
    for usage in [A, E, C, H, J, K, Q, S, V, Z, SQT] {
        assert!(
            seen.contains(&usage),
            "usage {usage:#04x} missing from base"
        );
    }
}

// ------------------------------------------------------------- tap vs. hold

#[test]
fn tap_of_dual_role_key_emits_the_key() {
    let mut e = new();
    let reports = tap_on(&mut e, 0, Side::Left, 1, 0); // A (mod-tap super)
    assert_eq!(reports.len(), 2, "expected press + release reports");
    assert_eq!(reports[0].keys[0], A);
    assert_eq!(reports[0].mods, 0);
    assert!(reports[1].is_empty());
    assert_eq!(e.layer(), Layer::Base);
}

#[test]
fn home_row_mod_holds_after_tapping_term() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = ctrl mod-tap
    e.tick(TAPPING_TERM_MS + 1);
    assert_eq!(e.keyboard().mods & MOD_LCTRL, MOD_LCTRL);
    press_on(&mut e, 300, Side::Left, 1, 2, false);
    assert_eq!(e.keyboard().mods & MOD_LCTRL, 0);
}

// The tap-hold features change what happens below, so gate them all out.
#[cfg(not(any(
    feature = "hold-on-other-key-press",
    feature = "chordal-hold",
    feature = "hold-trigger-on-release"
)))]
#[test]
fn fast_roll_does_not_trigger_the_modifier() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = ctrl mod-tap
                                                 // Another key goes down before the tapping term: the mod must not fire.
    let r = tap_on(&mut e, 50, Side::Right, 1, 3);
    assert_eq!(r[0].mods & MOD_LCTRL, 0, "fast roll must not chord Ctrl");
    assert_eq!(r[0].keys[0], 0x11); // N (shift mod-tap tap)
}

/// A cross-hand chord lands on the press of the second key — the tapping term is
/// not waited out.  This is the half both `chordal-hold` and
/// `hold-on-other-key-press` share (the roll crosses halves).
#[cfg(any(
    feature = "hold-on-other-key-press",
    feature = "chordal-hold"
))]
#[test]
fn chord_resolves_without_waiting_for_the_tapping_term() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = ctrl mod-tap
    let r = tap_on(&mut e, 5, Side::Right, 1, 4); // M, 5 ms later
    let chord = r
        .iter()
        .find(|k| k.keys.contains(&0x10))
        .expect("a report carrying M");
    assert_eq!(chord.mods & MOD_LCTRL, MOD_LCTRL);
    press_on(&mut e, 20, Side::Left, 1, 2, false);
    assert_eq!(e.keyboard().mods & MOD_LCTRL, 0);
}

/// Chordal hold only: a same-hand roll is a letter, not a chord, so the
/// home-row key keeps its tap even when the roll overlaps.
#[cfg(all(
    feature = "chordal-hold",
    not(feature = "hold-trigger-on-release")
))]
#[test]
fn chordal_hold_keeps_same_hand_rolls_as_taps() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = ctrl mod-tap
    let r = tap_on(&mut e, 5, Side::Left, 1, 4); // G, same hand, 5 ms later
    assert_eq!(r[0].mods, 0, "a same-hand roll must not chord Ctrl");
    assert_eq!(r[0].keys[0], 0x0A); // G
                                    // The mod-tap was still pending, so its release is the letter, not Ctrl+.
    press_on(&mut e, 20, Side::Left, 1, 2, false);
    let r = keyboard_reports(&mut e);
    let s = r
        .iter()
        .find(|k| k.keys.contains(&0x16))

        .expect("the S tap after the roll");
    assert_eq!(s.mods, 0);
    assert_eq!(e.keyboard().mods, 0);
}

/// Chordal hold still chords across the halves (the same-half rule is the only
/// difference from `hold-on-other-key-press`).
#[cfg(feature = "chordal-hold")]
#[test]
fn chordal_hold_chords_across_halves() {
    let mut e = new();
    press_on(&mut e, 0, Side::Right, 1, 1, true); // I = alt mod-tap, right hand
    let r = tap_on(&mut e, 5, Side::Left, 0, 1); // W, other hand, 5 ms later
    let chord = r
        .iter()
        .find(|k| k.keys.contains(&0x1A))
        .expect("a report carrying W");
    assert_eq!(chord.mods, 0x04, "left alt expected, got {:#04x}", chord.mods);
}

/// The press-time modes do not touch layer-taps either: the layer has to be up
/// before the key is looked up, so it resolves on the next press even on the
/// same hand.  Left middle thumb (`Nav`) + a left home-row key is that case.
/// (`hold-trigger-on-release` moves even this decision to the release; see
/// `roll_over_a_thumb_prints_the_tap_and_then_the_key`.)
#[cfg(all(
    any(feature = "hold-on-other-key-press", feature = "chordal-hold"),
    not(feature = "hold-trigger-on-release")
))]
#[test]
fn interrupt_rules_never_delay_a_layer_tap() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 3, THUMB_COLS[1], true); // Nav, not ticked
    press_on(&mut e, 5, Side::Left, 1, 0, true); // same hand, 5 ms later
    assert_eq!(e.layer(), Layer::Nav, "the layer must be up for the lookup");
    // `Nav`'s left home pinky is a plain GUI mod; `Base`'s is the A mod-tap.
    assert_eq!(e.keyboard().mods, 0x08);
}

#[test]
fn cross_hand_home_row_mod_chords() {
    // The point of a split: hold Ctrl on the left, type on the right.
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = ctrl
    e.tick(TAPPING_TERM_MS + 1);
    let r = tap_on(&mut e, 300, Side::Right, 1, 4); // M
                                                    // The queue also holds the mod-only report (and the release): pick the chord.
    let chord = r
        .iter()
        .find(|k| k.keys.contains(&0x10))
        .expect("a report carrying M");
    assert_eq!(chord.mods & MOD_LCTRL, MOD_LCTRL);
}

#[test]
fn layer_holds_do_not_leak_between_presses() {
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Right, 1); // Num
    assert_eq!(e.layer(), Layer::Num);
    press_on(&mut e, 300, Side::Right, 3, THUMB_COLS[1], false);
    assert_eq!(e.layer(), Layer::Base, "release must pop the layer");
    // ... and the next press is base again.
    assert_eq!(tap_on(&mut e, 400, Side::Left, 0, 0)[0].keys[0], Q);
}

// --------------------------------------------------------------------- thumbs

#[test]
fn thumb_taps_are_miryoku_thumbs() {
    let mut e = new();
    // Left: Esc / Spc / Tab, each with its own layer on hold.
    assert_eq!(
        tap_on(&mut e, 0, Side::Left, 3, THUMB_COLS[0])[0].keys[0],
        ESC
    );
    assert_eq!(
        tap_on(&mut e, 20, Side::Left, 3, THUMB_COLS[1])[0].keys[0],
        SPACE
    );
    assert_eq!(
        tap_on(&mut e, 40, Side::Left, 3, THUMB_COLS[2])[0].keys[0],
        TAB
    );
    // Right: Del / Bspc / Ret.
    assert_eq!(
        tap_on(&mut e, 60, Side::Right, 3, THUMB_COLS[0])[0].keys[0],
        DEL
    );
    assert_eq!(
        tap_on(&mut e, 80, Side::Right, 3, THUMB_COLS[1])[0].keys[0],
        BSPC
    );
    assert_eq!(
        tap_on(&mut e, 100, Side::Right, 3, THUMB_COLS[2])[0].keys[0],
        ENTER
    );
}

#[test]
fn left_thumb_layers_the_right_hand() {
    // Nav is the left middle thumb; its content appears on the *right* keys,
    // which is exactly what a single half cannot do.
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Left, 1);
    assert_eq!(e.layer(), Layer::Nav);
    assert_eq!(tap_on(&mut e, 300, Side::Right, 1, 1)[0].keys[0], RIGHT);
    assert_eq!(tap_on(&mut e, 310, Side::Right, 1, 2)[0].keys[0], UP);
    assert_eq!(tap_on(&mut e, 320, Side::Right, 1, 3)[0].keys[0], DOWN);
    assert_eq!(tap_on(&mut e, 330, Side::Right, 1, 4)[0].keys[0], LEFT);
    // The holding hand keeps its own layer content: mods, not arrows.
    assert_eq!(
        e.action_at(Side::Left, 1, 0),
        miryoku_core::action::Action::Mod(0x08)
    );
}

#[test]
fn right_thumb_layers_the_left_hand_numpad() {
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Right, 1); // Num
    assert_eq!(tap_on(&mut e, 300, Side::Left, 0, 1)[0].keys[0], N7);
    assert_eq!(tap_on(&mut e, 310, Side::Left, 1, 1)[0].keys[0], N4);
    assert_eq!(tap_on(&mut e, 320, Side::Left, 0, 0)[0].keys[0], LBRACKET);
    // The free thumbs of the holding hand's *partner* are the layer's own keys.
    assert_eq!(
        tap_on(&mut e, 330, Side::Left, 3, THUMB_COLS[1])[0].keys[0],
        0x27
    ); // 0
    assert_eq!(
        tap_on(&mut e, 340, Side::Left, 3, THUMB_COLS[0])[0].keys[0],
        0x37
    ); // .
}

#[test]
fn symbols_layer_needs_shift() {
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Right, 2); // Sym
    let r = tap_on(&mut e, 300, Side::Left, 0, 0);
    assert_eq!(r[0].mods & MOD_LSFT, MOD_LSFT);
    assert_eq!(r[0].keys[0], LBRACKET); // `{` = shift + [
}

#[test]
fn media_layer_lives_on_the_right_keys() {
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Left, 0); // Media
    press_on(&mut e, 300, Side::Right, 1, 1, true); // scan next
    assert_eq!(consumer(&mut e), 0xB5);
    press_on(&mut e, 320, Side::Right, 1, 1, false);
}

#[test]
fn mouse_layer_moves_the_pointer() {
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Left, 2); // Mouse
    press_on(&mut e, 300, Side::Right, 1, 1, true); // move right
    let mut moved = 0;
    for t in 0..20 {
        e.tick(300 + (t + 1) * MOUSE_REPEAT_MS);
        while let Some(Report::Mouse(m)) = e.next_report() {
            moved += m.dx as i32;
        }
    }
    // One step on the press itself, then one per repeat tick.
    assert_eq!(moved, MOUSE_STEP as i32 * 21);
    press_on(&mut e, 900, Side::Right, 1, 1, false);
}

// --------------------------------------------------------------------- Button

#[test]
fn button_layer_is_on_both_pinkies_and_reaches_its_keys() {
    for hand in [Side::Left, Side::Right] {
        let mut e = new();
        // Bottom-outer pinky: Z on the left, / on the right.
        press_on(&mut e, 0, hand, 2, 0, true);
        e.tick(TAPPING_TERM_MS + 10);
        assert_eq!(e.layer(), Layer::Button);
        // The whole Button layer is the same on both hands ...
        assert_eq!(tap_on(&mut e, 300, Side::Left, 0, 1)[0].keys[0], DEL); // Shift+Del
                                                                           // ... and the thumbs keep selecting the layers of the holding hand.
        assert_eq!(
            e.action_at(hand, 0, 4),
            miryoku_core::action::Action::Bootloader
        );
    }
}

#[test]
fn bootloader_is_reached_from_the_button_layer() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 2, 0, true); // Button (Z)
    e.tick(TAPPING_TERM_MS + 10);
    press_on(&mut e, 220, Side::Left, 0, 4, true); // innermost top key
    assert_eq!(e.take_boot(), Some(Side::Left));
    assert_eq!(e.take_boot(), None, "the flag clears");
}

#[test]
fn output_select_keys_are_reached_from_the_media_layer() {
    // Media (outer thumb on the base layer, left half): the inner-index column
    // holds the three output selects -- top row USB, home row paired host 1,
    // bottom row paired host 2.  Like BOOT these are side events, not HID
    // reports.
    for (row, col, want) in [
        (0usize, 4usize, Output::Usb),
        (1, 4, Output::Pair(1)),
        (2, 4, Output::Pair(2)),
    ] {
        let mut e = new();
        press_on(&mut e, 0, Side::Left, 3, 2, true); // outer thumb: Media layer
        e.tick(TAPPING_TERM_MS + 10);
        press_on(&mut e, 220, Side::Left, row, col, true);
        assert_eq!(e.take_output(), Some((Side::Left, want)));
        assert_eq!(e.take_output(), None, "the flag clears");
        assert!(
            e.next_report().is_none(),
            "an output select emits no HID report"
        );
    }
}

#[test]
fn bootloader_request_names_the_half_it_was_pressed_on() {
    // The peer's matrix is fed into the same engine, so the request has to carry
    // the half it came from -- otherwise pressing BOOT on one half boots the
    // other one.
    let mut e = new();
    press_on(&mut e, 0, Side::Right, 2, 0, true); // Button (/)
    e.tick(TAPPING_TERM_MS + 10);
    press_on(&mut e, 220, Side::Right, 0, 4, true);
    assert_eq!(e.take_boot(), Some(Side::Right));

    let mut e = new();
    press_on(&mut e, 0, Side::Left, 2, 0, true);
    e.tick(TAPPING_TERM_MS + 10);
    press_on(&mut e, 220, Side::Left, 0, 4, true);
    assert_eq!(e.take_boot(), Some(Side::Left));
}

// ------------------------------------------------------------- peer handling

#[test]
fn peer_disappearing_releases_only_its_keys() {
    let mut e = new();
    press_on(&mut e, 0, Side::Right, 1, 4, true); // M held on the right
    press_on(&mut e, 10, Side::Left, 0, 0, true); // Q held on the left
    e.release_hand(Side::Right);
    let k = e.keyboard();
    assert!(k.keys.contains(&Q), "the local key must stay down");
    assert!(
        !k.keys.contains(&0x10),
        "the vanished peer's key must be released"
    );
}

#[test]
fn shift_modifier_direction_pads_are_consistent() {
    // Nav's modifier column is the holding hand: shift + arrows is reachable.
    let mut e = new();
    hold_thumb(&mut e, 0, Side::Left, 1); // Nav
    assert_eq!(
        e.action_at(Side::Left, 1, 3),
        miryoku_core::action::Action::Mod(0x02)
    );
}

// ------------------------------------------------ hold-trigger-on-release

/// The case the feature exists for: the dual-function key comes back up while
/// the key it interrupted is still down, so it was a tap — and *both*
/// characters reach the host, in order.  (Without the feature the thumb's layer
/// wins and the `Spc` is lost.)
#[cfg(feature = "hold-trigger-on-release")]
#[test]
fn roll_over_a_thumb_prints_the_tap_and_then_the_key() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 3, THUMB_COLS[1], true); // Spc tap / Nav hold
    assert!(keyboard_reports(&mut e).is_empty(), "nothing decided yet");

    press_on(&mut e, 30, Side::Right, 1, 4, true); // M, the interrupting key
    assert!(
        keyboard_reports(&mut e).is_empty(),
        "M waits for the tap-or-hold decision"
    );

    press_on(&mut e, 60, Side::Left, 3, THUMB_COLS[1], false); // the roll
    let r = keyboard_reports(&mut e);
    assert_eq!(r[0].keys[0], SPACE, "the tap comes first");
    assert_eq!(r.last().unwrap().keys[0], 0x10, "then the letter");
    assert!(
        r.iter().all(|k| !k.keys.contains(&LEFT)),
        "the layer must not have won"
    );
    assert_eq!(e.layer(), Layer::Base);

    press_on(&mut e, 90, Side::Right, 1, 4, false);
    assert!(e.keyboard().keys.iter().all(|u| *u == 0));
}

/// QMK's `PERMISSIVE_HOLD`: the interrupting key came back up while the
/// dual-function key was still held, so the chord was meant.
#[cfg(feature = "hold-trigger-on-release")]
#[test]
fn nested_tap_over_a_home_row_mod_still_chords() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = Ctrl mod-tap
    press_on(&mut e, 30, Side::Right, 1, 4, true); // M
    assert!(keyboard_reports(&mut e).is_empty());

    press_on(&mut e, 40, Side::Right, 1, 4, false); // M was tapped, so hold
    let r = keyboard_reports(&mut e);
    let chord = r
        .iter()
        .find(|k| k.keys.contains(&0x10))
        .expect("M is still typed");
    assert_eq!(chord.mods & MOD_LCTRL, MOD_LCTRL);

    press_on(&mut e, 60, Side::Left, 1, 2, false);
    let rest = keyboard_reports(&mut e);
    assert!(
        rest.iter().all(|k| !k.keys.contains(&0x16)),
        "a resolved hold does not emit its tap letter"
    );
    assert_eq!(e.keyboard().mods, 0);
}

/// Same hand, same nested tap, with `chordal-hold`: a chord is a key on the
/// other half, so this stays a letter — and the order is the physical one.
#[cfg(all(
    feature = "hold-trigger-on-release",
    feature = "chordal-hold"
))]
#[test]
fn same_hand_nested_tap_keeps_its_letter() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 1, 2, true); // S = Ctrl mod-tap
    press_on(&mut e, 5, Side::Left, 1, 4, true); // G, same hand
    press_on(&mut e, 10, Side::Left, 1, 4, false); // tapped, not held
    assert!(
        keyboard_reports(&mut e).is_empty(),
        "a same-hand tap is no chord, so nothing resolves yet"
    );

    press_on(&mut e, 20, Side::Left, 1, 2, false); // the mod-tap goes as a letter
    let r = keyboard_reports(&mut e);
    let typed: Vec<u8> = r
        .iter()
        .filter(|k| k.keys[0] != 0)
        .map(|k| k.keys[0])
        .collect();
    assert_eq!(typed, vec![0x16, 0x0A], "s then g, in that order");
    assert!(r.iter().all(|k| k.mods == 0), "no Ctrl anywhere");
}

/// Still down when the tapping term expires: the held-back key lands on the
/// layer after all — late, but correct.
#[cfg(feature = "hold-trigger-on-release")]
#[test]
fn a_held_back_key_lands_on_the_layer_when_the_term_expires() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 3, THUMB_COLS[1], true); // Nav
    press_on(&mut e, 50, Side::Right, 1, 4, true); // M, held back
    assert!(keyboard_reports(&mut e).is_empty());

    for t in 51..=TAPPING_TERM_MS + 10 {
        e.tick(t);
    }
    assert_eq!(e.layer(), Layer::Nav);
    let r = keyboard_reports(&mut e);
    assert!(
        r.iter().any(|k| k.keys.contains(&LEFT)),
        "Nav's Left, not the letter M"
    );
    assert!(
        r.iter().all(|k| !k.keys.contains(&SPACE)),
        "a resolved layer hold does not emit its tap"
    );
}

/// Everything that was held back is replayed in the order it was typed.
#[cfg(feature = "hold-trigger-on-release")]
#[test]
fn held_back_keys_are_replayed_in_order() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 3, THUMB_COLS[1], true); // Spc/Nav
    press_on(&mut e, 20, Side::Right, 1, 4, true); // M
    press_on(&mut e, 30, Side::Right, 2, 4, true); // K (plain: a dual key would
                                                   // take over the queue)
    press_on(&mut e, 50, Side::Left, 3, THUMB_COLS[1], false); // tap: a roll

    let r = keyboard_reports(&mut e);
    let at = |usage: u8| r.iter().position(|k| k.keys.contains(&usage));
    let space = at(SPACE).expect("the Spc tap");
    let m = at(0x10).expect("M");
    let k = at(0x0E).expect("K");
    assert!(space < m && m < k, "replayed in the physical order");
    assert_eq!(&e.keyboard().keys[..2], &[0x10, 0x0E], "both still held");

    press_on(&mut e, 70, Side::Right, 1, 4, false);
    press_on(&mut e, 80, Side::Right, 2, 4, false);
    assert!(e.keyboard().keys.iter().all(|u| *u == 0));
}

/// A half that disappears takes its held-back keys with it.
#[cfg(feature = "hold-trigger-on-release")]
#[test]
fn a_vanished_peer_takes_its_held_back_keys_along() {
    let mut e = new();
    press_on(&mut e, 0, Side::Left, 3, THUMB_COLS[1], true); // Spc/Nav
    press_on(&mut e, 30, Side::Right, 1, 4, true); // M, held back
    e.release_hand(Side::Right);
    press_on(&mut e, 60, Side::Left, 3, THUMB_COLS[1], false);

    let r = keyboard_reports(&mut e);
    assert!(r.iter().all(|k| !k.keys.contains(&0x10)), "M never arrives");
    assert!(r.iter().any(|k| k.keys.contains(&SPACE)), "the tap still does");
    assert_eq!(e.layer(), Layer::Base);
}
