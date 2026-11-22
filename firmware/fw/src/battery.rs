//! Battery voltage monitoring and **over-discharge cutoff**.
//!
//! ## Why this exists
//!
//! The module's charger (LTH7R / TP4054 class) only protects the cell against
//! *over*charge.  Nothing on the board stops the nRF from draining a Li-ion
//! cell to 0 V, which permanently damages it (copper dissolution, lithium
//! plating) and makes the next charge a fire risk.  The 3.3 V rail is no
//! protection either: the regulator drops out around 3.4 V, so the MCU browns
//! out and resets while the cell is still connected and still discharging
//! through the LDO + charger leakage.
//!
//! So this module samples the cell, warns at [`WARN_MV`], and at [`CUTOFF_MV`]
//! parks the whole MCU in System OFF (~1.5 uA) until the user presses a key.
//! While the cell is below [`RECOVER_MV`] the wake-up just blinks and shuts
//! down again, so a dead cell is not cycled by an idle board.
//!
//! ## Where the voltage comes from
//!
//! See [`SOURCE`].  The module in this project (Seeed XIAO nRF52840 and its
//! "Super 52840" clones) carries its own divider:
//!
//! ```text
//! BAT+ --[1 M]--+-- P0.31 (AIN7)
//!               |
//!            [510 k]  <- switched by P0.14 (READ_BAT_ENABLE, active low)
//!               |
//!              GND
//! ```
//!
//! 4.2 V at the cell becomes 1.42 V at the pin, which fits the 2.4 V SAADC
//! full scale used below.  [`Monitor`] holds P0.14 low for its whole lifetime
//! (2.3 uA through the divider, which is nothing next to the LDO and charger
//! leakage).  Seeed's own advice is *not* to drive P0.14 high: with the divider
//! disconnected and a full cell, P0.31 sits at ~3.6 V, right at the pin's
//! absolute maximum.
//!
//! Boards without that divider can use an external one on D5 (P0.05 / AIN3);
//! see [`Source::ExternalDivider`].

use core::sync::atomic::{AtomicU16, AtomicU8, Ordering};

use defmt::{debug, info, warn};
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::saadc::{
    ChannelConfig, Config as AdcConfig, Gain, Oversample, Reference, Resolution, Saadc, Time,
};
use embassy_nrf::{bind_interrupts, pac, peripherals, saadc, Peri};
use embassy_time::{Duration, Timer};

bind_interrupts!(struct Irqs {
    SAADC => saadc::InterruptHandler;
});

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Where the cell voltage is measured.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The module's own divider on P0.31, gated by P0.14.  1 M / 510 k = 1/2.96.
    ModuleDivider,
    /// An external divider from BAT+ to D5 (P0.05), 1 M top / 2 M bottom
    /// (1/3).  Requires two resistors and a wire on the carrier board.
    #[allow(dead_code)] // selected by editing `SOURCE` below
    ExternalDivider,
}

/// The sense actually wired on this half.  **Change this if [`Monitor::run`]
/// logs "battery voltage unreadable"** -- see the boot log line it prints.
pub const SOURCE: Source = Source::ModuleDivider;

/// Divider in use: `(full, lower)` in ohms.
const DIVIDER: (u32, u32) = match SOURCE {
    Source::ModuleDivider => (1_510_000, 510_000),
    Source::ExternalDivider => (3_000_000, 1_000_000),
};

/// SAADC full scale in mV at the pin: 0.6 V internal reference, gain 1/4.
const PIN_FULL_SCALE_MV: u32 = 2400;
/// Conversions averaged per reading.
const SAMPLES: usize = 8;
/// SAADC resolution in bits (must match [`AdcConfig`] below).
const RESOLUTION_BITS: u32 = 12;

/// Blink/short-period used right after boot and while the cell is critical,
/// so a dead cell is caught in seconds instead of half a minute.
const FAST_PERIOD: Duration = Duration::from_secs(2);
const FAST_SAMPLES: u8 = 3;
/// Normal sampling period.
const SAMPLE_PERIOD: Duration = Duration::from_secs(30);

