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

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use defmt::{debug, info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_nrf::mode::Async;
use embassy_nrf::{bind_interrupts, peripherals, rng, Peri};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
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

// ------------------------------------------------------------- split link
//
// The halves are two independent BLE devices, but Miryoku needs them to be one
// keyboard: a thumb on one hand has to change the *other* hand's keys.  The
// link that does that is a private GATT service on each half:
//
// * 16-bit UUIDs from the vendor range: `0xFF10` service, `0xFF11` keys.
// * The **left** half is the split central: it connects to the right half's
//   fixed address, subscribes, and from then on feeds the peer's key state into
//   its engine as `Side::Right` in `Mode::Split` -- so it is the half that types,
//   and the right half only supplies its matrix (hold `Num` with a right thumb,
//   type the digits with the left hand).
// * The **right** half serves the split characteristic and, while a peer is
//   subscribed, suppresses its own HID output (both links) so nothing is typed
//   twice.
// * When the link is down each half keeps its own keys (the mapping never
//   changes: it is Miryoku's, so the missing hand's layer content is simply not
//   there).

pub const SPLIT_SERVICE: Uuid = Uuid::new_short(0xFF10);
pub const SPLIT_KEYS: Uuid = Uuid::new_short(0xFF11);

/// This half's 18-bit matrix state, bit `row * COLS + col`, maintained by the
/// scan loop; the serving half notifies it to the peer.
pub static LOCAL_KEYS: AtomicU32 = AtomicU32::new(0);
/// The peer half's matrix state, as last notified (central side only).
pub static PEER_KEYS: AtomicU32 = AtomicU32::new(0);
/// True while the two halves are linked.
pub static SPLIT_UP: AtomicBool = AtomicBool::new(false);
/// True on the serving half while a peer is subscribed: this half must not emit
/// HID reports, the peer is typing.
pub static MUTED: AtomicBool = AtomicBool::new(false);
/// Set by the main loop when the Button layer's clear-bonds key is pressed; the
/// bond task below clears this half's store and drops the links.
static CLEAR_BONDS: AtomicBool = AtomicBool::new(false);

/// Set while the main loop is parking the MCU in System OFF (`crate::power`).
///
/// The links are torn down cleanly first, so the host sees an orderly
/// disconnect instead of a device that stopped answering until the supervision
/// timeout fires.  Nothing resets the flag: it is only ever set a few
/// milliseconds before the core stops.
static SLEEP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Ask the Bluetooth side to close its links: the half is going to sleep.
pub fn request_sleep() {
    SLEEP_REQUESTED.store(true, Ordering::Release);
}

/// True once [`request_sleep`] has been called.
pub fn sleeping() -> bool {
    SLEEP_REQUESTED.load(Ordering::Acquire)
}

/// Park this task for ever, still yielding to the executor.
///
/// `core::future::pending()` needs its return type spelled out; this lets a
/// `select` arm that is about to stop the half type-check as the value the other
/// arms produce.
async fn park<T>() -> T {
    core::future::pending::<T>().await
}

/// Resolve once the half is being put to sleep; used as an extra arm in the
/// `select`s below so a sleeping half never has to wait for a connection event.
///
/// Polled rather than driven by a `Signal`: several tasks wait on it at the
/// same time (the host link and the split link), and a signal would be consumed
/// by whichever one polled first.
async fn wait_for_sleep() {
    while !sleeping() {
        Timer::after_millis(10).await;
    }
}

// ------------------------------------------------------- status LED events
//
// The pins belong to the scan loop (`crate::led`), which is also where the
// "level" states live (advertising, USB, battery).  The Bluetooth task only
// reports what happened, as one-shot events.

/// One-shot status-LED events for the scan loop.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LedEvent {
    /// A central connected, and the link still has to be secured.
    LinkUp,
    /// Bonded, or a stored bond re-encrypted: the link is trusted.
    Paired,
    /// The link ended.
    LinkLost,
    /// Pairing failed, or the bond store could not be read.
    Failed,
}

/// Latched rather than queued: one connection produces several events within a
/// few milliseconds (link up, then encrypted), and the LED only ever shows the
/// most recent one.  `Signal::signal` overwrites, which is exactly that.
static LED_EVENT: Signal<CriticalSectionRawMutex, LedEvent> = Signal::new();

/// Take the pending LED event, if any -- called once per pass of the scan loop.
pub fn take_led_event() -> Option<LedEvent> {
    LED_EVENT.try_take()
}

fn signal_led(event: LedEvent) {
    LED_EVENT.signal(event);
}

/// The fixed address of a half (both halves advertise a fixed random address).
///
/// The second-to-last byte is a **generation**: hosts cache the GATT database and
/// the parsed HID descriptor per device *address* (Windows keeps its copy in the
/// registry, and neither unpairing nor re-pairing clears it), so after a change
/// to the attribute table -- which moved every handle -- an old cache makes the
/// host write CCCDs to handles that no longer exist and drop the notifications
/// that do arrive: "paired, HID bound, nothing types".  Bumping this byte makes
/// the host see a new device and rebuild both.  Both halves must be reflashed
/// together, because each one finds its peer by this address.
pub fn address_of(side: Side) -> Address {
    match side {
        Side::Left => Address::random([0xff, 0x8f, 0x08, 0x0c, 0xe4, 0xff]),
        Side::Right => Address::random([0xfe, 0x8f, 0x08, 0x0c, 0xe4, 0xff]),
    }
}

/// Which half is the split central (it types, the other one only reports keys).
const SPLIT_CENTRAL: Side = Side::Left;

/// Max number of connections and L2CAP channels (one central, signal + att).
const CONNECTIONS_MAX: usize = 2;
/// The left half holds two links at once: the HID host (peripheral) and the
/// other half (central).  Each connection needs two L2CAP channels (signal +
/// ATT), and with the old limits (1 connection, 2 channels) the split central
/// simply could not be created while a host was connected -- which is why the
/// cross-hand layers only worked with no host link at all.
const L2CAP_CHANNELS_MAX: usize = 4;

/// L2CAP MTU and buffers for the controller.
///
/// Sized for the 251-byte LL payload: the ATT MTU exchange is cheap and a
/// larger MTU makes the HID notifications fit in a single connection event.
/// The queues are one deeper than the two links (signal + ATT) need so the
/// controller never stalls waiting for a free buffer.
///
/// Never larger than the host's packet pool (`config::DEFAULT_PACKET_POOL_MTU`,
/// which is also what an ATT PDU plus its four L2CAP header bytes needs): the
/// controller hands the host ACL packets of this size, and a host whose pool is
/// smaller cannot reassemble them -- it logs `InsufficientSpace`, then
/// `InvalidState` on the continuation fragment and drops the link.  That is
/// what the `att-mtu-*` builds (small pool) hit, so derive it from the pool.
const L2CAP_MTU: usize = if trouble_host::config::DEFAULT_PACKET_POOL_MTU > 251 {
    251
} else {
    trouble_host::config::DEFAULT_PACKET_POOL_MTU
};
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

