//! Reset into the UF2 bootloader over USB.
//!
//! Without this the only ways into DFU are the reset button (or the key combo,
//! which needs a working matrix and a working link), so every firmware update
//! needed someone at the board.  Both triggers below work from the host alone:
//!
//! * **`DFU` on the serial port** — `printf DFU > /dev/ttyACM1` (the CDC-ACM
//!   interface added for [`crate::usb_log`]) makes the half write
//!   `GPREGRET = 0x57` and reset into the bootloader, which then shows up as
//!   the `XIAO-SENSE` drive.  This is what `tools/flash.sh` uses.
//! * **1200-baud touch** — the Arduino/Adafruit convention: a host that opens
//!   the port at 1200 baud (`stty -F /dev/ttyACM1 1200`) and closes it gets the
//!   device into the bootloader.  Works with generic tooling, no firmware
//!   knowledge required.
//!
//! Both go through [`crate::enter_bootloader`], the same path the key combo and
//! the panic/fault handlers use, so a half can never end up dark and
//! unflashable.

use defmt::info;
use embassy_futures::select::{select, Either};
use embassy_time::Timer;
use embassy_usb::class::cdc_acm::{ControlChanged, Receiver};
use embassy_usb::driver::Driver;

/// Command that puts the half into the bootloader.  Matched as a substring, so
/// both `DFU` and a full line like `DFU\n` work; case-sensitive on purpose.
const COMMAND: &[u8] = b"DFU";

/// The 1200-baud-touch rate.
const TOUCH_RATE: u32 = 1200;

fn has_command(data: &[u8]) -> bool {
    data.windows(COMMAND.len()).any(|w| w == COMMAND)
}

/// Watch the serial interface for a reset request until the host goes away.
pub async fn watch<'d, D: Driver<'d>>(mut rx: Receiver<'d, D>, control: ControlChanged<'d>) {
    let mut buf = [0u8; 64];
    loop {
        rx.wait_connection().await;
        match select(rx.read_packet(&mut buf), control.control_changed()).await {
            Either::First(Ok(n)) => {
                if has_command(&buf[..n]) {
                    info!("USB: DFU requested over the serial port");
                    // Let the host finish its write and close the port.
                    Timer::after_millis(50).await;
                    crate::enter_bootloader();
                }
            }
            Either::First(Err(_)) => {
                // Endpoint disabled (host closed the port, cable pulled);
                // wait for it to come back.
                Timer::after_millis(50).await;
            }
            Either::Second(()) => {
                let rate = rx.line_coding().data_rate();
                if rate == TOUCH_RATE {
                    info!("USB: 1200-baud touch, resetting into the bootloader");
                    Timer::after_millis(100).await;
                    crate::enter_bootloader();
                }
            }
        }
    }
}
