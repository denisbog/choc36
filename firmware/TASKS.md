# BLE bring-up — task state and next steps

Living hand-off note.  Update it when something moves.  Last update: ~~BLE HID
is blocked~~ — **pairing + encryption are implemented and the keyboard works
wirelessly**, on Windows too.  The old ATT `0x0e` was never a broken attribute
server: BlueZ refuses to read or subscribe on an unencrypted HID link, drops the
connection with HCI `0x05` (authentication failure) and reports the aborted
operation as ATT `0x0e`.  Also added since: reset into the bootloader over USB,
defmt logging over a USB serial interface (no probe needed), bond storage in
flash, and the two Windows requirements found by bisecting on a Windows 11 box
(report characteristics need `read`, the advertisement needs `Appearance` -- see
[`docs/windows-hid.md`](docs/windows-hid.md)).

## Where we are

| piece | state | evidence / notes |
|---|---|---|
| USB HID keyboard + mouse (both halves) | **works** | `1209:0001 choc36 keyboard (left/right)`, `event-kbd` + `event-mouse` nodes, `set-vtor` fix (`9b9a762`) |
| Miryoku engine, faithful two-hand mapping | **works** | 18 host tests (`cd core && cargo test`); the single local `Mode::Solo` mapping was removed -- the keymap is upstream Miryoku (thumb on one hand layers the *other* hand), and `examples/split_map.rs` prints it |
| DFU / UF2 updates | **works** | flashed left (USB), left (BLE), right via `XIAO-SENSE` drive; `GPREGRET=0x57` entry verified |
| BLE stack up (MPSL + SDC + trouble-host) | **works** | scans as `choc36 left` `[FF:E4:05:08:8F:FF]` |
| GATT HID service discovered by the host | **works** | BlueZ: `Connected: yes`, `UUID 00001812`, `ServicesResolved` |
| BLE link stability | **works on hardware** | stayed connected 40+ s after `ServicesResolved`; reconnects cleanly; connection parameters accepted.  Old image dropped with `LE.Disconnected … Connection timeout` |
| Pairing / encryption (Just Works) | **works on hardware** | `bluetoothctl pair` → `Pairing successful`, `Paired: yes`, firmware log `BLE: pairing complete, security true, bond true` + `BLE: link encrypted` |
| HID reports over BLE | **works on hardware** (verify with `/proc/bus/input/devices`: `choc36 left Keyboard` → `event27`; `by-id` is empty for BLE/uhid devices) | after pairing the reads and CCCD writes arrive (`read 0x0009`, `write 0x0012`, `write 0x0016`) and the kernel creates `choc36 right Keyboard` + `… Mouse` (HOGP/uhid, event29/event30) |
| Bonds in flash | **works on hardware** | `0xE0000..0xE2000` via `sequential-storage`; after a UF2 update the log shows `restored the stored bond` and BlueZ re-encrypts with `[smp] Encrypted using bond`, no re-pairing |
| Security RNG | **fixed** | `vendor/trouble-host` patch exposes `Stack::set_random_generator_seed`; firmware seeds it from `LeRand` → `BLE: security RNG seeded from the controller` |
| DFU over USB / logging over USB | **works** | `tools/flash.sh <half>` = build + `printf DFU > /dev/ttyACMx` + write + verify; `defmt-print … serial --path /dev/ttyACMx` streams the firmware log |
| BLE split link (Miryoku cross-hand layers) | **implemented, needs both halves powered** | left half = split central (`ff10`/`ff11`), right half serves its matrix and is muted while linked; a half whose peer is absent keeps its own keys (`split link down: this half keeps only its own keys`) |
| two-stage idle sleep | **both stages work on hardware; the deep stage had a real bug — System OFF with the SoftDevice Controller/MPSL still enabled left the left half unable to wake at random.  Fixed: `sdc_disable` + `mpsl_uninit` before `SYSTEMOFF`, an unconditional link teardown and a dropped advertising set.  Write-up with Nordic's references: [`docs/system-off-wake.md`](docs/system-off-wake.md)** | `fw/src/power.rs` + the sleep block in `main.rs`.  2 min idle -> *light sleep*: matrix scan, LED, BLE advertisement and split-link retry park, RAM/links/USB stay, GPIOTE **PORT event** on the matrix `SENSE` lines wakes it and **the key is typed** (`light sleep over: a key press woke the half (and is typed)`, seen on hardware 2025-11-14).  10 min more -> *deep sleep*: System OFF ~1.5 uA, wake = boot (log verified earlier: `BLE: closing the link for sleep` / `idle … sleeping (System OFF)` / `woke from deep sleep …` from `GPREGRET2`) |
| bond store (multi-peer) + `BondLost` cleanup | **works on hardware** | keyed by `Address::to_bytes`, old `()` record migrated at boot, boots log `restored 1 stored bond(s)` then `… 2 …` once the split link pairs; `BondLost` deletes RAM+flash when no new bond follows |
| two-host pairing on the main (left) half | **implemented, not yet verified on hardware** | left half serves up to 2 host links at once (`peripheral_count(2)`, `central_count(2)` for LL headroom, `CONNECTIONS_MAX=4`, `#[gatt_server(connections_max=2)]`, `pool_size = HOST_SLOTS` on the per-connection tasks), routes reports to the active one; advertising runs only while a host slot is free and (no host linked or a switch pending). Output-select keys = Media layer (outer thumb) on the left half, inner-index column — top = USB, home = pair1, bottom = pair2 (`Action::SelectOutput` → `ble::select_output`), LED blinks white 1x/2x for pair1/pair2, blue 1x for USB. USB routes reports over the cable even while a host is linked; a pair flips `ACTIVE_HOST` to that device by bonded address (persisted per bond record, `pair` field, version 0xb2 — first boot after this image re-pairs once) if connected, else advertises up to 60 s until that device connects from its stored bond — no link is ever dropped for a switch, no re-pairing. Pairing a *new* device: press the pair key for the slot to replace (window opens 60 s); when the new device finishes pairing it is adopted into that pair slot (old bond dropped), becomes the active host, and `pair N is bonded` is logged. Also fixed: per-connection tasks disconnect *before* freeing their slot (re-advertising while a link is still alive left the half silent until reset). Right half unchanged (one conn at a time). Build: `./build.sh both ble`; `cd core && cargo test` 19 passed incl. the output-select test |
| split link encryption | **works on hardware** | `ff11` is `permissions(encrypted)`; the left half pairs (Just Works, bonded) before subscribing — log `BLE: split link encrypted`, and both halves keep working with each other muted/split |
| Windows host (HID over GATT) | **works, verified 2026-11-28** | two silent failures, both fixed: the report characteristics were `notify` only (Windows reads each report's value while setting the collection up, silently never subscribes, and drops every keystroke -- they are `read, notify` now, as Zephyr/ZMK declare) and the advertisement had no `Appearance` (Windows 11 filters those out of the pairing UI).  Also: the CCCD values are stored with the bond and restored at connect, because Windows writes them once and never again; the bond store heals instead of reporting itself unreadable for ever.  Evidence, the bisect table and the log lines: [`docs/windows-hid.md`](docs/windows-hid.md) |
| USB on Windows | **works, verified 2026-11-28** | the serial is per board and per half (`choc36-left-<16 hex>` from `FICR.DEVICEID`), so two halves on one PC are two devices instead of one colliding instance; `SET_REPORT` for the lock-LED output report is accepted instead of stalled |
| latest image (both halves, USB + BLE) | **flashed and running** | `dist/choc36-{left,right}-ble.uf2`, ≈243 kB payload / ≈475 kB UF2 each (security stack is big); right flashed 2025-11-14 with `tools/flash.sh right` |

Current board state: **both halves run the current image and are paired.**

* Left half — on USB (`1209:0001 choc36 keyboard (left)`, CDC log port
  `if01`/`/dev/ttyACM2`) and paired as `choc36 left` `[FF:E4:05:08:8F:FF]`
  (`Pairing successful`, `Paired: yes`, encrypted, `bond stored in flash`,
  HOGP nodes `choc36 left Keyboard` / `… Mouse`).  Flashed 2025-11-14 with
  `tools/flash.sh left` (the half sat in DFU from a reset-button double-tap,
  since the previous image predates the USB reset watchdog).
* Right half — same image, paired as `choc36 right` `[FF:E4:05:08:8F:FE]`, bond
  in flash; currently unplugged (no battery yet).

A paired half types over BLE while a central is connected and over USB
otherwise — the cable is silent as long as the link is up.

## What changed since the first BLE image (`3f82bcb`)

The link-stability hypotheses were implemented in one pass; each change is independent
enough to bisect if the link still drops.

1. **BLE has its own executor tasks** (`fw/src/ble.rs`).  The trouble host
   runner and `mpsl.run()` are now spawned from `ble::run` instead of being
   joined with the 1 kHz matrix scan, USB and the report writer in the main
   task.  The host stack and its resources live in `StaticCell`s so the spawned
   tasks can borrow them for `'static`.
2. **Connection parameters are requested after connect** (`CONN_PARAMS`):
   interval 15–30 ms, latency 0, supervision timeout 4 s, sent with
   `update_connection_params` (the peripheral/L2CAP path) from a small
   `conn_params_task` 150 ms after connect, with a 2 s timeout.  A refused or
   unanswered request only logs a warning and the link keeps the central's
   choice; GATT is serviced in the main task the whole time.
3. **L2CAP/ATT buffers raised**: MTU 72 → 251, TX/RX queues 3 → 4 (SDC
   `buffer_cfg` and `HostResources` unchanged otherwise).
4. **USBD moved to the lowest interrupt priority** in the `ble` build
   (`lower_usbd_priority`, raw priority `0xE0` = P7).  MPSL keeps `RADIO`,
   `TIMER0` and `RTC0` at P0; USBD used to share P0 and could delay radio
   scheduling.
5. **No advertising change**: legacy connectable advertising is already
   `ConnectableScannableUndirected` (ADV_IND); an empty scan response is legal,
   and trouble-host 0.8 has no separate "connectable, non-scannable,
   undirected" variant for the legacy `advertise()` path.
6. **DFU reboots itself** (`fw/src/main.rs`): `clear_stale_power_events()`
   disables the `POWER` USB VBUS interrupts the UF2 bootloader leaves enabled
   and clears the pending `USBDETECTED`/`USBREMOVED`/`USBPWRRDY` events, and
   the USB peripheral/pull-up are reset before `Driver::new`.  This removes the
   need for a `probe-rs reset` after every UF2 write.

Also fixed for battery operation (part of the "wireless first" step below):

* The `ble` build no longer resets into the UF2 bootloader when USB is not
  configured.  On battery that is the normal state; the old 10 s timeout would
  have parked the half in DFU.  The USB-only build keeps the timeout.
* The status LED is dark while a BLE central is connected (and goes dark after
  30 s of unsuccessful advertising) instead of blinking forever on battery.
  USB configured still means steady on.

Build and host tests exercised with these changes:

```sh
cd firmware
./build.sh both ble                    # ≈148.5 kB payload on both halves
(cd core && cargo test)                # 19 passed
(cd fw && cargo build --release)       # USB-only build still clean
(cd fw && cargo build --release --features right)  # and the right half
```

## Hardware result (left half, current image)

Flashed over UF2 (`dd … oflag=direct`).  After the board received the
`clear_stale_power_events` fix it came back on USB by itself — no debugger
reset needed (before that fix it stayed dark until `probe-rs reset`).  With RTT
logs from an SWD `probe-rs run` session:

```
0 [INFO ] choc36 firmware, side=left
2 [INFO ] BLE: advertising as choc36 left
3 [INFO ] BLE: connected
6 [INFO ] BLE: connection parameters updated
...
12..29  BLE: gatt request / BLE: gatt replied   (service discovery)
```

* **Link stability: fixed.**  After `ServicesResolved: yes` the link stayed up
  for 40+ s of polling (the old image dropped within ~10 s).  Disconnect and
  reconnect cycles work.  The `Memory buffer too big` warning from `nrf-sdc`
  (3408 B needed) is gone after sizing `sdc::Mem` to 4096.
* **Connection parameters: accepted** (`BLE: connection parameters updated`),
  so the 15–30 ms request does not break BlueZ.
* **DFU reboot: fixed.**  The board now comes back on USB immediately after
  the bootloader finishes a UF2 write, without `probe-rs reset`.  Root cause:
  the bootloader leaves `POWER`'s USB VBUS interrupts enabled
  (`INTEN = 0x388`), so `USBPWRRDY` feeds the shared `CLOCK_POWER` interrupt;
  MPSL's clock handler does not clear it and the application livelocked in the
  interrupt before reaching USB init.  `clear_stale_power_events()` now
  disables the three USB interrupts and clears their events at the top of
  `main`.
* **GATT discovery: works** — the HID service is enumerated and the
  characteristic/CCCD handles are visible to BlueZ.
* **HID reports: still unverified.**  A D-Bus `ReadValue` on Device Name or HID
  Information, and `StartNotify` on the report characteristics, end in ATT
  error `0x0e` (sometimes after a disconnect/reconnect).  The firmware log shows
  no corresponding `gatt request`, so the read/write is failing before or at the
  host's GATT queue rather than in the attribute server.  `bluetoothctl` also
  reports `Notifying: no` after `notify on`.  This is the next thing to debug;
  it is independent of link stability and of the L2CAP MTU (reproduced with
  72 and 251).

## Reproduce the current state

```sh
cd firmware
./build.sh left ble                    # dist/choc36-left-ble.uf2
# flash it (see "DFU checklist" below), then:
bluetoothctl scan on                   # "choc36 left" appears
python3 tools/ble_check.py choc36      # connect, read HID info/report map, wait for notifications
```

What the previous image showed:

```
[NEW] Device FF:E4:05:08:8F:FF choc36 left
[CHG] … UUIDs: 00001812-0000-1000-8000-00805f9b34fb
[CHG] … ServicesResolved: yes
[CHG] … ServicesResolved: no
[CHG] LE.Disconnected - org.bluez.Reason.Timeout, Connection timeout
```

What to look for now: the link must stay up after `ServicesResolved: yes`.
That is what the current image does; the remaining blocker is GATT value
reads/writes (`0x0e`), not the link.

## If the link drops again

Try these in order; each isolates one of the changes above.

1. **Verify the priority fix took effect.**  Read `NVIC.IPR` for USBD (IRQ 39,
   `IPR[39]`) over SWD; it should read `0xE0`.  Also check that MPSL still owns
   `RADIO`/`TIMER0`/`RTC0` at P0.
2. **Look for MPSL/SDC errors.**  `DEFMT_LOG=trace cargo run --release
   --features ble` with the probe attached; watch for HCI errors, advertising
   failures, or `BLE: connection parameter update failed`.
3. **Bisect the buffers.**  Put `L2CAP_MTU` back to 72 and queues to 3
   (`fw/src/ble.rs`).  If the drop goes away, the SDC memory or packet pool is
   too small for 251/4/4; then try 128/4/4 before giving up on a larger MTU.
4. **Bisect the parameter request.**  Skip the `update_connection_params` call.
   A bad interval/timeout request can make the central drop the link.
5. **Check the central side.**  `sudo btmon` shows the L2CAP connection
   parameter update request/response and the disconnect reason.  Try a phone or
   macOS: BlueZ 5.87 on this laptop never binds HOGP, so it cannot prove typing.
6. **Re-test the executor split.**  If the link is still unstable, join the
   runner/MPSL back into the main task temporarily (`join3`) to see whether the
   spawned tasks changed anything.

Useful reference: `nrf-sdc`'s README example and trouble's
`examples/nrf52/src/bin/ble_bas_peripheral*.rs` (same wiring, known good).

## Measured 2025-11-14 (right half, clean discovery, ATT level)

`tools/attprobe.py` and `tools/notify_test.py` (dbus-fast / bleak) do a fresh
connection and talk to the attribute handles BlueZ discovered.  Findings:

| operation | result |
|---|---|
| connect, service/characteristic discovery | **works** (`ServicesResolved: yes`, 3 services, 6 characteristics, CCCD + Report Reference on both report characteristics) |
| `ReadValue` on **HID Information** (handle 8) | ATT `0x0e`, link drops right after |
| `ReadValue` on **Device Name** (handle 2, GAP service, *not* our table) | ATT `0x0e` as well |
| `StartNotify` on a report characteristic (CCCD write) | ATT `0x0e`, link drops |
| link after the first failed ATT transaction | gone; BlueZ reports `Not connected` for everything after it |
| advertising afterwards | **often does not come back** — the half stays on USB (`1209:0001`, same USB device number, no reset, no DFU) but is no longer discoverable until it is power-cycled |

Consequences:

* This is not a `Report Map`/`HID` table problem: trouble-host's own **GAP
  Device Name** fails the same way, so every ATT read (and CCCD write) dies at
  the host-stack level, not in the HID description.
* `0x0e` (`AttErrorCode::UNLIKELY_ERROR`) is generated in exactly one place in
  trouble-host 0.8.0 (`src/attribute.rs:337`: a *read* of a `ClientSpecific`
  attribute), which does not match a Device Name read — so BlueZ is most likely
  reporting a failed/timed-out ATT transaction, i.e. the firmware never answers.
* Because it reproduces with a clean BlueZ cache, other hosts (phone/macOS)
  should fail too; "test on a phone" is no longer the way to get a working
  keyboard out of the current image.
* The permanent loss of advertising suggests a second bug: `gatt_events` and
  `notify_reports` are `select`ed against each other (`fw/src/ble.rs`), so when
  one of them returns early the connection is not torn down and the loop goes
  back to `advertise()` while a connection is still alive.

Next steps that need no host-side guesswork — get the firmware's own event log:

1. Attach the CMSIS-DAP probe (`c251:f001`) to the half's SWD pads and
   `cd fw && DEFMT_LOG=trace cargo run --release --features ble --chip nRF52840_xxAA`,
   then run `tools/attprobe.py`: the log must show whether the Read Request
   reaches `conn.next()` / whether `event.accept()` or `reply.send()` fails.
2. Make the BLE task robust regardless: log every `GattConnectionEvent`,
   tear the connection down explicitly instead of falling through `select`,
   and re-create the advertiser with a backoff so a failed transaction can
   never leave the half silent.
3. Only then revisit HOGP: BlueZ will not bind the HID profile for a device
   whose CCCD writes fail, which is why no `event-kbd` node appears.

## Debug the GATT `0x0e`

Everything the link needs is in place; this is the remaining blocker for HID
reports over BLE.  Reproduced with MTU 72/3/3 and 251/4/4, and with the
connection-parameter task disabled, so neither buffer sizing nor the L2CAP
parameter update causes it.

1. **Force a clean discovery, then read.**  `bluetoothctl remove <addr>`, scan,
   `connect`, wait for `ServicesResolved: yes`, then `gdbus call … ReadValue`.
   With a stale BlueZ cache the read can hang instead of failing.
2. **Watch firmware GATT events.**  Temporarily log `GattConnectionEvent::Gatt`
   (the current image only logs failures).  In the failing read the log shows
   *no* request at all, while service discovery shows request/replied pairs —
   so the request is lost before `gatt_events`, not rejected by the attribute
   server.
3. **Try another central.**  A phone/tablet/macOS or a second Linux host with a
   clean BlueZ cache.  If reads work there, this is a BlueZ 5.87 ATT/HOGP
   interaction rather than the firmware.
4. **Check the HID/GATT profile.**  BlueZ does not bind HOGP here, so try a
   central that does (Android/nRF Connect) and subscribe to report 0x2a4d.
5. **If it reproduces everywhere**, instrument `trouble_host`'s
   `ConnectionManager::post_gatt`/`host.rs` ACL path (the GATT channel is
   `L2CAP_RX_QUEUE_SIZE` deep) and check whether the read PDU is dropped with
   `OutOfMemory` or delivered on the wrong handle after a reconnect.

## Host-side limitation

This laptop's BlueZ 5.87 never binds a HOGP device for the BLE HID service, so
"does typing work over BLE" cannot be answered here.  `tools/ble_check.py`
(bleak) does connect and lists the HID characteristics, but it currently fails
at the same GATT `0x0e` when reading HID information or enabling notifications.
Once that is fixed it is the right host-side proof (it subscribes to the report
characteristics directly); until then, verify on a phone/tablet/macOS.

## Next implementation steps

1. ~~**GATT value reads/writes** (the `0x0e`)~~ — solved, it was the missing
   encryption (see "Measured 2025-11-14" and the paragraph at the top).
2. ~~**Security**~~ — done: `permissions(encrypted)` on the HID
   characteristics, Just Works (`IoCapabilities::NoInputNoOutput`),
   `set_bondable(true)`, LESC crypto from trouble's `security` feature.
3. ~~**Bond persistence**~~ — done: `sequential-storage` over
   `nrf_sdc::mpsl::Flash` in the pages `0xE0000..0xE2000`, postcard-serialised
   `BondInformation`.  Survives UF2 updates (they only rewrite the application).
   ~~Remaining nit: bond removal~~ — **done 2025-11-15**: the store is keyed by
   the peer's identity address (one entry per peer: host, other half, phone),
   the old single-slot record (`()`) is migrated at boot, and `BondLost` now
   deletes the bond from RAM and flash — but only when the attempt ends without
   a new bond, so a successful re-pair is not raced by the delete.
4. **Battery/power**: connection-interval tuning (the 15–30 ms request above is
   the first step), `peripheral_latency` once the host accepts it, and
   (optionally) a Miryoku `Output Toggle` key — `u_out_tog`/`bt_sel_*` in the
   layer tables are currently no-ops and would fit the USB↔BLE switch.  The LED
   and the unplugged-USB-reset problems are already addressed.
   **Over-discharge cutoff is implemented** (`fw/src/battery.rs`, see
   `README.md` § "Battery monitoring and cutoff").  **Divider verified on
   hardware (2025-11-15, cell fitted)**: `battery 3766 mV` (left) / `3863 mV`
   (right) while on USB and charging, vs 3710 / 3800 mV on a bench meter — a
   consistent +56…+63 mV charging offset, and the 97 mV vs 90 mV difference
   between the halves matches, so the ratio and the SAADC maths are right.
   `SOURCE = ModuleDivider` stays, no `ExternalDivider` wiring.  Still open: a
   ~~BLE Battery Service~~ **done** (see item 7): read `0xFF21` (millivolts) or
   `org.bluez.Battery1.Percentage` over BLE, which is how the *resting* cell
   voltage is checked now.
   **VBUS is now detected** (`main::vbus_present`, polling
   `POWER.USBREGSTATUS.VBUSDETECT`): the driver is still handed a
   `SoftwareVbusDetect` with VBUS hardcoded present, so `CONFIGURED` can stay true
   after the cable is pulled — the register read is what the LED and the report
   routing use.  Before that, a half on battery kept its red LED lit (mA) and
   routed reports at a host that was gone.
   **Two-stage idle sleep** (`fw/src/power.rs`, see `README.md` § "Idle
   sleep"): two minutes without a key change on either half -> light sleep
   (scan/LED/advertisement/split retry parked, GPIOTE-port-event wake, the key
   is typed); ten more minutes -> System OFF, links and USB closed cleanly
   first, any key press boots it again.
5. **Wireless-first sanity**: reports go BLE first, USB fallback.  If a host is
   connected while the cable is in, the cable no longer types — intended, but
   worth an explicit toggle key eventually (see 4).
6. **Later**: Bluetooth split link (`Mode::Split` is ready in the engine; see
   `README.md` § "Bluetooth split (future)").

## DFU checklist — run after every firmware change

**One command, no button press** (needs firmware with `fw/src/usb_dfu.rs`, i.e.
this revision or later):

```sh
./tools/flash.sh right          # build, reset over USB, write, verify
```

It sends `DFU` to the half's CDC serial, falls back to a 1200-baud touch, mounts
the `XIAO-SENSE` volume, writes with `dd … oflag=direct`, waits for the volume to
vanish and checks that `1209:0001 choc36 keyboard (right)` is back.  Steps 1–8
below are the manual version of the same thing (and the fallback for an older or
wedged image).

1. Build the image: `./build.sh <left|right> ble` (or without `ble` for USB-only).
2. Put the half in bootloader mode: `printf DFU > /dev/ttyACMx`
   (`tools/flash.sh` does this), `stty -F /dev/ttyACMx 1200` for the
   1200-baud touch, **double-tap reset**, or from a running app with a debugger
   attached `probe-rs write --chip nRF52840_xxAA b32 0x4000051C 0x57` then
   `probe-rs reset`.
3. `lsblk -o NAME,LABEL | grep XIAO-SENSE` — the drive must appear.
4. `udisksctl mount -b /dev/sda` and copy with `dd … oflag=direct`, **not `cp`**:
   a copy that was interrupted left a complete-looking file on the volume that
   the bootloader ignored.
   ```sh
   dd if=dist/choc36-left-ble.uf2 of=/run/media/$USER/XIAO-SENSE/choc36-left-ble.uf2 bs=32k oflag=direct
   sync
   ```
5. The volume must disappear (bootloader accepted the image and rebooted).  It
   takes ~50 s for a 292 KB image (flash writes are slow).
6. Verify the app came back:
   `lsusb`/sysfs shows `1209:0001` and `bluetoothctl scan on` shows
   `choc36 left`.
7. If it does not come back, the board is safely in DFU (volume present ⇒ just
   copy the image again).  `CURRENT.UF2` on the volume dumps the current flash
   contents and can be diffed against `dist/*.bin` to see what is actually
   programmed.
8. Note: flashing over **SWD** (`probe-rs download`) leaves the bootloader's
   app-validity record stale, so the board then comes up in DFU until a UF2 is
   written.  That is expected, not a regression.

Status of this checklist: exercised end-to-end with the current image on the
left half (SWD `GPREGRET` entry → `XIAO-SENSE` → `dd` → automatic boot).  The
post-DFU "stayed dark until a debugger reset" quirk is fixed in firmware
(`clear_stale_power_events`); the board now re-enumerates as `1209:0001` on its
own after the volume disappears.

## Tooling cheatsheet

| want | command |
|---|---|
| flash over SWD | `probe-rs download --chip nRF52840_xxAA --probe <probe> target/thumbv7em-none-eabihf/release/choc36-fw` then `probe-rs reset …` |
| flash + RTT logs | `cd fw && DEFMT_LOG=debug cargo run --release --features ble --chip nRF52840_xxAA` |
| read a register/RAM word | `probe-rs read --chip nRF52840_xxAA --probe <probe> b32 <addr> <words>` |
| enter DFU from a running app | `printf DFU > /dev/ttyACMx` (or `stty -F /dev/ttyACMx 1200`), or write `0x57` to `0x4000051C` (POWER.GPREGRET) then reset |
| flash a half, no button press | `./tools/flash.sh <left\|right>` |
| firmware log over USB | `defmt-print -e target/thumbv7em-none-eabihf/release/choc36-fw serial --path /dev/ttyACMx` |
| pair from the host | `bluetoothctl pair FF:E4:05:08:8F:FF` (left) / `…:8F:FE` (right) |
| host BLE check | `python3 tools/ble_check.py choc36` (needs the device to be advertising, i.e. not connected) |
| host USB HID check | `sudo evtest /dev/input/by-id/usb-choc36_…-event-kbd` |
| list probes | `probe-rs list` (CMSIS-DAP `c251:f001` is attached to the left half's SWD pads) |

## Improvements worth doing next

Found while adding the idle sleep; none of them is a bug, they are the next
cheapest wins.

1. ~~**Wake cost.**~~ **Done**: the first stage is a light sleep
   (`power::light_sleep`) that keeps RAM and the links and is woken by the
   GPIOTE port event, so a key press resumes the scan and is typed.  Only the
   *deep* stage (10 min later) still costs a boot; that is inherent to System
   OFF.  Worth measuring next: what the light stage really costs with and
   without a BLE link (expected ~3 µA unlinked, a few hundred µA while a link
   keeps its 15–30 ms connection events).
2. **`peripheral_latency`** is still 0 (`RequestedConnParams.max_latency`).  Now
   that the idle case is covered by sleeping, latency 4–8 would cut the radio
   wake-ups between keystrokes.  The catch: notifications must still leave
   immediately, so it would have to be requested when no key is down and
   withdrawn on the first press — a per-keystroke L2CAP parameter update, which
   is probably worse than it saves.  Measure before bothering.
3. **HOGP suspend** (`0x2a4c` control point, value 0) is accepted and ignored
   (`ble.rs`, `hid_control_point`).  A host that suspends its HID interface is
   idle by definition: parking the half then, instead of after two minutes,
   would make "sleep when the host sleeps" work.  Risk: hosts that write suspend
   while still expecting input.
4. **10 ms polling** in `ble::wait_for_sleep` and `split_serve` keeps the
   executor awake at 100 Hz whenever a link is up (the radio only needs 15–30 ms
   connection events).  A `Watch`/`Signal` fed from `LOCAL_KEYS` would make both
   event driven, saving those wake-ups on battery.
5. **Split-link retry** is an 8 s filtered scan every 3 s while the peer is
   absent — by far the largest current draw in that state (mA, not µA).  A
   backoff to ~30 s would fix it but delays re-linking after the peer half wakes
   from its own sleep, so it was left alone; revisit once a battery is fitted and
   the real numbers are known.
6. **Battery divider in System OFF**: `READ_BAT_ENABLE` (P0.14) stays low, so the
   module's 1 M/510 k divider keeps drawing ~2.3 µA while the MCU sleeps — sleep
   current is ~3.8 µA rather than ~1.5 µA.  Seeed advises *against* driving the
   pin high (with the divider open, P0.31 would sit at ~3.6 V), so this stays.
7. ~~**Battery Service** (`0x180F`)~~ — **done**: `0x2A19` percentage (3.40 V =
   0 %, 4.20 V = 100 %) plus a vendor `0xFF21` with the raw millivolts, both
   `read`+`notify` from the 30 s sample; Linux exposes
   `org.bluez.Battery1.Percentage`.  Verified on hardware (read 3766 mV / 45 %
   over gdbus, and a `Percentage` change arriving as a notification).
8. ~~**Multi-bond store** and `BondLost` cleanup~~ — done (see item 3 under "Next
   implementation steps"); this was what broke pairing on 2025-11-15.
9. ~~**HOGP binding on the host**~~ **Not an issue — my check was wrong.**
   BlueZ creates the HID device itself through `uhid`
   (`/devices/virtual/misc/uhid/0005:0000:0000.000A/input/input32`), which means:
   * `/dev/input/by-id/…choc36…` **never** appears for a BLE HID device (no USB
     bus/serial to build the name from), so "no node in `by-id`" proved nothing —
     the right check is `/proc/bus/input/devices` (or
     `/dev/input/by-path/`/`eventN`), e.g.
     `N: Name="choc36 left Keyboard"  H: Handlers=sysrq kbd event27`.
   * `hidp` is *classic* HIDP only and irrelevant here; the earlier "`hidp` not
     loaded" observation was a red herring (it is loaded now, 0 users, because a
     classic device was connected).
   With a healthy bond the HOGP binding happens by itself: `choc36 left Keyboard`
   (event27) + `choc36 left Mouse` (event28), and typing works.  The `0x0e` /
   "BlueZ never binds HOGP" notes further up were the missing-encryption story,
   already solved.

## Hardware state

* Left half: current image, **paired and encrypted** over BLE (`choc36 left`,
  `Paired: yes`), bond in flash, HOGP input nodes present; on USB as well.
* Right half: current image, **paired and encrypted** over BLE
  (`choc36 right`, `Paired: yes`), bond in flash, HOGP input nodes present; also
  on USB with the CDC log port.  Flashed with `tools/flash.sh right` (build +
  `printf DFU` + `dd … oflag=direct` + verify, no button press).
  Note: `dd`'s final `fsync` reports `EIO` when the bootloader reboots after
  the last block — that is success, not a failed write.
* No battery yet; each half needs USB power.  With the cable in the host, USB is
  configured but BLE takes precedence when connected (since `881b614`).
* Both halves were reflashed 2025-11-15 with the *correct* images after a
  mix-up (each half carried the other's `--features` build, which showed up as
  mirrored typing); the host was re-paired against the left half and the split
  link is encrypted.  Which image belongs on which board is now documented in
  `README.md` § "Which half is which (mirrored typing)".
* Switches: **confirmed on hardware (2025-11-14, right half)** — keys register
  and type over USB, so the COL2ROW diodes are populated the right way round and
  the scan (drive a column high, rows pulled down) is correct.
