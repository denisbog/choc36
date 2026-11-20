//! Status LED: the module's on-board RGB LED (common anode, so LOW = on).
//!
//! The only status output this board has, and it has to say *what* is
//! happening from across the desk.  Two axes, so that a colour-blind user still
//! reads it:
//!
//! * **colour is the meaning** -- blue = radio (advertising, link lost),
//!   cyan = securing the link, green = success/alive, yellow = low cell,
//!   red = fault, white = going to sleep;
//! * **rhythm is the urgency** -- slow blink = waiting, double blink = right
//!   now, fast triple = shutting down.
//!
//! ## The battery rule
//!
//! One die is ~1-5 mA against the ~1.5 uA System OFF budget of a sleeping half,
//! so **only a USB-powered half may show a steady light**.  Every state that
//! matters on battery is a short transient (a few hundred ms) and the steady
//! state there is dark.  A white (all three dies at once) sequence is the
//! brightest thing this code emits and still costs ~1 uAh -- but it is also the
//! pattern most likely to dip a weak cell's rail, which is why the battery
//! states take precedence over it in the LED block of `main.rs`.
//!
//! ## Usage
//!
//! The scan loop calls [`Rgb::update`] once per pass with the *level* state
//! (USB? advertising? battery?): cheap, non-blocking, and it restarts the
//! pattern only when that state changes, so the blink phase stays stable.
//! One-shot events (the green "bonded"/"awake" confirmation, the red error) go
//! through [`Rgb::play`], which always restarts and is left undisturbed by
//! [`Rgb::update`] until it has finished -- otherwise the level state would cut
//! the confirmation short one millisecond later.
//!
//! Only the paths that leave the loop (light sleep, System OFF) animate with
//! [`Rgb::run`], because nothing would drive the pattern afterwards.

use embassy_nrf::gpio::Level;
use embassy_nrf::peripherals::{P0_06, P0_26, P0_30, PWM0};
use embassy_nrf::pwm::{DutyCycle, Prescaler, SimpleConfig, SimplePwm};
use embassy_nrf::Peri;
use embassy_time::{Duration, Timer};

/// PWM top value: the duty cycle is counted in 1/1000 of the period.
const MAX_DUTY: u16 = 1_000;

/// Brightness of a lit die, in 1/1000 of full drive.
///
/// Full drive on a 3-in-1 LED is blinding on a desk keyboard, and three dies at
/// once (yellow, cyan, white) is 3x that, so every colour here is the same
/// fraction of full.  Raise it towards `MAX_DUTY` for a brighter light, drop it
/// to ~100 (even ~50) for a night-time one; the *colours* are unaffected, only
/// the intensity, so no threshold or pattern changes with it.
const BRIGHTNESS: u16 = 80;

/// Polarity, the one thing that is easy to get wrong here:
/// [`DutyCycle::normal`] means "**HIGH while the counter is at or above the duty
/// value**", so the value is *not* the high time.  With the pin HIGH for
/// `(MAX_DUTY - value)` of the period and a common-anode LED (LOW = lit), the lit
/// fraction is `value / MAX_DUTY` -- i.e. the value *is* the brightness.  Getting
/// this backwards (value = 1000 for "off") lights all three dies at full drive.
///
/// Lit: the pin is LOW for `BRIGHTNESS` of the period, HIGH for the rest.
const fn lit_duty() -> DutyCycle {
    DutyCycle::normal(BRIGHTNESS)
}

/// Dark: HIGH for the whole period (counter is never below 0).
const fn off_duty() -> DutyCycle {
    DutyCycle::normal(0)
}

/// What the LED shows.  Mixed colours (yellow, cyan, white) are the "special
/// event" set: rare on purpose, so a new state can be added later without
/// redefining the three primary meanings.
// `Cyan` is only constructed by the Bluetooth build (the pairing indicator);
// keeping the whole palette in one place is worth the allow in the USB-only one.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Off,
    Red,
    Green,
    Blue,
    Yellow,
    Cyan,
    White,
}

impl Color {

