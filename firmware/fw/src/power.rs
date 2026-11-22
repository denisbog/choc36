//! Sleeping: the two stages, and what wakes the half from each.
//!
//! * **light sleep** ([`light_sleep`]) — no key press for
//!   [`LIGHT_SLEEP_AFTER_MS`] (two minutes).  The 1 kHz matrix scan, the LED,
//!   the BLE advertisement and the split-link retry stop; RAM, the layer stack,
//!   USB and any live link stay.  A key press wakes the half through the GPIOTE
//!   *port event* on the same matrix arming the deep sleep uses, and — this is
//!   the point of the stage — the key press is **typed**, because there is no
//!   reset.  Cost: the executor's timers (~3 uA with nothing linked), i.e. a
//!   fraction of the scanning loop, but more than System OFF.
//! * **deep sleep** ([`sleep`]) — ten more minutes ([`DEEP_SLEEP_AFTER_MS`])
//!   without a key, or [`crate::battery::cutoff`] on a flat cell.  System OFF:
//!   ~1.5 uA, all state lost, and any key press boots the firmware from the top
//!   (the waking press is swallowed by the boot).
//!
//! ## Waking
//!
//! System OFF stops the core and every peripheral.  On the nRF52840 the GPIO
//! `DETECT` signal, the NFC field, VBUS rising into range (not armed here — see
//! [`system_off`]) and the reset pin bring it back; [`arm_key_wakeup`] is what
//! makes any key press do it.
//!
//! `DETECT` is **level** triggered and latched: a key that is already down when
//! the wake-up is armed spends it before the core has stopped, and the half can
//! then sit in System OFF with nothing left to wake it.  That is the whole
//! reason [`sleep`] looks at the matrix once more with the arming in place and
//! refuses to power down instead of trusting a check that is a second old.
//!
//! A wake is a plain reset, i.e. this firmware boots from the top: the bond is
//! restored from flash, USB enumerates again and the half advertises again.  Two
//! things follow from that, and both are deliberate:
//!
//! * the key press that wakes the half is consumed by the boot (it types
//!   nothing), and
//! * an open Bluetooth link is closed *before* System OFF
//!   ([`crate::ble::request_sleep`]), so the host sees an orderly disconnect
//!   instead of a supervision timeout, and can reconnect once the half is back.

use core::sync::atomic::{AtomicBool, Ordering};

use defmt::{info, warn};
use embassy_futures::select::{select, Either};
use embassy_nrf::pac;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
// The `#[cortex_m_rt::interrupt]` macro resolves the handler name against this.
use pac::interrupt;

/// No key press for this long and the half enters the **light sleep**: two
/// minutes (15 s with the `fast-sleep` test feature).
#[cfg(not(feature = "fast-sleep"))]
pub const LIGHT_SLEEP_AFTER_MS: u32 = 2 * 60 * 1000;
#[cfg(feature = "fast-sleep")]
pub const LIGHT_SLEEP_AFTER_MS: u32 = 15 * 1000;

/// How long a light sleep may last without a key before the half powers down
/// for real: ten minutes, i.e. twelve minutes idle in total (45 s with the
/// `fast-sleep` test feature).
#[cfg(not(feature = "fast-sleep"))]
pub const DEEP_SLEEP_AFTER_MS: u32 = 10 * 60 * 1000;
#[cfg(feature = "fast-sleep")]
pub const DEEP_SLEEP_AFTER_MS: u32 = 45 * 1000;

/// Sleep while a cable is in?
///
/// Gone as a knob: a half with VBUS present now stays awake, because the status
/// LED shows the **charge level** while a cable is in (`main.rs`, `charge_color`)
/// and a parked scan loop would freeze that at whatever it was two minutes after
/// plugging in.  The cost is an awake half on host power -- which is what a cable
/// means anyway -- and the charge keeps the cell up, so the idle timers only
/// matter on battery, where they run as before (`LIGHT_SLEEP_AFTER_MS` and
/// `DEEP_SLEEP_AFTER_MS`, timed from the last key press).
///
/// Otherwise the idle timers only run on battery (`!vbus` in `main.rs`), which
/// also means the sleep path cannot be watched over the cable at all.  The
/// test-only `sleep-on-usb` feature turns this back on so a half sleeps with
/// the cable in and `defmt-print` can follow the whole cycle -- never ship an
/// image built with it, since a wired half that parks takes the log with it.
#[cfg(feature = "sleep-on-usb")]
pub const SLEEP_ON_USB: bool = true;
#[cfg(not(feature = "sleep-on-usb"))]
pub const SLEEP_ON_USB: bool = false;

