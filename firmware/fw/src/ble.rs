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

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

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
use sequential_storage::map::{MapConfig, MapStorage, SerializationError, Value};
use serde::{Deserialize, Serialize};
use static_cell::StaticCell;
use embassy_time::{Instant, Timer};
use trouble_host::prelude::*;

use miryoku_core::keymap::Side;
use miryoku_core::report::{HID_DESCRIPTOR, HID_DESCRIPTOR_LEN};
use miryoku_core::{Output, Report};

/// True while a central is connected and the HID reports can be notified.
pub static CONNECTED: AtomicBool = AtomicBool::new(false);

// ------------------------------------------------------- multi-host (main half)
//
// The main half serves up to [`HOST_SLOTS`] host connections at once and routes
// HID reports to the *active* one, so it can be paired to two devices and
// switch between them without re-pairing (both bonds are in the flash store).
// The half advertises only while a host slot is free and no host is linked (or
// a host switch is pending) -- the window in which a central can pair or
// reconnect.
//
// * `HOST_LIVE[slot]` -- which host slots have a live connection.
// * `ACTIVE_HOST` -- the slot reports are routed to (`NO_HOST` = none).  A newly
//   connected host becomes active only when none is; when the active one goes
//   away the other live one takes over.
// * `HOST_REPORTS[slot]` -- per-slot report queues; a single dispatcher task is
//   the one consumer of the shared `BLE_REPORTS` channel (the channel is MPMC
//   with competing receivers, so per-connection consumers would split reports
//   between the links) and fans each report out to the active slot only.
// * `OUTPUT` -- the explicitly selected output target (`usb` / `pair1` /
//   `pair2` keys, see [`select_output`]); `OUT_AUTO` keeps the old behaviour
//   (BLE while a host is linked, USB otherwise).
// * `SWITCH_HOST` -- set by [`request_switch_host`] (reached via
//   `select_output` with a pair); the dispatcher turns it into either an
//   `ACTIVE_HOST` flip to the slot holding the requested pair's device, or, if
//   that device is not connected, `SWITCH_TARGET` + `SWITCH_SINCE`: the current
//   host stays linked (no link is ever dropped for a switch), the accept loop
//   keeps advertising while a slot is free, and flips the active host to the
//   pair as soon as its device connects -- from its stored bond, no re-pairing.
//   A pending switch is given up after `SWITCH_TIMEOUT_MS`.  Pairs are bonded
//   host addresses persisted in the bond records (`pair` field, `PAIR_ADDR` in
//   RAM), not slot numbers.  The white LED blinks once for pair 1, twice for
//   pair 2 (`LedEvent::HostSwitch`).

/// Per host slot: is a connection live (reserved) there?
static HOST_LIVE: [AtomicBool; HOST_SLOTS] = [const { AtomicBool::new(false) }; HOST_SLOTS];
/// The slot HID reports are routed to (`NO_HOST` = none).
static ACTIVE_HOST: AtomicU8 = AtomicU8::new(NO_HOST);
/// Per host slot: the report queue its connection task drains.
static HOST_REPORTS: [Channel<CriticalSectionRawMutex, Report, 32>; HOST_SLOTS] =
    [const { Channel::new() }; HOST_SLOTS];
/// Output target code `output_target()` returns when nothing was selected:
/// BLE while a host is linked, USB otherwise.
pub const OUT_AUTO: u8 = 0;
/// Output target code for "the USB host".
pub const OUT_USB: u8 = 1;
/// Explicitly selected output target: `OUT_AUTO`, `OUT_USB`, or pair `p` as
/// `p + 1` (pair 1 -> 2, pair 2 -> 3).
static OUTPUT: AtomicU8 = AtomicU8::new(OUT_AUTO);

/// The selected output target (see [`OUTPUT`]).
pub fn output_target() -> u8 {
    OUTPUT.load(Ordering::Acquire)
}

/// Explicit output select (Media-layer keys on the main half).  `usb` routes
/// reports to the USB host even while a BLE host is linked; `pair n` routes
/// them to BLE and makes that pair's slot active.  If its device is not
/// connected the current link stays up and the half advertises for the bonded
/// device (or a new device into that pair slot) for [`SWITCH_TIMEOUT_MS`].
pub async fn select_output(out: Output) {
    match out {
        Output::Usb => {
            OUTPUT.store(OUT_USB, Ordering::Release);
            // Cancel a pending host switch.
            SWITCH_SINCE.store(0, Ordering::Release);
            SWITCH_TARGET.store(NO_HOST, Ordering::Release);
            signal_led(LedEvent::HostSwitch(0));
            info!("BLE: output -> USB");
        }
        Output::Pair(p) => {
            OUTPUT.store(p + 1, Ordering::Release);
            info!("BLE: output -> pair {}", p);
            request_switch_host(p);
        }
    }
}

/// Set by [`request_switch_host`]: which paired host to make active (0 = none).
static SWITCH_HOST: AtomicU8 = AtomicU8::new(0);

/// Bonded host addresses in first-bonded order: `PAIR_ADDR[0]` is pair 1,
/// `PAIR_ADDR[1]` pair 2 (`None` = empty).
static PAIR_ADDR: Mutex<CriticalSectionRawMutex, [Option<Address>; HOST_SLOTS]> =
    Mutex::new([None; HOST_SLOTS]);
/// Per host slot: the peer address assigned to it (`None` = none).
static HOST_ADDR: Mutex<CriticalSectionRawMutex, [Option<Address>; HOST_SLOTS]> =
    Mutex::new([None; HOST_SLOTS]);
/// When the current host switch started waiting (ms, 0 = none).  While set, the
/// accept loop keeps advertising (a host slot is free) until the requested
/// pair's device connects; after `SWITCH_TIMEOUT_MS` the switch is given up,
/// so the keyboard cannot wedge in the switch window.
static SWITCH_SINCE: AtomicU32 = AtomicU32::new(0);
/// How long a pending host switch keeps the advertising window open.
const SWITCH_TIMEOUT_MS: u32 = 60_000;

