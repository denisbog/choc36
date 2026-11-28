# Windows does not register the keyboard (BLE HID)

Hand-off note for finishing this on Windows.  Written 2025-11-28 on the Linux
box, where everything below was built, flashed and partly verified.

## Symptom

Windows pairs (`Paired: yes` in Settings) but **no keyboard appears** — no
`HID Keyboard` in Device Manager, nothing types.  The same halves have been
working over BLE HID on Linux/BlueZ, Android, iOS and macOS.

## What is known to work (verified on this tree, Linux host)

Pairing over BLE is not broken in general:

```
BLE: connected
BLE: link encrypted
BLE: read  handle 0x000b (att mtu 124)          ← HID Information
BLE: read  handle 0x000d (att mtu 124)          ← Report Map (146 B, blob read)
BLE: write handle 0x001f (lock LEDs 0x00)       ← keyboard output report
→ "choc36 left Keyboard" + "choc36 left Mouse" uhid nodes, Paired/Connected: yes
Appearance: 0x03c1 (961)
```

The HOGP service itself is complete and standard: report IDs 1/2/3 each with a
matching `0x2908` Report Reference descriptor, HID Information bcdHID 1.11 /
country 0 / flags `0x02`, Protocol Mode = report, HID Control Point with
write-without-response, every HOGP attribute `permissions(encrypted)`, Service
Changed present (trouble-host's GAP service), HID service UUID **and**
appearance in the advertising data.

## What was changed this round (all in the tree, all flashed and booted)

| change | why |
|---|---|
| Appearance (`AD 0x19`) `0xC1 0x03` in the adv packet, `fw/src/ble.rs::advertise` | Windows 11 (since ~Sept 2023) filters BLE devices without an appearance in the advertisement; HOGP also asks for it.  Linux now reports `Appearance: 0x03c1` |
| keyboard **LED output report** — report ID 1, one byte, `Output (Data, Variable, Absolute)` in `core/src/report.rs` + a `2a4d` characteristic with Report Reference `[0x01, 0x02]` | every shipping BLE keyboard has one and Windows' `kbdhid` writes the lock state to it; the value is logged (`BLE: write handle … (lock LEDs 0x..)`) |
| **`BT_CLR` key**: Button layer + innermost home-row key (`Action::ClearBonds` → `ble::request_clear_bonds` → `bond_task`) | a stale host-side cache (Windows keeps pairing + GATT DB + parsed HID descriptor) can only be cleared by re-pairing, which needs the half to forget its own bonds too |
| boot-time **HID handle map** and **ATT MTU** log lines, `att mtu N` on every ATT read | makes an ATT trace readable: `HID handles: info 0x…. map 0x…. control 0x…. mode 0x…. kbd 0x…. mouse 0x…. media 0x…. leds 0x….` |
| `L2CAP_MTU` in `fw/src/ble.rs` now derives from `config::DEFAULT_PACKET_POOL_MTU` | the SDC's L2CAP buffers were pinned at 251 while the host's packet pool must hold incoming PDUs; a smaller pool got `InsufficientSpace` on every ACL packet |
| vendored `trouble-host` patch #2 (`vendor/trouble-host/PATCHES.md`) | upstream `build.rs` sized `GATT_CLIENT_NOTIFICATION_MTU` at 512 when no pool-MTU feature was set, while the pool kept 251 — that combination **hard-faults at start-up**, which looks exactly like a bad flash (board comes back as `XIAO-SENSE`) |
| `att-mtu-*` features reduced to `att-mtu-124` | see below |

## The "ATT MTU above 23" hypothesis is dead

The reported Windows bug (Nordic DevZone, *Windows 10 driver error with BLE HID
devices*; Zephyr HIDS sample reports the same) is that Windows hands its HID
driver only the first segment of the report map when the ATT MTU is above 23.
Tested on the left half:

* `FEATURES=att-mtu-23` (packet pool 27 → ATT MTU 23): the image **boots**, but
  pairing cannot complete.  The log shows the host's ACL reassembly failing and
  dropping the link before `BLE: link encrypted`:

  ```
  [host] encountered error processing ACL data for ConnHandle(…): InsufficientSpace
  [host] unexpected continuation fragment of length 15 … PacketReassembly { state: None }
  [host] encountered error processing ACL data for ConnHandle(…): InvalidState
  [host] requesting ConnHandle(…) to be disconnected
  ```

  The PDU that does not fit is the **LESC pairing public key**: 4-byte L2CAP
  header + 1-byte SMP code + 64-byte key = **69 bytes**.  `att-mtu-64`
  (pool 64) is under that as well.
* Consequence: any device that *can* pair has a packet pool ≥ 69, i.e. an ATT
  MTU ≥ 65.  So the truncation bug cannot be what Windows is hitting here (and
  cannot be tested by shrinking the MTU this far).
* `FEATURES=att-mtu-124` (pool 128 → ATT MTU 124) is the smallest build that
  works, and it was verified end to end on Linux: encrypted link, HID reads
  (including the report-map blob read), CCCD writes, LED report, both input
  nodes.

## Unresolved / worth knowing

* Two earlier flashes of the `att-mtu-23` image came back in the UF2 bootloader
  (`XIAO-SENSE`, no `1209:0001`) — i.e. the app died before USB enumerated — and
  the same source later booted.  Suspected: memory layout sensitivity (a latent
  overflow moving with the pool size), not identified.  Effect: **an image that
  lands in DFU looks exactly like "pairing stopped working"**; check
  `lsusb | grep -E '1209|2886'` first.
* Panic/fault lines cannot be captured over USB from a boot crash: the CDC drops
  frames until a host attaches, and the panic handler resets into the bootloader
  immediately after logging.
* The half **pauses advertising after 2 minutes idle** (light sleep) and is in
  System OFF 10 minutes later.  A sleeping keyboard cannot be paired and does not
  reconnect (the LED is dark after 30 s, so there is no visual hint).  Press a
  key first — that is the wake-up.

## Next steps (on Windows)

1. On the keyboard: hold **Button + innermost home-row key** (≈1 s) until
   `BLE: forgot N bond(s), pair again from the host`.  In Windows: Settings →
   Bluetooth → remove the device, then Device Manager → *Show hidden devices* →
   remove the leftover `choc36 …` entries.
2. Attach the log *before* pairing, on the half that is on USB:
   `defmt-print -e target/thumbv7em-none-eabihf/release/choc36-fw serial --path <port>`
   (USB CDC interface, `usb-log` build).  Press a key to wake the half, then pair.
3. Read the boot lines once: `BLE: packet pool MTU …, so ATT MTU up to …` and
   `HID handles: info 0x…. map 0x…. kbd 0x…. leds 0x….`.  Everything after that
   is per-request.
4. Branch on what the log shows:
   * **no `read handle` for `map`** → Windows never got to HID enumeration:
     look at the host side — `Get-PnpDevice -Class Keyboard,HIDClass`,
     `HKLM\SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters\Devices\<addr>`
     (stale GATT cache), Event Viewer → `Microsoft-Windows-Bt*`, and whether
     Windows shows the device with a keyboard icon (appearance/COD).  Retry with
     the device removed *and* the half's bonds cleared.
   * **`map` read, then nothing** (no `write handle` on the CCCDs) → Windows
     could not parse the descriptor: note which handles it read and compare with
     the handle map; try the `att-mtu-124` images (`dist/` currently holds them)
     to exclude MTU, and consider a single-report-ID build (keyboard only) as the
     next A/B.
   * **CCCD writes present, `sent the initial keyboard report` logged, still no
     keyboard** → Windows bound HID but shows no device: check
     `HID Information` flags, the `0x2908` report-reference values, and whether
     the LED output report's presence matters (build without it and retry).
5. Keep both halves on the same image: `dist/choc36-{left,right}-ble.uf2` are
   currently `hold-trigger-on-release` + `att-mtu-124`; rebuild with
   `./build.sh both ble` for the default (ATT 247) or
   `HOLD_TRIGGER_ON_RELEASE=1 ./build.sh both ble`.

## Build recipes

```sh
./build.sh both ble                          # default image (ATT MTU 247)
HOLD_TRIGGER_ON_RELEASE=1 ./build.sh both ble # + tap-hold on release (current)
FEATURES=att-mtu-124 HOLD_TRIGGER_ON_RELEASE=1 ./build.sh both ble
./tools/flash.sh <left|right> [--no-build] [image.uf2]
cd core && cargo test                        # engine tests, see README
```