/// Why the MCU was parked, kept in `GPREGRET2` across the System OFF.
///
/// RAM does not survive System OFF and the next boot cannot know whether it is a
/// fresh power-up, a reflash or a wake, so the reason is parked in the one
/// register that is retained (`GPREGRET2`; `GPREGRET` belongs to the UF2
/// bootloader, which uses `0x57`).
pub const WAKE_DEEP_SLEEP: u8 = 0xA5;
pub const WAKE_CUTOFF: u8 = 0xC7;

/// Put the MCU into System OFF; any key press boots it again.
///
/// Callers make sure nothing is held down and that the host has been told about
/// the releases first — see the sleep block in `main.rs` and
/// [`crate::battery::cutoff`].
///
/// Returns `false`, with the matrix handed back and the half still running, when
/// a key is down at the moment the wake-up is armed: `DETECT` is level triggered
/// and latched, so arming it on a column that is already low spends the wake-up
/// before the core has stopped — the half can then sleep with nothing left to
/// wake it, which looks exactly like "went to deep sleep without enabling the
/// events".  The caller must keep scanning; the press is typed normally.
///
/// Otherwise never returns.
pub async fn sleep() -> bool {
    // Let the log frame reach the host before the USB device goes away.
    info!("deep sleep: System OFF, the next key press boots the half again");
    Timer::after(Duration::from_millis(10)).await;

    // The caller's last look at the matrix is a second and a half old by now
    // (BLE teardown, the white pulse) and nothing scans in between, so this is
    // the only authoritative check — and it is taken *with the wake-up armed*,
    // i.e. in exactly the state System OFF is about to inherit.
    let low = arm_key_wakeup();
    if low != 0 {
        pac::GPIOTE.events_port(0).write_value(0);
        restore_matrix();
        // Log the evidence, not just the verdict: which column is low says
        // whether it is a key (a matrix column) or something else pulling the
        // pin, and `PIN_CNF` says whether the pull-up/sense arming survived.
        warn!(
            "a key is down as the half powers down: columns {:02x}, P0.IN {:08x}, cnf {:08x} {:08x} {:08x} {:08x} {:08x}: staying awake instead",
            low,
            pac::P0.in_().read().0,
            pac::P0.pin_cnf(COL_PINS_P0[0]).read().0,
            pac::P0.pin_cnf(COL_PINS_P0[1]).read().0,
            pac::P0.pin_cnf(COL_PINS_P0[2]).read().0,
            pac::P0.pin_cnf(COL_PINS_P0[3]).read().0,
            pac::P0.pin_cnf(COL_PINS_P0[4]).read().0,
        );
        return false;
    }
    pac::GPIOTE.events_port(0).write_value(0);
    if columns_low_mask() != 0 {
        restore_matrix();
        warn!("a key went down while arming the wake-up: staying awake instead");
        return false;
    }
    // Stop the controller here, while the host can still read the log: a
    // non-zero return means a role was live and this half is the kind that does
    // not wake again.  MPSL stays up for these 20 ms on purpose (that is the
    // order Nordic's `bt_disable` uses, and it lets the line get out).
    let sdc = disable_controller();
    if sdc == 0 {
        info!("power: controller disabled, MPSL goes down next");
    } else {
        warn!(
            "power: sdc_disable failed ({}): a role was still live, this half's System OFF wake-up is unproven",
            sdc
        );
    }
    Timer::after(Duration::from_millis(20)).await;

    detach_usb();
    // Past every `await` and past the last path that returns, so from here the
    // only ways out are System OFF or a reset.  Masking interrupts is what makes
    // uninitializing MPSL safe: its handlers are still in the vector table.
    cortex_m::interrupt::disable();
    stop_bluetooth();
    // Re-arm after the stack is gone (`mpsl_uninit` releases its peripherals) and
    // check the result: this is the last state the chip keeps, so it is set last.
    if arm_key_wakeup() != 0 {
        // A key came down in the microseconds since the check above and the radio
        // is already gone, so the half cannot go back to being a keyboard: reset
        // and let it boot (`sys_reset` leaves no state, and the press is typed).
        warn!("a key is down after the radio stopped: resetting instead of System OFF");
        cortex_m::peripheral::SCB::sys_reset()
    }
    system_off(WAKE_DEEP_SLEEP);
}