/// Assign `addr` a pair slot (1-based) in `PAIR_ADDR` and return the pair
/// number plus the old address that must be forgotten, if a pending switch
/// re-paired a full slot with a new device.  Returns 0 if the table is full
/// and no switch is pending.
async fn assign_pair_for_bond(addr: Address, pending_target: Option<usize>) -> (u8, Option<Address>) {
    let mut pairs = PAIR_ADDR.lock().await;
    if let Some(t) = pending_target {
        if pairs[t].is_none() {
            pairs[t] = Some(addr);
            let n = t as u8 + 1;
            info!("BLE: pair {} is bonded ({:?})", n, addr);
            return (n, None);
        }
    }
    if let Some(i) = pairs.iter().position(|&a| a == Some(addr)) {
        return (i as u8 + 1, None);
    }
    if let Some(i) = pairs.iter().position(|&a| a.is_none()) {
        pairs[i] = Some(addr);
        let n = i as u8 + 1;
        info!("BLE: pair {} is bonded ({:?})", n, addr);
        return (n, None);
    }
    if let Some(t) = pending_target {
        let old = pairs[t];
        pairs[t] = Some(addr);
        let n = t as u8 + 1;
        info!("BLE: pair {} is bonded ({:?})", n, addr);
        return (n, old.filter(|a| *a != addr));
    }
    warn!("BLE: more bonded hosts than pair slots");
    (0, None)
}
/// Pair a pending host switch wants to become active (`NO_HOST` = none).
/// Read by the accept loop (flip `ACTIVE_HOST` when this pair's device
/// connects) and by the `PairingComplete` handler (adopt a newly paired
/// device into this pair); cleared on flip, adoption, USB select, or timeout.
static SWITCH_TARGET: AtomicU8 = AtomicU8::new(NO_HOST);

/// Ask the BLE side to make paired host `pair` (1 or 2) the active one
/// (Media-layer key on the main half).  Handled by `report_dispatcher_task`,
/// which flips the active host if the device is connected or opens the switch
/// window so it can connect from its stored bond.
pub fn request_switch_host(pair: u8) {
    SWITCH_HOST.store(pair, Ordering::Release);
}

/// Finish a pending host switch when `identity` turns out to be the requested
/// pair's bonded device.
///
/// The accept-time address check is not enough: a host may connect with an RPA
/// whose identity only resolves once pairing finishes or the link is encrypted
/// (and a newly paired device may be adopted into the requested pair in
/// `PairingComplete`). Every place that learns the real identity calls this.
async fn complete_switch_for(slot: usize, identity: Address) {
    let target = SWITCH_TARGET.load(Ordering::Acquire);
    if target == NO_HOST
        || (target as usize) >= HOST_SLOTS
        || SWITCH_SINCE.load(Ordering::Acquire) == 0
    {
        return;
    }
    let want = {
        let pairs = PAIR_ADDR.lock().await;
        pairs[target as usize]
    };
    if want == Some(identity) {
        SWITCH_SINCE.store(0, Ordering::Release);
        SWITCH_TARGET.store(NO_HOST, Ordering::Release);
        ACTIVE_HOST.store(slot as u8, Ordering::Release);
        info!("BLE: active host -> slot {} (pair {})", slot, target + 1);
    }
}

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

