# BLE bring-up — task state and next steps

Living hand-off note.  Update it when something moves.  Last update: left half
running the first `--features ble` image, Bluetooth partially working.

## Where we are

| piece | state | evidence / notes |
|---|---|---|
| USB HID keyboard + mouse (both halves) | **works** | `1209:0001 choc36 keyboard (left/right)`, `event-kbd` + `event-mouse` nodes, `set-vtor` fix (`9b9a762`) |
| Miryoku engine, solo + split mapping | **works** | 19 host tests (`cd core && cargo test`) |
| DFU / UF2 updates | **works** | flashed left (USB), left (BLE), right via `XIAO-SENSE` drive; `GPREGRET=0x57` entry verified |
| BLE stack up (MPSL + SDC + trouble-host) | **works** | scans as `choc36 left` `[FF:E4:05:08:8F:FF]` |
| GATT HID service discovered by the host | **works** | BlueZ: `Connected: yes`, `UUID 00001812`, `ServicesResolved` |
| BLE link stability | **broken** | link drops right after service discovery (`LE.Disconnected … Connection timeout`), then reconnects |
| HID reports over BLE | **unverified** | needs a stable link + a host that binds HOGP; this laptop's BlueZ 5.87 does not create a HID input node for the BLE service |
| latest image (`881b614`: BLE-first output + connect beacon) | **built, not flashed** | `dist/choc36-left-ble.uf2`, 146 688 B |

Current board state: not on USB, not advertising (unplugged) — nothing is
reachable until it is powered again.

## Reproduce the current state

```sh
cd firmware
./build.sh left ble                    # dist/choc36-left-ble.uf2
# flash it (see "DFU checklist" below), then:
bluetoothctl scan on                   # "choc36 left" appears
python3 tools/ble_check.py choc36      # connect, read HID info/report map, wait for notifications
```

Observed with the first BLE image:

```
[NEW] Device FF:E4:05:08:8F:FF choc36 left
[CHG] … UUIDs: 00001812-0000-1000-8000-00805f9b34fb
[CHG] … ServicesResolved: yes
[CHG] … ServicesResolved: no
[CHG] LE.Disconnected - org.bluez.Reason.Timeout, Connection timeout
```

## Hypotheses for the dropped link, in the order to try

1. **Scan loop starving the BLE side.** The keyboard future runs every 1 ms and
   the USB/writer futures sit on channels; `runner_loop`/`mpsl`/`ble` are joined
   with them in one executor task.  Try (a) `DEFMT_LOG=trace` and look for HCI
   errors, (b) run the BLE futures as separate `#[embassy_executor::task]`s,
   (c) temporarily raise `SCAN_PERIOD_MS` to 2–5 ms to see if the drop goes
   away (that alone would confirm starvation).
2. **Connection parameters.** The host picks them, but our controller config
   (`peripheral_count(1)`, default params) may be too tight.  Check with `btmon`
   (needs root) or trouble's logs; try `conn.raw().update_connection_parameters`
   or setting defaults via the SDC/trouble config.
3. **SDC buffers / ATT MTU.** `L2CAP_MTU = 72`, `L2CAP_TXQ/RXQ = 3`,
   `buffer_cfg(72, 72, 3, 3)`.  Try 251-byte MTU and 4/4 queues; the HID
   reports are tiny but the MTU exchange may be what times out.
4. **Interrupt priorities.** USBD is left at the default priority while MPSL
   wants the high-priority slots (`RADIO`, `TIMER0`, `RTC0`, `CLOCK_POWER`).
   Set `interrupt::USBD` to the lowest priority in the `ble` build and see.
5. **Advertising payload.** `Advertisement::ConnectableScannableUndirected` with
   an empty scan response; try `ConnectableUndirected` (no scan response) or ask
   a phone to connect instead of BlueZ.

Useful reference: `nrf-sdc`'s README example and trouble's
`examples/nrf52/src/bin/ble_bas_peripheral*.rs` (same wiring, known good).

## Host-side limitation

This laptop's BlueZ 5.87 never binds a HOGP device for the BLE HID service, so
"does typing work over BLE" cannot be answered here.  Options: verify on a
phone/tablet/macOS, or use `tools/ble_check.py` (bleak) which subscribes to the
report characteristics directly and prints notifications — that is enough to
prove the firmware side.

## Next implementation steps (after the link is stable)

1. **Security**: HOGP hosts expect an encrypted link.  Add
   `permissions(encrypted)` to the HID characteristics, Just-Works pairing
   (`set_io_capabilities`), `conn.raw().set_bondable(true)`, and LE Secure
   Connections crypto (trouble's `security` feature + `embassy-crypto`).
2. **Bond persistence**: store bonds in flash so a host does not re-pair on
   every power cycle — trouble's example uses `sequential-storage` over
   `nrf_sdc::mpsl::Flash` (`Flash::take(mpsl, p.NVMC)`).
3. **Battery/power**: connection-interval tuning, LED off by default, keep USB
   polling off while unplugged, and (optionally) a Miryoku `Output Toggle` key —
   `u_out_tog`/`bt_sel_*` in the layer tables are currently no-ops and would fit
   the USB↔BLE switch.
4. **Wireless-first sanity**: reports go BLE first, USB fallback.  If a host is
   connected while the cable is in, the cable no longer types — intended, but
   worth an explicit toggle key eventually.
5. **Later**: Bluetooth split link (`Mode::Split` is ready in the engine; see
   `README.md` § "Bluetooth split (future)").

## DFU checklist — run after every firmware change

1. Build the image: `./build.sh <left|right> ble` (or without `ble` for USB-only).
2. Put the half in bootloader mode: **double-tap reset** (or, from a running app
   with a debugger attached, `probe-rs write --chip nRF52840_xxAA b32 0x4000051C 0x57`
   then `probe-rs reset`).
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

Status of this checklist: steps 1–7 were exercised today with the USB image and
the first BLE image.  **Still to do: run it once with the current image
`881b614`** (BLE-first output + connect beacon) — the image is built but was
never flashed, and the board was unplugged before that.

## Tooling cheatsheet

| want | command |
|---|---|
| flash over SWD | `probe-rs download --chip nRF52840_xxAA --probe <probe> target/thumbv7em-none-eabihf/release/choc36-fw` then `probe-rs reset …` |
| flash + RTT logs | `cd fw && DEFMT_LOG=debug cargo run --release --features ble --chip nRF52840_xxAA` |
| read a register/RAM word | `probe-rs read --chip nRF52840_xxAA --probe <probe> b32 <addr> <words>` |
| enter DFU from a running app | write `0x57` to `0x4000051C` (POWER.GPREGRET) then reset |
| host BLE check | `python3 tools/ble_check.py choc36` |
| host USB HID check | `sudo evtest /dev/input/by-id/usb-choc36_…-event-kbd` |
| list probes | `probe-rs list` (the CMSIS-DAP probe is currently unplugged) |

## Hardware state

* Left half: firmware `3f82bcb` (first BLE image) — link unstable as described.
* Right half: USB-only image, works over USB.
* No battery yet; each half needs USB power.  With the cable in the host, USB is
  configured but BLE takes precedence when connected (since `881b614`).
* Switches: the halves have hot-swap sockets; key presses have not been
  confirmed yet, so matrix polarity is still unverified.