/// Key of the bond store: the peer's address as 7 bytes (kind + 6).
///
/// One entry per peer, not one entry in total: a half is bonded to its host
/// *and* (since the split link is encrypted) to the other half, and a phone may
/// pair as well.  A single slot let each new pairing evict the previous one,
/// after which the next connect from the evicted host died in SMP
/// (`le-connection-abort-by-local` on the host side) while `bluetoothctl pair`
/// kept answering `AlreadyExists`.  `Address::to_bytes` produces exactly what
/// `sequential-storage` already implements `Key` for, so no new key type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BondKey([u8; 7]);

impl BondKey {
    /// The key the single-slot store used: `()` serialises to zero bytes, so the
    /// old record is read back as this.  Migrated (and deleted) at start-up.
    const LEGACY: BondKey = BondKey([0; 7]);

    fn of(identity: &Identity) -> Self {
        BondKey(identity.addr.to_bytes())
    }
}

impl sequential_storage::map::Key for BondKey {
    fn serialize_into(
        &self,
        buffer: &mut [u8],
    ) -> Result<usize, sequential_storage::map::SerializationError> {
        <[u8; 7] as sequential_storage::map::Key>::serialize_into(&self.0, buffer)
    }

    fn deserialize_from(
        buffer: &[u8],
    ) -> Result<(Self, usize), sequential_storage::map::SerializationError> {
        if buffer.is_empty() {
            // A record written by the single-slot store before the change.
            return Ok((Self::LEGACY, 0));
        }
        <[u8; 7] as sequential_storage::map::Key>::deserialize_from(buffer)
            .map(|(key, len)| (Self(key), len))
    }
}

/// Map storage over the bond pages, with no caching (the store is tiny and only
/// touched at start-up and when a bond appears or goes away).
type BondStorage<'a> = MapStorage<BondKey, Flash<'a>, Cache<Uncached, Uncached, Uncached, BondKey>>;

/// A peer's client attribute table, i.e. the CCCD values it wrote: which
/// notifications it asked for.  `ClientAttTable::raw()` gives exactly these
/// bytes, and `ClientAttTableView::try_from_raw` takes them back.
#[derive(Serialize, Deserialize, Clone)]
struct StoredCccd(heapless::Vec<u8, { trouble_host::config::CLIENT_ATT_TABLE_SIZE }>);

/// Bond information as stored in flash (postcard-serialised).
///
/// The CCCD table is stored *with* the bond because that is the only moment the
/// keys and the subscriptions belong together: Windows keeps its CCCD values per
/// bond in the registry and does **not** rewrite them on a reconnect, so a half
/// that lost them (a reflash, a power cycle -- the table lives in RAM) silently
/// drops every notification: `notify_raw` returns `Ok(())` when the connection
/// has no subscription.  That is the "pairs, HID bound, nothing types" state.
#[derive(Serialize, Deserialize)]
struct StoredBond {
    /// [`BOND_RECORD_VERSION`], checked after deserialising: postcard is not
    /// self-describing, so a record written before the CCCD table was added here
    /// decodes into *something* (possibly with garbage subscriptions) instead of
    /// failing.  A record that does not carry the marker is dropped and the store
    /// rewritten, which costs one re-pairing and avoids silently keeping a
    /// half-broken bond.
    version: u8,
    bond: BondInformation,
    /// Absent until the host subscribes for the first time.
    cccd: Option<StoredCccd>,
}
impl PostcardValue<'_> for StoredBond {}

/// Marker in [`StoredBond::version`].
const BOND_RECORD_VERSION: u8 = 0xb1;

impl StoredBond {
    const fn new(bond: BondInformation) -> Self {
        Self {
            version: BOND_RECORD_VERSION,
            bond,
            cccd: None,
        }
    }

    /// True if this record was written by an image with the same layout.
    const fn readable(&self) -> bool {
        self.version == BOND_RECORD_VERSION
    }
}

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
    split: SplitService,
    battery: BatteryService,
}

/// The private split service (see the `split link` notes above).
#[gatt_service(uuid = "ff10")]
struct SplitService {
    /// This half's matrix state: three bytes, bit `row * 5 + col`, little endian.
    ///
    /// `permissions(encrypted)`: the stream is someone's keystrokes, so it is
    /// paired (Just Works, bonded) like any real HID link instead of being
    /// readable -- and injectable -- by anything in radio range.
    #[characteristic(uuid = "ff11", notify, permissions(encrypted))]
    keys: [u8; 3],
}

/// HID over GATT: report map + one input report per report ID.
#[gatt_service(uuid = service::HUMAN_INTERFACE_DEVICE)]
struct HidService {
    /// bcdHID 1.11, country 0, flags: normally connectable.
    ///
    /// Only the *report values* are `permissions(encrypted)` -- the keystrokes.
    /// Everything structural (HID Information, the report map / descriptor, the
    /// report references, the protocol mode) is plaintext on purpose: a host
    /// reads the descriptors during its *unencrypted* discovery pass, and a
    /// host that gets "insufficient encryption" there cannot map a report
    /// characteristic to a report ID -- Windows then binds `kbdhid` and never
    /// subscribes to a single report (verified on the Windows box: it reads the
    /// whole service, writes only the battery CCCD, and drops every
    /// notification).  Nothing secret is exposed: the report map is public in
    /// every BLE keyboard, and the input report *values* still require an
    /// encrypted link.
    // bcdHID 1.11, country 0, flags: normally connectable.  The version is
    // little endian on air, so 0x0111 is `11 01` -- the reverse of that (what
    // this said before) is "HID 11.01", which no host has ever heard of.
    #[characteristic(uuid = "2a4a", read, value = [0x11, 0x01, 0x00, 0x02])]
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
    /// `read` is not optional in practice: Windows' HOGP reads each report's
    /// current value while it sets the collection up, and a notify-only report
    /// fails that read -- it then binds `kbdhid`, writes no CCCD at all and
    /// drops every notification.  (Found by bisecting on the Windows box; the
    /// Zephyr/ZMK report characteristics are READ|NOTIFY for the same reason.)
    #[descriptor(uuid = "2908", read, value = [0x01, 0x01])]
    #[characteristic(uuid = "2a4d", read, notify, value = [0u8; 8])]
    input_keyboard: [u8; 8],
    /// Mouse report: buttons, dx, dy, wheel (report ID 2).
    #[descriptor(uuid = "2908", read, value = [0x02, 0x01])]
    #[characteristic(uuid = "2a4d", read, notify, value = [0u8; 4])]
    input_mouse: [u8; 4],
    /// Consumer Control report: volume / transport (report ID 3).
    #[descriptor(uuid = "2908", read, value = [0x03, 0x01])]
    #[characteristic(uuid = "2a4d", read, notify, value = [0u8; 2])]
    input_consumer: [u8; 2],
    /// Keyboard LED output report (report ID 1, one byte: Num, Caps, Scroll,
    /// Compose, Kana, then three padding bits).
    ///
    /// HOGP calls output reports optional, but every shipping BLE keyboard has
    /// one: Windows' keyboard driver writes the lock state here, and a
    /// "keyboard" whose report map has no output report at all is an oddity for
    /// its HID parser.  The value is only logged -- this board has no lock LEDs.
    #[descriptor(uuid = "2908", read, value = [0x01, 0x02])]
    #[characteristic(uuid = "2a4d", read, write_without_response, value = 0u8)]
    output_leds: u8,
}