// ---------------------------------------------------------------------------
// Light sleep
// ---------------------------------------------------------------------------

/// True while the matrix scan is parked in [`light_sleep`].
static LIGHT_SLEEPING: AtomicBool = AtomicBool::new(false);

/// Latched by the wake-up sources; a flag rather than a bare notification, so a
/// key that goes down while the waiter is being set up is not missed.
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// True while the half is light-sleeping.
// Used by the BLE build, where the link tasks park alongside the scan loop.
#[allow(dead_code)]
pub fn light_sleeping() -> bool {
    LIGHT_SLEEPING.load(Ordering::Acquire)
}

/// Cut a light sleep short: a key on the *other* half is keyboard activity too.
// Used by the BLE build, where the link tasks park alongside the scan loop.
#[allow(dead_code)]
pub fn wake_from_light_sleep() {
    if light_sleeping() {
        WAKE.signal(());
    }
}

/// Park until the half wakes up — for the tasks that stop working while the
/// matrix scan sleeps (BLE advertising, the split-link retry).  Polled at 200 ms
/// on purpose: those tasks have nothing to do while parked, and the state only
/// changes twice per sleep cycle.
// Used by the BLE build, where the link tasks park alongside the scan loop.
#[allow(dead_code)]
pub async fn wait_until_awake() {
    while light_sleeping() {
        Timer::after(Duration::from_millis(200)).await;
    }
}

/// Resolve when a light sleep starts: the other arm of the parks above.
// Used by the BLE build, where the link tasks park alongside the scan loop.
#[allow(dead_code)]
pub async fn wait_until_asleep() {
    while !light_sleeping() {
        Timer::after(Duration::from_millis(200)).await;
    }
}

/// Why [`light_sleep`] returned.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LightExit {
    /// A key press (own matrix, or the split peer's) ended the sleep: the half
    /// is awake and that press is typed normally.
    Key,
    /// [`DEEP_SLEEP_AFTER_MS`] passed without a key: the caller should power
    /// down.
    Timeout,
}

