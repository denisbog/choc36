#set page(
  paper: "a4",
  margin: (x: 2.1cm, top: 1.9cm, bottom: 1.9cm),
  numbering: "1",
  header: align(right)[#text(size: 8pt, fill: luma(130))[choc36 firmware — architecture]],
)
#set text(font: ("DejaVu Sans",), size: 9.5pt, lang: "en")
#set par(justify: true, leading: 0.62em, spacing: 1.1em)
#set heading(numbering: "1.1")
#show raw.where(block: true): set text(size: 7.6pt)
#show raw.where(block: true): it => block(
  width: 100%,
  inset: 7pt,
  radius: 3pt,
  stroke: 0.4pt + luma(205),
  fill: luma(249),
  it,
)
#set table(stroke: 0.4pt + luma(190), inset: (x: 5pt, y: 3.5pt), fill: (x, y) => if y == 0 { luma(240) })
#show table.cell.where(y: 0): set text(weight: "bold", size: 8.8pt)
#show table: set text(size: 8.8pt)
// Tables are reference material: no justification, or a narrow cell turns into
// one word per line.
#show table: set par(justify: false)
#show figure.caption: set text(size: 8.5pt, style: "italic", fill: luma(90))

#align(center)[
  #v(0.6em)
  #text(size: 21pt, weight: "bold")[choc36 firmware]
  #v(0.15em)
  #text(size: 12.5pt)[architecture of the two-half wireless keyboard]
  #v(0.7em)
  #text(size: 9pt, fill: luma(110))[
    `miryoku-core` · `embassy` · `nrf-sdc`/MPSL · `trouble-host`\
    one image for both halves · nRF52840 (Seeed XIAO form factor)
  ]
  #v(1em)
]

#outline(depth: 2, indent: 1.1em)

#pagebreak()

= Scope and hardware

The firmware turns one small PCB into *one half of a 3×5+3 split keyboard*. Two
halves run the same source; `--features right` selects the other hand's tables
and the other USB/BLE identity. There is no wired connection between the halves
and no host software: each half is a USB HID device *and* a BLE HID peripheral,
and the left half additionally holds a private BLE link to the right one so that
Miryoku's cross-hand layers work as one keyboard.

#table(
  columns: (auto, 1fr),
  [MCU], [nRF52840 module, MBR + S140 SoftDevice + UF2 bootloader below `0x27000`],
  [Matrix], [4 rows × 5 columns, `COL2ROW` diodes: one column driven high per scan, rows are pulled-down inputs. Row 3 has no keys in columns 0–1],
  [Scan rate], [`SCAN_PERIOD_MS` = 1 ms, every key debounced over `DEBOUNCE_SCANS` = 5 scans],
  [Status], [one RGB LED on `PWM0` (`P0.26` red, `P0.30` green, `P0.06` blue, 8 % duty) — the only output the board has],
  [Power], [Li-ion cell with the module's own charger, no `~CHRG` line to the MCU; SAADC on a 1 M/510 k divider],
  [USB], [composite: HID (interface 0) + CDC-ACM (log, and the DFU control channel)],
  [BLE], [HID over GATT peripheral, `choc36 left` / `choc36 right`, fixed random address per half],
)

= Workspace layout

#table(
  columns: (auto, 1fr),
  [crate], [role],
  [`core/` (`miryoku-core`)], [`no_std`, dependency-free: layers, actions, tap/hold state machine, HID report assembly, the generated Miryoku tables. Host-testable, so all layout behaviour is tested off-target],
  [`fw/` (`choc36-fw`)], [the target binary: `embassy` executor, matrix scan, USB, BLE, LED, power, battery. Every hardware module is a plain module — there is no HAL layer to speak of],
  [`vendor/trouble-host`], [`trouble-host` 0.8.0 with one addition: a settable security-manager RNG seed (`PATCHES.md`)],
  [`tools/`], [`flash.sh` (USB DFU without a button), `uf2.py`, `gen_tables.py`, host-side probes (`ble_check.py`, `attprobe.py`)],
)

