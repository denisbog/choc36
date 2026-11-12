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

use defmt::{info, warn};
use defmt_rtt as _;

use embassy_executor::Spawner;
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::usb::vbus_detect::SoftwareVbusDetect;
use embassy_nrf::usb::Driver;
use embassy_nrf::{bind_interrupts, config, pac, peripherals, usb};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_usb::class::hid::{Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, State};
use embassy_time::{Duration, Instant, Timer};
use embassy_usb::{Builder, Config as UsbConfig, Handler};

#[cfg(feature = "ble")]
mod ble;

use miryoku_core::keymap::{Mode, Side, COLS, ROWS};
use miryoku_core::report::REPORT_DESCRIPTOR;
use miryoku_core::{Engine, Report};

/// Which half this build is for.
const SIDE: Side = if cfg!(feature = "right") {
    Side::Right
} else {
    Side::Left
};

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
const USB_TIMEOUT_MS: u32 = 10_000;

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

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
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

    // On-board RGB LED of the XIAO module: common anode, so LOW = on.
    // It is the only status output this board has:
    //   dark          -> the firmware did not get past embassy_nrf::init()
    //   blinking      -> running, USB not configured by the host (yet)
    //   lit           -> USB configured, typing should work
    let mut led = Output::new(p.P0_26, Level::High, OutputDrive::Standard);

    let side_name = if SIDE == Side::Right { "right" } else { "left" };
    info!("choc36 firmware, side={}", side_name);

    // ---- USB
    // The hardware VBUS detector needs the POWER_CLOCK interrupt and can leave
    // the pull-up disabled if OUTPUTRDY does not report ready; the board is
    // always USB-powered, so just tell the driver VBUS is there.
    let vbus = SoftwareVbusDetect::new(true, true);
    let driver = Driver::new(p.USBD, Irqs, &vbus);

    let mut usb_config = UsbConfig::new(0x1209, 0x0001); // pid.codes
    usb_config.manufacturer = Some("choc36");
    usb_config.product = Some(if SIDE == Side::Right {
        "choc36 keyboard (right)"
    } else {
        "choc36 keyboard (left)"
    });
    usb_config.serial_number = Some("0001");
    usb_config.max_power = 100;
    usb_config.max_packet_size_0 = 64;

    // Lives as long as the USB device; declared before the builder so it is
    // dropped after it.
    let mut hid_state = State::new();
    let mut device_handler = DeviceHandler;

    let mut config_descriptor = [0u8; 256];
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
        request_handler: None,
        poll_ms: 1,
        max_packet_size: 64,
        hid_subclass: HidSubclass::No,
        hid_boot_protocol: HidBootProtocol::None,
    };
    let mut writer = HidWriter::<_, 16>::new(&mut builder, &mut hid_state, hid_config);
    builder.handler(&mut device_handler);
    let mut usb = builder.build();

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
    let mut engine = Engine::new(Mode::Solo(SIDE));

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
            };
            if result.is_err() {
                // Host is gone or the endpoint is not enabled; drop the report.
                continue;
            }
        }
    };

    let keyboard_fut = async {
        let mut raw = [[false; COLS]; ROWS];
        let mut stable = [[false; COLS]; ROWS];
        let mut count = [[0u8; COLS]; ROWS];
        let start = Instant::now();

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
                        engine.key(now_ms, SIDE, r, c, raw[r][c]);
                    }
                }
            }

            if !CONFIGURED.load(Ordering::Relaxed) && now_ms > USB_TIMEOUT_MS {
                warn!("usb not configured after {} ms, returning to the bootloader", USB_TIMEOUT_MS);
                enter_bootloader();
            }

            if CONFIGURED.load(Ordering::Relaxed) {
                led.set_low(); // steady on: enumerated
            } else if (now_ms / 250) % 2 == 0 {
                led.set_low(); // slow blink: waiting for the host
            } else {
                led.set_high();
            }

            engine.tick(now_ms);
            // Bluetooth wins while a central is connected (wireless first, the
            // half is meant to run on battery); USB is the fallback.
            #[cfg(feature = "ble")]
            let ble_up = ble::CONNECTED.load(Ordering::Relaxed);
            #[cfg(not(feature = "ble"))]
            let ble_up = false;
            let usb = CONFIGURED.load(Ordering::Relaxed);
            while let Some(report) = engine.next_report() {
                // Never block the scan loop on either link.
                #[cfg(feature = "ble")]
                if ble_up {
                    BLE_REPORTS.try_send(report).ok();
                }
                if usb && !ble_up {
                    REPORTS.try_send(report).ok();
                }
            }
            if engine.take_boot() {
                enter_bootloader();
            }

            Timer::after(Duration::from_millis(SCAN_PERIOD_MS)).await;
        }
    };

    #[cfg(feature = "ble")]
    let ble_fut = ble::run(ble_controller, ble_mpsl, SIDE, &BLE_REPORTS);

    #[cfg(feature = "ble")]
    embassy_futures::join::join4(usb_fut, writer_fut, keyboard_fut, ble_fut).await;
    #[cfg(not(feature = "ble"))]
    embassy_futures::join::join3(usb_fut, writer_fut, keyboard_fut).await;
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
fn enter_bootloader() -> ! {
    info!("entering UF2 bootloader");
    pac::POWER.gpregret().write(|w| w.set_gpregret(0x57));
    cortex_m::peripheral::SCB::sys_reset()
}