    /// Short name, for the one log line that says what the LED decided (the
    /// light itself is not visible in a serial capture).
    pub fn name(self) -> &'static str {
        match self {
            Color::Off => "off",
            Color::Red => "red",
            Color::Green => "green",
            Color::Blue => "blue",
            Color::Yellow => "yellow",
            Color::Cyan => "cyan",
            Color::White => "white",
        }
    }
    /// Lit dies, in pin order `[red, green, blue]`.
    fn dies(self) -> [bool; 3] {
        match self {
            Color::Off => [false, false, false],
            Color::Red => [true, false, false],
            Color::Green => [false, true, false],
            Color::Blue => [false, false, true],
            Color::Yellow => [true, true, false],
            Color::Cyan => [false, true, true],
            Color::White => [true, true, true],
        }
    }
}

/// A whole LED "program": either a level (dark, steady, repeating blink) or a
/// one-shot pulse sequence for an event.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    /// Dark.  The normal state of a half running on battery.
    Off,
    /// Steady on.  Only for a half whose USB host powers it.
    Solid(Color),
    /// `on_ms` lit, `off_ms` dark, repeating.
    Blink {
        color: Color,
        on_ms: u32,
        off_ms: u32,
    },
    /// One-shot: `seq` alternates lit / dark durations in milliseconds, starting
    /// lit; after the last step the LED stays dark.  An odd length therefore
    /// ends on a lit pulse, which is what a "double blink" is.
    Pulses { color: Color, seq: &'static [u32] },
}

impl Pattern {
    /// The colour at `t` milliseconds after the pattern started.
    fn color_at(self, t: u32) -> Color {
        match self {
            Pattern::Off => Color::Off,
            Pattern::Solid(color) => color,
            Pattern::Blink {
                color,
                on_ms,
                off_ms,
            } => {
                let period = on_ms.saturating_add(off_ms).max(1);
                if t % period < on_ms {
                    color
                } else {
                    Color::Off
                }
            }
            Pattern::Pulses { color, seq } => {
                let mut end = 0u32;
                for (step, ms) in seq.iter().enumerate() {
                    end = end.wrapping_add(*ms);
                    if t < end {
                        // Even steps are lit, odd steps are the gaps.
                        return if step % 2 == 0 { color } else { Color::Off };
                    }
                }
                // Past the end of the sequence, and for an empty one.
                Color::Off
            }
        }
    }

    /// Total length of a one-shot sequence; `0` for the patterns that never end.
    fn total_ms(self) -> u32 {
        match self {
            Pattern::Pulses { seq, .. } => seq.iter().fold(0u32, |acc, ms| acc.wrapping_add(*ms)),
            _ => 0,
        }
    }
}

/// The three dies of the on-board LED, low = lit (common anode), driven through
/// one PWM peripheral so "lit" is a duty cycle rather than full current.
pub struct Rgb {
    pwm: SimplePwm<'static>,
    /// What the pins are showing now: the duty registers are only rewritten when
    /// this changes, because a scan-loop pass is 1 ms and each write is a DMA
    /// transfer.
    shown: Color,
    pattern: Pattern,
    /// `now_ms` when `pattern` was (re)started; the caller's clock, not ours,
    /// so the pattern lines up with the rest of the 1 ms scan loop.
    started_ms: u32,
}

impl Rgb {
    /// All three dies dark to begin with: the pins must never be left floating
    /// (common anode would light them) and boot is not a lit state.
    ///
    /// PWM rather than plain GPIOs for one reason: brightness.  Plain outputs
    /// are all-or-nothing at ~13 mA per die, which is far too bright on a desk;
    /// a duty cycle gives the same colours at a fraction of both the light and
    /// the current.  16 MHz / 16 = 1 MHz counter, / 1000 = **1 kHz**, well above
    /// anything the eye or a phone camera sees.
    pub fn new(
        pwm: Peri<'static, PWM0>,
        red: Peri<'static, P0_26>,
        green: Peri<'static, P0_30>,
        blue: Peri<'static, P0_06>,
    ) -> Self {
        // `SimpleConfig` is non-exhaustive, so start from its defaults and
        // override: 1 kHz, and pins HIGH (dark) when the peripheral is off --
        // the safe state for a common-anode LED.
        let mut config = SimpleConfig::default();
        config.prescaler = Prescaler::Div16;
        config.max_duty = MAX_DUTY;
        config.ch0_idle_level = Level::High;
        config.ch1_idle_level = Level::High;
        config.ch2_idle_level = Level::High;
        config.ch3_idle_level = Level::High;
        let mut pwm = SimplePwm::new_3ch(pwm, red, green, blue, &config);
        // Enable first: the sequence load below is what produces the waveform,
        // and it is ignored while the counter is stopped.
        pwm.enable();
        pwm.set_all_duties([off_duty(), off_duty(), off_duty(), off_duty()]);
        Self {
            pwm,
            shown: Color::Off,
            pattern: Pattern::Off,
            started_ms: 0,
        }
    }