Dependency direction is one-way: `fw` depends on `core`, never the reverse, so
`cd core && cargo test` exercises the whole keymap/engine on the host.

= Boot chain and self-recovery

#grid(
  columns: (1fr, auto, 1fr, auto, 1fr),
  align: horizon,
  gutter: 6pt,
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*UF2 bootloader*] #v(2pt)
    #text(size: 8pt)[MBR + S140 below `0x27000`; validates the app against its own record, then jumps in *without* setting `SCB.VTOR`]
  ]],
  [#align(center)[#text(size: 13pt)[→]]],
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*`main()`*] #v(2pt)
    #text(size: 8pt)[`clear_stale_power_events()`, bounded 32 MHz crystal start, `embassy_nrf::init`, LED self-test R/G/B]
  ]],
  [#align(center)[#text(size: 13pt)[→]]],
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*five joined futures*] #v(2pt)
    #text(size: 8pt)[USB, report writer, scan loop, BLE, aux (battery + log + DFU watcher)]
  ]],
)

Three things in that chain are load-bearing and easy to break:

- `cortex-m-rt` must be built with *`set-vtor`* (`fw/Cargo.toml`). Without it
  every interrupt is fetched from the bootloader's vector table at address 0 and
  the board never enumerates.
- The image is linked at *`0x27000`* (`memory.x`); anything else overwrites the
  SoftDevice.
- The bootloader can hand over with `POWER`'s USB VBUS interrupts enabled, which
  livelocks the shared `CLOCK_POWER` interrupt before `embassy`'s USBD driver
  starts. `clear_stale_power_events()` disables and clears them first.

Self-recovery is deliberate: a panic, a hard fault, or (in the USB-only build)
10 s without the host configuring the device writes `GPREGRET = 0x57` and resets
into the bootloader, so a broken image can always be replaced over USB.

= The runtime

One `embassy` executor. Five futures are joined in the main task; anything with
hard real-time work is *spawned* instead, so the 1 kHz matrix scan and the USB
futures cannot delay it.

#block(breakable: false)[
  #table(
    columns: (auto, auto, 1fr),
    [task], [kind], [responsibility],
    [`usb_fut`], [joined], [`usb.run()` — the composite device: HID class, CDC-ACM endpoints],
    [`writer_fut`], [joined], [drains `REPORTS` into the USB HID writer and *drops* on a stalled host: scanning never blocks on USB],
    [`keyboard_fut`], [joined], [the scan loop: matrix → engine → `REPORTS`/`BLE_REPORTS`, LED, sleep bookkeeping],
    [`ble_fut`], [joined], [`ble::run`: advertise, accept one host, serve GATT until the link ends],
    [`aux_fut`], [joined], [`battery::Monitor::run` + `usb_log::run` + `usb_dfu::watch` (joined, not spawned — none may block)],
    [`runner_task`], [spawned], [`trouble-host` runner: drives the host stack and all its state machines],
    [`mpsl_task`], [spawned], [`mpsl.run()` — MPSL's clock/radio scheduler],
    [`conn_params_task`], [spawned], [asks the central for a 15–30 ms connection interval after connect],
    [`split_central_task`], [spawned], [left half only: find the peer, encrypt, subscribe to its matrix, keep `PEER_KEYS` fresh],
  )
]

In BLE builds USBD is moved to the *lowest* interrupt priority (`0xE0`) so its
handler cannot delay MPSL's `RADIO`/`TIMER0`/`RTC0` handlers; everything
Bluetooth owns stays at P0.

= Scan loop → engine → reports

