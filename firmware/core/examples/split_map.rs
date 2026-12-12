//! Print the keymap the firmware actually runs: faithful Miryoku, two hands,
//! each hand with its own layer content.
//!
//!   cargo run -p miryoku-core --example split_map
//!
//! For every thumb hold it prints the map of the hand whose keys *change* --
//! that is the whole point of Miryoku: a thumb on one hand activates a layer for
//! the other hand.  The table data is generated from Miryoku's own
//! `MIRYOKU_ALTERNATIVES_*` macros (`tools/gen_tables.py`), so this is the
//! upstream layout, not a local variant.

use miryoku_core::action::Action;
use miryoku_core::engine::TAPPING_TERM_MS;
use miryoku_core::keymap::{Side, COLS};
use miryoku_core::Engine;

fn usage(u: u8) -> String {
    let s = match u {
        0x04..=0x1D => return ((b'a' + (u - 0x04)) as char).to_string(),
        0x1E..=0x26 => return ((b'1' + (u - 0x1E)) as char).to_string(),
        0x27 => "0",
        0x28 => "Enter",
        0x29 => "Esc",
        0x2A => "Bspc",
        0x2B => "Tab",
        0x2C => "Spc",
        0x2D => "-",
        0x2E => "=",
        0x2F => "[",
        0x30 => "]",
        0x31 => "\\",
        0x33 => ";",
        0x34 => "'",
        0x35 => "`",
        0x36 => ",",
        0x37 => ".",
        0x38 => "/",
        0x3A..=0x45 => return format!("F{}", u - 0x39),
        0x49 => "Ins",
        0x4A => "Home",
        0x4B => "PgUp",
        0x4C => "Del",
        0x4D => "End",
        0x4E => "PgDn",
        0x4F => "Right",
        0x50 => "Left",
        0x51 => "Down",
        0x52 => "Up",
        0x79 => "Again",
        0x7A => "Undo",
        _ => return format!("0x{u:02x}"),
    };
    s.to_string()
}

fn mods(m: u8) -> String {
    let mut out = String::new();
    for (bit, name) in [(0x01, "C-"), (0x02, "S-"), (0x04, "A-"), (0x08, "G-")] {
        if m & bit != 0 {
            out.push_str(name);
        }
    }
    out
}

fn name(a: Action) -> String {
    match a {
        Action::None => "·".into(),
        Action::Key { mods: m, usage: u } => format!("{}{}", mods(m), usage(u)),
        Action::Mt { mods: m, usage: u } => format!("{}/hold {}", usage(u), mods(m)),
        Action::Lt { layer, usage: u } => format!("{}/{layer:?}", usage(u)),
        Action::Mod(m) => format!("hold {}", mods(m)),
        Action::Bootloader => "BOOT".into(),
        Action::SelectOutput(miryoku_core::Output::Usb) => "USB".into(),
        Action::SelectOutput(miryoku_core::Output::Pair(n)) => format!("PAIR{n}"),
        Action::Mouse(x) => format!("{x:?}"),
        Action::Consumer(u) => format!("media 0x{u:02x}"),
        Action::Layer(l) => format!("-> {l:?}"),
    }
}

fn dump(e: &Engine, side: Side) {
    for row in 0..3 {
        print!("    ");
        for col in 0..COLS {
            print!("{:<20}", name(e.action_at(side, row, col)));
        }
        println!();
    }
    print!("    thumbs: ");
    for col in 2..=4 {
        print!("{:<20}", name(e.action_at(side, 3, col)));
    }
    println!();
}

fn hold(e: &mut Engine, side: Side, now: u32, col: usize) {
    e.key(now, side, 3, col, true);
    e.tick(now + TAPPING_TERM_MS + 10);
}

fn main() {
    let other = |s: Side| {
        if s == Side::Left {
            Side::Right
        } else {
            Side::Left
        }
    };
    for side in [Side::Left, Side::Right] {
        let hand = if side == Side::Left { "left" } else { "right" };
        println!("\n=== {hand} hand, base ===");
        let e = Engine::new();
        dump(&e, side);

        // Each thumb on this hand layers the *other* hand.
        for (which, col) in [2usize, 3, 4].into_iter().enumerate() {
            let mut e = Engine::new();
            hold(&mut e, side, 0, col);
            println!(
                "\n=== hold {hand} thumb {which} (col {col}) -> {:?} : the {} hand changes ===",
                e.layer(),
                if other(side) == Side::Left {
                    "left"
                } else {
                    "right"
                }
            );
            println!("  {} hand (held, unchanged):", hand);
            dump(&e, side);
            println!(
                "  {} hand:",
                if other(side) == Side::Left {
                    "left"
                } else {
                    "right"
                }
            );
            dump(&e, other(side));
        }
    }
}
