//! Layer stack, tap-hold decisions and HID report generation.
//!
//! The engine is fed debounced matrix events (`Engine::key`) and a periodic
//! `Engine::tick`, and queues HID reports that the USB task sends.
//!
//! Timing behaviour is the one Miryoku/QMK users expect from a thumb
//! layer-tap and a home-row mod:
//!
//! * a layer-tap becomes a **hold** as soon as another key is pressed, or when
//!   it is held for [`TAPPING_TERM_MS`]; if it is released earlier it emits the
//!   tap key.
//! * a mod-tap becomes a **hold** when it is held for [`TAPPING_TERM_MS`], and,
//!   with the `chordal-hold` or `hold-on-other-key-press` cargo feature, as soon
//!   as another key goes down — [`CHORDAL_HOLD`] only for a key on the *other*
//!   half, so same-hand rolls keep their letters; [`HOLD_ON_OTHER_KEY_PRESS`]
//!   for any key, which is faster to chord and blunter.  Without either,
//!   interrupting a mod-tap does *not* trigger the modifier, which is what
//!   keeps fast typing from swallowing the letter (QMK's default: a resolved
//!   mod-tap never emits its tap).
//!
//! A layer-tap is not affected by either: the layer has to be in effect before
//! the new key is looked up, so it always resolves on the other press.

use crate::action::{Action, MouseAction};
use crate::keymap::{self, Layer, Side, COLS, NKEYS};
use crate::report::{ConsumerReport, KeyboardReport, MouseReport, Report};

/// How long a dual-function key must be held to become a hold, in ms.
pub const TAPPING_TERM_MS: u32 = 200;

/// If true, a mod-tap chords only with a key on the **other half** — QMK's
/// `CHORDAL_HOLD`.
///
/// A cross-half chord (`Ctrl` on the left, `M` on the right) resolves on the
/// press of the second key, exactly like [`HOLD_ON_OTHER_KEY_PRESS`].  A
/// same-hand roll is left alone, so the home-row letters survive fast typing
/// (`The`, `she`, `is` keep their first letter): the split knows every key's
/// hand, so "did the typist mean a chord?" gets a better answer than "always".
///
/// Set at build time: `cargo build --release --features chordal-hold`, or
/// `CHORDAL_HOLD=1 ./build.sh`.  Prefer this over
/// [`HOLD_ON_OTHER_KEY_PRESS`]; with both features on, this one is what decides
/// for same-hand keys.  It is also that flag's weaker half, so a mod-tap still
/// waits out [`TAPPING_TERM_MS`] when the chord is on one hand.
pub const CHORDAL_HOLD: bool = cfg!(feature = "chordal-hold");

/// If true, a mod-tap becomes its hold as soon as another key goes down,
/// without waiting out [`TAPPING_TERM_MS`] — QMK's `HOLD_ON_OTHER_KEY_PRESS`.
/// (QMK's `PERMISSIVE_HOLD` is the weaker variant: it only fires once the
/// interrupting key has been *released*, and applies the modifier retroactively.)
///
/// Implied by [`CHORDAL_HOLD`], which is this restricted to the other half.
///
/// Set at build time, never at runtime: `cargo build --release --features
/// hold-on-other-key-press`, or `HOLD_ON_OTHER_KEY_PRESS=1 ./build.sh`.  Off by
/// default: a mod-tap that resolves to a hold never emits its tap letter, so a
/// fast roll over a home-row key loses that letter.
pub const HOLD_ON_OTHER_KEY_PRESS: bool =
    CHORDAL_HOLD || cfg!(feature = "hold-on-other-key-press");

/// Mouse movement per report, and how often movement repeats while held.
pub const MOUSE_STEP: i8 = 6;
pub const MOUSE_WHEEL_STEP: i8 = 1;
pub const MOUSE_REPEAT_MS: u32 = 12;

