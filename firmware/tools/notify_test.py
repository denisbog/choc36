#!/usr/bin/env python3
"""Minimal HID notification test: connect, subscribe to both report characteristics
and print everything that arrives.  No reads (they are known to fail with 0x0e)."""
import asyncio
import sys

from bleak import BleakClient, BleakScanner

REPORT = "00002a4d-0000-1000-8000-00805f9b34fb"
SECONDS = 25.0


def cb(kind):
    def _h(_, data: bytearray):
        print(f"  notify {kind}: {bytes(data).hex()}")

    return _h


async def main() -> int:
    devs = await BleakScanner.discover(timeout=10.0, return_adv=True)
    target = None
    for dev, adv in devs.values():
        if "choc36" in (dev.name or "").lower():
            target = dev
            print(f"found {dev.name} [{dev.address}] rssi={adv.rssi}")
            break
    if target is None:
        print("no choc36 advertising")
        return 1

    async with BleakClient(target.address) as c:
        print("connected:", c.is_connected)
        reports = [ch for ch in c.services.characteristics.values() if str(ch.uuid) == REPORT]
        print(f"report characteristics: {len(reports)}")
        for i, ch in enumerate(reports):
            try:
                await c.start_notify(ch, cb(f"{i}@{ch.handle}"))
                print(f"  subscribed {ch.handle}")
            except Exception as e:  # noqa: BLE001
                print(f"  start_notify {ch.handle} FAILED: {e}")
        print(f"listening {SECONDS:.0f}s — press keys on the half now")
        await asyncio.sleep(SECONDS)
        for ch in reports:
            try:
                await c.stop_notify(ch)
            except Exception:  # noqa: BLE001
                pass
    print("done")
    return 0


sys.exit(asyncio.run(main()))