/// GATT Battery Service (`0x180F`): the standard state of charge plus, as a
/// vendor characteristic, the raw SAADC reading in millivolts -- the percentage
/// alone cannot answer "is the cell really 3.7 V / is the divider right".
#[gatt_service(uuid = service::BATTERY)]
struct BatteryService {
    /// State of charge in percent (`0x2A19`), from [`crate::battery::level_percent_of`].
    #[characteristic(uuid = "2a19", read, notify, value = 0)]
    level: u8,
    /// Cell voltage in millivolts, little endian (vendor `0xFF21`).
    #[characteristic(uuid = "ff21", read, notify, value = 0)]
    millivolts: u16,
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
    static SDC_MEM: StaticCell<sdc::Mem<16384>> = StaticCell::new();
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

    // One peripheral connection for the host, one more for the other half's
    // split link, plus the central role to reach the peer.
    let builder = unwrap!(sdc::Builder::new())
        .support_adv()
        .support_peripheral()
        .support_scan()
        .support_central();
    let builder = unwrap!(builder.peripheral_count(2));
    let builder = unwrap!(builder.central_count(1));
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
/// The bond map is `'static` so the split-central task can drop a bond too (see
/// `forget_bond` and the retry logic in `split_central_task`).
static BONDS: StaticCell<Mutex<CriticalSectionRawMutex, BondStorage<'static>>> = StaticCell::new();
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
    let address = address_of(side);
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
    // The ATT MTU a host may use is the packet pool's MTU minus 4.  It is a
    // build-time constant (`att-mtu-23`/`att-mtu-64` features, see Cargo.toml),
    // so print what this image can negotiate -- a host that misbehaves above 23
    // is diagnosed by rebuilding small, not by editing code.
    info!(
        "BLE: packet pool MTU {}, so ATT MTU up to {}",
        trouble_host::config::DEFAULT_PACKET_POOL_MTU,
        trouble_host::config::DEFAULT_PACKET_POOL_MTU.saturating_sub(4)
    );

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
        MapStorage::<BondKey, _, _>::new(flash, MapConfig::new(BOND_FLASH), Cache::new_uncached());
    let mut data_buffer = [0u8; 128];
    // `fetch_all_items` yields *superseded* records too (sequential-storage is an
    // append-only log), and a stale LTK is poison: every later connection dies
    // with a MIC failure while the host refuses to re-pair.  So keep only the
    // newest value per key, and rewrite the store if anything was superseded or
    // written by the old single-slot format.
    const SLOTS: usize = 8;
    let mut found: [Option<(BondKey, StoredBond)>; SLOTS] = [const { None }; SLOTS];
    let mut stale = false;
    let mut unreadable = false;
    match map_storage.fetch_all_items(&mut data_buffer).await {
        Ok(mut items) => loop {
            match items.next::<StoredBond>(&mut data_buffer).await {
                Ok(Some((key, record))) => {
                    if !record.readable() {
                        // A record from an image whose layout differed: drop it.
                        warn!("BLE: dropping a bond record written by an older image");
                        stale = true;
                        continue;
                    }
                    if key == BondKey::LEGACY {
                        // One bond from the single-slot format: keep the value,
                        // the store gets rewritten below.
                        stale = true;
                    } else if let Some(slot) = found.iter_mut().find(|s| matches!(s, Some((k, _)) if *k == key)) {
                        // Same key twice: the older value is superseded.
                        *slot = Some((key, record));
                        stale = true;
                        continue;
                    }
                    if let Some(slot) = found.iter_mut().find(|s| s.is_none()) {
                        *slot = Some((key, record));
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    unreadable = true;
                    break;
                }
            }
        },
        Err(_) => unreadable = true,
    }

    if unreadable {
        // Two cases, both recoverable here: a record written by an image whose
        // `StoredBond` layout differed (this change added the CCCD table to it),
        // or genuinely damaged flash.  Either way the records read *before* the
        // bad one are good, so rewrite the store with those and keep going --
        // bailing out would leave the bad record in the log and make every boot
        // report an unreadable store, i.e. re-pair on every power cycle.
        warn!("BLE: part of the bond store is unreadable, rewriting it (one bond may need re-pairing)");
        signal_led(LedEvent::Failed);
    }
    let count = found.iter().flatten().count();
    if stale || unreadable {
        // Start from a clean pair of pages: it removes the legacy/first-format
        // records, the superseded ones, and any tombstone that could resurrect a
        // deleted bond on the next boot.
        info!("BLE: compacting the bond store ({} bond(s))", count);
        if map_storage.erase_all().await.is_ok() {
            for (key, record) in found.iter().flatten() {
                if map_storage
                    .store_item(&mut data_buffer, key, record)
                    .await
                    .is_err()
                {
                    warn!("BLE: could not rewrite a bond");
                }
            }
        } else {
            warn!("BLE: could not clear the bond store");
        }
    }
    {
        let mut restored = 0u8;
        for (_, record) in found.iter().flatten() {
            match stack.add_bond_information(record.bond.clone()) {
                Ok(()) => restored = restored.saturating_add(1),
                // `HostResources::BONDS` (10) caps what the stack holds.
                Err(_) => warn!("BLE: more stored bonds than the stack can hold"),
            }
        }
        if restored == 0 {
            info!("BLE: no stored bond");
        } else {
            info!("BLE: restored {} stored bond(s), no re-pairing needed", restored);
        }
    }

    let storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>> =
        BONDS.init(Mutex::new(map_storage));

    let mut peripheral = stack.peripheral();
    let server = unwrap!(Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name,
        appearance: &appearance::human_interface_device::KEYBOARD,
    })));

    // A host that stops halfway through HID setup is only visible as ATT traffic,
    // so put a name on the handles once: "read handle 0x0024" then says whether
    // the host got as far as the report map, the report references or the
    // notification subscriptions.
    info!(
        "HID handles: info 0x{:04x} map 0x{:04x} control 0x{:04x} mode 0x{:04x} kbd 0x{:04x} mouse 0x{:04x} media 0x{:04x} leds 0x{:04x}",
        server.hid.hid_info.handle(),
        server.hid.report_map.handle(),
        server.hid.hid_control_point.handle(),
        server.hid.protocol_mode.handle(),
        server.hid.input_keyboard.handle(),
        server.hid.input_mouse.handle(),
        server.hid.input_consumer.handle(),
        server.hid.output_leds.handle(),
    );

    // One half is the split central: it links to the other half and does the
    // typing for both (Miryoku's cross-hand layers need a common engine).
    let peer_address = address_of(other_side(side));
    if side == SPLIT_CENTRAL {
        if let Ok(task) = split_central_task(stack, peer_address, storage) {
            spawner.spawn(task);
        } else {
            warn!("BLE: split central task already spawned");
        }
    }

    if let Ok(task) = bond_task(stack, storage) {
        spawner.spawn(task);
    } else {
        warn!("BLE: bond task already spawned");
    }

    loop {
        // Accept one central (the HID host, or the other half's split link).
        //
        // Deliberately one at a time: the half that serves the split (the right
        // one) must stay reachable, and the half that types (the left one) can
        // hold the host link *and* be the split central, because those are
        // different roles.  Trying to keep a second peripheral slot alive while
        // serving the first tore the split down in practice, which killed the
        // cross-hand layers (numpad, arrows, home-row mods across hands).
        // A light-sleeping half advertises nothing: the radio is the largest
        // load left once the matrix scan is parked, and a host that wants to
        // type wakes the half with a key press first (`crate::power`).
        if crate::power::light_sleeping() {
            crate::power::wait_until_awake().await;
        }
        // The advertising set has to be gone before `power::stop_bluetooth`
        // calls `sdc_disable` (a live set makes it refuse), which is why the
        // deep-sleep request is a third arm here: without it a half that is only
        // advertising keeps its advertiser running all the way into System OFF.
        use embassy_futures::select::Either3;
        let conn = match embassy_futures::select::select3(
            advertise(name, &mut peripheral, &server),
            crate::power::wait_until_asleep(),
            wait_for_sleep(),
        )
        .await
        {
            Either3::First(Ok(conn)) => conn,
            Either3::First(Err(_e)) => {
                warn!("BLE: advertising failed");
                Timer::after_millis(500).await;
                continue;
            }
            // Dropping the advertiser stops advertising.
            Either3::Second(()) => {
                info!("BLE: light sleep, advertising paused");
                continue;
            }
            // System OFF follows in milliseconds: drop the advertiser and park
            // (yield, do not spin -- the keyboard task still has to run).
            Either3::Third(()) => {
                info!("BLE: sleeping, advertising stopped");
                park().await
            }
        };
        info!("BLE: connected");
        if conn.raw().set_bondable(true).is_err() {
            warn!("BLE: could not set bondable");
        }
        CONNECTED.store(true, Ordering::Release);
        signal_led(LedEvent::LinkUp);
        if let Ok(task) = conn_params_task(conn.raw().clone(), stack) {
            spawner.spawn(task);
        } else {
            warn!("BLE: connection parameter task busy");
        }

        serve(&server, &conn, stack, storage, reports).await;

        MUTED.store(false, Ordering::Release);
        SPLIT_UP.store(false, Ordering::Release);
        // Whichever side ended, the link may still be up (a failed notification
        // does not close it).  Tear it down explicitly: re-advertising while a
        // connection is still alive leaves the half silent and unreachable until
        // it is power-cycled.
        conn.raw().disconnect();
        CONNECTED.store(false, Ordering::Release);
        signal_led(LedEvent::LinkLost);
        info!("BLE: disconnected");
        // The main loop is parking the MCU: stop advertising and let the
        // keyboard task finish.  System OFF follows within milliseconds.
        if sleeping() {
            info!("BLE: sleeping, advertising stopped");
            core::future::pending::<()>().await;
        }
        // Give the controller a moment to process the disconnect before the next
        // advertising set is created.
        Timer::after_millis(200).await;
    }
}