/// Below this the LED warns; the board keeps working.
pub const WARN_MV: u16 = 3600;
/// Below this (for [`CUTOFF_SAMPLES`] readings in a row) the board shuts down.
///
/// 3.45 V leaves ~15 % in a 3000 mAh cell and stays above the LDO's dropout,
/// which is the real limit on this board: a 3.3 V LDO needs ~3.4 V in.
pub const CUTOFF_MV: u16 = 3450;
/// Cutoff is only taken after this many consecutive low readings.
const CUTOFF_SAMPLES: u8 = 3;
/// A reading above this clears the low counter -- i.e. plugging USB (the
/// charger lifts the rail long before the cell itself has charged) recovers
/// the board without a power cycle.
pub const RECOVER_MV: u16 = 3700;

/// Readings outside this window are not acted on at all: with no divider
/// populated the pin floats or clamps, and a wrong reading must never shut the
/// keyboard down.  (A *real* cell below 2.0 V is still "unplausible" here --
/// the charger owns that case, and the pin would be measuring the charge rail.)
const PLAUSIBLE_MV: (u16, u16) = (2000, 4600);

// ---------------------------------------------------------------------------
// Published state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No usable reading (no divider, no cell, or a clamped/saturated pin).
    Unknown = 0,
    Good = 1,
    /// Cell is low: warn with an LED blink, keep typing.
    Low = 2,
    /// Cell is at/below the cutoff: the caller must call [`cutoff`] now.
    Critical = 3,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            State::Unknown => "unknown",
            State::Good => "good",
            State::Low => "low",
            State::Critical => "critical",
        }
    }
}

/// Last good reading in mV, 0 when unknown.
static CELL_MV: AtomicU16 = AtomicU16::new(0);
static STATE: AtomicU8 = AtomicU8::new(State::Unknown as u8);

/// Last measured cell voltage, if a plausible one has been seen.
pub fn millivolts() -> Option<u16> {
    match CELL_MV.load(Ordering::Relaxed) {
        0 => None,
        mv => Some(mv),
    }
}

/// State of charge in percent, from the cell voltage: a crude "full / half /
/// empty" indicator, not a fuel gauge -- a Li-ion's voltage curve is flat in the
/// middle.  3.40 V (`CUTOFF_MV` and below) = 0 %, 4.20 V = 100 %.  Note that the
/// reading tracks the charge rail while USB is plugged in, so the number reads
/// high on a cable.
// Only the BLE build consumes this; the USB-only build has no GATT service.
#[allow(dead_code)]
pub fn level_percent_of(mv: u16) -> u8 {
    const EMPTY_MV: u32 = 3400;
    const FULL_MV: u32 = 4200;
    let mv = (mv as u32).clamp(EMPTY_MV, FULL_MV);
    (((mv - EMPTY_MV) * 100) / (FULL_MV - EMPTY_MV)) as u8
}

/// Coarse state, for the LED and for the cutoff decision in the keyboard loop.
pub fn state() -> State {
    match STATE.load(Ordering::Relaxed) {
        1 => State::Good,
        2 => State::Low,
        3 => State::Critical,
        _ => State::Unknown,
    }
}

// ---------------------------------------------------------------------------
// Charger status
// ---------------------------------------------------------------------------

/// The charger's status output: `P0.17` on the module (`~CHG`, open drain, and
/// the same signal that drives the red charge LED).
///
/// This -- not VBUS -- is what says "the cell is actually taking current".  It
/// goes inactive when the charge finishes, when there is no cell fitted, and on
/// a charger fault, and it works the same on a dumb charger that never
/// enumerates USB.  [`Charger::charging`] is polled by the scan loop for the
/// charge-level LED (`crate::led`), so it is a plain GPIO read, no de-bouncing:
/// the line is static for minutes at a time.
pub struct Charger {
    pin: Input<'static>,
}

impl Charger {
    pub fn new(pin: Peri<'static, peripherals::P0_17>) -> Self {
        // `Pull::Up`, and on *this* module that is the whole story: the
        // schematic's charger (LGS4056H) wires its `CHRG` output only to the
        // module's own red 0402 charge LED (USB+ -> 2k -> LED -> CHRG) and its
        // `DONE` output nowhere, so no MCU pin sees the charger at all.  P0.17
        // is therefore floating here -- the pull makes the reading a stable,
        // honest "not charging" instead of a random one, and the charge gauge in
        // `main.rs` falls back to a steady colour (level only, no blink).
        //
        // Where the pin *is* wired (Seeed XIAO nRF52840: `P0.17` = `~CHG`, open
        // drain, LOW while charging) this reads the real thing and the gauge
        // blinks.  Measured false on both pulls with a cell that was climbing,
        // which is what pointed at the module wiring above.
        Self {
            pin: Input::new(pin, Pull::Up),
        }
    }

