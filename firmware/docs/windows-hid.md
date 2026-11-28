# Windows and BLE HID: what it takes

Notes from a session of bisecting this firmware against a Windows 11 box, and the
reason the BLE service looks the way it does.  The short version, if you are only
here for one line: **a HID report characteristic needs `read`** (not just
`notify`), and **the advertisement needs an `Appearance`** -- without either,
Windows fails silently.

## Symptoms, as seen from the outside

Two distinct failures, both silent:

1. **Windows will not pair.**  "Add device" shows `choc36 left`, the operator
   picks it, Windows says it could not pair.  The half's LED blinks blue
   (advertising), flashes red once (`PairingFailed`, or an unreadable bond store)
   and goes back to blue.
2. **It pairs, the HID device appears, and nothing types.**  Device Manager shows
   `HID Keyboard Device`, `HID-compliant mouse` and a consumer control device
   under `BTHLEDevice\{00001812-…}`, all with status OK and `CM_PROB_NONE`;
   `kbdhid` is attached.  Keystrokes vanish.

## Root causes

**`Appearance` (AD type `0x19`) was missing from the advertising data.**  Windows
11 (since ~Sept 2023) filters BLE devices whose advertisement carries no
appearance out of the pairing UI, and a pairing that does go through never gets a
HID driver bound.  The GAP service already had the value; the advertisement did
not.  Fixed in `fw/src/ble.rs::advertise`:

```rust
AdStructure::Unknown { ty: 0x19, data: &[0xC1, 0x03] },   // HID keyboard
```

**The HID report characteristics were `notify` only.**  Windows' HOGP reads each
report characteristic's *current value* while it sets the collection up.  A
`notify`-only report fails that read, and Windows gives up on the collection
without saying anything: it still creates the device nodes from the report map,
still binds `kbdhid`, reports no problem anywhere -- and never writes a single HID
CCCD.  `Characteristic::notify_raw` returns `Ok(())` when the connection has no
subscription, so the firmware logged `sent the initial keyboard report` while
every keystroke was dropped.

The characteristics are `read, notify, value = …` now, which is exactly what
Zephyr and ZMK declare (`BT_GATT_CHRC_READ | BT_GATT_CHRC_NOTIFY`).  (Zephyr's HID
peripheral sample reads the report value in `bt_hids_inp_rep_send` for the same
reason.)

```
WARN  [host] Long term key request reply failed, no long term key
```

that one is different, and is covered by the next section.

## What the firmware had to remember (the two durability bugs)

Windows writes the CCCD values **once**, when it first pairs, and then keeps its
copy in the registry for ever: it does not repeat the writes on a reconnect, and
neither unpairing nor re-pairing clears its GATT cache (that cache is keyed by the
device address).  This side, by contrast, kept the CCCD values in RAM only.  So
after any reflash or power cycle the half had no subscription and dropped every
notification silently -- "paired, HID bound, nothing types", again.  Fixed by
storing the peer's client attribute table (`ClientAttTable::raw()`) **with the
bond** and re-applying it at connect (`save_cccd`, `restore_cccd` in
`fw/src/ble.rs`).  This is what ZMK does.

The bond store itself could also poison itself: `restore_bonds` used to stop at
the first record it could not deserialize and then reported the store unreadable
on *every* boot, restoring nothing and leaving the bad record in place.  A
firmware that changed its record layout therefore produced a half that paired,
typed, and forgot its key on the next power cycle, looping on

```
WARN [host] Long term key request reply failed, no long term key
INFO [host] disconnection event … reason: Connection Terminated By Local Host
```

It now compacts the store instead (`stale || unreadable`), keeping whatever was
readable, which costs at most one re-pairing.

## What was ruled out

Every entry was tried on the Windows box against the firmware's own ATT log,
which is decoded with the ELF of the image that is actually running.  None of
these changed the outcome:

| tried | result |
|---|---|
| a fresh pairing | same: reads the whole HID service, writes only the battery's CCCD |
| a new BLE address (fresh host-side GATT cache) | same |
| ATT MTU 247 instead of 124 (146-byte report map in one read) | same |
| `bcdHID` byte order fixed (`01 11` on air was "HID 11.01") | same (but fixed anyway) |
| a fully plaintext service (no `permissions(encrypted)`) | same |
| a keyboard-only service: one report, no report IDs, 47-byte map, no output report | same |
| notifications sent without a subscription | reach the host, dropped |
| report values plaintext *and* keyboard-only | same |

The decisive clue was that the **battery** -- the only characteristic with
`read, notify` -- was the only thing Windows ever subscribed to.  Adding `read` to
the report characteristics fixed it immediately, with the encryption left in place.

## How to debug this class of problem

The firmware logs every ATT request (`BLE: read handle 0x….`, `BLE: write handle
0x….`, `BLE: other request (discovery)`) plus, since this session, the
subscription state itself:

```
BLE: host subscribed to the keyboard report: true/false
```

That line is the one to look at: `notify_raw` returns `Ok(())` without a
subscription, so the "sent the initial … report" lines mean nothing on their own.

Two traps when reading the log:

* **the log only exists while the half is awake.**  A half that light-sleeps
  (two idle minutes, no VBUS) parks the writer with the scan loop, so a silent
  capture can mean "nothing happened", not "the link is dead".
* **the host caches the GATT database per device address** and will not
  re-discover on a reconnect.  Any change to the attribute table is invisible to
  an already-paired Windows host: remove the device and pair again (the half's
  `BT_CLR` key does the same on its side, and both are needed if the two
  disagree about the bond).

## Verifying on Windows

```
Device Manager → choc36 left → HID Keyboard Device, no warning triangle
type: keystrokes arrive (a USB keyboard plugged in at the same time makes this
      ambiguous -- check the *device path* with a raw-input tool if in doubt)
power-cycle the half: it must keep typing without re-pairing
```

The last line is the one that catches the two durability bugs above; it is worth
doing after every change to the service or to the bond store.