#grid(
  columns: (1fr, auto, 1fr, auto, 1fr),
  align: horizon,
  gutter: 6pt,
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*matrix*] #v(2pt)
    #text(size: 8pt)[drive column $c$ high, read 4 rows, debounce 5 scans, compare with `stable`; every change becomes `engine.key(now, SIDE, r, c, pressed)`]
  ]],
  [#align(center)[#text(size: 13pt)[→]]],
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*engine* (`core`)] #v(2pt)
    #text(size: 8pt)[layer stack, tap/hold decisions, deferred queue, peer hand folded in as the other `Side`; produces HID reports]
  ]],
  [#align(center)[#text(size: 13pt)[→]]],
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*output*] #v(2pt)
    #text(size: 8pt)[`REPORTS` → USB HID writer, `BLE_REPORTS` → GATT notifications; a muted half drops them]
  ]],
)

The routing decision is three lines and worth reading once, because "the cable
does not type" is *by design* when a central is connected:

```rust
while let Some(report) = engine.next_report() {
    if muted {
        continue;
    }
    // Never block the scan loop on either link.
    #[cfg(feature = "ble")]
    if ble_up {
        BLE_REPORTS.try_send(report).ok();
    }
    if usb && !ble_up {
        REPORTS.try_send(report).ok();
    }
}
```

`usb` is `CONFIGURED && vbus_present()`: the firmware lies to the USB driver
(`SoftwareVbusDetect`), so `CONFIGURED` survives a pulled cable and
`POWER.USBREGSTATUS.VBUSDETECT` is polled for the truth. `muted` is set on the
half whose split characteristic is subscribed — that half must not emit HID
reports, the other half types for both.

= The engine (`miryoku-core`)

The engine is a small, deterministic state machine with no I/O, no time source
of its own (the caller passes `now_ms`) and no allocation. Its inputs are key
events tagged with a `Side`; its output is a stream of HID reports.

- *Layers.* A stack of layers; a thumb on one hand activates a layer for the
  other hand, which is Miryoku's own design. `core/src/tables.rs` is generated
  from upstream's `MIRYOKU_ALTERNATIVES_*` macros by `tools/gen_tables.py`.
- *Tap/hold.* A hold becomes active on the next key press or after
- *Tap/hold.* A dual-function key (a home-row mod, a thumb layer-tap) reports
  nothing when it goes down: it is resolved by the tapping term, by another key,
  or — by default — by the release order. @hold walks one such press through the
  state machine, @resolve tabulates the three ways it ends.
- *Two hands, one engine.* In split mode the peer's 18-bit matrix is replayed
  into the same engine as the other `Side`, so a right thumb changes the left
  hand's layer. When the link goes down `engine.release_hand(peer)` drops exactly
  what the missing half was holding.

```rust
// one call per debounced key change; the side is the hand, not the role
engine.key(now_ms, Side::Left, row, col, pressed);
```

= A physical key press, step by step <press>

This is the one path worth knowing in full, because everything else (layers,
tap/hold, split, reports) hangs off it: five pins drive columns, four pins read
rows, and a single call per *change* feeds the engine.

== Scanning the matrix <scan>

The diodes are `COL2ROW` — anode on the column side, cathode on the row — so a
pressed key pulls *its row up* while *its column* is driven high. The firmware
therefore drives one column at a time and reads all four rows:

```rust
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
```

Columns are plain outputs (`P0.02`, `P0.03`, `P0.28`, `P0.29`, `P0.04`), rows are
inputs with `Pull::Down` (`P1.12`–`P1.15`). `scan()` is called once per
`SCAN_PERIOD_MS` = 1 ms from the scan loop, so a full 4×5 matrix read costs five
drive-settle-read sequences per millisecond. If no key ever registers, the
diodes are populated the other way round — that is a hardware fault, not a
firmware one (see `README.md` § Hardware).

== Debounce, and the one call that matters <debounce>

Raw scan results are not events: each key keeps a counter of *consecutive scans
in which it disagrees with the debounced state*, and only when that counter
reaches `DEBOUNCE_SCANS` = 5 does `stable` flip and an event come out. Bounce is
then ~5 ms, well inside human perception, and a key that chatters during that
window simply never produces an event.

