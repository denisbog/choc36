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

use defmt::{debug, info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_nrf::mode::Async;
use embassy_nrf::{bind_interrupts, peripherals, rng, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use nrf_mpsl::Flash;
use nrf_sdc::mpsl;
use nrf_sdc::{self as sdc};
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage, PostcardValue};
use serde::{Deserialize, Serialize};
use static_cell::StaticCell;
use embassy_time::Timer;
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
///
/// Sized for the 251-byte LL payload: the ATT MTU exchange is cheap and a
/// larger MTU makes the HID notifications fit in a single connection event.
/// The queues are one deeper than the two links (signal + ATT) need so the
/// controller never stalls waiting for a free buffer.
const L2CAP_MTU: usize = 251;
const L2CAP_TXQ: u8 = 4;
const L2CAP_RXQ: u8 = 4;

/// Flash pages reserved for the bond store.
///
/// Two 4 KB pages just below the region the UF2 bootloader uses (the Adafruit
/// nRF52840 bootloader starts at 0xF4000 and keeps its own settings at 0xFF000).
/// The application currently ends around 0x4D000, so this is comfortably free;
/// if the image ever grows past 0xE0000, move the range (and tell every existing
/// user to re-pair).
const BOND_FLASH: core::ops::Range<u32> = 0xE0000..0xE2000;

/// Map storage over the bond pages, with no caching (the store is tiny and only
/// touched at start-up and when a new bond appears).
type BondStorage<'a> = MapStorage<(), Flash<'a>, Cache<Uncached, Uncached, Uncached, ()>>;

/// Bond information as stored in flash (postcard-serialised).
#[derive(Serialize, Deserialize)]
struct StoredBond(BondInformation);
impl PostcardValue<'_> for StoredBond {}

/// Connection parameters requested once a central connects.
///
/// The central picks the initial parameters; this asks for a HID-friendly
/// interval afterwards.  15–30 ms keeps typing responsive without waking the
/// radio more often than needed, and the 4 s supervision timeout is long
/// enough to survive a few missed connection events.
static CONN_PARAMS: RequestedConnParams = RequestedConnParams {
    min_connection_interval: embassy_time::Duration::from_millis(15),
    max_connection_interval: embassy_time::Duration::from_millis(30),
    max_latency: 0,
    min_event_length: embassy_time::Duration::from_millis(0),
    max_event_length: embassy_time::Duration::from_millis(0),
    supervision_timeout: embassy_time::Duration::from_secs(4),
};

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
    ///
    /// Everything HOGP touches is `permissions(encrypted)`: Linux/Android/macOS
    /// only bind the HID profile over an encrypted link, and BlueZ drops an
    /// unencrypted one with HCI status 0x05 (authentication failure).  The
    /// report-reference descriptors are encrypted too, as in upstream's bonding
    /// example.
    #[characteristic(uuid = "2a4a", read, value = [0x01, 0x11, 0x00, 0x02], permissions(encrypted))]
    hid_info: [u8; 4],
    #[characteristic(uuid = "2a4b", read, value = HID_DESCRIPTOR, permissions(encrypted))]
    report_map: [u8; HID_DESCRIPTOR_LEN],
    /// Suspend / exit-suspend control point (writes are accepted and ignored).
    #[characteristic(uuid = "2a4c", write_without_response, permissions(encrypted))]
    hid_control_point: u8,
    /// 1 = report protocol (the only mode this firmware speaks).
    #[characteristic(uuid = "2a4e", read, write_without_response, value = 1, permissions(encrypted))]
    protocol_mode: u8,
    /// Keyboard report: modifiers, reserved, six key codes (report ID 1).
    #[descriptor(uuid = "2908", read = encrypted, value = [0x01, 0x01])]
    #[characteristic(uuid = "2a4d", notify, permissions(encrypted))]
    input_keyboard: [u8; 8],
    /// Mouse report: buttons, dx, dy, wheel (report ID 2).
    #[descriptor(uuid = "2908", read = encrypted, value = [0x02, 0x01])]
    #[characteristic(uuid = "2a4d", notify, permissions(encrypted))]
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
    static SDC_MEM: StaticCell<sdc::Mem<4096>> = StaticCell::new();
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

/// The host stack has to outlive the spawned runner, so both live in statics.
static RESOURCES: StaticCell<HostResources<DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX>> =
    StaticCell::new();
static STACK: StaticCell<Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>> =
    StaticCell::new();

/// Run the BLE HID peripheral: advertise, accept one central at a time and
/// notify it with whatever the keyboard puts into `reports`.
///
/// The host runner and MPSL are spawned as their own tasks: they have hard
/// real-time work to do (connection events, radio scheduling) and must not be
/// delayed by the 1 kHz matrix scan and the USB futures in the main task.
pub async fn run(
    spawner: Spawner,
    controller: sdc::SoftdeviceController<'static>,
    mpsl: &'static mpsl::MultiprotocolServiceLayer<'static>,
    nvmc: Peri<'static, peripherals::NVMC>,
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

    let resources = RESOURCES.init(HostResources::new());
    let stack = STACK.init(
        trouble_host::new(controller, resources)
            .set_random_address(address)
            // Just Works: no passkey, no display.  Every HOGP host accepts it,
            // and the keyboard has no UI to enter one anyway.
            .set_io_capabilities(IoCapabilities::NoInputNoOutput)
            .build(),
    );
    info!("BLE: advertising as {}", name);

    if let Ok(task) = runner_task(stack.runner()) {
        spawner.spawn(task);
    } else {
        warn!("BLE: host runner task already spawned");
    }
    if let Ok(task) = mpsl_task(mpsl) {
        spawner.spawn(task);
    } else {
        warn!("BLE: MPSL task already spawned");
    }

    // Seed the security manager's CSPRNG before anything can pair: its default
    // seed is a constant, which would make our pairing keys predictable.  The
    // bytes come from the controller's own hardware RNG (`LeRand`).
    let mut seed = [0u8; 32];
    let mut seeded = true;
    for chunk in seed.chunks_mut(8) {
        match stack.command(bt_hci::cmd::le::LeRand::default()).await {
            Ok(bytes) => chunk.copy_from_slice(&bytes),
            Err(_) => {
                seeded = false;
                break;
            }
        }
    }
    if seeded {
        stack.set_random_generator_seed(seed);
        info!("BLE: security RNG seeded from the controller");
    } else {
        warn!("BLE: LeRand failed, security RNG keeps the default seed");
    }

    // ---- bonds: restore from flash, and keep the store around for new ones
    let flash = Flash::take(mpsl, nvmc);
    let mut map_storage =
        MapStorage::<(), _, _>::new(flash, MapConfig::new(BOND_FLASH), Cache::new_uncached());
    let mut data_buffer = [0u8; 128];
    match map_storage.fetch_item(&mut data_buffer, &()).await {
        Ok(Some(StoredBond(bond))) => {
            match stack.add_bond_information(bond) {
                Ok(()) => info!("BLE: restored the stored bond, the host does not need to re-pair"),
                Err(_) => warn!("BLE: stored bond rejected"),
            }
        }
        Ok(None) => info!("BLE: no stored bond"),
        Err(_) => warn!("BLE: bond store unreadable"),
    }
    let mut peripheral = stack.peripheral();
    let server = unwrap!(Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name,
        appearance: &appearance::human_interface_device::KEYBOARD,
    })));

    loop {
        match advertise(name, &mut peripheral, &server).await {
            Ok(conn) => {
                info!("BLE: connected");
                // Accept bonding, so the central's key can be kept (RAM only for
                // now) and the link can be encrypted.
                if conn.raw().set_bondable(true).is_err() {
                    warn!("BLE: could not set bondable");
                }
                CONNECTED.store(true, Ordering::Release);
                // Ask for a HID-friendly interval in the background: the
                // request waits for the central's L2CAP answer, and blocking
                // here would stop us servicing GATT while the host discovers
                // the HID service.
                if let Ok(task) = conn_params_task(conn.raw().clone(), stack) {
                    spawner.spawn(task);
                } else {
                    warn!("BLE: connection parameter task busy");
                }
                let gatt = gatt_events(&server, &conn, &mut map_storage, &mut data_buffer);
                let notify = notify_reports(&server, &conn, reports);
                match embassy_futures::select::select(gatt, notify).await {
                    embassy_futures::select::Either::First(()) => info!("BLE: gatt task finished"),
                    embassy_futures::select::Either::Second(()) => info!("BLE: notify task finished"),
                }
                // Whichever side ended, the link may still be up (a failed
                // notification does not close it).  Tear it down explicitly:
                // re-advertising while a connection is still alive leaves the
                // half silent and unreachable until it is power-cycled.
                conn.raw().disconnect();
                CONNECTED.store(false, Ordering::Release);
                info!("BLE: disconnected");
                // Give the controller a moment to process the disconnect
                // before the next advertising set is created.
                Timer::after_millis(200).await;
            }
            Err(_e) => {
                warn!("BLE: advertising failed");
                Timer::after_millis(500).await;
            }
        }
    }
}

