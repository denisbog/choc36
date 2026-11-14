//! System OFF: the two ways this half goes to sleep, and what wakes it.
//!
//! * **idle sleep** ([`sleep`]) — no key press for [`IDLE_TIMEOUT_MS`] (two
//!   minutes).  The keyboard is battery powered and BLE first, so an untouched
//!   half must not keep the radio, the 32 MHz crystal, the ADC and the 1 kHz
//!   matrix scan running: System OFF is ~1.5 uA, three orders of magnitude
//!   below what the idle loop costs.
//! * **battery cutoff** ([`crate::battery::cutoff`]) — the cell reached
//!   `CUTOFF_MV`.  Same parking mechanism, different reason.
//!
//! ## Waking
//!
//! System OFF stops the core and every peripheral; on the nRF52840 only the GPIO
//! `DETECT` signal, the NFC field and the reset pin bring it back.  **USB VBus is
//! not a wake source**, so the cable cannot be what wakes a sleeping half —
//! [`arm_key_wakeup`] makes any key press do it.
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

use defmt::info;
use embassy_nrf::pac;
use embassy_time::{Duration, Timer};

/// No key press for this long and the half goes to sleep: two minutes.
pub const IDLE_TIMEOUT_MS: u32 = 2 * 60 * 1000;

/// Sleep while a USB host powers the half?
///
/// `true` (the default) follows "sleep after two idle minutes, wake on any key"
/// regardless of how the half is powered.  The cost of that choice is that a
/// wired half is unreachable while it sleeps and the host sees it disappear
/// (VBus cannot wake it); a key press brings it back within the boot time.
///
/// Set this to `false` to keep the half awake whenever the USB host has
/// configured it — useful for logging or flashing sessions, where a half that
/// resets after two idle minutes would break the CDC session.
pub const SLEEP_ON_USB: bool = true;

/// Why the MCU was parked, kept in `GPREGRET2` across the System OFF.
///
/// RAM does not survive System OFF and the next boot cannot know whether it is a
/// fresh power-up, a reflash or a wake, so the reason is parked in the one
/// register that is retained (`GPREGRET2`; `GPREGRET` belongs to the UF2
/// bootloader, which uses `0x57`).
pub const WAKE_IDLE: u8 = 0xA5;
pub const WAKE_CUTOFF: u8 = 0xC7;

/// Put the MCU into System OFF; any key press boots it again.  Never returns.
///
/// Callers make sure nothing is held down and that the host has been told about
/// the releases first — see the sleep block in `main.rs` and
/// [`crate::battery::cutoff`].
pub async fn sleep() -> ! {
    // Let the log frame reach the host before the USB device goes away.
    info!("idle: no key press for {} ms, sleeping (System OFF)", IDLE_TIMEOUT_MS);
    Timer::after(Duration::from_millis(10)).await;
    detach_usb();
    arm_key_wakeup();
    system_off(WAKE_IDLE);
}

/// Say why the last boot happened, if it was a wake from System OFF.
///
/// Call once, early in `main`, while the boot log can still reach the host: a
/// half that was asleep and came back looks exactly like a fresh one otherwise.
pub fn log_wake_reason() {
    let reason = pac::POWER.gpregret2().read().gpregret();
    if reason == 0 {
        return; // power-up or reflash: nothing to report
    }
    // Clear it, so a later reset is not reported as a second wake.
    pac::POWER.gpregret2().write(|w| w.set_gpregret(0));
    match reason {
        WAKE_IDLE => info!("woke from idle sleep (the key press boots, it does not type)"),
        WAKE_CUTOFF => info!("woke from the battery cutoff: check the cell before trusting it"),
        other => info!("woke with an unknown GPREGRET2 value {:02x}", other),
    }
}

/// Drop the D+ pull-up and disable USBD, so the host sees a detach instead of a
/// device that silently stops answering.
pub fn detach_usb() {
    pac::USBD.usbpullup().write(|w| w.set_connect(false));
    pac::USBD.enable().write(|w| w.set_enable(false));
}

/// Enter System OFF, remembering `reason` in `GPREGRET2` for the next boot.
/// Never returns (`wfi` only runs if the write was ignored).
pub fn system_off(reason: u8) -> ! {
    pac::POWER.gpregret2().write(|w| w.set_gpregret(reason));
    embassy_nrf::power::set_system_off();
    loop {
        cortex_m::asm::wfi();
    }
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
pub fn arm_key_wakeup() {
    use pac::gpio::vals::{Dir, Drive, Input as InBuf, Pull, Sense};

    for pin in COL_PINS_P0 {
        pac::P0.pin_cnf(pin).write(|w| {
            w.set_dir(Dir::Input);
            w.set_input(InBuf::Connect);
            w.set_pull(Pull::Pullup);
            w.set_drive(Drive::S0s1);
            w.set_sense(Sense::Low);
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
}