```rust
if raw[r][c] == stable[r][c] {
    count[r][c] = 0;
    continue;
}
count[r][c] += 1;
if count[r][c] >= DEBOUNCE_SCANS {
    count[r][c] = 0;
    stable[r][c] = raw[r][c];
    if raw[r][c] {
        debug!("key r{}c{} layer {:?} -> {:?}", r, c, …);   // compiled out by default
    }
    engine.key(now_ms, SIDE, r, c, raw[r][c]);
    last_key_ms = now_ms;
}
```

Three details in that block are load-bearing:

- the event carries *this* half (`SIDE`) and a `now_ms` the engine never
  invents — the same call is made for the peer's matrix, with the other `Side`,
  which is what makes a thumb on one hand change the other hand's layer;
- `last_key_ms` restarts the idle timer, so typing defers both sleep stages;
- the `debug!` line prints what the current layer stack thinks the key does —
  the only way to tell a misplaced combo from a firmware bug.

= When the pressed key is a hold <hold>

A dual-function key — a home-row mod (`Action::Mt`) or a thumb layer-tap
(`Action::Lt`) — does  *not* report anything when it goes down. It becomes
`Pending`, and the engine stays undecided until something resolves it:

```rust
enum KeyState {
    Idle,
    Active(Action),                                  // a plain key being held
    Pending { tap: Action, hold: Hold, started: u32 }, // dual-function, undecided
    Held(Hold),                                      // resolved to its hold
}

enum Hold {
    Mod(u8),        // home-row mod:  Ctrl/Alt/GUI/Shift bitmask
    Layer(Layer),   // thumb: Nav/Mouse/Media/Num/Sym/Fun/Button
}
```

```rust
Action::Mt { mods, usage } => {
    self.keys[idx] = KeyState::Pending {
        tap: Action::Key { mods: 0, usage },
        hold: Hold::Mod(mods),
        started: now_ms,
    };
}
Action::Lt { layer, usage } => {
    self.keys[idx] = KeyState::Pending {
        tap: Action::Key { mods: 0, usage },
        hold: Hold::Layer(layer),
        started: now_ms,
    };
}
```

== The three ways a pending key is resolved <resolve>

#table(
  columns: (auto, 1fr, 1fr),
  [trigger], [mod-tap (`Home` mods)], [layer-tap (thumb)],
  [held for `TAPPING_TERM_MS` = 200 ms (`Engine::tick`, every scan)],
  [the modifier bit `m` is added to `hold_mods`, and a keyboard report goes out],
  [becomes the layer: `push_layer(l)`, so the *next* key is looked up on it],
  [another key goes down (`press_now`)],
  [only with `chordal-hold` / `hold-on-other-key-press`; with the default mode the interrupting press is queued instead (below)],
  [always — the layer has to be up before the next key is looked up, or "hold Nav, tap H" would type `H` instead of `Left`],
  [released while still pending (`release_now`)],
  [the tap key is emitted (mod-taps never emit their tap once resolved to a hold)],
  [the tap key is emitted, then the layer is dropped],
)

```rust
/// Turn a pending dual-function key into its hold function.
fn resolve_hold(&mut self, idx: usize) {
    let KeyState::Pending { hold, .. } = self.keys[idx] else { return };
    self.keys[idx] = KeyState::Held(hold);
    match hold {
        Hold::Mod(m) => { self.hold_mods |= m; self.emit_keyboard(); }
        Hold::Layer(l) => self.push_layer(l),
    }
}
```

Both flavours are released symmetrically: `hold_mods &= !m` and a report, or
`pop_layer(l)` — which removes the layer *by position*, so pressing the same
thumb layer twice (or two different layer keys) stacks and unwinds correctly and
can never pop the base layer.

== Deciding on the release order (the default) <release>

With `hold-trigger-on-release` — on by default — the interrupting press decides
nothing either. The key is held back in a small queue and the decision moves to
the release order:

```rust
fn press(&mut self, now_ms: u32, idx: usize) {
    let hold_back = HOLD_TRIGGER_ON_RELEASE && (self.undecided() || self.ndeferred > 0);
    if !(hold_back && self.defer(idx, true)) {
        self.press_now(now_ms, idx);     // queue full: order degrades, key never lost
    }
}
```

