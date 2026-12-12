//! USB HID keyboard firmware for one half of the 3x5+3 split Choc keyboard.
//!
//! * matrix: 4 rows x 5 columns, COL2ROW diodes -> scan columns HIGH, rows
//!   pulled down
//! * controller: MINI nRF52840 (XIAO 2x7 pinout)
//! * output: USB HID keyboard + mouse, one interface, two report IDs
//! * keymap: Miryoku (Colemak-DH), see `miryoku-core`
//!
//! Both halves run this same firmware; the only difference is the `right`
//! feature (the base/button tables and the thumb taps are mirrored).  Build
//! with `--features right` for the right half.
//!
//! Two things are easy to get wrong on this board (both are load-bearing here):
//!
//! * `cortex-m-rt` must be built with the `set-vtor` feature.  The UF2
//!   bootloader jumps to the application without touching `SCB.VTOR`, so
//!   without it every interrupt is fetched from the bootloader's vector table
//!   at address 0: USB and timer interrupts never reach this firmware and the
//!   CPU ends up executing bootloader code.
//! * the 32 MHz crystal is started with a bounded wait instead of
//!   `HfclkSource::ExternalXtal`, so a missing/failing crystal cannot hang the
//!   boot before USB or the DFU fallback come up.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use defmt::{debug, info, warn};
// defmt needs exactly one global logger: either the USB serial below or RTT.
#[cfg(feature = "rtt-log")]
use defmt_rtt as _;
#[cfg(not(any(feature = "usb-log", feature = "rtt-log")))]
compile_error!("enable the `usb-log` feature (defmt over USB) or `rtt-log` (defmt over RTT)");

use embassy_executor::Spawner;
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::usb::vbus_detect::SoftwareVbusDetect;
use embassy_nrf::usb::Driver;
use embassy_nrf::{bind_interrupts, config, pac, peripherals, usb};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_usb::class::cdc_acm::{CdcAcmClass, State as CdcAcmState};
use embassy_usb::class::hid::{
    Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, ReportId, RequestHandler, State,
};
use embassy_time::{Duration, Instant, Timer};
use embassy_usb::control::OutResponse;
use embassy_usb::{Builder, Config as UsbConfig, Handler};

mod battery;
#[cfg(feature = "ble")]
mod ble;
mod led;
mod power;
#[cfg(feature = "usb-log")]
mod usb_log;
mod usb_dfu;

use led::{Color, Pattern, Rgb};
use miryoku_core::keymap::{Side, COLS, ROWS};
use miryoku_core::report::{KeyboardReport, REPORT_DESCRIPTOR};
use miryoku_core::{Engine, Report};

/// Which half this build is for.
const SIDE: Side = if cfg!(feature = "right") {
    Side::Right
} else {
    Side::Left
};

/// Length of the USB serial string: `choc36-right-` (13 bytes) plus 16 hex
/// digits, i.e. 29 -- the left prefix is one byte shorter.  Sized with slack so a
/// longer prefix can never run past the end: with exactly 28 the *right* half
/// panicked on `buf[28]` (index out of bounds) before USB came up, and the panic
/// handler turns that into a board that comes back as `XIAO-SENSE` instead of a
/// keyboard, which looks exactly like a flash that did not take.
const SERIAL_LEN: usize = 32;

/// Build the per-board, per-half USB serial number into `buf`.
///
/// The serial is the **only** thing that tells two choc36 halves apart at the
/// Windows end: with `"0001"` in both, the composite device instance is
/// `USB\VID_1209&PID_0001\0001` twice, and Windows (which keys a device on
/// VID/PID/serial, unlike Linux, which just makes a second `/dev/ttyACM*`) sees
/// one device being moved between ports instead of two keyboards -- the second
/// half does not install while the first one is plugged in, and they fight over
/// the configuration.
///
/// The 64-bit `FICR.DEVICEID` is unique per chip, so this stays unique even if
/// the same image ends up on a third half.
fn usb_serial<'a>(buf: &'a mut [u8; SERIAL_LEN], side: Side) -> &'a str {
    let prefix: &[u8] = match side {
        Side::Left => b"choc36-left-",
        Side::Right => b"choc36-right-",
    };
    buf[..prefix.len()].copy_from_slice(prefix);

    let mut n = prefix.len();
    for word in [pac::FICR.deviceid(0).read(), pac::FICR.deviceid(1).read()] {
        for nibble in (0..32).step_by(4).rev() {
            let v = ((word >> nibble) & 0xf) as u8;
            buf[n] = if v < 10 { b'0' + v } else { b'a' + v - 10 };
            n += 1;
        }
    }

    // Hex digits and ASCII: always valid UTF-8.
    core::str::from_utf8(&buf[..n]).unwrap()
}

/// Matrix scan period; every key is debounced over [`DEBOUNCE_SCANS`] scans.
const SCAN_PERIOD_MS: u64 = 1;
const DEBOUNCE_SCANS: u8 = 5;

/// Reports handed from the keyboard task to the USB task; the oldest is dropped
/// if the host is not draining them (no cable in, host not configured, ...).
static REPORTS: Channel<CriticalSectionRawMutex, Report, 8> = Channel::new();

/// Same for the Bluetooth task.
#[cfg(feature = "ble")]
static BLE_REPORTS: Channel<CriticalSectionRawMutex, Report, 8> = Channel::new();

// Log line counter (avoids depending on the time driver from the logger).
static LOGS: AtomicU32 = AtomicU32::new(0);
defmt::timestamp!("{=u32}", LOGS.fetch_add(1, Ordering::Relaxed));