/// Everything one connection needs: GATT requests, HID notifications and (for the
/// other half) streaming our matrix.  Returns when the connection ends.
async fn serve(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
    reports: &'static Channel<CriticalSectionRawMutex, Report, 8>,
) {
    // Which CCCD is which, and whether the host has enabled any of them.  Windows
    // binds `kbdhid` and then, on this device, writes exactly one CCCD -- the
    // point of this line is to say which one, and to name the handles a host is
    // *supposed* to write.
    info!(
        "BLE: CCCD handles: kbd {:?} mouse {:?} media {:?} leds {:?} battery {:?}, input_map {:?}",
        server.hid.input_keyboard.cccd_handle,
        server.hid.input_mouse.cccd_handle,
        server.hid.input_consumer.cccd_handle,
        server.hid.output_leds.cccd_handle,
        server.battery.level.cccd_handle,
        server.hid.report_map.handle(),
    );
    // Before anything else: put back the subscriptions this peer asked for in an
    // earlier session.  Windows writes the CCCD once, at pairing time, and then
    // relies on its own registry copy -- see the `StoredBond::cccd` comment.
    restore_cccd(server, conn, storage).await;
    let gatt = gatt_events(server, conn, stack, storage);
    let hid = notify_reports(server, conn, reports);
    let split = split_serve(server, conn);
    let sleep = wait_for_sleep();
    let battery = battery_reports(server, conn);
    use embassy_futures::select::Either5;
    match embassy_futures::select::select5(gatt, hid, split, sleep, battery).await {
        Either5::First(()) => info!("BLE: gatt task finished"),
        Either5::Second(()) => info!("BLE: notify task finished"),
        Either5::Third(()) => info!("BLE: split serve finished"),
        // The caller disconnects; the half is on its way to System OFF.
        Either5::Fourth(()) => info!("BLE: closing the link for sleep"),
        // Only if a notification fails, which means the link is going away.
        Either5::Fifth(()) => info!("BLE: battery task finished"),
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
            // Appearance (0x19) with 0x03C1 = HID keyboard.  HOGP asks for it in
            // the advertising data, and since ~Sept 2023 Windows 11 filters BLE
            // devices out of the pairing UI -- and never binds its HID driver --
            // when the advertisement carries no appearance.  The GAP service
            // already has the same value; encoding it here needs `Unknown`
            // because trouble-host has no `Appearance` variant yet.
            AdStructure::Unknown { ty: 0x19, data: &[0xC1, 0x03] },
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

/// Ask the BLE task to forget every stored bond on this half (the Button
/// layer's clear-bonds key, `BT_CLR` in QMK/ZMK terms).
pub fn request_clear_bonds() {
    CLEAR_BONDS.store(true, Ordering::Relaxed);
}

/// Forget every bond -- RAM, flash and the live links -- so the host has to pair
/// from scratch.
///
/// A host caches the pairing, the GATT database and the parsed HID descriptor
/// (Windows keeps all three in its registry), so after a firmware change that
/// touched any of them the stale copy can leave the device "paired" with no
/// keyboard, or with no HID device at all.  Removing the device on the host side
/// is the only fix, and it needs this half to forget its copy too: otherwise the
/// next connection is an encryption attempt with a key the host no longer has.
async fn clear_bonds(
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    // Collect first: `with_bond_information` lends out the same table that
    // `remove_bond_information` borrows again.
    let mut identities: [Option<Identity>; 10] = [const { None }; 10];
    let mut count = 0u8;
    stack.with_bond_information(|bonds| {
        for (slot, bond) in identities.iter_mut().zip(bonds.iter()) {
            *slot = Some(bond.identity);
            count = count.saturating_add(1);
        }
    });
    for identity in identities.iter().flatten() {
        if stack.remove_bond_information(*identity).is_err() {
            warn!("BLE: could not drop the bond from the security manager");
        }
    }
    // Closing the links makes the host notice instead of holding a link whose
    // bond no longer exists.
    for conn in stack.connections() {
        conn.disconnect();
    }
    let mut store = storage.lock().await;
    match store.erase_all().await {
        Ok(()) => info!("BLE: forgot {} bond(s), pair again from the host", count),
        Err(_) => warn!("BLE: could not clear the bond store"),
    }
}

/// Poll [`CLEAR_BONDS`] and run [`clear_bonds`] when the key asks for it.
#[embassy_executor::task(pool_size = 1)]
async fn bond_task(
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) -> ! {
    loop {
        if CLEAR_BONDS.swap(false, Ordering::Relaxed) {
            clear_bonds(stack, storage).await;
        }
        Timer::after_millis(100).await;
    }
}
/// Forget a bond the peer no longer has: RAM first (no `await` in between, so
/// the security manager cannot be mid-pairing), then the flash entry.
async fn forget_bond(
    addr: Address,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    let identity = Identity {
        addr,
        irk: None,
    };
    if stack.remove_bond_information(identity).is_err() {
        warn!("BLE: could not drop the bond from the security manager");
    }
    let key = BondKey::of(&identity);
    let mut data_buffer = [0u8; 128];
    let mut store = storage.lock().await;
    match store.remove_item(&mut data_buffer, &key).await {
        Ok(()) => info!("BLE: dropped the stale bond from flash"),
        Err(_) => warn!("BLE: could not delete the bond from flash"),
    }
}

/// Keep the battery characteristics current and notify a subscribed central when
/// the reading changes (the cell is sampled every 30 s, so this is a 30 s poll).
///
/// Updating the stored value is what makes a plain GATT *read* work; the
/// notification is what a host needs to refresh its indicator without asking.
async fn battery_reports(server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    let mut last: Option<u16> = None;
    loop {
        if let Some(mv) = crate::battery::millivolts() {
            let level = crate::battery::level_percent_of(mv);
            // A read returns these, even between notifications.
            server.set(&server.battery.millivolts, &mv).ok();
            server.set(&server.battery.level, &level).ok();
            if last != Some(mv) {
                let level_changed = last.map(crate::battery::level_percent_of) != Some(level);
                last = Some(mv);
                if level_changed {
                    info!("BLE: battery {} mV, {} %", mv, level);
                } else {
                    debug!("BLE: battery {} mV", mv);
                }
            }
            // Notify a subscribed central on *every* sample (30 s), not only when
            // the reading moves: a host that reconnects otherwise keeps showing
            // whatever number it cached, and two extra bytes per 30 s are nothing
            // next to the connection's own traffic.
            if server.battery.level.should_notify(conn)
                && (server.battery.millivolts.notify(conn, &mv, false).await.is_err()
                    || server.battery.level.notify(conn, &level, false).await.is_err())
            {
                warn!("BLE: battery notification failed");
                return;
            }
        }
        Timer::after_millis(30_000).await;
    }
}

/// Answer GATT requests until the central goes away.
async fn gatt_events(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    // Set by `BondLost`, resolved by the pairing outcome or the disconnect: see
    // the comment there.
    let mut stale_bond: Option<Identity> = None;
    // Identity is fixed for the life of the connection; keep it because
    // `peer_identity()` is not meaningful after a disconnect.
    let peer = conn.raw().peer_identity().addr;
    loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { reason } => {
                let status = reason.into_inner();
                info!("BLE: link down, HCI status 0x{:02x}", status);
                if let Some(identity) = stale_bond.take() {
                    forget_bond(identity.addr, stack, storage).await;
                }
                // 0x3d = "Connection terminated due to MIC failure": the two
                // sides hold different keys.  Ours is useless and keeping it
                // makes every reconnect fail the same way (a MIC failure kills
                // the link before SMP can report anything), so drop it and let
                // the next connect pair afresh.
                if status == 0x3d {
                    warn!("BLE: MIC failure, dropping the stored bond for the peer");
                    forget_bond(peer, stack, storage).await;
                }
                return;
            }
            GattConnectionEvent::PairingComplete { security_level, bond } => {
                info!(
                    "BLE: pairing complete, security {}, bond {}",
                    security_level.encrypted(),
                    bond.is_some()
                );
                signal_led(LedEvent::Paired);
                if let Some(bond) = bond {
                    let identity = bond.identity;
                    let key = BondKey::of(&identity);
                    let mut data_buffer = [0u8; 128];
                    let mut store = storage.lock().await;
                    // A (re)pairing starts a fresh table: the old subscriptions
                    // belong to a bond that no longer exists.
                    let record = StoredBond::new(bond);
                    match store.store_item(&mut data_buffer, &key, &record).await {
                        Ok(()) => info!("BLE: bond stored in flash"),
                        Err(_) => warn!("BLE: could not store the bond"),
                    }
                    // The pairing replaced the entry a `BondLost` was worrying
                    // about -- nothing stale left.
                    if stale_bond == Some(identity) {
                        stale_bond = None;
                    }
                }
            }
            GattConnectionEvent::PairingFailed(err) => {
                warn!("BLE: pairing failed: {}", defmt::Debug2Format(&err));
                signal_led(LedEvent::Failed);
                if let Some(identity) = stale_bond.take() {
                    forget_bond(identity.addr, stack, storage).await;
                }
            }
            GattConnectionEvent::Encrypted { .. } => {
                info!("BLE: link encrypted");
                // A stored bond re-encrypted on reconnect: trusted link.
                signal_led(LedEvent::Paired);
                // The identity address is only guaranteed to be resolved once the
                // link is encrypted, so try the CCCD restore again here (the
                // first attempt runs at connect time).
                restore_cccd(server, conn, storage).await;
            }
            // The serving half asks for a HID-friendly connection interval; the
            // central has to answer, or the request is dropped (and the link then
            // dies with a supervision timeout).
            GattConnectionEvent::RequestConnectionParams(request) => {
                info!("BLE: connection parameter request, accepting");
                if request.accept(Some(&CONN_PARAMS), stack).await.is_err() {
                    warn!("BLE: could not answer the connection parameter request");
                }
            }
            GattConnectionEvent::BondLost => {
                // Either the peer just started (re)pairing, or encryption with
                // the key we had failed.  Whether our copy is really dead is
                // only known when the attempt ends -- a successful re-pair
                // overwrites the same entry -- so it is deleted on the outcome,
                // not here (which would race the store).
                stale_bond = Some(conn.raw().peer_identity());
                warn!("BLE: the peer dropped its bond, re-pairing");
            }
            GattConnectionEvent::ConnectionParamsUpdated { .. } => {
                info!("BLE: central applied new connection parameters");
            }
            GattConnectionEvent::PhyUpdated { .. } => info!("BLE: phy updated"),
            GattConnectionEvent::Gatt { event } => {
                // A CCCD write is the host asking for notifications.  Windows
                // keeps that answer per bond and does not repeat it on a
                // reconnect, while this side holds it in RAM, so save it next to
                // the bond: without that the half drops every report after a
                // power cycle and the host sees "paired, nothing types".
                let cccd_write = match &event {
                    GattEvent::Write(e)
                        if server.table().uuid(e.handle())
                            == Some(Uuid::Uuid16(
                                descriptors::CLIENT_CHARACTERISTIC_CONFIGURATION.to_le_bytes(),
                            )) =>
                    {
                        Some(())
                    }
                    _ => None,
                };
                // Log every request: the HID `0x0e` failure shows up here as a
                // missing line (the request never reached this task) or as a
                // failed `accept`/`send`.
                match &event {
                    GattEvent::Read(e) => info!(
                        "BLE: read  handle 0x{:04x} (att mtu {})",
                        e.handle(),
                        conn.raw().att_mtu()
                    ),
                    GattEvent::Write(e) if e.handle() == server.hid.output_leds.handle() => e
                        .with_data(|_, data| {
                            info!(
                                "BLE: write handle 0x{:04x} (lock LEDs 0x{:02x})",
                                e.handle(),
                                data.first().copied().unwrap_or(0)
                            )
                        }),
                    GattEvent::Write(e) => info!("BLE: write handle 0x{:04x}", e.handle()),
                    GattEvent::NotAllowed(e) => info!("BLE: NOT ALLOWED handle 0x{:04x}", e.handle()),
                    GattEvent::Other(_) => info!("BLE: other request (discovery)"),
                }
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(_) => warn!("BLE: gatt accept failed"),
                };
                if cccd_write.is_some() {
                    save_cccd(server, conn, storage).await;
                }
            }
            _ => {}
        }
    }
}