A queued event stores only the key's identity (slot, plus whether it already
came back up) — its *action* is looked up when it is finally dispatched, so a
layer that comes up in the meantime still applies. The queue is `DEFERRED` = 8
deep; if it fills, the key is dispatched immediately instead.

#grid(
  columns: (1fr, 1fr),
  gutter: 8pt,
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*a roll types both*] #v(2pt)
    #text(size: 8pt)[thumb down → letter down → *thumb up* → letter up. Every queued key came back up while the dual-function key was still down, so `consider_hold()` resolves it to the *hold* — QMK's `PERMISSIVE_HOLD`. The queued key then types with the hold in place: `Spc`, then `m`.]
  ]],
  [#block(fill: luma(246), stroke: 0.4pt + luma(200), radius: 4pt, inset: 7pt)[
    #align(center)[*a nested tap chords*] #v(2pt)
    #text(size: 8pt)[thumb down → letter down → *letter up* → thumb up. The letter was released before the thumb, so it was already dispatched (it became a new pending key and blocks the queue behind it); the thumb's own release emits its tap. A chord, not two characters.]
  ]],
)

Why the decision is made there and not on the press: a fast roll over a
home-row key is far more often a letter than a chord, and the press alone cannot
tell. Delaying the interrupting key costs up to `TAPPING_TERM_MS` of lag on it —
that is what `CHORDAL_HOLD=1` buys back for the common case, because it resolves
on the press as soon as the second key is on the *other hand* (`split(idx).1`),
whereas a same-hand roll keeps its letter. `HOLD_TRIGGER_ON_RELEASE=0` builds
the press-time behaviour instead.

#table(
  columns: (auto, auto, 1fr),
  [mode], [resolves on], [cost],
  [default (`hold-trigger-on-release`)], [the release order], [up to 200 ms of lag on a key pressed during an undecided thumb/mod; both characters survive a roll],
  [`CHORDAL_HOLD=1`], [the other press, if the chord is cross-hand], [chords are immediate; same-hand rolls keep their letter],
  [`HOLD_ON_OTHER_KEY_PRESS=1`], [any other press], [chords everywhere; a rolled-over home-row key loses its tap letter],
)

One asymmetry is deliberate: with a *layer* hold there is nothing to decide on
release, because the layer must be in effect before the next key is looked up.
`press_now` resolves every pending layer hold before it looks the new key up,
and with `hold-trigger-on-release` the interrupting press is queued so that no
pending layer hold survives to that point in the first place. A layer hold that
is tapped is fine (`Lt` emits its tap on release), but a *hold* never waits for
a release decision.

Finally, a hold that belongs to a half that disappears is released without
emitting anything: `release_hand(side)` clears that half's slots, releases its
mods/layers and drops its queued events, because a vanished half can never
replay them.
= Bluetooth

BLE builds add three layers: the *SoftDevice Controller* (with MPSL) for the
link layer, *`trouble-host`* for GAP/GATT/SMP, and the firmware's own service
definitions and tasks.

== Controller and host

#table(
  columns: (auto, auto, 1fr),
  [setting], [value], [why],
  [roles], [`adv` + `peripheral` ×2 + `scan` + `central` ×1],
  [a host link *and* the split link, plus advertising],
  [SDC memory], [`sdc::Mem<16384>`], [two peripheral connections, a central role and an advertising set; a smaller buffer fails to boot silently],
  [L2CAP], [MTU 251, TXQ 4, RXQ 4], [a report fits one connection event; queues are one deeper than the two links need],
  [host resources], [`CONNECTIONS_MAX` 2, `L2CAP_CHANNELS_MAX` 4], [host link + split link],
  [address], [fixed random per half, `address_of(side)`], [a host caches the GATT database per address — changing the table means bumping it],
)

