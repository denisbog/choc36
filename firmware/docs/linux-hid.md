# Linux and BLE HID: what was measured

Notes from reproducing the "works on Windows, not on Linux" report on the
Linux box (openSUSE, BlueZ 5.87, kernel 7.3.1, Intel AX211), with the half that
also runs on the Windows machine.  Short version: **the current image pairs and
subscribes on Linux** — the failures seen on the way were a *host-side* adapter
wedge, not the firmware.  Read the trap in the last section before blaming the
keyboard.

## USB

The newly added per-board serial works on Linux too (it was added for Windows,
where the shared `0001` made the two halves one device):

```
1209:0001 choc36 keyboard (left)
/dev/serial/by-id/usb-choc36_choc36_keyboard__left__choc36-left-4f7c9877e033c7fb-if01 -> ../../ttyACM1
N: Name="choc36 choc36 keyboard (left) Keyboard"   U: Uniq=choc36-left-4f7c9877e033c7fb
N: Name="choc36 choc36 keyboard (left) Mouse"      U: Uniq=choc36-left-4f7c9877e033c7fb
```

`SET_REPORT` for the lock-LED output report is accepted instead of stalled, and
the CDC log interface is `if01`, as on Windows.

## BLE: the whole HOGP sequence works

Pairing from a clean host (`bluetoothctl remove <addr>` first, so BlueZ has no
bond and no GATT cache) succeeds and the kernel binds HOGP through uhid:

```
BLE: connected
BLE: connection parameters updated
BLE: sent the initial keyboard report        (no subscription yet: notify is a no-op)
BLE: other request (discovery)               ×8
BLE: read  handle 0x000b / 0x0013 / 0x0015 / 0x0017 / 0x0019 / 0x001b / 0x001d
BLE: NOT ALLOWED handle 0x001f               ← the LED output report is write-only
BLE: read  handle 0x0020 / 0x0027 / 0x0014 / 0x0018 / 0x001c
BLE: write handle 0x0028                     ← battery CCCD
BLE: write handle 0x0014 / 0x0018 / 0x001c   ← keyboard, mouse, consumer CCCDs
BLE: read  handle 0x000d                     ← report map
Enabling encryption for Addr(3C:E9:F7:FA:E1:F9) Irk(None)
BLE: pairing complete, security true, bond true
BLE: bond stored in flash
BLE: link encrypted
```

and then BlueZ's HOGP plugin has created both input nodes:

```
N: Name="choc36 left Keyboard"   Sysfs=…/uhid/0005:0000:0000.001B/input/input66
N: Name="choc36 left Mouse"      Sysfs=…/uhid/0005:0000:0000.001B/input/input67
```

So `read` on the report characteristics (added for Windows) does not upset
BlueZ, the encrypted report values are readable once the link is encrypted, and
the extra LED output report is tolerated (BlueZ reads it, gets `NOT ALLOWED`,
and carries on).

The same test against the image *before* the Windows commits (`f5b57d2`) gives
the same result, so nothing in those commits regressed Linux.

## The trap that looks exactly like "the keyboard is broken"

The half stops advertising when it is asleep: **light sleep after two idle
minutes on battery**, and while a cable is in it advertises all the time (so
the test above was unaffected).  A host that tries to connect to a half that is
not advertising does not fail fast: the kernel keeps an LE create-connection
pending for the full HCI timeout.  Kill that attempt (`timeout 30
bluetoothctl connect …`, closing the Bluetooth panel, a `Connect` D-Bus call
that times out) and the pending connection stays in the controller.  From then
on every operation fails, with symptoms that look like a firmware fault:

| symptom | what it really is |
|---|---|
| `Attempting to connect` … nothing, ever | pending `le_create_conn` from an attempt against a sleeping half |
| `Failed to pair: org.bluez.Error.AuthenticationRejected` | same: the connect never completed, no SMP took place |
| `[org.bluez.Error.InProgress] Operation already in progress` on `StartDiscovery` | same |
| `Connect` → `org.bluez.Error.Failed` with `Input/output error` | same |
| the advertising half disappears from scans even though it is awake | a scan that was killed leaves BlueZ's discovery state behind |

**Repair, no reboot:** cycle the adapter, which is also the first thing
`info.md` in the repo root lists:

```sh
bluetoothctl power off; sleep 2; bluetoothctl power on
```

That cleared every one of the rows above in this session; after it the connect
and pair went through in one attempt.  Note that `power off` can answer
`org.bluez.Error.Failed` while `PowerState` still ends up `off` — check
`bluetoothctl show | grep Powered`, not the exit status.

A one-shot `bluetoothctl connect` is the wrong tool for a half that may be
asleep anyway: press a key first (that wakes it and restarts advertising — see
`README.md` § Idle sleep), and give the host a bounded, clean attempt:

```sh
timeout 45 bluetoothctl pair <addr>      # pairing is what a new host needs
```

## Reproducing the Linux check

```sh
# 1. clean slate on the host: no bond, no GATT cache
bluetoothctl remove FF:E4:05:08:8F:FF
# 2. the half must be awake and advertising
bluetoothctl power off; sleep 2; bluetoothctl power on
python3 tools/ble_check.py choc36            # scans, connects, reads, subscribes
# 3. or the full path a desktop takes
bluetoothctl pair FF:E4:05:08:8F:FF
grep -A6 choc36 /proc/bus/input/devices      # choc36 … Keyboard / Mouse (uhid)
```

`/dev/input/by-id/…` stays empty for a BLE HID device — there is no USB bus to
build the name from; `/proc/bus/input/devices` is the check (see `TASKS.md`).

## Still open

* Whether keystrokes arrive on the Linux side was not verified here (reading
  `/dev/input/event*` needs root/`input` group); the subscription and the HID
  nodes are in place, so the next check is `sudo evtest /dev/input/eventNN` and
  a few key presses.
* With a BLE central connected the cable stays silent by design ("wireless
  first", see `README.md` § Bluetooth): on a Linux box that is paired *and*
  plugged in, typing goes over BLE, not over the USB interface the user may be
  watching.  That is intended, but it looks like "USB does not work on Linux"
  if the BLE link is up and only the cable is tested.
