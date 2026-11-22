# The half that would not wake: System OFF with the radio still on

Investigated 2026-11-22, fixed the same day.  Affected every image up to and
including `705d22c`: a half that had been idle for twelve minutes could enter
System OFF and never come back.  Not a matrix problem, not an arming problem, and
nothing to do with USB.

## Symptom

* The half does the long white pulse and goes dark — the ordinary deep-sleep
  ending.  It is gone from USB, gone from `bluetoothctl scan on`.
* **No key press ever wakes it.**  Not the first one, not after holding one for
  seconds, not on any key, not on the keys of the other half.
* Only a reset brings it back: the module's reset button (double tap → UF2
  bootloader), or cycling the board's `SW1` battery switch.
* **Only the left half**, and **at random** — the same half often sleeps and
  wakes correctly a dozen times, then dies once.  The right half was never
  caught doing it.

"At random" and "only the left half" are the two facts that identify the cause;
everything else here is consequence.

## What it was **not** (three false leads, so they are not repeated)

1. **The key wake-up was not missing.**  `power::arm_key_wakeup` arms
   `PIN_CNF.SENSE = LOW` on all five matrix columns on every path into System
   OFF, and the pin configuration handed over was read back and verified
   (`P0.IN` + `PIN_CNF` in the log).  `DETECT` was armed.