/// End the advertising window when a pending host switch has waited too long.
///
/// Only returns once a pending switch actually expires; otherwise it keeps
/// polling (and never interrupts normal advertising).  The caller drops the
/// advertiser and re-evaluates the accept-loop condition, which stops
/// advertising if a host is still linked or resumes ordinary reconnect
/// advertising if none is.
async fn wait_for_switch_window() {
    loop {
        let since = SWITCH_SINCE.load(Ordering::Acquire);
        if since != 0
            && (Instant::now().as_millis() as u32).wrapping_sub(since) >= SWITCH_TIMEOUT_MS
        {
            SWITCH_SINCE.store(0, Ordering::Release);
            SWITCH_TARGET.store(NO_HOST, Ordering::Release);
            warn!("BLE: host switch timed out");
            return;
        }
        Timer::after_millis(100).await;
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
    /// An output target was selected with the Media-layer keys; the payload is
    /// the pair number, or 0 for USB (white LED: one blink for pair 1, two
    /// for pair 2; one blue blink for USB).
    HostSwitch(u8),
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
pub fn address_of(side: Side) -> Address {
    match side {
        Side::Left => Address::random([0xff, 0x8f, 0x08, 0x05, 0xe4, 0xff]),
        Side::Right => Address::random([0xfe, 0x8f, 0x08, 0x05, 0xe4, 0xff]),
    }
}

/// The fixed address of the other half (the split-link peer).
fn split_peer_address() -> Address {
    address_of(if MAIN_HALF { Side::Right } else { Side::Left })
}

fn is_split_peer(addr: Address) -> bool {
    addr == split_peer_address()
}

/// Which half is the split central (it types, the other one only reports keys).
const SPLIT_CENTRAL: Side = Side::Left;

/// The **main half** (the split central, the one that types) can be paired to
/// and connected with **two BLE hosts at once**, so the user can switch between
/// two devices (laptop, phone, ...) without re-pairing: both bonds live in the
/// flash store side by side, both centrals may be connected, and HID reports go
/// to the *active* one (see `ACTIVE_HOST`).  The other half keeps the
/// one-connection-at-a-time behaviour: while its split link to the main half is
/// up it only serves the matrix and mutes its own HID output, so it does not
/// advertise for a host at the same time.  When the split link is down the
/// right half still works as a standalone BLE host keyboard.
const MAIN_HALF: bool = cfg!(not(feature = "right"));

/// How many host (peripheral-role) connections this half serves at once.
const HOST_SLOTS: usize = if MAIN_HALF { 2 } else { 1 };
/// `ACTIVE_HOST` value when no host is active.
const NO_HOST: u8 = u8::MAX;

/// Max number of connections in the host's slot array (shared across roles).
///
/// The main half holds up to two host links (peripheral role) *and* the split
/// link (central role) at the same time, plus headroom for one transient
/// connection while links are being re-established; the other half needs two
/// (one host, one split).
const CONNECTIONS_MAX: usize = if MAIN_HALF { 4 } else { 3 };
/// Dynamic L2CAP channel pool.  The fixed channels every connection uses (ATT
/// 0x0004, LE signal 0x0005, SMP 0x0006) are embedded per connection in the
/// connection slots and do not come out of this pool; it only serves dynamic
/// CIDs (>= 0x0040), which this firmware never opens, so the historical size is
/// kept for both halves.
const L2CAP_CHANNELS_MAX: usize = 4;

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
/// bond in the registry and does **not** rewrite them on a reconnect, while this
/// side keeps them in RAM only -- so a half that lost them (a reflash, a power
/// cycle) silently drops every notification (`notify_raw` returns `Ok(())` when
/// the connection has no subscription) and the host shows "paired" with a
/// keyboard that does nothing.  Measured on the Windows box: after a reset the
/// bond is restored and the link re-encrypts, but
/// `BLE: host subscribed to the keyboard report: false` until the CCCD values are
/// restored here.
#[derive(Serialize, Deserialize)]
struct StoredBond {
    /// [`BOND_RECORD_VERSION`], checked after deserialising: postcard is not
    /// self-describing, so a record written before a field was added here
    /// decodes into *something* instead of failing.  The previous 0xb1 layout
    /// is migrated in the `Value::deserialize_from` impl below; any other layout is
    /// dropped and the store rewritten (`restore_bonds`), which costs one
    /// re-pairing and avoids silently keeping a half-broken bond.
    version: u8,
    bond: BondInformation,
    /// Absent until the host subscribes for the first time.
    cccd: Option<StoredCccd>,
    /// Which pair slot this bonded host is (1 = pair1, 2 = pair2, 0 = none),
    /// so the pair keys stay stable across reboots.
    pair: u8,
}
/// The previous record layout, from before the `pair` field was added.  It has
/// the same fields in the same order, so an existing record can be migrated in
/// place (with `pair = 0`) instead of being dropped: dropping it made a firmware
/// update forget the host's bond while Windows still kept its half, which looked
/// like "pairing is broken again" until the device was removed by hand and
/// re-paired.
#[derive(Serialize, Deserialize)]
struct StoredBondV1 {
    version: u8,
    bond: BondInformation,
    cccd: Option<StoredCccd>,
}

impl<'a> Value<'a> for StoredBond {
    fn serialize_into(&self, buffer: &mut [u8]) -> Result<usize, SerializationError> {
        Ok(postcard::to_slice(self, buffer)?.len())
    }

    fn deserialize_from(buffer: &'a [u8]) -> Result<(Self, usize), SerializationError> {
        if let Ok(record) = postcard::from_bytes::<StoredBond>(buffer) {
            return Ok((record, buffer.len()));
        }
        match postcard::from_bytes::<StoredBondV1>(buffer) {
            Ok(old) if old.version == BOND_RECORD_VERSION_V1 => Ok((
                StoredBond {
                    version: BOND_RECORD_VERSION,
                    bond: old.bond,
                    cccd: old.cccd,
                    pair: 0,
                },
                buffer.len(),
            )),
            _ => Err(SerializationError::InvalidFormat),
        }
    }
}

/// Marker in [`StoredBond::version`].
const BOND_RECORD_VERSION: u8 = 0xb2;
/// Previous marker (no `pair` field); migrated on read.
const BOND_RECORD_VERSION_V1: u8 = 0xb1;

impl StoredBond {
    const fn new(bond: BondInformation, pair: u8) -> Self {
        Self {
            version: BOND_RECORD_VERSION,
            bond,
            cccd: None,
            pair,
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

// `connections_max` has to cover the simultaneous host connections: the main
// half accepts two at once (see `HOST_SLOTS`); the default of 1 would make the
// second `with_attribute_server` fail with `ConnectionLimitReached`.
#[gatt_server(connections_max = HOST_SLOTS)]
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
    /// Everything HOGP touches is `permissions(encrypted)`: Linux/Android/macOS
    /// only bind the HID profile over an encrypted link, and BlueZ drops an
    /// unencrypted one with HCI status 0x05 (authentication failure).  The
    /// report-reference descriptors are encrypted too, as in upstream's bonding
    /// example.
    /// bcdHID 1.11, country 0, flags: normally connectable.  The version is
    /// little endian on air, so 0x0111 is `11 01` (the reverse, which this said
    /// before, is "HID 11.01" -- a version no host has ever heard of).
    #[characteristic(uuid = "2a4a", read, value = [0x11, 0x01, 0x00, 0x02], permissions(encrypted))]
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
    ///
    /// `read` is not optional in practice: Windows' HOGP reads each report's
    /// current value while it sets the collection up, and a `notify`-only report
    /// makes that read fail.  Windows then binds `kbdhid`, creates the HID
    /// children, reports no problem anywhere -- and never subscribes to a single
    /// report, so every keystroke is dropped in silence.
    #[descriptor(uuid = "2908", read = encrypted, value = [0x01, 0x01])]
    #[characteristic(uuid = "2a4d", read, notify, value = [0u8; 8], permissions(encrypted))]
    input_keyboard: [u8; 8],
    /// Mouse report: buttons, dx, dy, wheel (report ID 2).
    #[descriptor(uuid = "2908", read = encrypted, value = [0x02, 0x01])]
    #[characteristic(uuid = "2a4d", read, notify, value = [0u8; 4], permissions(encrypted))]
    input_mouse: [u8; 4],
    /// Consumer Control report: volume / transport (report ID 3).
    #[descriptor(uuid = "2908", read = encrypted, value = [0x03, 0x01])]
    #[characteristic(uuid = "2a4d", read, notify, value = [0u8; 2], permissions(encrypted))]
    input_consumer: [u8; 2],
    /// Keyboard LED output report (report ID 1, one byte: Num, Caps, Scroll,
    /// Compose, Kana, then three padding bits).
    ///
    /// The report map declares this output report, so the service has to carry it
    /// -- otherwise the service contradicts its own descriptor.  HOGP calls output
    /// reports optional, but every shipping BLE keyboard has one and a host's
    /// keyboard driver writes the lock state here.  The value is only logged:
    /// this board has no lock LEDs.
    #[descriptor(uuid = "2908", read = encrypted, value = [0x01, 0x02])]
    #[characteristic(uuid = "2a4d", write_without_response, permissions(encrypted))]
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
    // The main half gets one extra central-role LL slot of headroom, so two
    // hosts + the split link never exhaust the controller's link table.
    let builder = unwrap!(builder.central_count(if MAIN_HALF { 2 } else { 1 }));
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
/// The GATT server, `'static` so the per-connection host tasks can share it.
static SERVER: StaticCell<Server<'static>> = StaticCell::new();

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
    reports: &'static Channel<CriticalSectionRawMutex, Report, 32>,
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
    let mut data_buffer = [0u8; 256];
    // `fetch_all_items` yields *superseded* records too (sequential-storage is an
    // append-only log), and a stale LTK is poison: every later connection dies
    // with a MIC failure while the host refuses to re-pair.  Keep only the
    // newest value per key in RAM; old records are harmless and are left for
    // the library's own page GC instead of doing a risky erase-all on boot.
    const SLOTS: usize = 10;
    let mut found: [Option<(BondKey, StoredBond)>; SLOTS] = [const { None }; SLOTS];
    let mut stale = false;
    let mut unreadable = false;
    match map_storage.fetch_all_items(&mut data_buffer).await {
        Ok(mut items) => loop {
            match items.next::<StoredBond>(&mut data_buffer).await {
                Ok(Some((key, record))) => {
                    if !record.readable() {
                        // A record from an image whose layout differed: drop it,
                        // the store is rewritten below.
                        warn!("BLE: dropping a bond record written by an older image");
                        stale = true;
                        continue;
                    }
                    if key == BondKey::LEGACY {
                        // One bond from the single-slot format: keep the value.
                        // It is used in RAM and replaced by the next real write;
                        // no erase/compaction is needed just for this.
                    } else if let Some(slot) = found.iter_mut().find(|s| matches!(s, Some((k, _)) if *k == key)) {
                        // Same key twice: the older value is superseded in RAM;
                        // the log-style store can keep both until its own GC.
                        *slot = Some((key, record));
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
        // A record written by a different `StoredBond` layout (or genuinely
        // damaged flash) stops the iterator at that record.  Bailing out here
        // leaves it in the log for ever: the store is reported unreadable on
        // every boot, no bond is ever restored (so every power cycle needs a
        // re-pairing) and the good records written *after* the bad one are never
        // reached either.  On the Windows box this showed up as a half that
        // pairs, types, and then loops on `Long term key request reply failed, no
        // long term key` after the next boot.  Rewrite the store instead, keeping
        // whatever was readable before the bad record.
        warn!("BLE: part of the bond store is unreadable, rewriting it (one bond may need re-pairing)");
        signal_led(LedEvent::Failed);
    }
    // The split peer's bond is not a host pair: keep it out of the pair table
    // even if an older image stored it with a pair number.  Records migrated
    // from 0xb1 have no pair slot yet: give host records the first free slot
    // (preserving existing pairs).  This is RAM-side only; no flash erase is
    // needed and the next write of a record stores the new layout.
    for (_, record) in found.iter_mut().flatten() {
        if is_split_peer(record.bond.identity.addr) {
            record.pair = 0;
        }
    }
    let mut used = [false; HOST_SLOTS];
    for (_, record) in found.iter().flatten() {
        let p = record.pair as usize;
        if p >= 1 && p <= HOST_SLOTS {
            used[p - 1] = true;
        }
    }
    for (_, record) in found.iter_mut().flatten() {
        if record.pair == 0 && !is_split_peer(record.bond.identity.addr) {
            if let Some(i) = used.iter().position(|u| !*u) {
                record.pair = i as u8 + 1;
                used[i] = true;
            }
        }
    }
    let count = found.iter().flatten().count();
    if stale || unreadable {
        // Only a record that cannot be parsed at all forces a rewrite; everything
        // else is migrated/deduplicated in RAM and replaced by the next write, so
        // a power loss during boot cannot erase the whole bond store.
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
    let mut restored = 0u8;
    for (_, record) in found.iter().flatten() {
        match stack.add_bond_information(record.bond.clone()) {
            Ok(()) => restored = restored.saturating_add(1),
            // `HostResources::BONDS` (10) caps what the stack holds.
            Err(_) => warn!("BLE: more stored bonds than the stack can hold"),
        }
    }
    // Pair table from the stored bond records, so pair1/pair2 keep naming the
    // same devices across reboots.
    let mut table = [None; HOST_SLOTS];
    for (_key, record) in found.iter().flatten() {
        let p = record.pair as usize;
        if p >= 1 && p <= HOST_SLOTS && table[p - 1].is_none() {
            table[p - 1] = Some(record.bond.identity.addr);
        }
    }
    *PAIR_ADDR.lock().await = table;
    if restored == 0 {
        info!("BLE: no stored bond");
    } else {
        info!("BLE: restored {} stored bond(s), no re-pairing needed", restored);
    }

    let storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>> =
        BONDS.init(Mutex::new(map_storage));

    let mut peripheral = stack.peripheral();
    let server: &'static Server<'static> = SERVER.init(unwrap!(Server::new_with_config(
        GapConfig::Peripheral(PeripheralConfig {
            name,
            appearance: &appearance::human_interface_device::KEYBOARD,
        })
    )));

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

    // The single consumer of the shared report channel: it fans each report out
    // to the *active* host slot only (see the multi-host notes above).
    if let Ok(task) = report_dispatcher_task(reports) {
        spawner.spawn(task);
    } else {
        warn!("BLE: report dispatcher already spawned");
    }

    loop {
        // Accept a central (a HID host, or the other half's split link).
        //
        // Advertise only while a host slot is free AND either no host is linked
        // or a host switch is pending: a connectable advertising set is what
        // lets a central pair or reconnect, so it is kept on just for those
        // windows -- while a single host is linked and no switch is pending,
        // the radio stays quiet.
        // A light-sleeping half advertises nothing: the radio is the largest
        // load left once the matrix scan is parked, and a host that wants to
        // type wakes the half with a key press first (`crate::power`).
        if crate::power::light_sleeping() {
            crate::power::wait_until_awake().await;
        }
        // Wait while all host slots are taken, or while a host is linked and no
        // switch is pending (that is the pairing/reconnect window).
        while host_live_count() >= HOST_SLOTS as u8
            || (host_live_count() > 0 && SWITCH_SINCE.load(Ordering::Acquire) == 0)
        {
            use embassy_futures::select::Either3;
            match embassy_futures::select::select3(
                Timer::after_millis(100),
                crate::power::wait_until_asleep(),
                wait_for_sleep(),
            )
            .await
            {
                Either3::First(()) => {
                    // Re-check the loop condition; also give up a pending
                    // switch that has waited too long.
                    let since = SWITCH_SINCE.load(Ordering::Acquire);
                    if since != 0
                        && (Instant::now().as_millis() as u32).wrapping_sub(since)
                            > SWITCH_TIMEOUT_MS
                    {
                        SWITCH_SINCE.store(0, Ordering::Release);
                        SWITCH_TARGET.store(NO_HOST, Ordering::Release);
                        warn!("BLE: host switch timed out; advertising stops until the next request");
                    }
                }
                // The top of the outer loop parks the advertisement for the
                // light sleep.
                Either3::Second(()) => break,
                Either3::Third(()) => {
                    info!("BLE: sleeping, advertising stopped");
                    park().await
                }
            }
        }
        // The advertising set has to be gone before `power::stop_bluetooth`
        // calls `sdc_disable` (a live set makes it refuse), which is why the
        // deep-sleep request is a third arm here: without it a half that is only
        // advertising keeps its advertiser running all the way into System OFF.
        use embassy_futures::select::Either4;
        let conn = match embassy_futures::select::select4(
            advertise(name, &mut peripheral, server),
            crate::power::wait_until_asleep(),
            wait_for_sleep(),
            wait_for_switch_window(),
        )
        .await
        {
            Either4::First(Ok(conn)) => conn,
            Either4::First(Err(_e)) => {
                warn!("BLE: advertising failed");
                Timer::after_millis(500).await;
                continue;
            }
            // Dropping the advertiser stops advertising.
            Either4::Second(()) => {
                info!("BLE: light sleep, advertising paused");
                continue;
            }
            // System OFF follows in milliseconds: drop the advertiser and park
            // (yield, do not spin -- the keyboard task still has to run).
            Either4::Third(()) => {
                info!("BLE: sleeping, advertising stopped");
                park().await
            }
            // A pending switch expired: restart the accept loop so it either
            // waits (a host is still linked) or resumes ordinary advertising.
            Either4::Fourth(()) => continue,
        };
        info!("BLE: connected");

        if MAIN_HALF {
            // Serve the host in its own task (the pool holds `HOST_SLOTS`
            // instances).  The slot is reserved *here*, before the task runs:
            // the accept loop is the only place slots are handed out, so two
            // quick connects cannot take the same one.  No connection is ever
            // dropped for being "the wrong pair": both bonded devices may be
            // linked at once, and the active one is chosen by address.
            let raw = conn.raw().clone();
            let peer = conn.raw().peer_identity().addr;
            match free_host_slot() {
                Some(slot) => {
                    if conn.raw().set_bondable(true).is_err() {
                        warn!("BLE: could not set bondable");
                    }
                    set_host_live(slot, true);
                    HOST_ADDR.lock().await[slot] = Some(peer);
                    if let Ok(task) = host_conn_task(
                        spawner,
                        slot as u8,
                        server,
                        conn,
                        stack,
                        storage,
                        &HOST_REPORTS[slot],
                    ) {
                        spawner.spawn(task);
                    } else {
                        warn!("BLE: host connection task busy");
                        set_host_live(slot, false);
                        raw.disconnect();
                        Timer::after_millis(200).await;
                    }
                    // A pending host switch completes as soon as the requested
                    // pair's device connects: flip the active host to it.
                    complete_switch_for(slot, peer).await;
                }
                None => {
                    // All slots taken (two centrals racing one advertising set):
                    // drop the extra link, the controller caps at two anyway.
                    warn!("BLE: all host slots taken, dropping the extra connection");
                    raw.disconnect();
                    Timer::after_millis(200).await;
                }
            }
            // Loop: advertise again if a slot is free and a switch is pending.
        } else {
            // One connection at a time, served inline.  The split peer from the
            // left half is not a host: it does not become ACTIVE_HOST and does
            // not consume a pair slot.  A standalone host connection (when the
            // split link is down and the left half is absent) still works.
            if conn.raw().set_bondable(true).is_err() {
                warn!("BLE: could not set bondable");
            }
            set_host_live(0, true);
            let peer = conn.raw().peer_identity().addr;
            if is_split_peer(peer) {
                info!("BLE: split peer connected");
                serve_split_peer(server, &conn, stack, storage).await;
                conn.raw().disconnect();
                info!("BLE: disconnected (split peer)");
            } else {
                HOST_ADDR.lock().await[0] = Some(peer);
                host_enter(&spawner, 0, &conn, stack).await;
                serve_host(server, &conn, stack, storage, &HOST_REPORTS[0], 0).await;
                // Whichever side ended, the link may still be up (a failed
                // notification does not close it).  Tear it down explicitly,
                // and only free the slot afterwards: re-advertising while a
                // connection is still alive leaves the half silent and
                // unreachable until it is power-cycled.
                conn.raw().disconnect();
                info!("BLE: disconnected");
            }
            // The main loop is parking the MCU: stop advertising and let the
            // keyboard task finish.  System OFF follows within milliseconds.
            if sleeping() {
                info!("BLE: sleeping, advertising stopped");
                core::future::pending::<()>().await;
            }
            // Give the controller a moment to process the disconnect before the
            // slot is freed and the next advertising set is created.
            Timer::after_millis(200).await;
            host_exit(0).await;
        }
    }
}

/// The first free host slot, if any.  `SWITCH_TARGET` is deliberately *not*
/// cleared here: the accept loop's flip and the `PairingComplete` adoption both
/// read it after the slot is handed out, so clearing it on allocation would
/// make a pending switch never complete.  The slot a connection lands in
/// does not matter -- the active host is chosen by the pair's *address*.
fn free_host_slot() -> Option<usize> {
    (0..HOST_SLOTS).find(|&s| !HOST_LIVE[s].load(Ordering::Acquire))
}

/// How many host slots are live.
fn host_live_count() -> u8 {
    (0..HOST_SLOTS)
        .filter(|&s| HOST_LIVE[s].load(Ordering::Acquire))
        .count() as u8
}

/// Mark a host slot live/clear; keeps `CONNECTED` in step.  Returns true when no
/// host is live any more.
fn set_host_live(slot: usize, live: bool) -> bool {
    HOST_LIVE[slot].store(live, Ordering::Release);
    let n = host_live_count();
    CONNECTED.store(n > 0, Ordering::Release);
    n == 0
}

/// Register a host connection in its slot: active-host choice, LED, conn params.
///
/// The slot itself was already reserved by the accept loop (`set_host_live`).
async fn host_enter(
    spawner: &Spawner,
    slot: usize,
    conn: &GattConnection<'static, 'static, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
) {
    // A new host becomes active only when none is: an unexpected second connect
    // (a phone waking up) must not steal the keyboard from the device in use.
    // While a host switch is pending, only the requested pair's device may take
    // the active slot.
    let pending = SWITCH_SINCE.load(Ordering::Acquire) != 0;
    let mut want = None;
    if pending {
        let target = SWITCH_TARGET.load(Ordering::Acquire);
        if target != NO_HOST && (target as usize) < HOST_SLOTS {
            want = PAIR_ADDR.lock().await[target as usize];
        }
    }
    let mine = conn.raw().peer_identity().addr;
    if ACTIVE_HOST.load(Ordering::Acquire) == NO_HOST && (!pending || want == Some(mine)) {
        ACTIVE_HOST.store(slot as u8, Ordering::Release);
        info!("BLE: host slot {} is the active one", slot);
    } else {
        info!("BLE: host slot {} connected (slot {} stays active)", slot, ACTIVE_HOST.load(Ordering::Acquire));
    }
    signal_led(LedEvent::LinkUp);
    if let Ok(task) = conn_params_task(conn.raw().clone(), stack) {
        spawner.spawn(task);
    } else {
        warn!("BLE: connection parameter task busy");
    }
}

/// Unregister a host connection: flags and active-host fallback.
async fn host_exit(slot: usize) {
    if set_host_live(slot, false) {
        signal_led(LedEvent::LinkLost);
    }
    // The slot's peer is gone; a reconnect (possibly via a new RPA) must not
    // match the stale address.
    HOST_ADDR.lock().await[slot] = None;
    if ACTIVE_HOST.load(Ordering::Acquire) == slot as u8 {
        // The active host went away: the other paired device takes over, if it
        // is connected -- no re-pairing, its bond is in the flash store.
        let other = (0..HOST_SLOTS).find(|&s| s != slot && HOST_LIVE[s].load(Ordering::Acquire));
        let new = other.map(|s| s as u8).unwrap_or(NO_HOST);
        ACTIVE_HOST.store(new, Ordering::Release);
        if new != NO_HOST {
            info!("BLE: active host falls back to slot {}", new);
        }
    }
    if !MAIN_HALF {
        // This half serves one link at a time and it may have been the split
        // peer: clear the split/mute flags, as the single-link loop always did.
        // (On the main half the split link is managed by `split_central_task`
        // and must not be cleared here.)
        MUTED.store(false, Ordering::Release);
        SPLIT_UP.store(false, Ordering::Release);
    }
}

/// One host connection, served in its own task.
///
/// Owns the `GattConnection` for its whole life: GATT events, HID notifications
/// (from this slot's report queue) and the split characteristic all run here.
/// The pool has to hold one instance per host slot -- with the default
/// `pool_size = 1` a second host connecting while the first is linked would fail
/// to spawn and be disconnected again.
#[embassy_executor::task(pool_size = HOST_SLOTS)]
async fn host_conn_task(
    spawner: Spawner,
    slot: u8,
    server: &'static Server<'static>,
    conn: GattConnection<'static, 'static, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
    reports: &'static Channel<CriticalSectionRawMutex, Report, 32>,
) {
    let slot = slot as usize;
    host_enter(&spawner, slot, &conn, stack).await;
    serve_host(server, &conn, stack, storage, reports, slot).await;
    // Tear the link down *before* freeing the slot: the accept loop starts
    // advertising again as soon as no slot is live, and re-advertising while a
    // connection is still alive leaves the half silent and unreachable until
    // it is power-cycled.
    conn.raw().disconnect();
    info!("BLE: disconnected (host slot {})", slot);
    // The main loop is parking the MCU: let the keyboard task finish.  System
    // OFF follows within milliseconds.
    if sleeping() {
        info!("BLE: sleeping, advertising stopped");
        core::future::pending::<()>().await;
    }
    // Give the controller a moment to process the disconnect before the slot is
    // freed and the accept loop advertises again.
    Timer::after_millis(200).await;
    host_exit(slot).await;
}

/// The single consumer of the shared report channel: route each report to the
/// active host slot's queue (dropped when no host is active -- USB routing in
/// the main loop only sends here while a host is connected anyway).  Also polls
/// the host-switch request.
#[embassy_executor::task]
async fn report_dispatcher_task(reports: &'static Channel<CriticalSectionRawMutex, Report, 32>) {
    use embassy_futures::select::{select, Either};
    loop {
        let report = match select(reports.receive(), Timer::after_millis(50)).await {
            Either::First(report) => report,
            Either::Second(()) => {
                if let pair @ 1..=u8::MAX = SWITCH_HOST.swap(0, Ordering::AcqRel) {
                    handle_switch_host(pair).await;
                }
                continue;
            }
        };
        if let pair @ 1..=u8::MAX = SWITCH_HOST.swap(0, Ordering::AcqRel) {
            handle_switch_host(pair).await;
        }
        // Route to the selected output target.  `OUTPUT` is 0 (auto), 1 (USB)
        // or `pair + 1` (pair 1 -> 2, pair 2 -> 3).  For an explicit pair, only
        // send to the slot holding that pair's bonded address: never leak
        // keystrokes to the previously active host while a switch is pending.
        let out = OUTPUT.load(Ordering::Acquire);
        let slot = if out <= OUT_USB {
            ACTIVE_HOST.load(Ordering::Acquire)
        } else {
            let pair = out as usize - 2;
            if pair >= HOST_SLOTS {
                NO_HOST
            } else {
                let want = PAIR_ADDR.lock().await[pair];
                match want {
                    Some(want) => {
                        let addrs = HOST_ADDR.lock().await;
                        (0..HOST_SLOTS)
                            .find(|&s| {
                                HOST_LIVE[s].load(Ordering::Acquire) && addrs[s] == Some(want)
                            })
                            .map(|s| s as u8)
                            .unwrap_or(NO_HOST)
                    }
                    None => NO_HOST,
                }
            }
        };
        if slot != NO_HOST && (slot as usize) < HOST_SLOTS {
            HOST_REPORTS[slot as usize].try_send(report).ok();
        }
    }
}

/// Carry out a host-switch request (see [`request_switch_host`]): make the
/// slot of pair `pair` (pair 1 -> slot 0, pair 2 -> slot 1) the active host.
///
/// A `Connection` handle is not `Sync` and so cannot live in a static; the
/// active host is never dropped for a switch; the accept loop advertises while
/// a slot is free and the reports are held until the pair is connected.
async fn handle_switch_host(pair: u8) {
    // Acknowledge which pair was selected: white LED, one blink for pair 1,
    // two for pair 2.
    signal_led(LedEvent::HostSwitch(pair));
    let slot = pair.saturating_sub(1) as usize;
    if slot >= HOST_SLOTS {
        warn!("BLE: pair {} requested, but this half serves {} host slot(s)", pair, HOST_SLOTS);
        return;
    }
    // Pair n is the n-th bonded host (`PAIR_ADDR`), not just "slot n": find
    // which slot currently holds that device, if any.
    let want = PAIR_ADDR.lock().await[slot];
    let mut pair_slot: Option<usize> = None;
    if let Some(want) = want {
        let addrs = HOST_ADDR.lock().await;
        for s in 0..HOST_SLOTS {
            if HOST_LIVE[s].load(Ordering::Acquire) && addrs[s] == Some(want) {
                pair_slot = Some(s);
                break;
            }
        }
    }
    // The requested device is connected: make its slot the active one.
    if let Some(s) = pair_slot {
        SWITCH_TARGET.store(NO_HOST, Ordering::Release);
        SWITCH_SINCE.store(0, Ordering::Release);
        if ACTIVE_HOST.load(Ordering::Acquire) == s as u8 {
            info!("BLE: pair {} (slot {}) is already the active host", pair, s);
        } else {
            ACTIVE_HOST.store(s as u8, Ordering::Release);
            info!("BLE: active host -> slot {} (pair {})", s, pair);
        }
        return;
    }
    // Otherwise mark the switch pending: the current host stays linked (no
    // link is ever dropped for a switch), the accept loop keeps advertising
    // while a slot is free, and flips the active host to this pair as soon as
    // its device connects -- from its stored bond, no re-pairing.  With no
    // bond for the pair yet (`want == None`) the window is open for a brand-new
    // device to pair.  `SWITCH_SINCE` also bounds the window
    // ([`SWITCH_TIMEOUT_MS`]).
    SWITCH_TARGET.store(slot as u8, Ordering::Release);
    SWITCH_SINCE.store(Instant::now().as_millis() as u32, Ordering::Release);
    info!("BLE: pair {} requested; advertising for its device (active host stays linked)", pair);
}

/// Which role an accepted peripheral connection has on this half.
#[derive(Clone, Copy)]
enum ConnRole {
    /// A HID host occupying `HOST_SLOTS` slot `n`.
    Host(usize),
    /// The other half's split link (right half only).
    SplitPeer,
}

/// Persist a bond record (and replace any older record for the same peer).
async fn persist_bond(
    bond: BondInformation,
    pair: u8,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    let key = BondKey::of(&bond.identity);
    let mut data_buffer = [0u8; 256];
    let mut store = storage.lock().await;
    let record = StoredBond::new(bond, pair);
    match store.store_item(&mut data_buffer, &key, &record).await {
        Ok(()) => info!("BLE: bond stored in flash"),
        Err(_) => warn!("BLE: could not store the bond"),
    }
}

/// Everything a host connection needs: GATT requests, HID notifications and (for
/// the other half) streaming our matrix.  Returns when the connection ends.
async fn serve_host(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
    reports: &'static Channel<CriticalSectionRawMutex, Report, 32>,
    slot: usize,
) {
    // Before anything else: put back the subscriptions this peer asked for in an
    // earlier session (see [`StoredBond`] -- Windows does not repeat the CCCD
    // writes on a reconnect, so without this a reboot silently stops the typing).
    restore_cccd(server, conn, storage).await;
    let gatt = gatt_events(server, conn, stack, storage, ConnRole::Host(slot));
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

/// Serve the split peer on the right half: GATT bookkeeping (bond/CCCD), the
/// split characteristic itself, battery and sleep.  No HID reports and no host
/// slot are involved.
async fn serve_split_peer(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    restore_cccd(server, conn, storage).await;
    let gatt = gatt_events(server, conn, stack, storage, ConnRole::SplitPeer);
    let split = split_serve(server, conn);
    let sleep = wait_for_sleep();
    let battery = battery_reports(server, conn);
    use embassy_futures::select::Either4;
    match embassy_futures::select::select4(gatt, split, sleep, battery).await {
        Either4::First(()) => info!("BLE: split gatt task finished"),
        Either4::Second(()) => info!("BLE: split serve finished"),
        Either4::Third(()) => info!("BLE: closing the split link for sleep"),
        Either4::Fourth(()) => info!("BLE: battery task finished"),
    }
}

#[embassy_executor::task]
async fn runner_task(mut runner: Runner<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>) {
    loop {
        if let Err(e) = runner.run().await {
            warn!("BLE: host runner error: {}", defmt::Debug2Format(&e));
            // ControlRunner::run resets the controller and host slots (PATCH #8)
            // when it starts again; give the tasks a moment to unwind first.
            Timer::after_millis(100).await;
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
/// link keeps working fine with the central's original parameters.  One instance
/// per host slot (see `host_conn_task`).
#[embassy_executor::task(pool_size = HOST_SLOTS)]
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
            // Appearance (0x19) with 0x03C1 = HID keyboard.  Without it Windows 11
            // (since ~Sept 2023) filters the device out of the pairing UI, and the
            // pairing that does go through never binds its HID driver.  HOGP asks
            // for it in the advertising data; the GAP service already carries the
            // same value.  `Unknown` because trouble-host has no `Appearance`
            // structure yet.
            AdStructure::Unknown {
                ty: 0x19,
                data: &[0xC1, 0x03],
            },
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
    // Free the host's pair slot too.
    if let Some(slot) = PAIR_ADDR.lock().await.iter_mut().find(|a| **a == Some(addr)) {
        *slot = None;
    }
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
    role: ConnRole,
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
                    let is_split = matches!(role, ConnRole::SplitPeer) || is_split_peer(identity.addr);
                    let pair = if is_split {
                        // The split peer is not a host pair: never consume a
                        // pair slot for it.
                        0
                    } else {
                        // Pair number for this host: existing slot, else -- when
                        // a switch is pending -- the requested pair's slot, else
                        // the first free one.  A full table during a switch
                        // adopts the new device into that slot and drops the old
                        // bond.
                        let pending_target = SWITCH_TARGET.load(Ordering::Acquire);
                        let pending = (SWITCH_SINCE.load(Ordering::Acquire) != 0
                            && pending_target != NO_HOST
                            && (pending_target as usize) < HOST_SLOTS)
                            .then_some(pending_target as usize);
                        let (pair, replaced) = assign_pair_for_bond(identity.addr, pending).await;
                        if let Some(old_addr) = replaced {
                            info!(
                                "BLE: pair {} re-paired to a new device, dropping the old bond",
                                pair
                            );
                            forget_bond(old_addr, stack, storage).await;
                        }
                        pair
                    };
                    if let ConnRole::Host(slot) = role {
                        // A pending switch completes when the requested pair's
                        // device pairs or reconnects: make this connection the
                        // active host.  (Also covers a brand-new device adopted
                        // into the requested pair above.)  The bond's identity is
                        // the peer's real address (a central may have connected
                        // with an RPA): record it for the slot.
                        HOST_ADDR.lock().await[slot] = Some(identity.addr);
                        complete_switch_for(slot, identity.addr).await;
                    }
                    persist_bond(bond, pair, storage).await;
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
                // The identity address is only resolved once the link is
                // encrypted; a central may have connected with an RPA, so
                // record the resolved identity for the slot -- the host-switch
                // lookup matches pair addresses against it.
                if let ConnRole::Host(slot) = role {
                    let identity = conn.raw().peer_identity().addr;
                    HOST_ADDR.lock().await[slot] = Some(identity);
                    complete_switch_for(slot, identity).await;
                }
                // A stored bond re-encrypted on reconnect: trusted link.  Its
                // pair slot was assigned at pairing time and restored from flash
                // at boot, so nothing to do here.
                signal_led(LedEvent::Paired);
                // The identity address is only guaranteed to be resolved once the
                // link is encrypted, so try the CCCD restore again here (the first
                // attempt runs at connect time).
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
                // answers that once, at pairing, and then relies on its own copy
                // for ever, so it has to be stored next to the bond -- see
                // [`StoredBond`].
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
                    GattEvent::Read(e) => info!("BLE: read  handle 0x{:04x}", e.handle()),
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
/// The table lives in RAM (one slot per bonded peer, kept across a disconnect but
/// not across a reboot), while Windows keeps *its* copy per bond and does not
/// repeat the writes on a reconnect.  Restoring it here is what makes the
/// keyboard type after a reflash or a power cycle.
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
            _ => return,
        }
    };
    let Some(cccd) = record.cccd else {
        return;
    };
    match ClientAttTableView::try_from_raw(&cccd.0) {
        Ok(view) => {
            server.set_client_att_table(conn.raw(), &view);
            info!("BLE: restored the host's saved subscriptions");
        }
        // Saved by an image with a different GATT layout: the handles would point
        // at the wrong attributes, so drop it instead of guessing -- the host has
        // to re-pair, which rewrites the CCCDs.
        Err(_) => warn!("BLE: saved subscriptions unreadable, ignoring them"),
    }
}

/// Persist this peer's CCCD table next to its bond (see [`StoredBond`]).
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
    let addr = conn.raw().peer_identity().addr;
    let key = BondKey(addr.to_bytes());
    // A migrated 0xb1 record may still have pair 0 on flash; resolve the pair
    // from the live table so saving a CCCD does not lose the assignment.
    let pair_from_table = {
        let pairs = PAIR_ADDR.lock().await;
        pairs
            .iter()
            .position(|a| *a == Some(addr))
            .map(|i| i as u8 + 1)
            .unwrap_or(0)
    };
    let mut data_buffer = [0u8; 256];
    let mut store = storage.lock().await;
    match store.fetch_item::<StoredBond>(&mut data_buffer, &key).await {
        Ok(Some(mut record)) => {
            let pair = if is_split_peer(addr) {
                0
            } else if record.pair == 0 && pair_from_table != 0 {
                pair_from_table
            } else {
                record.pair
            };
            let cccd_changed = record.cccd.as_ref().map(|c| c.0.as_slice()) != Some(blob.as_slice());
            // BlueZ rewrites the CCCDs on every connect, so only touch the flash
            // when something actually changed.
            if !cccd_changed && record.pair == pair {
                return;
            }
            record.pair = pair;
            record.cccd = Some(StoredCccd(blob));
            match store.store_item(&mut data_buffer, &key, &record).await {
                Ok(()) => info!("BLE: saved the host's subscriptions to flash"),
                Err(_) => warn!("BLE: could not save the host's subscriptions"),
            }
        }
        // An unpaired (plaintext) link: nothing to attach this to.
        _ => debug!("BLE: no stored bond for this peer, subscriptions not saved"),
    }
}

/// Notify the connected central of every report the keyboard produces.
async fn notify_reports(
    server: &Server<'_>,
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    reports: &'static Channel<CriticalSectionRawMutex, Report, 32>,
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
    // every change of it: `true` means the host wrote 0x0001 to the CCCD of the
    // keyboard report.
    let mut subscribed = server.hid.input_keyboard.should_notify(conn);
    info!("BLE: host subscribed to the keyboard report: {}", subscribed);

    loop {
        // Poll the CCCD as well as the reports: a host that subscribes *after*
        // connecting (Windows takes a while to bind `kbdhid`) has to show up in
        // the log before the first key press, not after it.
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
                    // Do not tear the connection down on a transient notify
                    // failure (e.g. the link is not encrypted yet right after a
                    // reconnect): the GATT task owns the disconnect.  A forced
                    // disconnect here leaves the host runner in a bad state.
                    Timer::after_millis(50).await;
                    continue;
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
                    Timer::after_millis(50).await;
                    continue;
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
                    Timer::after_millis(50).await;
                    continue;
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
                    split_client(stack, &conn, storage).await;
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

/// Consume the central connection's events: persist the split bond (pair 0 --
/// it is not a host pair) and clean it up if pairing fails or the peer drops it.
/// Without this consumer the event channel fills up and the bond is never saved
/// on the main half, so every reboot loses it while the right half still has it.
async fn split_events(
    conn: &Connection<'_, DefaultPacketPool>,
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
) {
    let peer = conn.peer_identity().addr;
    let mut stale_bond: Option<Identity> = None;
    loop {
        match conn.next().await {
            ConnectionEvent::Disconnected { reason } => {
                let status = reason.into_inner();
                if let Some(identity) = stale_bond.take() {
                    forget_bond(identity.addr, stack, storage).await;
                }
                if status == 0x3d {
                    warn!("BLE: split MIC failure, dropping the peer bond");
                    forget_bond(peer, stack, storage).await;
                }
                return;
            }
            ConnectionEvent::PairingComplete { security_level, bond } => {
                info!(
                    "BLE: split pairing complete, security {}, bond {}",
                    security_level.encrypted(),
                    bond.is_some()
                );
                if let Some(bond) = bond {
                    let identity = bond.identity;
                    persist_bond(bond, 0, storage).await;
                    if stale_bond == Some(identity) {
                        stale_bond = None;
                    }
                }
            }
            ConnectionEvent::PairingFailed(err) => {
                warn!("BLE: split pairing failed: {}", defmt::Debug2Format(&err));
                if let Some(identity) = stale_bond.take() {
                    forget_bond(identity.addr, stack, storage).await;
                }
            }
            ConnectionEvent::BondLost => {
                stale_bond = Some(conn.peer_identity());
                warn!("BLE: split peer dropped its bond, re-pairing");
            }
            _ => {}
        }
    }
}

/// Subscribe to the peer's split characteristic and pump its key state into
/// `PEER_KEYS` until the link goes away.
async fn split_client(
    stack: &'static Stack<'static, sdc::SoftdeviceController<'static>, DefaultPacketPool>,
    conn: &Connection<'_, DefaultPacketPool>,
    storage: &'static Mutex<CriticalSectionRawMutex, BondStorage<'static>>,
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

    use embassy_futures::select::Either4;
    let events = split_events(conn, stack, storage);
    match embassy_futures::select::select4(client.task(), pump, events, wait_for_sleep()).await {
        Either4::First(_) => info!("BLE: split client task ended"),
        Either4::Second(()) => {}
        Either4::Third(()) => info!("BLE: split connection ended"),
        // Sleeping: the caller disconnects the peer link.
        Either4::Fourth(()) => info!("BLE: closing the split link for sleep"),
    }
    SPLIT_UP.store(false, Ordering::Release);
    PEER_KEYS.store(0, Ordering::Release);
}