MPSL takes `RTC0`, `TIMER0`, `TEMP`, `RADIO`, `POWER_CLOCK`, `SWI0_EGU0`, PPI
channels and `RNG`; the matrix, USB and `embassy-time`'s RTC1 are untouched.
The security manager's CSPRNG is seeded from the controller's `LeRand` — the
library default is a constant seed, which would make pairing keys predictable.

== GATT

#table(
  columns: (auto, auto, 1fr),
  [service], [characteristic], [notes],
  [`0x1812` HID], [HID information `0x2a4a`], [`bcdHID` 1.11 (little endian on air), country 0, flags: normally connectable],
  [], [report map `0x2a4b`], [same descriptor as USB: report IDs 1 keyboard, 2 mouse, 3 consumer],
  [], [input reports `0x2a4d`], [keyboard / mouse / consumer, *`read` + `notify`*, `permissions(encrypted)`; Windows' HOGP reads a report value while it sets the collection up, and a notify-only report makes it silently never subscribe],
  [], [output report `0x2a4d`], [one byte of lock LEDs, write-only; the value is only logged],
  [], [control point / protocol mode], [writes accepted, report protocol only],
  [`0x180F` battery], [`0x2a19` + vendor `0xff21`], [percentage and raw millivolts from the 30 s sample, `read`+`notify`],
  [`0xff10` split], [`0xff11` matrix], [18-bit matrix state, `notify`, `permissions(encrypted)`; a subscriber mutes this half],
)

Two durability rules shape the service. Windows writes each CCCD *once*, at
pairing, and keeps its own copy for ever — so the client attribute table is
stored *with the bond* and re-applied on connect. And a host caches the whole
GATT database per device address, so any change to the attribute table needs the
device removed on the host side.

== Bonds

Bonds live in flash, in a `sequential-storage` map over two 4 KB pages at
`0xE0000..0xE2000` (just below the bootloader), keyed by the peer's 7-byte
identity address. So a paired host reconnects and re-encrypts after a power
cycle *and* after a UF2 update, and one half can be bonded to a host, a phone
and its peer half at the same time.

```rust
/// Two 4 KB pages, one entry per peer identity address, CCCD table included.
const BOND_FLASH: core::ops::Range<u32> = 0xE0000..0xE2000;

struct StoredBond {
    version: u8,          // layout marker: postcard is not self-describing
    bond: BondInformation,
    cccd: Option<StoredCccd>,   // what the host subscribed to, per handle
}
```

A record whose marker does not match is dropped and the store is rewritten
(`restore_bonds`) instead of leaving the half permanently "paired but mute"; the
cost is one re-pairing. `BondLost` deletes a bond only when the attempt ends
without a new one, so a successful re-pair is never raced by the delete.

== The split link

The left half is the split *central*: it scans with an accept list for the
right half's fixed address, connects, encrypts (Just Works, bonded), subscribes
to `0xff11` and feeds `PEER_KEYS` into the engine. The right half serves and is
muted while subscribed. Both halves can be a HID peripheral at the same time —
they are different roles, not a mode.

Failure is a normal state, not an error: with no peer the half keeps its own
keys (letters, mods, the Button layer, `BOOT`), releases what the peer held, and
logs `split link down: this half keeps only its own keys`. The scan retries every
3 s with an 8 s window, and abandoned entirely while the half sleeps.

= USB

A composite device built with `embassy-usb`: HID on interface 0, CDC-ACM for the
`defmt` log on interfaces 1–2. Details that took hardware time:

- *per-board serial number* — `choc36-left-<16 hex>` from `FICR.DEVICEID`.
  Windows keys a device on VID/PID/serial, so two halves sharing `"0001"` became
  one device flapping between ports.
- *`SET_REPORT` is answered* — the report descriptor declares a one-byte LED
  *output* report, and the interface has no interrupt OUT endpoint, so a host
  writes it as a control request. Without a `RequestHandler` that request is
  stalled; now it is accepted and logged (no LEDs are fitted).