/// Set once the host has configured the USB device.
static CONFIGURED: AtomicBool = AtomicBool::new(false);

/// How long to wait for the host to configure the device before giving up and
/// returning to the UF2 bootloader.  Generous: a slow hub can take a second.
///
/// Only the USB-only build can do this: with Bluetooth the half is expected to
/// run unplugged (on a battery), where "no USB host" is the normal state and
/// resetting into the bootloader would make the keyboard dead.
#[cfg(not(feature = "ble"))]
const USB_TIMEOUT_MS: u32 = 10_000;

/// With Bluetooth, the status LED only blinks for this long after boot while
/// no link is up; then it stays dark to save power on battery.
#[cfg(feature = "ble")]
const BLE_STATUS_BLINK_MS: u32 = 30_000;

/// A panic must never leave the keyboard dark and unflashable: report it and
/// drop back into the UF2 bootloader, which always comes back on USB.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    match info.location() {
        Some(loc) => warn!("panic at {}:{}", loc.file(), loc.line()),
        None => warn!("panic"),
    }
    enter_bootloader()
}

struct DeviceHandler;

impl Handler for DeviceHandler {
    fn configured(&mut self, configured: bool) {
        CONFIGURED.store(configured, Ordering::Relaxed);
    }
}

/// Answers the HID output report the descriptor declares (the lock LEDs).
///
/// [`REPORT_DESCRIPTOR`] has an `Output (Data, Variable)` item for the five LED
/// bits, but the interface has no interrupt OUT endpoint, so a host cannot write
/// it over data -- it writes the same one-byte report with a `SET_REPORT`
/// control request instead.  Windows' `kbdhid` does exactly that (on every lock
/// key, and once when it binds the keyboard), and without a `RequestHandler`
/// embassy answers `OutResponse::Rejected`, i.e. the descriptor promises a
/// report the device refuses.  That is the USB twin of the HID output report the
/// BLE service exposes.
///
/// The LEDs are not fitted on this board, so the state is only logged.
struct HidControl;

impl RequestHandler for HidControl {
    fn set_report(&mut self, id: ReportId, data: &[u8]) -> OutResponse {
        match (id, data.first()) {
            (ReportId::Out(KeyboardReport::ID), Some(&leds)) => {
                info!("USB: lock LEDs {=u8:#x}", leds);
                OutResponse::Accepted
            }
            // Reports 2 and 3 are input-only: nothing to set.
            _ => OutResponse::Rejected,
        }
    }
}

/// Faulting PC/LR, parked in RAM so they can be read back over SWD after the
/// board has dropped into the bootloader.
#[no_mangle]
pub static FAULT_PC: AtomicU32 = AtomicU32::new(0);
#[no_mangle]
pub static FAULT_LR: AtomicU32 = AtomicU32::new(0);

/// A hard fault bypasses the panic handler; catch it as well.
#[cortex_m_rt::exception]
unsafe fn HardFault(frame: &cortex_m_rt::ExceptionFrame) -> ! {
    FAULT_PC.store(frame.pc(), Ordering::Relaxed);
    FAULT_LR.store(frame.lr(), Ordering::Relaxed);
    warn!("hard fault at {=u32:#x}", frame.pc());
    enter_bootloader()
}

bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
});

/// Clear the USB VBUS events the UF2 bootloader leaves pending in `POWER`.
///
/// MPSL owns the shared `POWER_CLOCK` interrupt.  After a DFU update the
/// bootloader can leave `USBDETECTED` / `USBREMOVED` / `USBPWRRDY` set; MPSL's
/// clock handler does not clear them, so the interrupt fires again forever and
/// the application never reaches USB init — the board looks dead until a
/// debugger reset clears the events.  Doing that here makes a DFU reboot
/// self-recover.
fn clear_stale_power_events() {
    // The bootloader leaves the USB VBUS interrupts enabled; this firmware
    // uses SoftwareVbusDetect and must not let them feed MPSL's clock handler.
    pac::POWER.intenclr().write(|w| {
        w.set_usbdetected(true);
        w.set_usbremoved(true);
        w.set_usbpwrrdy(true);
    });
    pac::POWER.events_usbdetected().write_value(0);
    pac::POWER.events_usbremoved().write_value(0);
    pac::POWER.events_usbpwrrdy().write_value(0);
    cortex_m::peripheral::NVIC::unpend(embassy_nrf::interrupt::CLOCK_POWER);
}