/// First sleep stage: stop scanning and advertising, keep RAM and the links.
///
/// Returns when a key press arrives (the press is *not* lost: the caller resumes
/// its scan loop and the key is debounced and reported like any other) or when
/// the light sleep has lasted [`DEEP_SLEEP_AFTER_MS`].
///
/// The wake source is the passive matrix arming the deep sleep uses (columns
/// pulled up with `SENSE=LOW`, rows driven low), but sensed through GPIOTE's
/// PORT event instead of a reset.  MPSL owns `RADIO`/`TIMER0`/`RTC0` at priority
/// 0, so the handler runs at the lowest priority.
pub async fn light_sleep() -> LightExit {
    info!(
        "light sleep: no key press for {} ms, scan and advertising parked (deep sleep in {} s)",
        LIGHT_SLEEP_AFTER_MS,
        DEEP_SLEEP_AFTER_MS / 1000
    );
    LIGHT_SLEEPING.store(true, Ordering::Release);

    let entered = Instant::now();
    // Whether a key is down is read again below (`low_at_entry`), after the port
    // event latch and the interrupt are set up, so the mask is not needed here.
    let _ = arm_key_wakeup();
    // A key that went down while the pins were being re-armed has already
    // latched the port event: do not throw that away.
    let pressed_early = pac::GPIOTE.events_port(0).read() != 0;
    pac::GPIOTE.events_port(0).write_value(0);
    WAKE.reset();
    // Safety: only this firmware's own interrupt priority changes, and only ever
    // lowered, so the higher-priority critical sections keep working.
    unsafe {
        cortex_m::peripheral::Peripherals::steal()
            .NVIC
            .set_priority(embassy_nrf::interrupt::GPIOTE, 0xE0);
    }
    pac::GPIOTE.intenset(0).write(|w| w.set_port(true));
    cortex_m::peripheral::NVIC::unpend(embassy_nrf::interrupt::GPIOTE);
    unsafe { cortex_m::peripheral::NVIC::unmask(embassy_nrf::interrupt::GPIOTE) };

    // A key pressed between the last scan and the arming above cannot raise an
    // edge any more: check the columns before waiting for one.
    let low_at_entry = columns_low_mask();
    let exit = if pressed_early || low_at_entry != 0 {
        LightExit::Key
    } else {
        match select(
            WAKE.wait(),
            Timer::after(Duration::from_millis(DEEP_SLEEP_AFTER_MS as u64)),
        )
        .await
        {
            Either::First(()) => LightExit::Key,
            Either::Second(()) => LightExit::Timeout,
        }
    };
    // Still armed here (the columns are pulled up), so this is the real state
    // of the matrix at the moment the sleep ended -- `restore_matrix` below
    // drives every column low again.
    let low_at_exit = columns_low_mask();

    pac::GPIOTE.intenclr(0).write(|w| w.set_port(true));
    cortex_m::peripheral::NVIC::unpend(embassy_nrf::interrupt::GPIOTE);
    cortex_m::peripheral::NVIC::mask(embassy_nrf::interrupt::GPIOTE);
    restore_matrix();
    LIGHT_SLEEPING.store(false, Ordering::Release);

    match exit {
        LightExit::Key => info!(
            "light sleep over after {} ms: a key press woke the half (and is typed) [early event: {}, low at entry: {}, low at wake: {}]",
            entered.elapsed().as_millis(),
            pressed_early,
            low_at_entry,
            low_at_exit
        ),
        LightExit::Timeout => info!(
            "light sleep over: {} s without a key, powering down",
            DEEP_SLEEP_AFTER_MS / 1000
        ),
    }
    exit
}

/// Bit mask of the matrix columns reading low right now, i.e. the keys that are
/// down under the passive arming (see [`arm_key_wakeup`]); bit 0 is `COL0`.
fn columns_low_mask() -> u8 {
    let inp = pac::P0.in_().read();
    let mut mask = 0u8;
    for (n, pin) in COL_PINS_P0.iter().enumerate() {
        if !inp.pin(*pin) {
            mask |= 1 << n;
        }
    }
    mask
}

/// Hand the matrix pins back to `main`'s scan loop: columns driven low, rows
/// pulled down, no sensing.  This is the `Output`/`Input` setup the scan loop was
/// built with; it is done through the PAC because those objects are owned by the
/// scan loop and were bypassed while sensing.
fn restore_matrix() {
    use pac::gpio::vals::{Dir, Drive, Input as InBuf, Pull, Sense};

    for pin in COL_PINS_P0 {
        pac::P0.outclr().write(|w| w.set_pin(pin, true));
        pac::P0.pin_cnf(pin).write(|w| {
            w.set_dir(Dir::Output);
            w.set_input(InBuf::Disconnect);
            w.set_pull(Pull::Disabled);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });
    }
    for pin in ROW_PINS_P1 {
        pac::P1.pin_cnf(pin).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(InBuf::Connect);
            w.set_pull(Pull::Pulldown);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });
    }
}

/// Any key completes the light sleep: the columns' `SENSE=LOW` folds into the
/// GPIOTE PORT event.
#[cortex_m_rt::interrupt]
unsafe fn GPIOTE() {
    pac::GPIOTE.events_port(0).write_value(0);
    WAKE.signal(());
}