const QUEUE: usize = 8;
const MAX_KEYS: usize = 6;
const LAYER_STACK: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hold {
    Mod(u8),
    Layer(Layer),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyState {
    /// Nothing pressed.
    Idle,
    /// A plain action is being held.
    Active(Action),
    /// A dual-function key was pressed but is not resolved yet.
    Pending {
        tap: Action,
        hold: Hold,
        started: u32,
    },
    /// A dual-function key resolved to its hold function.
    Held(Hold),
}

/// Key event source -> HID reports.
/// Both halves' key states live side by side: `hand * NKEYS + row * COLS + col`.
const SLOTS: usize = 2 * NKEYS;

pub struct Engine {
    keys: [KeyState; SLOTS],
    layers: [Layer; LAYER_STACK],
    depth: usize,
    /// Modifiers held by `Action::Mod` keys.
    press_mods: u8,
    /// Modifiers held by resolved `Action::Mt` keys.
    hold_mods: u8,
    down: [u8; MAX_KEYS],
    ndown: usize,
    /// Consumer usage currently held (0 = none).
    consumer: u16,
    buttons: u8,
    dx: i8,
    dy: i8,
    wheel: i8,
    last_mouse_at: u32,
    queue: [Option<Report>; QUEUE],
    head: usize,
    tail: usize,
    last_kbd: KeyboardReport,
    last_mouse: MouseReport,
    last_consumer: ConsumerReport,
    /// Which half asked for the bootloader, once one has (`None` = nobody).
    boot: Option<Side>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        let mut layers = [Layer::Base; LAYER_STACK];
        layers[0] = Layer::Base;
        Self {
            keys: [KeyState::Idle; SLOTS],
            layers,
            depth: 1,
            press_mods: 0,
            hold_mods: 0,
            down: [0; MAX_KEYS],
            ndown: 0,
            consumer: 0,
            buttons: 0,
            dx: 0,
            dy: 0,
            wheel: 0,
            last_mouse_at: 0,
            queue: [None; QUEUE],
            head: 0,
            tail: 0,
            last_kbd: KeyboardReport::default(),
            last_mouse: MouseReport::default(),
            last_consumer: ConsumerReport::default(),
            boot: None,
        }
    }

    /// What the key at `hand`/`row`/`col` does **on the current layer stack**.
    ///
    /// For the boot-trigger diagnostics: the firmware can report what it thinks a
    /// press means, which is otherwise only visible as whatever the host types.
    pub fn action_at(&self, hand: Side, row: usize, col: usize) -> Action {
        if row >= keymap::ROWS || col >= COLS {
            return Action::None;
        }
        self.action_for(slot(hand, row, col))
    }

    /// Layer currently on top of the stack.
    pub fn layer(&self) -> Layer {
        self.layers[self.depth - 1]
    }

    /// True if the layer is anywhere in the stack (used for the `Button`
    /// modifier of the thumb keys).
    pub fn has_layer(&self, layer: Layer) -> bool {
        self.layers[..self.depth].contains(&layer)
    }

    /// Keyboard state as it would be reported right now.
    pub fn keyboard(&self) -> KeyboardReport {
        let mut mods = self.press_mods | self.hold_mods;
        for st in self.keys.iter() {
            if let KeyState::Active(Action::Key { mods: m, .. }) = st {
                mods |= *m;
            }
        }
        KeyboardReport {
            mods,
            keys: self.down,
        }
    }

    /// Which **half** asked for the bootloader, if any; clears the flag.
    ///
    /// It has to say *which* half: the peer's matrix is fed into this same
    /// engine (that is the point -- a thumb on one hand changes the other hand's
    /// keys), so a `BOOT` key pressed on the other half would otherwise boot
    /// this one, leaving the half that was pressed untouched and the one that
    /// was not sitting in DFU.
    pub fn take_boot(&mut self) -> Option<Side> {
        self.boot.take()
    }

    /// Pop the next queued report.
    pub fn next_report(&mut self) -> Option<Report> {
        if self.head == self.tail {
            return None;
        }
        let r = self.queue[self.head].take();
        self.head = (self.head + 1) % QUEUE;
        r
    }

    // ------------------------------------------------------------ events

    /// A debounced matrix change from one half.
    pub fn key(&mut self, now_ms: u32, hand: Side, row: usize, col: usize, pressed: bool) {
        if row >= keymap::ROWS || col >= COLS {
            return;
        }
        let idx = slot(hand, row, col);
        if pressed {
            self.press(now_ms, idx);
        } else {
            self.release(idx);
        }
    }

    /// Release everything one half is holding, without emitting its tap
    /// functions.  Used when the split peer disappears.
    pub fn release_hand(&mut self, hand: Side) {
        for idx in 0..NKEYS {
            let idx = hand as usize * NKEYS + idx;
            match self.keys[idx] {
                KeyState::Idle => {}
                KeyState::Active(action) => {
                    self.keys[idx] = KeyState::Idle;
                    self.deactivate(action);
                }
                KeyState::Pending { .. } => self.keys[idx] = KeyState::Idle,
                KeyState::Held(hold) => {
                    self.keys[idx] = KeyState::Idle;
                    self.release_hold(hold);
                }
            }
        }
    }

    /// Periodic tick: resolves tap-holds that timed out and repeats mouse motion.
    pub fn tick(&mut self, now_ms: u32) {
        for idx in 0..SLOTS {
            if let KeyState::Pending { started, .. } = self.keys[idx] {
                if now_ms.wrapping_sub(started) >= TAPPING_TERM_MS {
                    self.resolve_hold(now_ms, idx);
                }
            }
        }
        if self.dx != 0 || self.dy != 0 || self.wheel != 0 {
            if now_ms.wrapping_sub(self.last_mouse_at) >= MOUSE_REPEAT_MS {
                let report = MouseReport {
                    buttons: self.buttons,
                    dx: self.dx,
                    dy: self.dy,
                    wheel: self.wheel,
                };
                self.push(report);
                self.last_mouse = report;
                self.last_mouse_at = now_ms;
            }
        }
    }

    fn press(&mut self, now_ms: u32, idx: usize) {
        // Layer holds have to be in effect before the new key is looked up,
        // otherwise "hold nav, tap H" would emit H instead of Left.
        for i in 0..SLOTS {
            if i != idx {
                if let KeyState::Pending {
                    hold: Hold::Layer(_), ..
                } = self.keys[i]
                {
                    self.resolve_hold(now_ms, i);
                }
            }
        }
        // A mod-tap can be resolved by this press instead of by the tapping
        // term.  Only mod-taps: the layer-taps above have already resolved.
        if HOLD_ON_OTHER_KEY_PRESS {
            for i in 0..SLOTS {
                if i == idx
                    || !matches!(self.keys[i], KeyState::Pending { hold: Hold::Mod(_), .. })
                {
                    continue;
                }
                // Chordal hold: a chord is a key on the other half.  A same-hand
                // roll is a letter, so it keeps its tap (`The`, `she`, `is`).
                if CHORDAL_HOLD && split(i).1 == split(idx).1 {
                    continue;
                }
                self.resolve_hold(now_ms, i);
            }
        }

        let action = self.action_for(idx);
        match action {
            Action::Mt { mods, usage } => {
                self.keys[idx] = KeyState::Pending {
                    tap: Action::Key { mods: 0, usage },
                    hold: Hold::Mod(mods),
                    started: now_ms,
                };
            }
            Action::Lt { layer, usage } => {
                self.keys[idx] = KeyState::Pending {
                    tap: Action::Key { mods: 0, usage },
                    hold: Hold::Layer(layer),
                    started: now_ms,
                };
            }
            other => self.activate(idx, other),
        }
    }

    fn release(&mut self, idx: usize) {
        match self.keys[idx] {
            KeyState::Idle => {}
            KeyState::Active(action) => {
                // Clear the state first: `update_mouse` recomputes the held
                // mouse actions from the key states.
                self.keys[idx] = KeyState::Idle;
                self.deactivate(action);
            }
            KeyState::Pending { tap, .. } => {
                // Short press: emit the tap key as its own report.
                self.keys[idx] = KeyState::Active(tap);
                self.activate(idx, tap);
                self.deactivate(tap);
                self.keys[idx] = KeyState::Idle;
            }
            KeyState::Held(hold) => {
                self.keys[idx] = KeyState::Idle;
                self.release_hold(hold);
            }
        }
    }

    /// Turn a pending dual-function key into its hold function.
    fn resolve_hold(&mut self, _now_ms: u32, idx: usize) {
        let KeyState::Pending { hold, .. } = self.keys[idx] else {
            return;
        };
        self.keys[idx] = KeyState::Held(hold);
        match hold {
            Hold::Mod(m) => {
                self.hold_mods |= m;
                self.emit_keyboard();
            }
            Hold::Layer(l) => self.push_layer(l),
        }
    }

    fn release_hold(&mut self, hold: Hold) {
        match hold {
            Hold::Mod(m) => {
                self.hold_mods &= !m;
                self.emit_keyboard();
            }
            Hold::Layer(l) => self.pop_layer(l),
        }
    }

    fn action_for(&self, idx: usize) -> Action {
        let (_, hand, row, col) = split(idx);
        let table = self.layer().hand_table(hand);
        if keymap::is_thumb(row, col) {
            table.thumbs[keymap::thumb_index(col)]
        } else if row < 3 {
            table.keys[row][col]
        } else {
            Action::None // row 3 columns 0 and 1 are not wired
        }
    }

    // ------------------------------------------------------------ actions

    fn activate(&mut self, idx: usize, action: Action) {
        self.keys[idx] = KeyState::Active(action);
        match action {
            Action::None => {}
            Action::Key { usage, .. } => {
                self.add_key(usage);
                self.emit_keyboard();
            }
            Action::Mod(m) => {
                self.press_mods |= m;
                self.emit_keyboard();
            }
            Action::Layer(l) => self.push_layer(l),
            Action::Bootloader => self.boot = Some(hand_of(idx)),
            Action::Mouse(_) => self.update_mouse(0),
            Action::Consumer(usage) => {
                self.consumer = usage;
                self.emit_consumer();
            }
            Action::Mt { .. } | Action::Lt { .. } => {}
        }
    }

    fn deactivate(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Key { usage, .. } => {
                self.remove_key(usage);
                self.emit_keyboard();
            }
            Action::Mod(m) => {
                self.press_mods &= !m;
                self.emit_keyboard();
            }
            Action::Layer(l) => self.pop_layer(l),
            Action::Bootloader => {}
            Action::Mouse(_) => self.update_mouse(0),
            Action::Consumer(usage) => {
                if self.consumer == usage {
                    self.consumer = 0;
                    self.emit_consumer();
                }
            }
            Action::Mt { .. } | Action::Lt { .. } => {}
        }
    }

    fn add_key(&mut self, usage: u8) {
        if usage == 0 || self.down[..self.ndown].contains(&usage) {
            return;
        }
        if self.ndown < MAX_KEYS {
            self.down[self.ndown] = usage;
            self.ndown += 1;
        }
    }

    fn remove_key(&mut self, usage: u8) {
        if let Some(pos) = self.down[..self.ndown].iter().position(|u| *u == usage) {
            for i in pos..self.ndown - 1 {
                self.down[i] = self.down[i + 1];
            }
            self.ndown -= 1;
            self.down[self.ndown] = 0;
        }
    }

    fn update_mouse(&mut self, now_ms: u32) {
        let (mut buttons, mut dx, mut dy, mut wheel) = (0u8, 0i8, 0i8, 0i8);
        for st in self.keys.iter() {
            let KeyState::Active(Action::Mouse(m)) = st else {
                continue;
            };
            match m {
                MouseAction::Btn(b) => buttons |= 1 << (b - 1),
                MouseAction::MoveLeft => dx -= MOUSE_STEP,
                MouseAction::MoveRight => dx += MOUSE_STEP,
                MouseAction::MoveUp => dy -= MOUSE_STEP,
                MouseAction::MoveDown => dy += MOUSE_STEP,
                MouseAction::WheelLeft => wheel -= MOUSE_WHEEL_STEP,
                MouseAction::WheelRight => wheel += MOUSE_WHEEL_STEP,
                MouseAction::WheelUp => wheel -= MOUSE_WHEEL_STEP,
                MouseAction::WheelDown => wheel += MOUSE_WHEEL_STEP,
            }
        }
        let changed = (buttons, dx, dy, wheel) != (self.buttons, self.dx, self.dy, self.wheel);
        self.buttons = buttons;
        self.dx = dx;
        self.dy = dy;
        self.wheel = wheel;
        if changed || buttons != self.last_mouse.buttons {
            let report = MouseReport {
                buttons,
                dx,
                dy,
                wheel,
            };
            self.push(report);
            self.last_mouse = report;
            self.last_mouse_at = now_ms;
        }
    }

    // ------------------------------------------------------------ layers

    fn push_layer(&mut self, layer: Layer) {
        if self.depth < LAYER_STACK {
            self.layers[self.depth] = layer;
            self.depth += 1;
        }
    }

    fn pop_layer(&mut self, layer: Layer) {
        if let Some(pos) = self.layers[..self.depth].iter().rposition(|l| *l == layer) {
            if pos == 0 {
                return; // the base layer is never popped
            }
            for i in pos..self.depth - 1 {
                self.layers[i] = self.layers[i + 1];
            }
            self.depth -= 1;
        }
    }

    // ------------------------------------------------------------ reports

    fn emit_keyboard(&mut self) {
        let report = self.keyboard();
        if report != self.last_kbd {
            self.last_kbd = report;
            self.push(report);
        }
    }

    /// Publish the consumer report if the held consumer usage changed.
    fn emit_consumer(&mut self) {
        let report = ConsumerReport {
            usage: self.consumer,
        };
        if report != self.last_consumer {
            self.last_consumer = report;
            self.push(report);
        }
    }

    /// True if a consumer (volume/transport) key is held.
    pub fn consumer(&self) -> ConsumerReport {
        ConsumerReport {
            usage: self.consumer,
        }
    }

    fn push(&mut self, report: impl Into<Report>) {
        let next = (self.tail + 1) % QUEUE;
        if next == self.head {
            return; // queue full: drop, the next event will resend the state
        }
        self.queue[self.tail] = Some(report.into());
        self.tail = next;
    }
}

/// `idx` -> (slot, hand, row, col)
const fn split(idx: usize) -> (usize, Side, usize, usize) {
    let hand = if idx >= NKEYS { Side::Right } else { Side::Left };
    let local = idx % NKEYS;
    (idx, hand, local / COLS, local % COLS)
}

/// (hand, row, col) -> slot
const fn slot(hand: Side, row: usize, col: usize) -> usize {
    hand as usize * NKEYS + row * COLS + col
}

/// The half a slot belongs to -- the inverse of [`slot`]'s hand offset.
const fn hand_of(idx: usize) -> Side {
    if idx >= NKEYS {
        Side::Right
    } else {
        Side::Left
    }
}

impl From<KeyboardReport> for Report {
    fn from(r: KeyboardReport) -> Self {
        Report::Keyboard(r)
    }
}

impl From<ConsumerReport> for Report {
    fn from(r: ConsumerReport) -> Self {
        Report::Consumer(r)
    }
}

impl From<MouseReport> for Report {
    fn from(r: MouseReport) -> Self {
        Report::Mouse(r)
    }
}
