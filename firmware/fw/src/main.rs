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

#![no_std]
#![no_main]

use defmt::info;
use defmt_rtt as _;
use panic_probe as _;

use embassy_executor::Spawner;
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::Driver;
use embassy_nrf::{bind_interrupts, config, pac, peripherals, usb};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use embassy_usb::class::hid::{Config as HidConfig, HidBootProtocol, HidSubclass, HidWriter, State};
use embassy_usb::{Builder, Config as UsbConfig};

use miryoku_core::keymap::{Side, COLS, ROWS};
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

// Timestamps for defmt/RTT log lines.
defmt::timestamp!("{=u64:us}", embassy_time::Instant::now().as_micros());

bind_interrupts!(struct Irqs {
    USBD => usb::InterruptHandler<peripherals::USBD>;
    CLOCK_POWER => usb::vbus_detect::InterruptHandler;
});

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut cfg = config::Config::default();
    // The module has a 32 MHz crystal; USB needs it.
    cfg.hfclk_source = config::HfclkSource::ExternalXtal;
    let p = embassy_nrf::init(cfg);

    let side_name = if SIDE == Side::Right { "right" } else { "left" };
    info!("choc36 firmware, side={}", side_name);

    // ---- USB
    let driver = Driver::new(p.USBD, Irqs, HardwareVbusDetect::new(Irqs));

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

    let mut engine = Engine::new(SIDE);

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
                        engine.key(now_ms, r, c, raw[r][c]);
                    }
                }
            }

            engine.tick(now_ms);
            while let Some(report) = engine.next_report() {
                // Never block the scan loop on USB.
                REPORTS.try_send(report).ok();
            }
            if engine.take_boot() {
                enter_bootloader();
            }

            Timer::after(Duration::from_millis(SCAN_PERIOD_MS)).await;
        }
    };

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