/// Say why the last boot happened, if it was a wake from System OFF.
///
/// Call once, early in `main`, while the boot log can still reach the host: a
/// half that was asleep and came back looks exactly like a fresh one otherwise.
pub fn log_wake_reason() {
    // What kind of reset this is, before anything else: bit 16 (`OFF`) is "came
    // back from System OFF through `DETECT`" (a key), bit 26 (`VBUS`) is "came
    // back through the cable".  `GPREGRET2` cannot answer that when a debugger
    // reset wiped it, and "it never woke" against "it woke and then died" is
    // exactly the question a half that looks dead raises.
    info!(
        "reset reason {:08x} (bit 16: System OFF wake by DETECT, bit 26: by VBUS)",
        pac::POWER.resetreas().read().0
    );
    let reason = pac::POWER.gpregret2().read().gpregret();
    if reason == 0 {
        return; // power-up or reflash: nothing to report
    }
    // Clear it, so a later reset is not reported as a second wake.
    pac::POWER.gpregret2().write(|w| w.set_gpregret(0));
    match reason {
        WAKE_DEEP_SLEEP => {
            info!("woke from deep sleep (the key press booted the half, it did not type)")
        }
        WAKE_CUTOFF => info!("woke from the battery cutoff: check the cell before trusting it"),
        other => info!("woke with an unknown GPREGRET2 value {:02x}", other),
    }
}

/// Disable the SoftDevice Controller (stop every radio role it has left).
///
/// This is the first half of the fix for "the half sometimes never wakes again":
/// entering System OFF with the controller still enabled is a documented way to
/// leave the chip unable to wake on `DETECT` (Nordic's answer to that report is
/// `sdc_disable` + `mpsl_uninit` before `SYSTEMOFF`; the Rust wrapper's
/// `Drop for MultiprotocolServiceLayer` does the same).  The controller keeps the
/// radio, `TIMER0`, `RTC0` and the clock request alive, and *which* of those is
/// mid-flight when the core stops is what makes the failure random — and it is
/// the left half that hits it, because the left half is the split central, i.e.
/// the half with an outgoing link and a periodic scan.
///
/// Returns 0 on success.  A non-zero code means a role was still live (a
/// connection, or an advertising set): that is logged before the point of no
/// return, because it is the one number that predicts a half that will not wake.
///
/// Called with interrupts *on* and followed by a short delay, so the verdict can
/// still reach the host; [`stop_bluetooth`] is what must not be interrupted.
#[cfg(feature = "ble")]
pub fn disable_controller() -> i32 {
    // Safety: the stack is not used again after `sleep`/`cutoff` -- they enter
    // System OFF (or reset) a few instructions later.
    unsafe { nrf_sdc::raw::sdc_disable() }
}

/// No Bluetooth in this build: nothing to disable.
#[cfg(not(feature = "ble"))]
pub fn disable_controller() -> i32 {
    0
}

/// Uninitialize MPSL, the second half of the hand-off (see
/// [`disable_controller`]).  Only valid once the controller is disabled, and only
/// with interrupts masked: MPSL's handlers (`RADIO`, `TIMER0`, `RTC0`,
/// `CLOCK_POWER`) are still in the vector table and must not run into a stopped
/// stack.  Nothing may touch the stack afterwards.
#[cfg(feature = "ble")]
pub fn stop_bluetooth() {
    // Safety: caller masks interrupts and never returns to the scheduler.
    unsafe { nrf_mpsl::raw::mpsl_uninit() }
}

/// No Bluetooth in this build: nothing to uninitialize.
#[cfg(not(feature = "ble"))]
pub fn stop_bluetooth() {}

/// Drop the D+ pull-up and disable USBD, so the host sees a detach instead of a
/// device that silently stops answering.
pub fn detach_usb() {
    pac::USBD.usbpullup().write(|w| w.set_connect(false));
    pac::USBD.enable().write(|w| w.set_enable(false));
}

/// Enter System OFF, remembering `reason` in `GPREGRET2` for the next boot.
///
/// Writes **nothing** but `GPREGRET2` and the `SYSTEMOFF` task.  In particular
/// it does not touch `POWER`'s interrupt enables: arming a VBUS wake that way
/// (`INTENSET.USBDETECTED`/`USBPWRRDY`) is the one change that can alter the
/// wake path itself, and it was in place when both halves stopped waking, so it
/// stays out until it can be tested on its own (`RESETREAS.VBUS` in the boot log
/// is how to tell whether a cable wake ever happens).
///
/// Never returns (`wfi` only runs if the write was ignored).
pub fn system_off(reason: u8) -> ! {
    pac::POWER.gpregret2().write(|w| w.set_gpregret(reason));
    embassy_nrf::power::set_system_off();
    loop {
        cortex_m::asm::wfi();
    }
}