2. **It was not the "spent latch" hazard.**  `DETECT` is level triggered and
   latched (see [references 4–6](#references)), so arming it with a key already
   down does spend the wake-up — but that failure is *loud*: the half boots
   straight back out of System OFF (a visible R→G→B self test, a boot loop), not
   a silent dead half.  The guard for it is kept (`power::sleep` refuses to power
   down while a column is low), and it is not this bug.
3. **It was not the VBUS-wake experiment.**  Arming a cable wake through
   `POWER.INTENSET.USBDETECTED/USBPWRRDY` in `power::system_off` happened to be
   in the image when *both* halves first stopped waking, so it was reverted — but
   it was never the cause, and it is not in the fix.  (VBUS *is* a real System OFF
   wake source on the nRF52840, see [reference 7](#references); it is simply not
   armed by this firmware.)

## Root cause

**The SoftDevice Controller and MPSL were still enabled when `SYSTEMOFF` was
written.**  That is a documented way to get an nRF52840 that never wakes again
from the `DETECT` (GPIO) wake-up:

* DevZone "Device not booting up after SystemOff (NRF52840)" — the reporter sees
  exactly this: *"When using the SoftDevice Controller stack, i.e. MPSL etc
  enabled, at times we enter SYSTEMOFF without calling `bt_disable` and
  `mpsl_uninit`.  There is a chance that our device does not seem to wake up
  again when using the GPIOTE PORT Detection."* ([ref 1](#references))
* DevZone "nRF52840 sometimes won't wake up" — reproduced on a DK, and the fix
  reported there is *"disabling BLE before going to sleep fixes the
  problem"*. ([ref 2](#references))

The controller keeps the radio, `TIMER0`, `RTC0`, the high-frequency clock
request and its own PPI/PPI-like plumbing alive; which of those happens to be
mid-flight when the core stops decides whether the wake-up survives.  That is
the randomness.

Our firmware is not nRF Connect SDK, so the equivalent of `bt_disable()` is the
two raw calls the Rust layers already expose:

```rust
nrf_sdc::raw::sdc_disable();   // controller: stop every radio role
nrf_mpsl::raw::mpsl_uninit();  // MPSL: release RTC0/TIMER0/clock
```

`mpsl_uninit` is what `Drop for MultiprotocolServiceLayer` in `nrf-mpsl` does
([ref 8](#references)), i.e. it is the intended shutdown, not a hack; it must
run *after* the controller is disabled and with interrupts masked, because
MPSL's handlers (`RADIO`, `TIMER0`, `RTC0`, `CLOCK_POWER`) are still in the
vector table and nothing may touch the stack afterwards.

## Why the **left** half, and why random

The left half is the split central (it connects to the right half and does
the typing for both), so at any moment it may hold

* the **host** link (HID over BLE) **and**
* an **outgoing** link to the right half, **and**
* an 8 s filtered **scan** every 3 s when that link is down.

The right half is only a peripheral: it advertises and serves.  So the left half
is far more likely to have the controller in an active role at the moment
`SYSTEMOFF` is written.

That alone would still be "random on both halves, more often on the left".  What
made it *reliably* live on the left was a second bug in the teardown: the deep
sleep path only asked Bluetooth to close its links

```rust
// before
if ble_up {                 // ble_up = the *host* link is up
    ble::request_sleep();
    ...
}
```

so a left half that was linked to the right half but **not** to a host skipped
`request_sleep()` entirely: the split link, its connection events and the scan
retry all stayed live, and System OFF was entered with the controller as busy as
it ever gets.  The right half has no such path — with no host link it is merely
advertising, and advertising alone turned out to be survivable.

## The fix

| where | what |
|---|---|
| `fw/src/power.rs` | new `disable_controller()` (`sdc_disable()`) and `stop_bluetooth()` (`mpsl_uninit()`); `sleep()` now disables the controller **while the host can still read the log** (20 ms flush), then detaches USB, masks interrupts, uninitializes MPSL, re-arms and verifies the matrix, and only then writes `SYSTEMOFF` |
| `fw/src/battery.rs` | the cutoff does the same (it cannot log — the cell is empty and there is no `await` left) |
| `fw/src/main.rs` | `ble::request_sleep()` is issued **unconditionally**, and the loop waits (bounded, 1.5 s) for **both** `CONNECTED` and `SPLIT_UP` to clear, then 200 ms |
| `fw/src/ble.rs` | the advertise loop selects against the sleep request, so the **advertising set is dropped** (a live set makes `sdc_disable` refuse); the split central's `connect()`/scan is selected against the sleep request, so a scan is abandoned instead of running into `SYSTEMOFF` |
| `fw/src/power.rs` | the read-only arming check stays: `sleep()` returns `false` (and logs `columns`/`P0.IN`/`PIN_CNF`) instead of powering down with a key held, so the latch hazard of [ref 4–6](#references) cannot silently spend the wake-up |

Verified on the left half with the log reader attached (2026-11-22, `fast-sleep`
+ `sleep-on-usb`, 60 s cycle):

```
49 INFO  light sleep over: 45 s without a key, powering down
50 INFO  no key press for 60906 ms: deep sleep
51 INFO  BLE: closing the split link for sleep      54 INFO  BLE: disconnected
52 INFO  BLE: split link down                       55 INFO  BLE: sleeping, advertising stopped
57 INFO  [host] disconnection event on handle 1, reason: Connection Terminated By Local Host
58 INFO  deep sleep: System OFF, the next key press boots the half again
59 INFO  power: controller disabled, MPSL goes down next
```

Line 59 is the new evidence: `sdc_disable()` returned success, MPSL went down
next, and the following key press booted the half — on the exact cycle that used
to leave it dead.

## Reading the next occurrence

The hand-off logs its verdict before the point of no return:

```
power: controller disabled, MPSL goes down next                      # healthy
power: sdc_disable failed (<code>): a role was still live, this half's System OFF wake-up is unproven
```

A non-zero `<code>` names the problem: something in the controller was still
live.  `sdc_disable` is the search term in the SDC API docs
([ref 9](#references)); the number is its return code.

After a suspected bad sleep, `RESETREAS` says what kind of boot this is — the
boot log prints it every time:

| bit | meaning |
|---|---|
| 16 (`OFF`) | came back from System OFF through `DETECT` (a key press) |
| 26 (`VBUS`) | came back from System OFF through the cable (not armed by us) |
| 2 (`SREQ`) | soft reset — e.g. the bootloader request |

A half that "did not wake" and shows neither 16 nor 26 never left System OFF.
Combine with what the LED did: R→G→B at the wake attempt means it *did* reset
(so the boot, not the wake, is the suspect); nothing at all means it never reset.

## Reproducing it cheaply

Two test-only features (never ship either):

```sh
cd firmware
FEATURES=fast-sleep ./build.sh both ble                  # 15 s light / 45 s deep
FEATURES=fast-sleep,sleep-on-usb ./build.sh both ble     # + sleeps with the cable in
```

`sleep-on-usb` exists because a wired half otherwise *never* sleeps (`!vbus`),
which also means the sleep path cannot be watched: the cable that carries the log
is the thing that keeps the half awake.  With it, one cycle is a minute and
`defmt-print -e <elf> serial --path /dev/ttyACMx` sees the whole hand-off.  The
half really does enter System OFF, so it comes back by a key press (or the reset
button), not by the host.

## References

Nordic's own material, in the order they matter here.  (DevZone links redirect to
the current forum URLs; the thread numbers are the stable part.)

1. **DevZone — "Device not booting up after SystemOff (NRF52840)"** — the report
   that matches this bug: `SYSTEMOFF` with SDC/MPSL enabled, then no wake-up on
   GPIOTE PORT detection.
   <https://devzone.nordicsemi.com/f/nordic-q-a/128668/device-not-booting-up-after-systemoff-nrf52840>
2. **DevZone — "nRF52840 sometimes won't wake up"** — same failure reproduced on
   an nRF52840-DK; "disabling BLE before going to sleep fixes the problem".
   <https://devzone.nordicsemi.com/f/nordic-q-a/102889/nrf52840-sometimes-won-t-wake-up>
3. **Nordic DevZone — "PIN_CNF Sense change state"** — a pin with `SENSE`
   configured can produce a System OFF wake-up regardless of the GPIOTE PORT
   interrupt being enabled (i.e. `INTENSET` is irrelevant at hand-off).
   <https://devzone.nordicsemi.com/f/nordic-q-a/89017/pin_cnf-sense-change-state>
4. **DevZone — "Wake from System OFF mode with USB Vbus"** — the answer that
   identifies the latch: "I had several inputs … with Sense enabled, thus the
   Detect latch was set on entering System Off mode.  This caused the wake up,
   not Vbus."
   <https://devzone.nordicsemi.com/f/nordic-q-a/49525/wake-from-system-off-mode-with-usb-vbus>
5. **XIAO forum — "To prevent spurious GPIO wake-up from DeepSleep"** — quotes
   the nRF52840 product spec §6.10.2 (PORT event) and the required ordering
   `INTENCLR.PORT` → configure `PIN_CNF.SENSE` → clear `EVENTS_PORT` →
   `INTENSET.PORT`, i.e. the latch has to be dropped deliberately.
   <https://forum.seeedstudio.com/t/to-prevent-spurious-gpio-wake-up-from-deepsleep-in-the-xiao-nrf52840/287941>
6. **nRF52840 Product Specification** — §5.3 System OFF (wake sources) and §6.10
   GPIOTE / §6.10.2 PORT event (`DETECT` is level based and latched; the matrix
   arming in `power.rs` relies on both).
   <https://files.seeedstudio.com/wiki/XIAO-BLE/Nano_BLE_MCU-nRF52840_PS_v1.1.pdf>
   (mirror: <https://cdn-learn.adafruit.com/assets/assets/000/092/427/original/nRF52840_PS_v1.1.pdf>)
7. **DevZone — "VBUS wakeup behaviour (also wake upon USB removal?)"** — VBUS is
   a System OFF wake source on the nRF52840 (see also `RESETREAS.VBUS`), which is
   why the "VBus cannot wake it" claim in earlier notes was wrong.
   <https://devzone.nordicsemi.com/f/nordic-q-a/61645/vbus-wakeup-behaviour---also-wake-upon-usb-removal>
8. **`nrf-mpsl` documentation** — `MultiprotocolServiceLayer::drop` calls
   `mpsl_uninit()`, i.e. that call *is* the documented shutdown of MPSL.
   <https://docs.rs/nrf-mpsl> and
   <https://docs.nordicsemi.com/bundle/ncs-latest/page/nrfxlib/mpsl/README.html>
9. **SoftDevice Controller documentation** — `sdc_enable()` / `sdc_disable()` and
   the controller's own requirements (this is where the return code from a failed
   `sdc_disable` is defined).
   <https://docs.nordicsemi.com/bundle/ncs-latest/page/nrfxlib/softdevice_controller/README.html>
10. **tweedegolf — "Rise and Shine: Putting the nRF52840 to sleep, and waking it
    back up"** — background on `SENSE`/`DETECT` and on the fact that a plain
    `nrf_gpio_cfg_input` never wakes anything (the `SENSE` field defaults to
    disabled).
    <https://tweedegolf.nl/en/blog/57/rise-and-shine-putting-the-nrf52840-to-sleep-and-waking-back-up/>

## Timeline of the hunt (so it is not repeated)

1. Reported as "the left side sometimes goes to deep sleep without enabling the
   events to wake up".  Reading the code showed both System OFF paths arm the
   matrix — and that the arming was never *verified*, and that the last matrix
   check was 1.5 s stale.  A read-only verification (plus a refusal path) was
   added; that hazard is real ([ref 4–6](#references)) but was not this bug.
2. A VBUS-wake arming was added on the side.  Both halves then stopped waking —
   the coincidence was the live controller, not the arming — so it was reverted
   and never came back.
3. The observation that the halves never slept *on the cable* turned out to be
   the `!vbus` rule, not a regression.  That is what led to `sleep-on-usb`, the
   instrument that made this bug visible at all: with it, the whole hand-off and
   every retry costs one minute instead of twelve.
4. With the log attached, the failing cycle showed the teardown running to
   `SYSTEM OFF` while the controller was demonstrably still busy — the split
   link closing only because the host link happened to be up — which pointed at
   MPSL/SDC, and Nordic's reports [1](#references) and [2](#references) name the
   fix.