    /// True while the charger is pushing current into the cell.
    pub fn charging(&self) -> bool {
        self.pin.is_low()
    }
}

// ---------------------------------------------------------------------------
// Monitor
// ---------------------------------------------------------------------------

pub struct Monitor {
    adc: Saadc<'static, 1>,
    /// P0.14 (READ_BAT_ENABLE), held LOW for the lifetime of the monitor so the
    /// module's divider stays connected.  `None` when an external divider is
    /// used and the module one does not exist.
    _bat_enable: Option<Output<'static>>,
}

impl Monitor {
    pub fn new(
        saadc_peri: Peri<'static, peripherals::SAADC>,
        bat_enable: Peri<'static, peripherals::P0_14>,
        module_pin: Peri<'static, peripherals::P0_31>,
        external_pin: Peri<'static, peripherals::P0_05>,
    ) -> Self {
        // MPSL/SDC own priority 0 (RADIO, TIMER0, RTC0); everything else must
        // stay below them or a 40 us conversion can delay a radio event.  Same
        // reason `main::lower_usbd_priority` demotes USBD.
        // Safety: only this firmware's own interrupt priority is lowered, and
        // only ever lowered, so higher-priority critical sections still work.
        unsafe {
            cortex_m::peripheral::Peripherals::steal()
                .NVIC
                .set_priority(embassy_nrf::interrupt::SAADC, 0xE0);
        }

        let mut channel = match SOURCE {
            Source::ModuleDivider => ChannelConfig::single_ended(module_pin),
            Source::ExternalDivider => ChannelConfig::single_ended(external_pin),
        };
        // The module divider is 1 M + 510 k, i.e. a high-impedance source, so
        // sample slowly (40 us) and oversample rather than trusting one shot.
        channel.reference = Reference::Internal;
        channel.gain = Gain::Gain1_4;
        channel.time = Time::_40US;

        let mut adc_config = AdcConfig::default();
        adc_config.resolution = Resolution::_12bit;
        adc_config.oversample = Oversample::Over16x;

        let adc = Saadc::new(saadc_peri, Irqs, adc_config, [channel]);

        let _bat_enable = match SOURCE {
            Source::ModuleDivider => {
                Some(Output::new(bat_enable, Level::Low, OutputDrive::Standard))
            }
            Source::ExternalDivider => None,
        };

        Self { adc, _bat_enable }
    }

    /// One averaged reading of the cell in mV, `None` when implausible.
    ///
    /// The SAADC is enabled only around the conversions: an idle-but-enabled
    /// SAADC costs hundreds of uA, which would dominate this board's sleep
    /// current.
    async fn cell_mv(&mut self) -> Option<u16> {
        let mut acc: u32 = 0;
        let mut n: u32 = 0;
        // Enable + calibrate per reading: the peripheral is disabled in between
        // (an enabled-but-idle SAADC costs hundreds of uA), and the offset
        // calibration is only guaranteed to describe the enabled peripheral.
        pac::SAADC.enable().write(|w| w.set_enable(true));
        self.adc.calibrate().await;
        for _ in 0..SAMPLES {
            let mut buf = [0i16; 1];
            self.adc.sample(&mut buf).await;
            let raw = buf[0];
            if raw > 0 {
                acc += raw as u32;
                n += 1;
            }
        }
        pac::SAADC.enable().write(|w| w.set_enable(false));
        if n == 0 {
            return None;
        }

        let (full, lower) = DIVIDER;
        let mv = (acc as u64 / n as u64) * (PIN_FULL_SCALE_MV as u64) * (full as u64)
            / ((1u64 << RESOLUTION_BITS) * (lower as u64));
        if !((PLAUSIBLE_MV.0 as u64)..=(PLAUSIBLE_MV.1 as u64)).contains(&mv) {
            return None;
        }
        Some(mv as u16)
    }

