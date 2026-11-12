//! Bluetooth output: each half is its own BLE HID keyboard + mouse.
//!
//! Uses the Nordic SoftDevice Controller (`nrf-sdc`, which also brings MPSL)
//! underneath `trouble-host` for the GATT/HID-over-GATT (HOGP) layer.
//!
//! The firmware stays a USB HID keyboard as well; reports go to USB when the
//! host has configured the USB device, otherwise to BLE when a central is
//! connected.  That means a half works wired or wireless with the same image.
//!
//! MPSL/SDC own `RTC0`, `TIMER0`, `TEMP`, `RADIO`, `POWER_CLOCK`, `SWI0_EGU0`,
//! a set of PPI channels and `RNG`; the matrix, the USB driver and the
//! `embassy-time` driver (RTC1) are untouched by that.

use core::sync::atomic::{AtomicBool, Ordering};

use defmt::{info, unwrap, warn};
use embassy_nrf::mode::Async;
use embassy_nrf::{bind_interrupts, peripherals, rng, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use nrf_sdc::mpsl;
use nrf_sdc::{self as sdc};
use static_cell::StaticCell;
use trouble_host::prelude::*;

use miryoku_core::keymap::Side;
use miryoku_core::report::{HID_DESCRIPTOR, HID_DESCRIPTOR_LEN};
use miryoku_core::Report;

/// True while a central is connected and the HID reports can be notified.
pub static CONNECTED: AtomicBool = AtomicBool::new(false);

/// Max number of connections and L2CAP channels (one central, signal + att).
const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 2;

/// L2CAP MTU and buffers for the controller.
const L2CAP_MTU: usize = 72;
const L2CAP_TXQ: u8 = 3;
const L2CAP_RXQ: u8 = 3;

bind_interrupts!(struct BleIrqs {
    RNG => rng::InterruptHandler<peripherals::RNG>;
    EGU0_SWI0 => mpsl::LowPrioInterruptHandler;
    CLOCK_POWER => mpsl::ClockInterruptHandler;
    RADIO => mpsl::HighPrioInterruptHandler;
    TIMER0 => mpsl::HighPrioInterruptHandler;
    RTC0 => mpsl::HighPrioInterruptHandler;
});

/// The peripherals MPSL and the SDC take over.
pub struct BlePeripherals {
    pub rng: Peri<'static, peripherals::RNG>,
    pub rtc0: Peri<'static, peripherals::RTC0>,
    pub timer0: Peri<'static, peripherals::TIMER0>,
    pub temp: Peri<'static, peripherals::TEMP>,
    pub mpsl_ppi: (
        Peri<'static, peripherals::PPI_CH19>,
        Peri<'static, peripherals::PPI_CH30>,
        Peri<'static, peripherals::PPI_CH31>,
    ),
    pub sdc_ppi: SdcPpi,
}

/// The PPI channels the SoftDevice Controller needs on nRF52.
pub struct SdcPpi {
    pub ch17: Peri<'static, peripherals::PPI_CH17>,
    pub ch18: Peri<'static, peripherals::PPI_CH18>,
    pub ch20: Peri<'static, peripherals::PPI_CH20>,
    pub ch21: Peri<'static, peripherals::PPI_CH21>,
    pub ch22: Peri<'static, peripherals::PPI_CH22>,
    pub ch23: Peri<'static, peripherals::PPI_CH23>,
    pub ch24: Peri<'static, peripherals::PPI_CH24>,
    pub ch25: Peri<'static, peripherals::PPI_CH25>,
    pub ch26: Peri<'static, peripherals::PPI_CH26>,
    pub ch27: Peri<'static, peripherals::PPI_CH27>,
    pub ch28: Peri<'static, peripherals::PPI_CH28>,
    pub ch29: Peri<'static, peripherals::PPI_CH29>,
}

// ---------------------------------------------------------------- HID service

#[gatt_server]
struct Server {
    hid: HidService,
}

/// HID over GATT: report map + one input report per report ID.
#[gatt_service(uuid = service::HUMAN_INTERFACE_DEVICE)]
struct HidService {
    /// bcdHID 1.11, country 0, flags: normally connectable.
    #[characteristic(uuid = "2a4a", read, value = [0x01, 0x11, 0x00, 0x02])]
    hid_info: [u8; 4],
    #[characteristic(uuid = "2a4b", read, value = HID_DESCRIPTOR)]
    report_map: [u8; HID_DESCRIPTOR_LEN],
    /// Suspend / exit-suspend control point (writes are accepted and ignored).
    #[characteristic(uuid = "2a4c", write_without_response)]
    hid_control_point: u8,
    /// 1 = report protocol (the only mode this firmware speaks).
    #[characteristic(uuid = "2a4e", read, write_without_response, value = 1)]
    protocol_mode: u8,
    /// Keyboard report: modifiers, reserved, six key codes (report ID 1).
    #[descriptor(uuid = "2908", read, value = [0x01, 0x01])]
    #[characteristic(uuid = "2a4d", notify)]
    input_keyboard: [u8; 8],
    /// Mouse report: buttons, dx, dy, wheel (report ID 2).
    #[descriptor(uuid = "2908", read, value = [0x02, 0x01])]
    #[characteristic(uuid = "2a4d", notify)]
    input_mouse: [u8; 4],
}

// ---------------------------------------------------------------- bring-up

/// Build the SoftDevice Controller.  MPSL, the session memory, the SDC memory
/// and the RNG have to outlive the controller, hence the statics.
pub fn build_controller(
    p: BlePeripherals,
) -> (
    sdc::SoftdeviceController<'static>,
    &'static mpsl::MultiprotocolServiceLayer<'static>,
) {
    static MPSL: StaticCell<mpsl::MultiprotocolServiceLayer<'static>> = StaticCell::new();
    static SESSION_MEM: StaticCell<mpsl::SessionMem<1>> = StaticCell::new();
    static SDC_MEM: StaticCell<sdc::Mem<5000>> = StaticCell::new();
    static RNG: StaticCell<rng::Rng<'static, Async>> = StaticCell::new();

    let lfclk_cfg = mpsl::raw::mpsl_clock_lfclk_cfg_t {
        source: mpsl::raw::MPSL_CLOCK_LF_SRC_RC as u8,
        rc_ctiv: mpsl::raw::MPSL_RECOMMENDED_RC_CTIV as u8,
        rc_temp_ctiv: mpsl::raw::MPSL_RECOMMENDED_RC_TEMP_CTIV as u8,
        accuracy_ppm: mpsl::raw::MPSL_DEFAULT_CLOCK_ACCURACY_PPM as u16,
        skip_wait_lfclk_started: mpsl::raw::MPSL_DEFAULT_SKIP_WAIT_LFCLK_STARTED != 0,
    };

    let mpsl = MPSL.init(unwrap!(mpsl::MultiprotocolServiceLayer::with_timeslots(
        mpsl::Peripherals::new(p.rtc0, p.timer0, p.temp, p.mpsl_ppi.0, p.mpsl_ppi.1, p.mpsl_ppi.2),
        BleIrqs,
        lfclk_cfg,
        SESSION_MEM.init(mpsl::SessionMem::new()),
    )));

    let sdc_p = sdc::Peripherals::new(
        p.sdc_ppi.ch17,
        p.sdc_ppi.ch18,
        p.sdc_ppi.ch20,
        p.sdc_ppi.ch21,
        p.sdc_ppi.ch22,
        p.sdc_ppi.ch23,
        p.sdc_ppi.ch24,
        p.sdc_ppi.ch25,
        p.sdc_ppi.ch26,
        p.sdc_ppi.ch27,
        p.sdc_ppi.ch28,
        p.sdc_ppi.ch29,
    );

    let rng = RNG.init(rng::Rng::new(p.rng, BleIrqs));

    let builder = unwrap!(sdc::Builder::new()).support_adv().support_peripheral();
    let builder = unwrap!(builder.peripheral_count(1));
    let builder = unwrap!(builder.buffer_cfg(
        L2CAP_MTU as u16,
        L2CAP_MTU as u16,
        L2CAP_TXQ,
        L2CAP_RXQ
    ));
    let controller = unwrap!(builder.build(sdc_p, rng, mpsl, SDC_MEM.init(sdc::Mem::new())));

    (controller, mpsl)
}

// ---------------------------------------------------------------- BLE output

/// Run the BLE HID peripheral: advertise, accept one central at a time and
/// notify it with whatever the keyboard puts into `reports`.
pub async fn run(
    controller: sdc::SoftdeviceController<'static>,
    mpsl: &'static mpsl::MultiprotocolServiceLayer<'static>,
    side: Side,
    reports: &'static Channel<CriticalSectionRawMutex, Report, 8>,
) {

    let address = match side {
        Side::Left => Address::random([0xff, 0x8f, 0x08, 0x05, 0xe4, 0xff]),
        Side::Right => Address::random([0xfe, 0x8f, 0x08, 0x05, 0xe4, 0xff]),
    };
    let name = match side {
        Side::Left => "choc36 left",
        Side::Right => "choc36 right",
    };

    let mut resources: HostResources<DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(address)
        .build();
    info!("BLE: advertising as {}", name);

    let mut peripheral = stack.peripheral();
    let server = unwrap!(Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name,
        appearance: &appearance::human_interface_device::KEYBOARD,
    })));

    let runner = stack.runner();
    let ble = async {
        loop {
            match advertise(name, &mut peripheral, &server).await {
                Ok(conn) => {
                    info!("BLE: connected");
                    CONNECTED.store(true, Ordering::Release);
                    let gatt = gatt_events(&server, &conn);
                    let notify = notify_reports(&server, &conn, reports);
                    embassy_futures::select::select(gatt, notify).await;
                    CONNECTED.store(false, Ordering::Release);
                    info!("BLE: disconnected");
                }
                Err(_e) => warn!("BLE: advertising failed"),
            }
        }
    };

    // MPSL has to be driven forever alongside the stack.
    let mpsl_fut = mpsl.run();
    embassy_futures::join::join3(runner_loop(runner), mpsl_fut, ble).await;
}