/// Drop the `DETECT` latch that `arm_key_wakeup` clears between its two passes.
///
/// Not called from anywhere today: the only place it would matter is a press
/// that starts *and* ends while the pins of [`arm_key_wakeup`] are being
/// re-armed, and dropping the latch there is exactly the kind of extra write to
/// the wake path this firmware does not make until it is proven on hardware.
/// Kept (with the reasoning) because it is the missing half of the story if a
/// half ever boots straight back out of System OFF.
#[allow(dead_code)]
pub fn clear_wake_latch() {
    pac::GPIOTE.events_port(0).write_value(0);
}

// Matrix pins, mirrored from `main.rs`.  Arming the wake-up runs only once the
// matrix has been abandoned, so nobody else owns those pins at that point.
const COL_PINS_P0: [usize; 5] = [2, 3, 28, 29, 4];
const ROW_PINS_P1: [usize; 4] = [12, 13, 14, 15];

/// Make any key press pull a matrix column low while the core is off.
///
/// The matrix is COL2ROW: the diode's anode sits on the column.  In System OFF
/// nothing scans, so the sensing has to work passively -- and the obvious
/// arrangement (columns pulled up, rows pulled down) lands the column pin
/// around half of VDD (13 k against 13 k minus a diode drop), which is inside
/// the undefined input band and does not reliably assert `DETECT`.  Driving the
/// rows low instead gives a hard logic low: the column pull-up sees only the
/// diode drop, ~0.5 V.
///
/// `DETECT` is level triggered, so this must not be armed while a key is
/// already held: the half would wake up again immediately, over and over.
///
/// Returns the mask of columns that read low **after** the arming, i.e. the keys
/// that are down right now (bit 0 is `COL0`; 0 means the arming is safe).  The
/// caller decides what a non-zero mask means: [`sleep`] refuses to power down,
/// [`crate::battery::cutoff`] has no choice and shuts down anyway.
pub fn arm_key_wakeup() -> u8 {
    use pac::gpio::vals::{Dir, Drive, Input as InBuf, Pull, Sense};

    // Two passes over the columns: first make them pulled-up inputs with SENSE
    // *off*, let the line charge, and only then arm SENSE=LOW.
    //
    // The scan leaves every column driven low, so enabling SENSE in the same
    // write as the pull-up latches a PORT event on the still-low pin.  In light
    // sleep that looked exactly like a held key -- `pressed_early` was true on
    // every entry, the stage ended within microseconds, `last_key_ms` was reset
    // and the deep-sleep timer never ran: the log showed `light sleep: ...`
    // immediately followed by `light sleep over: a key press woke the half`.
    for pin in COL_PINS_P0 {
        pac::P0.pin_cnf(pin).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(InBuf::Connect);
            w.set_pull(Pull::Pullup);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });
    }
    for pin in ROW_PINS_P1 {
        pac::P1.outclr().write(|w| w.set_pin(pin, true));
        pac::P1.pin_cnf(pin).write(|w| {
            w.set_dir(Dir::Output);
            w.set_input(InBuf::Disconnect);
            w.set_pull(Pull::Disabled);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Disabled);
        });
    }
    // 13 k into the matrix wiring settles in well under a microsecond; 100 us
    // is far more than enough and costs nothing next to the boot that follows a
    // System OFF wake.
    cortex_m::asm::delay(6_400); // ~100 us at 64 MHz
    // Whatever latched while the pins were changing is not a key press.
    pac::GPIOTE.events_port(0).write_value(0);
    for pin in COL_PINS_P0 {
        pac::P0.pin_cnf(pin).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(InBuf::Connect);
            w.set_pull(Pull::Pullup);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Low);
        });
    }
    // The columns are pulled up now, so this is the state the chip senses while
    // the core is off: anything low is a key that is down right now.
    columns_low_mask()
}