- *the CDC port is also a control channel*: `printf DFU` puts the half into the
  UF2 bootloader, `printf RESET` cold-starts the application, and a 1200-baud
  touch does the first. `tools/flash.sh` uses exactly this — no button press.
- the boot request is only acted on by the half that received it (`take_boot()
  -> Option<Side>`), and only with a host present; on battery it becomes a plain
  `sys_reset()` instead of parking in a bootloader nobody is talking to.

= Power

== Battery gauge and cut-off

The cell is sampled every 30 s (2 s for the first three readings) through the
SAADC on the module divider; the divider pin is held low for the MCU's lifetime
so it costs ~2.3 µA. Readings outside 2.0–4.6 V are ignored — the keyboard never
shuts down because of a bogus measurement.

#table(
  columns: (auto, auto, 1fr),
  [threshold], [value], [action],
  [`WARN_MV`], [3600 mV], [yellow blink every 5 s, keeps typing],
  [`CUTOFF_MV`], [3450 mV, 3 readings in a row], [red triple blink, then System OFF (~1.5 µA) before the cell is damaged],
  [`RECOVER_MV`], [3700 mV], [clears a low reading; the charge rail jumps above it the moment a cable goes in],
)

The cut-off is skipped above `RECOVER_MV`, i.e. never while charging, and a key
press is the wake-up: `power::arm_key_wakeup` re-arms the matrix as pulled-up
columns with `SENSE=LOW` and rows driven low, because `DETECT` is *level
triggered and latched* — arming it while a key is already down spends it.

== Two-stage idle sleep

#table(
  columns: (auto, 1.1fr, 1.5fr, 0.95fr),
  [stage], [when], [what stops], [wake],
  [light], [2 min without a key change on either half, never while VBUS is present], [matrix scan, LED, advertising when unlinked, split retry; RAM, links and USB stay], [GPIOTE *PORT* event — the key press is typed],
  [deep], [10 more minutes], [everything: links closed, advertising dropped, radio and MPSL shut down, System OFF], [a full boot; the waking press is swallowed],
)

The order in deep sleep is not negotiable: `sdc_disable()` then `mpsl_uninit()`
*before* `SYSTEMOFF`, otherwise the nRF sometimes does not wake on `DETECT` at
all (write-up with Nordic's references: `docs/system-off-wake.md`). The reason
why it is asked of the live links is that a running controller keeps `RADIO`,
`TIMER0`, `RTC0` and the clock request alive, and which of them is mid-flight
when the core stops decides whether the board comes back.

= Status LED

Colour is the meaning, rhythm is the urgency — readable across a desk without
telling red from green.

#table(
  columns: (auto, 1fr),
  [pattern], [meaning],
  [R → G → B once], [self test at boot: every die and pin works],
  [steady red / yellow / green], [charge level while VBUS is present (< 3700 / < 4050 / above mV)],
  [blue, slow blink], [advertising, no central connected (stops after 30 s)],
  [cyan, fast double], [link up, not yet secured],
  [green, two pulses], [paired / re-encrypted],
  [blue, one flash], [link lost],
  [red, double blink], [fault: pairing failed, or the bond store could not be read],
  [yellow, flash every 5 s], [cell low],
  [red, three fast], [cell at the cut-off, then System OFF],
  [white, fading / long pulse], [entering light sleep / System OFF],
  [dark], [nothing to show: no host, no central, advertising over — or asleep],
)

= Flash and RAM map

```text
flash
  0x00000 ┌─────────────────────────────────────────┐
          │ MBR + S140 SoftDevice + UF2 bootloader  │
  0x27000 ├─────────────────────────────────────────┤  ← application entry
          │ choc36-fw  (~330 KB payload: app + BLE) │
          │   .text .rodata .data .bss              │
  0xDF000 ├─────────────────────────────────────────┤
          │ bootloader settings page                │
  0xE0000 ├─────────────────────────────────────────┤  ← bonds (2 × 4 KB)
          │ sequential-storage bond map             │
  0xE2000 └─────────────────────────────────────────┘

ram      0x20000000  256 KB, no reservation by the bootloader
         GPREGRET  0x57 = "enter UF2 bootloader"
         GPREGRET2 wake reason: key from deep sleep / battery cut-off
```