async fn runner_loop<C: Controller, P: PacketPool>(mut runner: Runner<'_, C, P>) {
    loop {
        if runner.run().await.is_err() {
            warn!("BLE: host runner error");
        }
    }
}

async fn advertise<'values, 'server, C: Controller>(
    name: &'values str,
    peripheral: &mut Peripheral<'values, C, DefaultPacketPool>,
    server: &'server Server<'values>,
) -> Result<GattConnection<'values, 'server, DefaultPacketPool>, BleHostError<C::Error>> {
    let mut adv = [0u8; 31];
    let len = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::IncompleteServiceUuids16(&[service::HUMAN_INTERFACE_DEVICE.to_le_bytes()]),
            AdStructure::CompleteLocalName(name.as_bytes()),
        ],
        &mut adv[..],
    )?;
    let advertiser = peripheral
        .advertise(
            &Default::default(),
            Advertisement::ConnectableScannableUndirected {
                adv_data: &adv[..len],
                scan_data: &[],
            },
        )
        .await?;
    let conn = advertiser.accept().await?.with_attribute_server(server)?;
    Ok(conn)
}

/// Answer GATT requests until the central goes away.
async fn gatt_events(_server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { .. } => return,
            GattConnectionEvent::Gatt { event } => {
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(_) => warn!("BLE: gatt reply failed"),
                };
            }
            _ => {}
        }
    }
}

/// Notify the connected central of every report the keyboard produces.
async fn notify_reports(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    reports: &'static Channel<CriticalSectionRawMutex, Report, 8>,
) {
    // Announce the device with an empty report shortly after the connection, so
    // the host sees HID traffic even before a key is pressed.
    embassy_time::Timer::after_millis(300).await;
    let _ = server
        .hid
        .input_keyboard
        .notify(conn, &[0u8; 8], true)
        .await;
    let _ = server.hid.input_mouse.notify(conn, &[0u8; 4], true).await;

    loop {
        match reports.receive().await {
            Report::Keyboard(r) => {
                if server
                    .hid
                    .input_keyboard
                    .notify(conn, &r.to_payload(), true)
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Report::Mouse(r) => {
                if server
                    .hid
                    .input_mouse
                    .notify(conn, &r.to_payload(), true)
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}