#[embassy_executor::task]
async fn runner_task(mut runner: Runner<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>) {
    loop {
        if runner.run().await.is_err() {
            warn!("BLE: host runner error");
        }
    }
}

/// MPSL has to be driven forever alongside the controller.
#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static mpsl::MultiprotocolServiceLayer<'static>) -> ! {
    mpsl.run().await
}

/// Ask the central for HID-friendly connection parameters and then go away.
///
/// Runs as its own task so a host that never answers the L2CAP request cannot
/// stall GATT/notification handling.  The timeout is deliberately short: the
/// link keeps working fine with the central's original parameters.
#[embassy_executor::task]
async fn conn_params_task(
    conn: Connection<'static, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
) {
    // Let the first ATT exchange (service discovery) get going first.
    embassy_time::Timer::after_millis(150).await;
    let request = conn.update_connection_params(stack, &CONN_PARAMS);
    match embassy_time::with_timeout(embassy_time::Duration::from_secs(2), request).await {
        Ok(Ok(())) => info!("BLE: connection parameters updated"),
        Ok(Err(_)) => warn!("BLE: connection parameter update rejected"),
        Err(_) => warn!("BLE: connection parameter update timed out"),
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
async fn gatt_events(
    _server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    map_storage: &mut BondStorage<'_>,
    data_buffer: &mut [u8],
) {
    loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { reason } => {
                info!("BLE: link down, HCI status 0x{:02x}", reason.into_inner());
                return;
            }
            GattConnectionEvent::PairingComplete { security_level, bond } => {
                info!(
                    "BLE: pairing complete, security {}, bond {}",
                    security_level.encrypted(),
                    bond.is_some()
                );
                if let Some(bond) = bond {
                    match map_storage.store_item(data_buffer, &(), &StoredBond(bond)).await {
                        Ok(()) => info!("BLE: bond stored in flash"),
                        Err(_) => warn!("BLE: could not store the bond"),
                    }
                }
            }
            GattConnectionEvent::PairingFailed(err) => {
                warn!("BLE: pairing failed: {}", defmt::Debug2Format(&err));
            }
            GattConnectionEvent::Encrypted { .. } => info!("BLE: link encrypted"),
            GattConnectionEvent::BondLost => {
                warn!("BLE: the central dropped its bond, it has to pair again")
            }
            GattConnectionEvent::ConnectionParamsUpdated { .. } => {
                info!("BLE: central applied new connection parameters");
            }
            GattConnectionEvent::PhyUpdated { .. } => info!("BLE: phy updated"),
            GattConnectionEvent::Gatt { event } => {
                // Log every request: the HID `0x0e` failure shows up here as a
                // missing line (the request never reached this task) or as a
                // failed `accept`/`send`.
                match &event {
                    GattEvent::Read(e) => info!("BLE: read  handle 0x{:04x}", e.handle()),
                    GattEvent::Write(e) => info!("BLE: write handle 0x{:04x}", e.handle()),
                    GattEvent::NotAllowed(e) => info!("BLE: NOT ALLOWED handle 0x{:04x}", e.handle()),
                    GattEvent::Other(_) => info!("BLE: other request (discovery)"),
                }
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(_) => warn!("BLE: gatt accept failed"),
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
    // Empty reports so the host sees HID traffic before the first key press.
    // Log the outcome: an error here used to be invisible, and a failed
    // notification is one of the ways the link can end.
    match server.hid.input_keyboard.notify(conn, &[0u8; 8], true).await {
        Ok(()) => info!("BLE: sent the initial keyboard report"),
        Err(_) => warn!("BLE: initial keyboard report failed"),
    }
    match server.hid.input_mouse.notify(conn, &[0u8; 4], true).await {
        Ok(()) => info!("BLE: sent the initial mouse report"),
        Err(_) => warn!("BLE: initial mouse report failed"),
    }

    loop {
        match reports.receive().await {
            Report::Keyboard(r) => {
                debug!("BLE: keyboard report {=[u8]:x}", r.to_payload());
                if server
                    .hid
                    .input_keyboard
                    .notify(conn, &r.to_payload(), true)
                    .await
                    .is_err()
                {
                    warn!("BLE: keyboard report could not be sent");
                    return;
                }
            }
            Report::Mouse(r) => {
                debug!("BLE: mouse report {=[u8]:x}", r.to_payload());
                if server
                    .hid
                    .input_mouse
                    .notify(conn, &r.to_payload(), true)
                    .await
                    .is_err()
                {
                    warn!("BLE: mouse report could not be sent");
                    return;
                }
            }
        }
    }
}