= Build matrix

#table(
  columns: (auto, auto, 1fr),
  [knob], [default], [effect],
  [`usb-log`], [*on*], [`defmt` frames over the CDC-ACM port (`defmt-print … serial --path /dev/ttyACMx`); `rtt-log` is the mutually exclusive alternative],
  [`hold-trigger-on-release`], [*on*], [tap/hold decided on release: a quick roll keeps both characters, in order],
  [`chordal-hold`], [off], [a home-row mod chords only with a key on the other half],
  [`hold-on-other-key-press`], [off], [any key resolves a mod-tap (blunter, costs the tap letter)],
  [`ble`], [off], [BLE HID peripheral + split link],
  [`right`], [off], [build the right half: other tables, other USB/BLE identity],
  [`fast-sleep`], [off], [test-only: 15 s / 45 s instead of 2 min / 12 min],
  [`sleep-on-usb`], [off], [test-only: sleep even with the cable in],
)

`build.sh` is the supported entry point and maps environment variables to those
features (`CHORDAL_HOLD=1`, `HOLD_ON_OTHER_KEY_PRESS=1`,
`HOLD_TRIGGER_ON_RELEASE=0`, `FEATURES=…`); it builds with an explicit
`--no-default-features --features …` list so a default can also be *subtracted*.

= File map

#table(
  columns: (auto, 1fr),
  [file], [what lives there],
  [`fw/src/main.rs`], [boot, clock, USB descriptors and HID, the scan loop, routing, LED decisions, sleep bookkeeping],
  [`fw/src/ble.rs`], [controller setup, GATT services, advertising, bonds/CCCD store, split central and serve],
  [`fw/src/power.rs`], [light sleep, deep sleep, wake-up arming, wake reasons],
  [`fw/src/battery.rs`], [SAADC sampling, state machine, cut-off, BLE battery service data],
  [`fw/src/led.rs`], [`PWM0` RGB driver and the pattern language (colour × rhythm)],
  [`fw/src/usb_dfu.rs`], [the `DFU`/`RESET` control channel and the unconfigured-USB watchdog],
  [`fw/src/usb_log.rs`], [`defmt` global logger: frame queue + CDC drain, never blocks],
  [`fw/memory.x`], [linker layout (`0x27000`, 256 KB RAM)],
  [`core/src/engine.rs`], [layers, tap/hold state machine, deferred queue, report assembly],
  [`core/src/keymap.rs`], [actions per layer and per hand],
  [`core/src/tables.rs`], [generated Miryoku tables (`tools/gen_tables.py`)],
  [`core/src/report.rs`], [the HID report descriptor shared by USB and BLE],
)

= Load-bearing constraints

Short list of things that look incidental but are not:

- `set-vtor` on `cortex-m-rt`, and an image linked at `0x27000`.
- `clear_stale_power_events()` before the USB driver, or a UF2 update can leave
  the board dark until a debugger reset.
- USBD at the lowest interrupt priority in BLE builds; MPSL owns `RADIO`,
  `TIMER0`, `RTC0` at P0.
- The radio and MPSL must be down before `SYSTEMOFF`, and every link closed
  first — otherwise the board sometimes does not wake.
- `DETECT` is a latch: arm the wake-up and *then* re-read the matrix; a key held
  at power-down time keeps the half awake instead of spending the wake-up.
- HID report characteristics are `read` + `notify` and the advertisement carries
  `Appearance` (`0x19`, `0x03c1`); Windows fails silently without either.
- The client attribute table (CCCDs) belongs with the bond, because Windows
  writes it once and never again.
- A host caches the GATT database per device address: changing the attribute
  table means bumping the address generation in `address_of(side)` and reflashing
  both halves, or the host keeps talking to stale handles.
