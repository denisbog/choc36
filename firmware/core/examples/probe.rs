use miryoku_core::engine::TAPPING_TERM_MS;
use miryoku_core::keymap::Side;
use miryoku_core::Engine;

fn drain(e: &mut Engine, label: &str) {
    let mut any = false;
    while let Some(r) = e.next_report() {
        println!("  {label}: {r:?}");
        any = true;
    }
    if !any {
        println!("  {label}: (nothing)");
    }
}

// Print the HID report sequence for the roll cases the tap-hold decision has to
// get right.  `cargo run --features chordal-hold --example probe` to compare.

fn main() {
    println!(
        "features: chordal={} hokp={} on-release={}",
        miryoku_core::engine::CHORDAL_HOLD,
        miryoku_core::engine::HOLD_ON_OTHER_KEY_PRESS,
        miryoku_core::engine::HOLD_TRIGGER_ON_RELEASE
    );
    println!("tapping term {}", TAPPING_TERM_MS);

    println!(
        "-- A: LT (left middle thumb = Nav on hold, Spc on tap): press LT, press a right-hand \
         key (M), release LT, release M -- a cross-hand roll"
    );
    let mut e = Engine::new();
    println!(" start layer {:?}", e.layer());
    e.key(0, Side::Left, 3, 3, true);
    drain(&mut e, "press LT");
    e.key(30, Side::Right, 1, 1, true);
    println!(" layer now {:?}", e.layer());
    drain(&mut e, "press key");
    e.key(60, Side::Left, 3, 3, false);
    println!(" layer now {:?}", e.layer());
    drain(&mut e, "release LT");
    e.key(90, Side::Right, 1, 1, false);
    drain(&mut e, "release key");
    println!(" final layer {:?} mods {}", e.layer(), e.keyboard().mods);

    println!("-- B: MT (left home S = Ctrl on hold, S on tap): same roll");
    let mut e = Engine::new();
    e.key(0, Side::Left, 1, 2, true);
    drain(&mut e, "press MT");
    e.key(30, Side::Right, 1, 4, true);
    println!(" mods now {:#04x}", e.keyboard().mods);
    drain(&mut e, "press key");
    e.key(60, Side::Left, 1, 2, false);
    println!(" mods now {:#04x}", e.keyboard().mods);
    drain(&mut e, "release MT");
    e.key(90, Side::Right, 1, 4, false);
    drain(&mut e, "release key");
    println!(" final mods {:#04x}", e.keyboard().mods);

    println!("-- C: same as B but the MT is still down when the term expires");
    let mut e = Engine::new();
    e.key(0, Side::Left, 1, 2, true);
    for t in 1..=TAPPING_TERM_MS + 10 {
        e.tick(t);
    }
    drain(&mut e, "press MT, tick past the term");
    e.key(230, Side::Right, 1, 4, true);
    drain(&mut e, "press key");
    e.key(260, Side::Left, 1, 2, false);
    drain(&mut e, "release MT");
    e.key(290, Side::Right, 1, 4, false);
    drain(&mut e, "release key");

    println!("-- D: a clean LT tap, then the letter (no overlap)");
    let mut e = Engine::new();
    e.key(0, Side::Left, 3, 3, true);
    e.key(20, Side::Left, 3, 3, false);
    drain(&mut e, "LT tap");
    e.key(40, Side::Right, 1, 1, true);
    e.key(60, Side::Right, 1, 1, false);
    drain(&mut e, "key");

    println!("-- E: nested tap -- press MT, press M, release M, release MT");
    let mut e = Engine::new();
    e.key(0, Side::Left, 1, 2, true);
    e.key(30, Side::Right, 1, 4, true);
    drain(&mut e, "press MT, press M");
    e.key(40, Side::Right, 1, 4, false);
    drain(&mut e, "release M");
    e.key(60, Side::Left, 1, 2, false);
    drain(&mut e, "release MT");
}