/// Move the USB interrupt out of MPSL's way in the Bluetooth build.
///
/// MPSL puts `RADIO`, `TIMER0` and `RTC0` at priority 0 (P0) and expects to be
/// the most urgent thing on the chip.  USBD defaults to priority 0 as well, so
/// its (comparatively long) handler can delay radio scheduling by tens of
/// microseconds — exactly the kind of jitter that loses connection events and
/// ends in a supervision timeout.  nRF52840 has three priority bits, so the raw
/// value 0xE0 is the lowest priority (P7).
#[cfg(feature = "ble")]
fn lower_usbd_priority() {
    let mut nvic = unsafe { cortex_m::peripheral::Peripherals::steal() }.NVIC;
    // Safety: only the priority of an interrupt owned by this firmware changes;
    // higher-priority critical sections keep working because we lower it, never
    // raise it.
    unsafe { nvic.set_priority(embassy_nrf::interrupt::USBD, 0xE0) };
}

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    // The UF2 bootloader can hand over with POWER's USB events still set.
    clear_stale_power_events();
    // Start the 32 MHz crystal (USB needs it) with a bounded wait: if it does
    // not come up, keep booting anyway instead of hanging before USB/DFU.
    pac::CLOCK.events_hfclkstarted().write_value(0);
    pac::CLOCK.tasks_hfclkstart().write_value(1);
    for _ in 0..2_000_000 {
        if pac::CLOCK.events_hfclkstarted().read() != 0 {
            break;
        }
    }
    // `Internal` = "do not touch the clock", we started the crystal above.
    let cfg = config::Config::default();
    let p = embassy_nrf::init(cfg);

    // On-board RGB LED of the XIAO module (common anode, so LOW = on): the only
    // status output this board has.  It is decoded in `led.rs` -- colour is the
    // meaning, rhythm is the urgency.  Dark here means the firmware did not get
    // past `embassy_nrf::init`; everything else is described at the LED block in
    // the scan loop below.
    let mut led = Rgb::new(p.PWM0, p.P0_26, p.P0_30, p.P0_06);
    // Red, green, blue once, ~540 ms: a dead die or a wrong pin is otherwise
    // invisible until the colour it stands for is needed, and the boot has no log
    // yet.  Runs before USB comes up, so it delays nothing but the boot.
    led.self_test().await;

    // The charger's own status line (P0.17, `~CHG`): LOW while the cell is
    // taking current.  Its red LED lights with it, so on a cable the module
    // shows red (charge) next to our own colour -- and this is what lets the
    // RGB LED show the *level* instead of a dumb "plugged in".
    let charger = battery::Charger::new(p.P0_17);

    // Battery: cell voltage from the module's own divider, over-discharge
    // cutoff below `battery::CUTOFF_MV`.  See `battery.rs`.
    let battery_monitor = battery::Monitor::new(p.SAADC, p.P0_14, p.P0_31, p.P0_05);

    let side_name = if SIDE == Side::Right { "right" } else { "left" };
    info!("choc36 firmware, side={}", side_name);
    // "Did it sleep and get woken, or was this a power-up/reflash?" -- the answer
    // is parked in GPREGRET2, the only state that survives System OFF.
    power::log_wake_reason();

    // ---- USB
    // The hardware VBUS detector needs the POWER_CLOCK interrupt and can leave
    // the pull-up disabled if OUTPUTRDY does not report ready; the board is
    // always USB-powered, so just tell the driver VBUS is there.
    // A UF2 update resets out of the bootloader, which can leave USBD enabled
    // with the D+ pull-up on.  The host then never sees a detach and the new
    // application stays invisible until a debugger reset.  Disable the
    // peripheral and the pull-up and give the host a moment to notice the
    // disconnect; embassy's `Bus::enable()` then starts from a clean state.
    pac::USBD.enable().write(|w| w.set_enable(false));
    pac::USBD.usbpullup().write(|w| w.set_connect(false));
    pac::USBD.events_usbreset().write_value(0);
    pac::USBD.events_usbevent().write_value(0);
    pac::USBD.events_epdata().write_value(0);
    cortex_m::peripheral::NVIC::unpend(embassy_nrf::interrupt::USBD);
    Timer::after(Duration::from_millis(50)).await;
    // Bluetooth first: the priority has to be set before the driver enables
    // the interrupt.
    #[cfg(feature = "ble")]
    lower_usbd_priority();

    let vbus = SoftwareVbusDetect::new(true, true);
    let driver = Driver::new(p.USBD, Irqs, &vbus);

    // Declared before the config: the config borrows the string for as long as
    // the device lives.
    let mut serial_buf = [0u8; SERIAL_LEN];
    let serial = usb_serial(&mut serial_buf, SIDE);

    let mut usb_config = UsbConfig::new(0x1209, 0x0001); // pid.codes
    usb_config.manufacturer = Some("choc36");
    usb_config.product = Some(if SIDE == Side::Right {
        "choc36 keyboard (right)"
    } else {
        "choc36 keyboard (left)"
    });
    usb_config.serial_number = Some(serial);
    usb_config.max_power = 100;
    usb_config.max_packet_size_0 = 64;

    // Lives as long as the USB device; declared before the builder so it is
    // dropped after it.
    let mut hid_state = State::new();
    // Second interface: a CDC-ACM serial.  It carries the defmt frames in the
    // `usb-log` build and is the way back into the bootloader (`DFU`, or a
    // 1200-baud touch) in every build.
    let mut cdc_state = CdcAcmState::new();
    let mut device_handler = DeviceHandler;
    // Also declared before the builder, for the same lifetime reason.
    let mut hid_control = HidControl;

    // HID (interface 0) + CDC (interfaces 1/2) descriptors fit easily.
    let mut config_descriptor = [0u8; 512];
    let mut bos_descriptor = [0u8; 128];
    let mut msos_descriptor = [0u8; 64];
    let mut control_buf = [0u8; 64];

    let mut builder = Builder::new(
        driver,
        usb_config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );
    let hid_config = HidConfig {
        report_descriptor: REPORT_DESCRIPTOR,
        request_handler: Some(&mut hid_control),
        poll_ms: 1,
        max_packet_size: 64,
        hid_subclass: HidSubclass::No,
        hid_boot_protocol: HidBootProtocol::None,
    };
    let mut writer = HidWriter::<_, 16>::new(&mut builder, &mut hid_state, hid_config);
    let cdc = CdcAcmClass::new(&mut builder, &mut cdc_state, 64);
    builder.handler(&mut device_handler);
    let mut usb = builder.build();
    let (cdc_tx, cdc_rx, cdc_control) = cdc.split_with_control();

    // ---- matrix: five column outputs, four row inputs
    let mut cols = [
        Output::new(p.P0_02, Level::Low, OutputDrive::Standard),
        Output::new(p.P0_03, Level::Low, OutputDrive::Standard),
        Output::new(p.P0_28, Level::Low, OutputDrive::Standard),
        Output::new(p.P0_29, Level::Low, OutputDrive::Standard),
        Output::new(p.P0_04, Level::Low, OutputDrive::Standard),
    ];
    // COL2ROW: the diode anode is on the column, the cathode on the row, so a
    // pressed key pulls its row up while the column is driven high.
    let rows = [
        Input::new(p.P1_12, Pull::Down),
        Input::new(p.P1_13, Pull::Down),
        Input::new(p.P1_14, Pull::Down),
        Input::new(p.P1_15, Pull::Down),
    ];
    let mut engine = Engine::new();

    // ---- Bluetooth (optional): each half is its own BLE HID keyboard
    #[cfg(feature = "ble")]
    let (ble_controller, ble_mpsl) = ble::build_controller(ble::BlePeripherals {
        rng: p.RNG,
        rtc0: p.RTC0,
        timer0: p.TIMER0,
        temp: p.TEMP,
        mpsl_ppi: (p.PPI_CH19, p.PPI_CH30, p.PPI_CH31),
        sdc_ppi: ble::SdcPpi {
            ch17: p.PPI_CH17,
            ch18: p.PPI_CH18,
            ch20: p.PPI_CH20,
            ch21: p.PPI_CH21,
            ch22: p.PPI_CH22,
            ch23: p.PPI_CH23,
            ch24: p.PPI_CH24,
            ch25: p.PPI_CH25,
            ch26: p.PPI_CH26,
            ch27: p.PPI_CH27,
            ch28: p.PPI_CH28,
            ch29: p.PPI_CH29,
        },
    });
    let usb_fut = async {
        usb.run().await;
    };

    let writer_fut = async {
        loop {
            let report = REPORTS.receive().await;
            let result = match report {
                Report::Keyboard(r) => writer.write(&r.to_bytes()).await,
                Report::Mouse(r) => writer.write(&r.to_bytes()).await,
                Report::Consumer(r) => writer.write(&r.to_bytes()).await,
            };
            if result.is_err() {
                // Host is gone or the endpoint is not enabled; drop the report.
                continue;
            }
        }
    };

    let keyboard_fut = async {
        let mut raw = [[false; COLS]; ROWS];
        // Split link: the other half's matrix, as last seen in its notifications.
        #[cfg(feature = "ble")]
        let mut peer_mirror = 0u32;
        #[cfg(feature = "ble")]
        let mut split_mode = false;
        #[cfg(feature = "ble")]
        let peer_side = match SIDE {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        };
        let mut stable = [[false; COLS]; ROWS];
        let mut count = [[0u8; COLS]; ROWS];
        // Last `usb` state, to log VBUS coming and going (see the link block).
        let mut usb_seen: Option<bool> = None;
        // Last charge-status state, to log the charger starting and finishing.
        let mut charge_seen: Option<bool> = None;
        // Last charge-LED decision, logged when it changes (see the LED block).
        let mut charge_led_seen: Option<(bool, Color)> = None;
        // When that decision was last logged, so a cable left in still reports
        // the gauge now and then (30 s while charging, a minute when steady).
        let mut charge_led_ms: u32 = 0;
        let start = Instant::now();
        // When the last key (own or the split peer's) changed state; the idle
        // sleep timer starts here, so a fresh boot has the full two minutes.
        let mut last_key_ms = 0u32;

        loop {
            scan(&mut cols, &rows, &mut raw);

            let now_ms = start.elapsed().as_millis() as u32;
            for r in 0..ROWS {
                for c in 0..COLS {
                    if r == 3 && c < 2 {
                        continue; // row 3 has no keys in columns 0 and 1
                    }
                    if raw[r][c] == stable[r][c] {
                        count[r][c] = 0;
                        continue;
                    }
                    count[r][c] += 1;
                    if count[r][c] >= DEBOUNCE_SCANS {
                        count[r][c] = 0;
                        stable[r][c] = raw[r][c];
                        // What this half thinks a press means, per key and layer:
                        // the only way to tell a misplaced combo (an inner thumb
                        // held instead of the pinky, say) from a firmware bug.
                        // `debug`, so it is compiled out of a normal build; set
                        // `DEFMT_LOG=debug` in `fw/.cargo/config.toml` to see it.
                        if raw[r][c] {
                            debug!(
                                "key r{}c{} layer {:?} -> {:?}",
                                r,
                                c,
                                defmt::Debug2Format(&engine.layer()),
                                defmt::Debug2Format(&engine.action_at(SIDE, r, c))
                            );
                        }
                        engine.key(now_ms, SIDE, r, c, raw[r][c]);
                        last_key_ms = now_ms;
                    }
                }
            }

            // ---- split link: publish our matrix, apply the peer's
            #[cfg(feature = "ble")]
            {
                let mut bits = 0u32;
                for r in 0..ROWS {
                    for c in 0..COLS {
                        if raw[r][c] {
                            bits |= 1 << (r * COLS + c);
                        }
                    }
                }
                ble::LOCAL_KEYS.store(bits, Ordering::Relaxed);

                // The mapping never changes -- it is Miryoku's, both hands and
                // each hand's own layer content -- so a lost peer only has to
                // release what it was holding.  This half then keeps its own
                // keys: letters, mods and the Button layer, but not the layer
                // content that lives on the other hand.
                let up = ble::SPLIT_UP.load(Ordering::Relaxed);
                if up != split_mode {
                    split_mode = up;
                    if up {
                        info!("split link up: both halves share one layer stack");
                    } else {
                        info!("split link down: this half keeps only its own keys");
                        engine.release_hand(peer_side);
                    }
                }
                let peer = ble::PEER_KEYS.load(Ordering::Relaxed);
                let changed = peer ^ peer_mirror;
                if changed != 0 {
                    for r in 0..ROWS {
                        for c in 0..COLS {
                            let bit = 1u32 << (r * COLS + c);
                            if changed & bit != 0 {
                                engine.key(now_ms, peer_side, r, c, peer & bit != 0);
                                last_key_ms = now_ms;
                            }
                        }
                    }
                    peer_mirror = peer;
                }
            }

            // Only the USB-only build treats "no host configured" as an error.
            // A Bluetooth half on battery never gets USB and must keep running.
            #[cfg(not(feature = "ble"))]
            if !CONFIGURED.load(Ordering::Relaxed) && now_ms > USB_TIMEOUT_MS {
                warn!("usb not configured after {} ms, returning to the bootloader", USB_TIMEOUT_MS);
                enter_bootloader();
            }

            // Link state drives both the LED and report routing below.
            // Bluetooth wins while a central is connected (wireless first, the
            // half is meant to run on battery); USB is the fallback -- and USB
            // needs VBUS, not just a configured device, or a half on battery
            // would keep its LED lit (mA, against a ~1.5 uA sleep budget) and
            // route reports at a host that is not plugged in any more.
            let vbus = vbus_present();
            let usb = CONFIGURED.load(Ordering::Relaxed) && vbus;
            if Some(usb) != usb_seen {
                usb_seen = Some(usb);
                if usb {
                    info!("USB: VBUS present and configured, wired host");
                } else if vbus {
                    info!("USB: VBUS present, host has not configured the device");
                } else {
                    info!("USB: no VBUS, running on the battery");
                }
            }
            #[cfg(feature = "ble")]
            let ble_up = ble::CONNECTED.load(Ordering::Relaxed);
            #[cfg(not(feature = "ble"))]
            let ble_up = false;
            // Explicit output select (Media-layer usb/pair1/pair2 keys), if any.
            #[cfg(feature = "ble")]
            let out = ble::output_target();

            // ---- status LED (`led.rs`: colour = meaning, rhythm = urgency)
            //
            //   blue slow blink -> advertising, waiting for a host
            //   cyan            -> link up, still being secured
            //   green pulses    -> bonded, or awake again after a light sleep
            //   green steady    -> USB configured (the only steady light, and
            //                      only because the host pays for it)
            //   dark            -> linked and quiet: the "all is well" state on
            //                      battery
            //   yellow blink    -> cell low, keep typing
            //   red triple      -> cell critical, then System OFF
            //   red double      -> fault (pairing failed, bond store unreadable)
            //   white           -> going to sleep (in the sleep block below)
            //
            // One-shot events first: they own the LED until their sequence has
            // played out (`led.animating`), so the level state below cannot cut a
            // confirmation short one millisecond after it started.
            #[cfg(feature = "ble")]
            if let Some(event) = ble::take_led_event() {
                let pattern = match event {
                    // Link up but not yet secured: fast double blink, the same
                    // rhythm as "pairing in progress".
                    ble::LedEvent::LinkUp => Pattern::Pulses {
                        color: Color::Cyan,
                        seq: &[100, 100, 100],
                    },
                    // Bonded, or the stored bond re-encrypted: trusted link.
                    ble::LedEvent::Paired => Pattern::Pulses {
                        color: Color::Green,
                        seq: &[150, 150, 150],
                    },
                    ble::LedEvent::LinkLost => Pattern::Pulses {
                        color: Color::Blue,
                        seq: &[100],
                    },
                    // The "pairing" rhythm in the colour that means fault.
                    ble::LedEvent::Failed => Pattern::Pulses {
                        color: Color::Red,
                        seq: &[100, 100, 100, 600, 100, 100, 100],
                    },
                    // Output target selected with the Media-layer keys: white
                    // LED blinks once for pair 1, twice for pair 2; one blue
                    // blink for USB.
                    ble::LedEvent::HostSwitch(1) => Pattern::Pulses {
                        color: Color::White,
                        seq: &[150],
                    },
                    ble::LedEvent::HostSwitch(2) => Pattern::Pulses {
                        color: Color::White,
                        seq: &[150, 150, 150],
                    },
                    ble::LedEvent::HostSwitch(_) => Pattern::Pulses {
                        color: Color::Blue,
                        seq: &[150],
                    },
                };
                led.play(pattern, now_ms);
            }
            let led_busy = led.animating(now_ms);

            // The charger's own status line is the only reliable "is the cell
            // taking current".  Log the edges: they are rare, and they turn a
            // field report ("is it charging?") into one grep.
            let charging = vbus && charger.charging();
            if vbus && Some(charging) != charge_seen {
                charge_seen = Some(charging);
                match (battery::millivolts(), charging) {
                    (Some(mv), true) => info!("USB: charging, cell {} mV", mv),
                    (Some(mv), false) => info!("USB: charge finished (or no cell) at {} mV", mv),
                    (None, true) => info!("USB: charging, no readable cell voltage"),
                    (None, false) => info!("USB: powered, no readable cell voltage"),
                }
            } else if !vbus {
                charge_seen = None;
            }

            // Precedence: critical > charging > low > link state.  On a cable
            // the charge level *is* the battery warning, and a finer one than
            // "low", so the charging gauge outranks it.
            match battery::state() {
                battery::State::Critical => {
                    warn!("battery critical, shutting down");
                    for _ in 0..3 {
                        led.show(Color::Red);
                        Timer::after(Duration::from_millis(120)).await;
                        led.off();
                        Timer::after(Duration::from_millis(120)).await;
                    }
                    battery::cutoff(); // never returns
                }
                _ if vbus => {
                    if !led_busy {
                        led.update(charge_pattern(charging), now_ms);
                    }
                    // Nothing about the light is visible in a serial capture, so
                    // say what the gauge decided -- once per change, not once per
                    // scan: the cell reading moves every 2 s while charging, the
                    // band it falls in does not.
                    // Nothing about the light is visible in a serial capture, so
                    // say what the gauge decided: on every change, and then
                    // periodically -- a verdict only visible at boot is lost, the
                    // CDC port has no reader yet at that point.
                    let decision = (charging, charge_color());
                    let repeat_ms = if charging { 30_000 } else { 60_000 };
                    if charge_led_seen != Some(decision)
                        || now_ms.wrapping_sub(charge_led_ms) >= repeat_ms
                    {
                        charge_led_seen = Some(decision);
                        charge_led_ms = now_ms;
                        info!(
                            "USB: charge LED {} {}, cell {} mV",
                            if charging { "blinking" } else { "steady" },
                            decision.1.name(),
                            battery::millivolts()
                        );
                    }
                }
                battery::State::Low => {
                    // Yellow, one short blink every 5 s: warned, still typing.
                    if !led_busy {
                        led.update(
                            Pattern::Blink {
                                color: Color::Yellow,
                                on_ms: 120,
                                off_ms: 4_880,
                            },
                            now_ms,
                        );
                    }
                }
                battery::State::Good | battery::State::Unknown => {
                    if !led_busy {
                        if ble_up {
                            led.update(Pattern::Off, now_ms);
                        } else {
                            #[cfg(feature = "ble")]
                            let advertising = now_ms < BLE_STATUS_BLINK_MS;
                            #[cfg(not(feature = "ble"))]
                            let advertising = true;
                            // Slow and blue: waiting, nothing is wrong.
                            led.update(
                                if advertising {
                                    Pattern::Blink {
                                        color: Color::Blue,
                                        on_ms: 500,
                                        off_ms: 500,
                                    }
                                } else {
                                    Pattern::Off
                                },
                                now_ms,
                            );
                        }
                    }
                }
            }

            // A split peer is subscribed: it types for both halves, so this one
            // must stay silent or every key would arrive twice.
            #[cfg(feature = "ble")]
            let muted = ble::MUTED.load(Ordering::Relaxed);
            #[cfg(not(feature = "ble"))]
            let muted = false;

            engine.tick(now_ms);
            while let Some(report) = engine.next_report() {
                if muted {
                    continue;
                }
                // Never block the scan loop on either link.  An explicit output
                // select wins over the automatic "BLE while linked, else USB":
                // USB even while a BLE host is linked, or BLE (the selected
                // pair) with USB only as fallback while no host is linked.
                #[cfg(feature = "ble")]
                if out != ble::OUT_USB && ble_up {
                    BLE_REPORTS.try_send(report).ok();
                }
                #[cfg(feature = "ble")]
                if (out == ble::OUT_USB && usb) || (out != ble::OUT_USB && usb && !ble_up) {
                    REPORTS.try_send(report).ok();
                }
                #[cfg(not(feature = "ble"))]
                if usb {
                    REPORTS.try_send(report).ok();
                }
            }
            // A boot request (the BOOT key combo, or `DFU` on the serial port)
            // enters the UF2 bootloader -- but only with a cable in.  On battery
            // the bootloader has no host to talk to and just sits there, i.e. a
            // dead keyboard until someone plugs it in, so "boot me" means a plain
            // reset there: the application comes straight back and the request can
            // be repeated once the cable is connected.
            // Only for the half the key was pressed on: in split mode the peer's
            // matrix runs through this same engine, so the request carries the
            // half it came from.  The peer sees the same event with its own side
            // and acts on it itself.
            if let Some(side) = engine.take_boot() {
                if side != SIDE {
                    debug!(
                        "boot requested from the {} half, ignored here",
                        if side == Side::Right { "right" } else { "left" }
                    );
                } else if CONFIGURED.load(Ordering::Relaxed) && vbus_present() {
                    // VBUS *and* enumeration: a charger puts VBUS on the
                    // connector without being a host the bootloader could talk to.
                    enter_bootloader();
                } else {
                    info!("boot requested with no USB host: resetting instead of DFU");
                    cortex_m::peripheral::SCB::sys_reset()
                }
            }
            // The Media-layer output-select keys (usb / pair1 / pair2, left half
            // only).  Unlike BOOT this is a *main-half* concern no matter which
            // physical half the key was pressed on -- in split mode the peer's
            // matrix runs through this same engine -- so the left half acts on
            // any side and the right half ignores it (one host at a time).
            #[cfg(feature = "ble")]
            if let Some((_side, out)) = engine.take_output() {
                if SIDE == Side::Left {
                    ble::select_output(out).await;
                } else {
                    debug!("output select ignored on the right half");
                }
            }

            // ---- two-stage idle sleep (`power.rs`)
            //
            // 1. two minutes without a key: **light sleep** -- the matrix scan,
            //    the LED, the BLE advertisement and the split-link retry park,
            //    but RAM, the layers, USB and any live link stay, so a key press
            //    resumes the scan within milliseconds and *is typed* (no boot,
            //    nothing swallowed);
            // 2. ten more minutes without a key: **deep sleep** -- System OFF.
            //
            // Neither happens with a key down: both stages arm the level
            // triggered GPIO `DETECT` signal, so a key already held would wake
            // the half again immediately.  `power::SLEEP_ON_USB` can keep a half
            // that the cable keeps alive awake.
            #[cfg(feature = "ble")]
            let peer_down = ble::PEER_KEYS.load(Ordering::Relaxed) != 0;
            #[cfg(not(feature = "ble"))]
            let peer_down = false;
            let any_down = peer_down
                || raw
                    .iter()
                    .flatten()
                    .chain(stable.iter().flatten())
                    .any(|pressed| *pressed);
            let idle_ms = now_ms.wrapping_sub(last_key_ms);
            // Not while a cable is in: the charge gauge is the point of the light
            // then, and the scan loop is what animates it -- parked, the level
            // would freeze at whatever it was two minutes after plugging in.
            // The cost is an awake half on host power, which is what a cable
            // means anyway; on battery (`!vbus`) the idle timers run as before.
            // `power::SLEEP_ON_USB` is false except in the test-only
            // `sleep-on-usb` build, where it is the only way to watch the sleep
            // path at all: a wired half never sleeps, so the cable that carries
            // the log also keeps the half awake.
            let may_sleep = !vbus || power::SLEEP_ON_USB;
            if idle_ms >= power::LIGHT_SLEEP_AFTER_MS && !any_down && may_sleep {
                // Going to sleep: white, fading out (300/200/100 ms) -- the fade
                // *is* the message, so this one blocks; the scan loop parks next
                // and nothing would animate it.  Suppressed on a weak cell: white
                // is all three dies at once, the only pattern that can dip a flat
                // cell's rail, and the yellow/red battery pattern already says
                // what is happening.
                if !matches!(
                    battery::state(),
                    battery::State::Low | battery::State::Critical
                ) {
                    led.run(Pattern::Pulses {
                        color: Color::White,
                        seq: &[300, 150, 200, 150, 100],
                    })
                    .await;
                }
                // Dark, and the PWM stopped: the counter would tick for the
                // whole sleep otherwise (~10 uA against a 3 uA stage).  The LED
                // block above recomputes everything as soon as the half is back.
                led.park();
                if power::light_sleep().await == power::LightExit::Key {
                    // Awake again, with everything as it was: the pressed key is
                    // scanned and debounced by the next pass, and any key the
                    // peer half sent meanwhile is applied by the split block.
                    last_key_ms = start.elapsed().as_millis() as u32;
                    // Green flick: alive, and the press was taken.
                    led.play(
                        Pattern::Pulses {
                            color: Color::Green,
                            seq: &[60],
                        },
                        last_key_ms,
                    );
                    continue;
                }

                // Ten minutes of light sleep without a key: power down for real.
                // `now_ms` is stale by those ten minutes, and every use below is
                // about "just now".
                let now_ms = start.elapsed().as_millis() as u32;
                info!("no key press for {} ms: deep sleep", now_ms.wrapping_sub(last_key_ms));
                // Release everything first: the host must not be left with a
                // stuck key or a layer latched behind it.  A split peer's keys
                // are released too -- that half keeps its own keys when this
                // link dies.
                engine.release_hand(SIDE);
                #[cfg(feature = "ble")]
                if split_mode {
                    engine.release_hand(peer_side);
                }
                while let Some(report) = engine.next_report() {
                    if muted {
                        continue;
                    }
                    #[cfg(feature = "ble")]
                    if out != ble::OUT_USB && ble_up {
                        BLE_REPORTS.try_send(report).ok();
                    }
                    #[cfg(feature = "ble")]
                    if (out == ble::OUT_USB && usb) || (out != ble::OUT_USB && usb && !ble_up) {
                        REPORTS.try_send(report).ok();
                    }
                    #[cfg(not(feature = "ble"))]
                    if usb {
                        REPORTS.try_send(report).ok();
                    }
                }
                // Let the writer put those releases on the wire, then close the
                // Bluetooth links cleanly (a supervised link that just stops
                // answering looks like a crash to the host).
                Timer::after(Duration::from_millis(120)).await;
                // The matrix is not scanned while that delay runs, so a key
                // pressed in the meantime is invisible so far -- and it would be
                // swallowed twice over: by the boot, and then by an immediate
                // wake (the armed DETECT is level triggered).  Look once more and
                // stay up if anything is down; the next scan debounces it.
                scan(&mut cols, &rows, &mut raw);
                if raw.iter().flatten().any(|pressed| *pressed) {
                    info!("a key went down while going to sleep, staying awake");
                    last_key_ms = now_ms;
                    continue;
                }
                // Ask Bluetooth to close *everything*, not just the host link:
                // the left half is the split central, so it also holds an
                // outgoing link (or is mid scan) that the host link has nothing
                // to do with.  A controller that is still busy when System OFF
                // starts is what makes the wake-up fail at random.
                #[cfg(feature = "ble")]
                {
                    ble::request_sleep();
                    // Bounded: a stuck link must not keep the half awake for
                    // ever, and `power::stop_bluetooth` reports what it could not
                    // shut down.
                    for _ in 0..150 {
                        let link = ble::CONNECTED.load(Ordering::Relaxed);
                        let split = ble::SPLIT_UP.load(Ordering::Relaxed);
                        if !link && !split {
                            break;
                        }
                        Timer::after(Duration::from_millis(10)).await;
                    }
                    // Give the controller time to transmit the terminate PDUs and
                    // to tear the advertising set down (`ble::run` parks on the
                    // sleep request).
                    Timer::after(Duration::from_millis(200)).await;
                }
                // White, one long pulse: the half is powering down for real and
                // the next key press boots it from the top.  The links are closed
                // by now, so a second of light costs nothing.
                led.run(Pattern::Pulses {
                    color: Color::White,
                    seq: &[1000],
                })
                .await;
                // The matrix is not scanned while that pulse plays, so `sleep`
                // arms the wake-up and looks once more itself, and comes back
                // (rather than powering down) when a key is down after all: a
                // `DETECT` spent on a held key is a half that no key can wake.
                if !power::sleep().await {
                    info!("staying awake: a key is down at power-down time");
                    last_key_ms = start.elapsed().as_millis() as u32;
                    continue;
                }
            }
            Timer::after(Duration::from_millis(SCAN_PERIOD_MS)).await;
        }
    };

    // Battery monitoring, the "reset into the bootloader over USB" watchdog and
    // (optionally) the defmt drain of the CDC port.  None of them may block the
    // matrix scan, so they ride along as one future.
    let dfu_fut = usb_dfu::watch(cdc_rx, cdc_control);
    #[cfg(feature = "usb-log")]
    let aux_fut = embassy_futures::join::join3(
        async {
            battery_monitor.run().await;
        },
        usb_log::run(cdc_tx),
        dfu_fut,
    );
    #[cfg(not(feature = "usb-log"))]
    let aux_fut = {
        // Nothing is written to the serial port in this build.
        drop(cdc_tx);
        embassy_futures::join::join(
            async {
                battery_monitor.run().await;
            },
            dfu_fut,
        )
    };

    #[cfg(feature = "ble")]
    let ble_fut = ble::run(
        _spawner,
        ble_controller,
        ble_mpsl,
        p.NVMC,
        SIDE,
        &BLE_REPORTS,
    );

    #[cfg(feature = "ble")]
    embassy_futures::join::join5(usb_fut, writer_fut, keyboard_fut, ble_fut, aux_fut).await;
    #[cfg(not(feature = "ble"))]
    embassy_futures::join::join4(usb_fut, writer_fut, keyboard_fut, aux_fut).await;
}