    /// Light the given dies and nothing else, at [`BRIGHTNESS`].
    pub fn show(&mut self, color: Color) {
        if color == self.shown {
            return;
        }
        self.shown = color;
        if !self.pwm.is_enabled() {
            // Woken from a light sleep that parked the peripheral.
            self.pwm.enable();
        }
        let dies = color.dies();
        let on = lit_duty();
        let duty = |lit: bool| if lit { on } else { off_duty() };
        // One DMA transfer for all four channels (channel 3 has no pin).
        self.pwm.set_all_duties([
            duty(dies[0]),
            duty(dies[1]),
            duty(dies[2]),
            off_duty(),
        ]);
    }

    /// Dark **and** the PWM stopped, for a light sleep: the counter would
    /// otherwise keep ticking for the whole sleep (~10 uA against a 3 uA stage).
    /// The dies are set dark first so the pins do not hold a lit level while the
    /// peripheral is off; the next [`Rgb::show`] re-enables it.
    pub fn park(&mut self) {
        self.show(Color::Off);
        self.pwm.disable();
    }

    pub fn off(&mut self) {
        self.show(Color::Off);
    }

    /// Apply the **level** state, restarting only when it changed since the last
    /// call.  Called every pass of the scan loop, hence the change check: without
    /// it a 500/500 blink would be re-anchored 1000 times a second and never
    /// appear to blink at all.
    pub fn update(&mut self, pattern: Pattern, now_ms: u32) {
        if pattern != self.pattern {
            self.start(pattern, now_ms);
        }
        self.paint(now_ms);
    }

    /// Play a **one-shot event**, always from its first step.
    pub fn play(&mut self, pattern: Pattern, now_ms: u32) {
        self.start(pattern, now_ms);
        self.paint(now_ms);
    }

    /// True while a one-shot is still playing: the level state must keep its
    /// hands off until then (see the LED block in `main.rs`).
    pub fn animating(&self, now_ms: u32) -> bool {
        let total = self.pattern.total_ms();
        total != 0 && now_ms.wrapping_sub(self.started_ms) < total
    }

    fn start(&mut self, pattern: Pattern, now_ms: u32) {
        self.pattern = pattern;
        self.started_ms = now_ms;
    }

    fn paint(&mut self, now_ms: u32) {
        self.show(self.pattern.color_at(now_ms.wrapping_sub(self.started_ms)));
    }

    /// Play a one-shot to completion, **blocking**.  For the paths that are
    /// leaving the scan loop (light sleep, System OFF), where no `update` call
    /// will come to animate anything.
    pub async fn run(&mut self, pattern: Pattern) {
        match pattern {
            Pattern::Pulses { color, seq } => {
                for (step, ms) in seq.iter().enumerate() {
                    self.show(if step % 2 == 0 { color } else { Color::Off });
                    Timer::after(Duration::from_millis(u64::from(*ms))).await;
                }
                self.off();
            }
            // Not a one-shot: show it and return, the caller keeps the state.
            level => self.show(level.color_at(0)),
        }
        self.start(Pattern::Off, 0);
    }

    /// Red, green, blue once, ~100 ms each: proves in a log-free boot that every
    /// die and every pin works (a dead channel is otherwise invisible until the
    /// colour it stands for is needed).  Blocking, ~540 ms, before USB comes up.
    pub async fn self_test(&mut self) {
        for color in [Color::Red, Color::Green, Color::Blue] {
            self.show(color);
            Timer::after(Duration::from_millis(100)).await;
            self.off();
            Timer::after(Duration::from_millis(80)).await;
        }
    }
}