/// Re-apply the CCCD values this peer wrote in an earlier session.
///
/// The table itself lives in RAM (one slot per bonded peer, kept across a
/// disconnect but not across a reboot), while Windows keeps *its* copy per bond
/// in the registry and does not repeat the writes on a reconnect.  Restoring it
/// here is what makes the keyboard type after a reflash: without it the half has
/// no subscription, `notify_raw` returns `Ok(())` anyway, and every report is
/// silently dropped -- the host shows "paired" with a keyboard that does nothing.
async fn restore_cccd(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    let key = BondKey(conn.raw().peer_identity().addr.to_bytes());
    let mut data_buffer = [0u8; 256];
    let record = {
        let mut store = storage.lock().await;
        match store.fetch_item::<StoredBond>(&mut data_buffer, &key).await {
            Ok(Some(record)) => record,
            Ok(None) => {
                info!("BLE: no bond record for {=[u8]:x}, nothing to restore", key.0);
                return;
            }
            Err(_) => {
                warn!("BLE: could not read the bond record for {=[u8]:x}", key.0);
                return;
            }
        }
    };
    let Some(cccd) = record.cccd else {
        info!("BLE: bond {=[u8]:x} has no saved subscriptions yet", key.0);
        seed_hid_subscriptions(server, conn);
        return;
    };
    match ClientAttTableView::try_from_raw(&cccd.0) {
        Ok(view) => {
            server.set_client_att_table(conn.raw(), &view);
            info!("BLE: restored the host's saved subscriptions");
        }
        // Saved by an image with a different GATT layout: the handles would point
        // at the wrong attributes, so drop it instead of guessing.  The host has
        // to re-pair (which rewrites the CCCDs) or the `BT_CLR` key clears it.
        Err(_) => warn!("BLE: saved subscriptions unreadable, ignoring them"),
    }
    // A saved table can still be missing the HID reports (a host that only ever
    // subscribed to the battery, which is what Windows does when it decides not
    // to answer the input-report CCCDs at all), so fall back to notifying them.
    if !server.hid.input_keyboard.should_notify(conn) {
        seed_hid_subscriptions(server, conn);
    }
}