    /// Sample for ever, publishing [`state`]/[`millivolts`].  Never returns.
    pub async fn run(mut self) {
        let mut low: u8 = 0;
        let mut fast: u8 = FAST_SAMPLES;
        let mut unreadable = false;

        loop {
            // A cable in means the cell voltage is moving (a full charge takes
            // about an hour and the LED gauges it), so sample every 2 s instead
            // of every 30: the divider's 2.3 uA is nothing next to USB power.
            // On battery the slow cadence stays.
            let on_usb = pac::POWER.usbregstatus().read().vbusdetect();
            Timer::after(if fast > 0 || on_usb {
                FAST_PERIOD
            } else {
                SAMPLE_PERIOD
            })
            .await;
            fast = fast.saturating_sub(1);

            match self.cell_mv().await {
                Some(mv) => {
                    if unreadable {
                        info!("battery readable again");
                        unreadable = false;
                    }
                    CELL_MV.store(mv, Ordering::Relaxed);
                    if mv <= CUTOFF_MV {
                        low = low.saturating_add(1);
                    } else {
                        low = 0;
                    }

                    let st = if low >= CUTOFF_SAMPLES {
                        State::Critical
                    } else if mv <= WARN_MV {
                        State::Low
                    } else if mv >= RECOVER_MV || state() == State::Unknown || fast > 0 {
                        State::Good
                    } else {
                        // Between cutoff and recovery: keep the previous
                        // "low" hint rather than flapping to good.
                        State::Low
                    };

                    if st != state() {
                        info!("battery {} mV -> {}", mv, st.label());
                    } else {
                        debug!("battery {} mV", mv);
                    }
                    STATE.store(st as u8, Ordering::Relaxed);

                    // While critical, re-check quickly: if USB just got
                    // plugged in the charge rail lifts the reading well above
                    // RECOVER_MV and the board can stay awake.
                    if st == State::Critical {
                        fast = FAST_SAMPLES;
                    }
                }
                None => {
                    if !unreadable {
                        warn!(
                            "battery voltage unreadable -- no divider on this module? (see battery::SOURCE), cutoff disabled"
                        );
                        unreadable = true;
                    }
                    CELL_MV.store(0, Ordering::Relaxed);
                    STATE.store(State::Unknown as u8, Ordering::Relaxed);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cutoff
// ---------------------------------------------------------------------------

/// Arm "any key wakes the chip", then enter System OFF.  Never returns.
///
/// System OFF wake sources on the nRF52840 are the GPIO `DETECT` signal, the NFC
/// field, VBUS rising into range (`POWER`'s detector, *not* armed by this
/// firmware yet) and reset, so a key press is what brings the board back.  With
/// USB plugged in the charger keeps charging while the MCU sleeps, so one key
/// press a few seconds later is enough.
///
/// Unlike [`crate::power::sleep`] this cannot refuse: the cell is empty.  A key
/// that is down right now keeps its column low, which is what arms `DETECT`, so
/// the half wakes as soon as that key is released and pressed again -- the log
/// says so instead of pretending the wake-up is ready.
pub fn cutoff() -> ! {
    let mv = millivolts().unwrap_or(0);
    warn!(
        "cell at {} mV (cutoff {} mV): over-discharge protection, entering system OFF",
        mv, CUTOFF_MV
    );

    // Let the host see a disconnect instead of a device that never answers.
    crate::power::detach_usb();
    // A link may still be up here (the cutoff fires from the scan loop), and
    // leaving the controller enabled is what makes System OFF sometimes never
    // wake again -- so stop it, with interrupts masked, and do not touch the
    // stack afterwards.
    let sdc = crate::power::disable_controller();
    if sdc != 0 {
        // Nothing can be done here (the cell is empty), but a role that was still
        // live means this half may not answer a key again.
        warn!("a Bluetooth role was still live ({}): the wake-up may not work", sdc);
    }
    cortex_m::interrupt::disable();
    crate::power::stop_bluetooth();
    // Nothing can be done about a key that is down here (the cell is empty), but
    // its column is exactly what keeps `DETECT` asserted, so the log is the only
    // actionable thing: the half wakes when that key is released and pressed.
    let low = crate::power::arm_key_wakeup();
    if low != 0 {
        warn!(
            "a key is down (columns {:02x}): release it and press again to wake the half",
            low
        );
    }
    crate::power::system_off(crate::power::WAKE_CUTOFF);
}

