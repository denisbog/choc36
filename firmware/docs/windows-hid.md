# Windows does not register the keyboard (BLE HID) -- SOLVED

**Solved 2026-11-28.**  The HID *report* characteristics had no `read`
property: a `notify`-only report makes Windows' HOGP read the report's current
value during collection setup, fail, and then silently never subscribe -- it
still binds `kbdhid` and creates the HID children, so everything *looks* fine.
The characteristics are `read, notify, value = …` now, exactly as Zephyr's and
ZMK's HOGP reports are (`BT_GATT_CHRC_READ | BT_GATT_CHRC_NOTIFY`).  Verified on
the Windows box: keystrokes arrive from `HID#{00001812-…&COL01` (168 key events
during the session that confirmed it), over the full service -- keyboard, mouse,
consumer control and the LED output report.

The rest of this file is the hand-off note as it stood before that, kept because
the bisect is the interesting part: what it takes to find out that a host is
saying nothing.

## Symptom

Windows pairs (`Paired: yes` in Settings) but **no keyboard appears** — no
`HID Keyboard` in Device Manager, nothing types.  The same halves have been

  …&MI_00&COL03  consumer control
  …&MI_01        USB Serial Device (COM8)      usbser
BTHLE\DEV_FFE405088FFF                          BthLEEnum  11:02:47   choc36 left
  BTHLEDEVICE\{00001812-…}_FFE405088FFF\…0009   mshidumdf
  HID\{00001812-…}_FFE405088FFF&COL01  HID Keyboard Device   kbdhid
  HID\{00001812-…}_FFE405088FFF&COL02  HID-compliant mouse
  HID\{00001812-…}_FFE405088FFF&COL03  consumer control
```

Every node: `CM_PROB_NONE`, `HasProblem: False`.  So the HOGP service is
accepted, `mshidumdf` hands it to `kbdhid`, and the **USB side is recognised as
well** (composite device, keyboard, mouse, consumer control and the CDC log
port, all bound) — the appearance/AD fix and the LED output report did their
job, and "no keyboard appears" is no longer the state of this image.

What is left is **report delivery**, which is a different failure.  Two things
make a working device look dead, and neither is visible in Device Manager:

1. **The cable is silent while the Bluetooth link is up.**  `main.rs` routes a
   report to BLE while a central is connected and to USB only otherwise
   (`if usb && !ble_up`), so a half that is both plugged in *and* paired types
   over the radio only.  The LED says which one is live: **green steady = USB,
   dark = linked over BLE**, blue blink = nothing connected.  To prove the USB
   path, drop the BLE link first (`BT_CLR`, or remove the device in Windows).
2. **The half is not running the application.**  In the UF2 bootloader it is a
   `XIAO-SENSE` mass-storage volume with no `1209:0001` device at all; in System
   OFF (12 min idle) it is nothing, and the cable does not wake it.  A key press
   does, and the reset button always does.

Two firmware bugs were found while reading this out and fixed in the same round:

* **both halves reported the USB serial `0001`**, and Windows keys a device on
  VID/PID/**serial** — `USB\VID_1209&PID_0001\0001` was the instance of *both*
  halves, so the second one plugged into a PC never installed and the first
  flapped between ports (Linux does not care, it just makes a second
  `/dev/ttyACM*`).  The serial is now `choc36-left-<16 hex>` /
  `choc36-right-<16 hex>` from `FICR.DEVICEID` (`usb_serial` in `main.rs`), so
  the two halves are two devices on Windows — and two `by-id` names on Linux.
* **`SET_REPORT` on the keyboard output report was stalled** (`request_handler:
  None`), while the report descriptor declares a one-byte LED *output* report
  that Windows' `kbdhid` writes on every lock key.  `HidControl` accepts report 1
  now and logs `USB: lock LEDs 0x..` (no LEDs are fitted on this board).

Still to verify on Windows: that keys actually arrive (run the branch table at
the end of this file, with the cable in *or* out — the radio does not need the
cable, only the log does), and whether the pointer/consumer collections do.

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

## How the root cause was actually found (2026-11-28, on the Windows box)

Nothing host-side is needed for this: the firmware logs every ATT request, so the
trace says what Windows *does*, and the firmware was rebuilt and reflashed from
the Windows box between pairings (the BLE image builds there with the NuGet
`libclang` + a two-header shim, and `tools/uf2.ps1` packs the UF2).

What every captured pairing showed, unchanged across a dozen builds:

```
BLE: connected
BLE: CCCD handles: kbd Some(20) mouse Some(24) media Some(28) leds None battery Some(40), input_map 13
BLE: link encrypted                 (the bond re-encrypts fine)
BLE: sent the initial keyboard report   (a lie: notify_raw returns Ok(()) without a subscription)
BLE: read  handle 0x000b/0x000d/0x0014/…   (the whole HID service, report map included)
BLE: write handle 0x0028            (the BATTERY CCCD -- and nothing else, ever)
BLE: host subscribed to the keyboard report: false
```

So Windows read everything, subscribed to the battery, and never wrote a single
HID CCCD.  What it took to find out why:

| build | result |
|---|---|
| report characteristic `notify` only (as shipped) | no CCCD write, no typing |
| + fresh BLE address (new GATT cache) and re-pair | same |
| + ATT MTU 247 (146-byte report map in one read) | same |
| + `bcdHID` byte order fixed (`01 11` → `11 01`, i.e. "HID 11.01" → 1.11) | same |
| + every structural attribute plaintext (map, info, `0x2908`s, protocol mode) | same |
| + CCCD persistence (save the host's table with the bond, restore on connect) | same -- the host has nothing to save |
| + notifications sent without a subscription ("seed") | reaches the host, dropped |
| keyboard-only service, no report IDs, 47-byte map, no output report | same |
| + report values plaintext too (no encryption anywhere) | same |
| **+ `read` added to the report characteristics** | **`write handle 0x0014`, then typing** |

The decisive clue was that the *battery* -- the one characteristic with
`read, notify` -- was the only thing Windows ever subscribed to.  A
`notify`-only report fails the read Windows does while it sets the collection up,
and it gives up on the collection without an error anywhere: the device node is
created from the report map, `kbdhid` is attached, `CM_PROB_NONE`, and no
notification is ever enabled.

Two tool notes: `GetAsyncKeyState` shows that *some* keyboard typed, but not
which -- `tools/win_key_raw.ps1` logs the raw-input device path, which is how the
"the choc36 types!" moments were told apart from the operator typing on their own
keyboard.  And the log over USB only exists while the half is awake: a half in
light sleep parks the writer with the scan loop, so a silent capture can just mean
"nothing happened".

## Still to check

* **The report values are plaintext now** (`read, notify, value = …`).  That is
  the configuration verified on Windows and what ZMK/Zephyr ship, but the old
  `permissions(encrypted)` was never tested *together with* `read`.  Doing that
  is one A/B (one re-pair), and it is the only way to get the keystrokes back
  under an encrypted attribute -- a host that refuses is silent, not loud.
* The address generation (`address_of` in `fw/src/ble.rs`) now stamps the GATT
  layout into the BLE address: hosts cache the database per address and never
  re-discover, so any future change to the table has to bump it, and both halves
  have to be reflashed together.