/// Assume a bonded host wants the HID input reports.
///
/// Windows writes the input-report CCCDs **once**, when it first pairs, and then
/// keeps them in its registry keyed by the device address -- unpairing and
/// re-pairing does not make it write them again, and neither does a bigger ATT
/// MTU (both tested on the Windows box: the host reads the whole HID service on
/// every connect and writes only the *battery* CCCD).  A half that lost its own
/// copy (reflash, power cycle) therefore has no way to learn that the host wants
/// notifications, and `notify_raw` answers `Ok(())` while sending nothing.
///
/// So for a bonded peer with no saved table, subscribe the three HID input
/// reports.  A host that asked once keeps accepting the notifications; a central
/// that never asked ignores unsolicited ones, and a real CCCD write from the
/// host still wins, because `save_cccd` stores it and the next connect restores
/// that instead.
fn seed_hid_subscriptions(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
) {
    let handles = [
        server.hid.input_keyboard.cccd_handle,
        server.hid.input_mouse.cccd_handle,
        server.hid.input_consumer.cccd_handle,
    ];
    let mut builder = ClientAttTable::builder();
    let mut set = [0u16; 3];
    let mut n = 0;
    for handle in handles.into_iter().flatten() {
        builder.push(handle, 2, false);
        set[n] = handle;
        n += 1;
    }
    if n == 0 {
        return;
    }
    let mut table = builder.build();
    for handle in &set[..n] {
        if table.write(*handle, 0, &[0x01, 0x00]).is_err() {
            warn!("BLE: could not seed the subscription for handle 0x{:04x}", handle);
        }
    }
    server.set_client_att_table(conn.raw(), &table.view());
    info!(
        "BLE: no saved subscriptions, notifying the HID reports anyway (0x{:04x} 0x{:04x} 0x{:04x})",
        set[0],
        set[1],
        set[2]
    );
}