/// Is VBUS present?
///
/// The firmware hands the USB driver a `SoftwareVbusDetect` with VBUS hardcoded
/// present (see `main`), because the hardware detector wants the `POWER_CLOCK`
/// interrupt, which MPSL owns — so `CONFIGURED` stays true after the cable is
/// pulled and cannot be used as "a host is there".  The regulator's status
/// register still knows the truth, needs no interrupt, and costs one read.
fn vbus_present() -> bool {
    pac::POWER.usbregstatus().read().vbusdetect()
}
/// The LED while a USB cable powers the half: the cell's charge level as a
/// colour, **blinking** while the charger is actually pushing current, **steady**
/// once it has finished.
///
/// The level comes from the cell *terminal* voltage, which while charging sits
/// well above the resting voltage (a 3.7 V cell reads ~3.9 V at 100 mA, and the
/// constant-voltage phase holds 4.2 V long before the charge terminates), so the
/// gauge is coarse on purpose and reads optimistic: red = still catching up,
/// yellow = the middle of the curve, green = at the top, watch for the blinking
/// to stop.  The reliable end point is the charger's own status line, which is
/// the steady light.
/// The gauge colour on its own, so the scan loop can log the decision (the
/// light itself is invisible in a serial capture) without recomputing it.
fn charge_color() -> Color {
    match battery::millivolts() {
        // Nothing to gauge: no cell fitted (a cable-only half) or the divider is
        // not populated.  Then the light is just "powered, typing works".
        None => Color::Green,
        Some(mv) if mv < 3_700 => Color::Red,
        Some(mv) if mv < 4_050 => Color::Yellow,
        Some(_) => Color::Green,
    }
}
fn charge_pattern(charging: bool) -> Pattern {
    let color = charge_color();
    if charging {
        // 1 s on / 1 s off: "still taking current", readable without colour.
        Pattern::Blink {
            color,
            on_ms: 1_000,
            off_ms: 1_000,
        }
    } else {
        Pattern::Solid(color)
    }
}


/// One full matrix pass; `out[row][col]` is true when the key is pressed.
fn scan(cols: &mut [Output<'static>; 5], rows: &[Input<'static>; 4], out: &mut [[bool; COLS]; ROWS]) {
    for row in out.iter_mut() {
        row.fill(false);
    }
    for (c, col) in cols.iter_mut().enumerate() {
        col.set_high();
        // Let the pull-downs settle (a few microseconds is plenty).
        cortex_m::asm::delay(64);
        for (r, row) in rows.iter().enumerate() {
            out[r][c] = row.is_high();
        }
        col.set_low();
    }
}

/// Ask the Adafruit/Seeed UF2 bootloader to stay in DFU mode on the next reset.
///
/// The bootloader checks `GPREGRET == 0x57` after a reset; writing it and
/// resetting is the documented way to enter UF2 mode from an application.
pub(crate) fn enter_bootloader() -> ! {
    info!("entering UF2 bootloader");
    pac::POWER.gpregret().write(|w| w.set_gpregret(0x57));
    cortex_m::peripheral::SCB::sys_reset()
}