/// Persist this peer's CCCD table next to its bond (see [`StoredBond::cccd`]).
async fn save_cccd(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    let Some(table) = server.get_client_att_table(conn.raw()) else {
        return;
    };
    let mut blob = heapless::Vec::new();
    if blob.extend_from_slice(table.raw()).is_err() {
        warn!("BLE: CCCD table does not fit in one record");
        return;
    }
    let key = BondKey(conn.raw().peer_identity().addr.to_bytes());
    let mut data_buffer = [0u8; 256];
    let mut store = storage.lock().await;
    match store.fetch_item::<StoredBond>(&mut data_buffer, &key).await {
        Ok(Some(mut record)) => {
            // BlueZ rewrites the CCCDs on every connect, so only touch the flash
            // when the table actually changed.
            if record.cccd.as_ref().map(|c| c.0.as_slice()) == Some(blob.as_slice()) {
                return;
            }
            record.cccd = Some(StoredCccd(blob));
            match store.store_item(&mut data_buffer, &key, &record).await {
                Ok(()) => info!("BLE: saved the host's subscriptions to flash ({=[u8]:x})", key.0),
                Err(_) => warn!("BLE: could not save the host's subscriptions"),
            }
        }
        // An unpaired (plaintext) link: nothing to attach this to, and the next
        // connection starts from no subscription anyway.
        _ => debug!("BLE: no stored bond for this peer, subscriptions not saved"),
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
    match server.hid.input_consumer.notify(conn, &[0u8; 2], true).await {
        Ok(()) => info!("BLE: sent the initial consumer report"),
        Err(_) => warn!("BLE: initial consumer report failed"),
    }

    // The three announces above are weak: `Characteristic::notify_raw` returns
    // `Ok(())` when the connection has not written the CCCD, so "sent the initial
    // keyboard report" appears even for a host that never subscribed -- which is
    // exactly the "pairs, no keys" case.  Track the subscription itself and log
    // every change: `true` means the host wrote 0x0001 to the CCCD of the
    // keyboard report, i.e. it wants notifications.
    let mut subscribed = server.hid.input_keyboard.should_notify(conn);
    info!("BLE: host subscribed to the keyboard report: {}", subscribed);

    loop {
        // Poll the CCCD as well as the reports: a host that subscribes *after*
        // connecting (Windows takes ~30 s to bind `kbdhid`) has to show up in the
        // log before the first key press, not after it.
        let report = match embassy_futures::select::select(
            reports.receive(),
            Timer::after_millis(2_000),
        )
        .await
        {
            embassy_futures::select::Either::First(report) => report,
            embassy_futures::select::Either::Second(()) => {
                let now = server.hid.input_keyboard.should_notify(conn);
                if now != subscribed {
                    subscribed = now;
                    info!("BLE: host keyboard subscription is now {}", now);
                }
                continue;
            }
        };
        let now = server.hid.input_keyboard.should_notify(conn);
        if now != subscribed {
            subscribed = now;
            info!("BLE: host keyboard subscription is now {}", now);
        }
        match report {
            // Muted: a peer is subscribed and types for both halves.
            _ if MUTED.load(Ordering::Relaxed) => {}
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
            Report::Consumer(r) => {
                debug!("BLE: consumer report {=[u8]:x}", r.to_payload());
                if server
                    .hid
                    .input_consumer
                    .notify(conn, &r.to_payload(), true)
                    .await
                    .is_err()
                {
                    warn!("BLE: consumer report could not be sent");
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

// ------------------------------------------------------------------ split link

/// The other half.
fn other_side(side: Side) -> Side {
    match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
    }
}

/// Encode an 18-bit matrix state (bit `row * COLS + col`) as three bytes.
fn encode_keys(state: u32) -> [u8; 3] {
    [
        (state & 0xFF) as u8,
        ((state >> 8) & 0xFF) as u8,
        ((state >> 16) & 0xFF) as u8,
    ]
}

/// Serve the split characteristic: notify the peer our matrix whenever it changes.
///
/// Runs for every connection: whoever subscribes to `ff11` is the other half.
/// While it is subscribed this half is muted, so the typing half produces the
/// reports.
async fn split_serve(server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    let mut last = u32::MAX;
    let mut muted = false;
    loop {
        Timer::after_millis(10).await;
        let subscribed = server.split.keys.should_notify(conn);
        if subscribed != muted {
            muted = subscribed;
            MUTED.store(subscribed, Ordering::Release);
            if subscribed {
                info!("BLE: split peer subscribed, muting this half");
            } else {
                info!("BLE: split peer unsubscribed");
            }
        }
        let state = LOCAL_KEYS.load(Ordering::Relaxed);
        if state == last && !subscribed {
            continue;
        }
        if state == last {
            continue;
        }
        last = state;
        if subscribed {
            let keys = encode_keys(state);
            if server.split.keys.notify(conn, &keys, false).await.is_err() {
                warn!("BLE: split notification failed");
                break;
            }
        }
    }
    MUTED.store(false, Ordering::Release);
}

/// The split central: connect to the other half, subscribe to its matrix and keep
/// `PEER_KEYS` up to date.  The main loop turns that into `Side::<peer>` key
/// events in `Mode::Split`.
#[embassy_executor::task]
async fn split_central_task(
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    peer: Address,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    let mut reported_down = false;
    // Consecutive links that came up but never got encrypted.  A mismatched bond
    // kills the link with a MIC failure before SMP can report anything, so the
    // dead bond is thrown away after the second try and the next attempt pairs
    // afresh -- otherwise the halves loop on the same failure for ever.
    let mut unencrypted = 0u8;
    loop {
        // No point scanning for the peer half while light-sleeping: an 8 s
        // filtered scan every 3 s would be the largest current draw left.
        if crate::power::light_sleeping() {
            crate::power::wait_until_awake().await;
        }
        let accept_list = [peer];
        let config = ConnectConfig {
            scan_config: ScanConfig {
                active: false,
                filter_accept_list: &accept_list,
                timeout: embassy_time::Duration::from_secs(8),
                ..Default::default()
            },
            connect_params: RequestedConnParams {
                min_connection_interval: embassy_time::Duration::from_millis(15),
                max_connection_interval: embassy_time::Duration::from_millis(30),
                max_latency: 0,
                min_event_length: embassy_time::Duration::from_millis(0),
                max_event_length: embassy_time::Duration::from_millis(0),
                supervision_timeout: embassy_time::Duration::from_secs(4),
            },
        };

        let mut central = stack.central();
        // The scan is the other long procedure that keeps the controller busy,
        // and a busy controller is what makes `power::stop_bluetooth`'s
        // `sdc_disable` refuse -- i.e. what leaves the half in System OFF with a
        // wake-up that does not work.  So the sleep request is an arm here too;
        // dropping the future abandons the scan, and the tail of this loop parks
        // when `sleeping()` is set.
        use embassy_futures::select::{select, Either};
        let connect = match select(central.connect(&config), wait_for_sleep()).await {
            Either::First(result) => Some(result),
            Either::Second(()) => None,
        };
        match connect {
            Some(Ok(conn)) => {
                reported_down = false;
                if encrypt_split_link(&conn).await {
                    unencrypted = 0;
                    info!("BLE: split peer link up");
                    split_client(stack, &conn).await;
                    info!("BLE: split link down");
                } else {
                    unencrypted = unencrypted.saturating_add(1);
                    if unencrypted >= 2 {
                        info!("BLE: the split link keeps failing to encrypt, forgetting the peer bond");
                        forget_bond(peer, stack, storage).await;
                        unencrypted = 0;
                    }
                }
                conn.disconnect();
            }
            Some(Err(_)) => {
                // The other half is off, busy or out of range: nothing to link to.
                // once per outage instead of every retry.
                if !reported_down {
                    reported_down = true;
                    info!("BLE: split peer not reachable, this half is on its own");
                }
            }
            // System OFF is imminent: the scan is abandoned and the park at the
            // bottom of this loop takes over.
            None => info!("BLE: split scan abandoned for sleep"),
        }
        SPLIT_UP.store(false, Ordering::Release);
        PEER_KEYS.store(0, Ordering::Release);
        // Sleeping: do not reconnect to the peer half, the core is about to stop.
        if sleeping() {
            core::future::pending::<()>().await;
        }
        Timer::after_millis(3000).await;
    }
}

/// Pair with (or re-encrypt against) the other half before using the split
/// characteristic.  Returns false when the link never got encrypted.
///
/// The peripheral side is bondable for every connection (see `run`), so this is
/// a plain Just Works pairing the first time and an LTK handshake afterwards.
/// Polling `security_level()` is enough: the host runner task drives SMP, so
/// nothing here has to pump connection events.
async fn encrypt_split_link(conn: &Connection<'_, DefaultPacketPool>) -> bool {
    if conn.security_level().map(|l| l.encrypted()).unwrap_or(false) {
        return true;
    }
    if conn.set_bondable(true).is_err() {
        warn!("BLE: split link: could not set bondable");
    }
    // Give the other half a moment to mark the connection bondable (it does so
    // right after accepting), then ask for security.
    Timer::after_millis(100).await;
    if conn.request_security().is_err() {
        warn!("BLE: split link: could not request security");
    }
    for _ in 0..100 {
        if conn.security_level().map(|l| l.encrypted()).unwrap_or(false) {
            info!("BLE: split link encrypted");
            return true;
        }
        Timer::after_millis(50).await;
    }
    warn!("BLE: split link not encrypted after 5 s, this half stays on its own");
    false
}

/// Subscribe to the peer's split characteristic and pump its key state into
/// `PEER_KEYS` until the link goes away.
async fn split_client(
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    conn: &Connection<'_, DefaultPacketPool>,
) {
    // The caller has already encrypted the link (`encrypt_split_link`): the
    // split characteristic is `permissions(encrypted)`, so a read or subscribe
    // on a cleartext link would be refused.
    let client = match GattClient::<_, DefaultPacketPool, 4>::new(stack, conn).await {
        Ok(client) => client,
        Err(_) => {
            warn!("BLE: split gatt client failed");
            return;
        }
    };

    let pump = async {
        let services = match client.services_by_uuid(&SPLIT_SERVICE).await {
            Ok(services) => services,
            Err(_) => {
                warn!("BLE: split service not found");
                return;
            }
        };
        let Some(service) = services.first().cloned() else {
            warn!("BLE: split service empty");
            return;
        };
        let characteristic = match client
            .characteristic_by_uuid::<[u8; 3]>(&service, &SPLIT_KEYS)
            .await
        {
            Ok(characteristic) => characteristic,
            Err(_) => {
                warn!("BLE: split characteristic not found");
                return;
            }
        };
        let mut listener = match client.subscribe(&characteristic, false).await {
            Ok(listener) => listener,
            Err(_) => {
                warn!("BLE: split subscribe failed");
                return;
            }
        };
        SPLIT_UP.store(true, Ordering::Release);
        info!("BLE: split link up and subscribed");
        loop {
            let notification = listener.next().await;
            let data = notification.as_ref();
            if data.len() >= 3 {
                let state = u32::from(data[0]) | (u32::from(data[1]) << 8) | (u32::from(data[2]) << 16);
                PEER_KEYS.store(state, Ordering::Release);
                // A key on the other half is keyboard activity too: this half
                // does the typing, so it must not stay light-asleep.
                if state != 0 {
                    crate::power::wake_from_light_sleep();
                }
            }
        }
    };

    use embassy_futures::select::Either3;
    match embassy_futures::select::select3(client.task(), pump, wait_for_sleep()).await {
        Either3::First(_) => info!("BLE: split client task ended"),
        Either3::Second(()) => {}
        // Sleeping: the caller disconnects the peer link.
        Either3::Third(()) => info!("BLE: closing the split link for sleep"),
    }
    SPLIT_UP.store(false, Ordering::Release);
    PEER_KEYS.store(0, Ordering::Release);
}
