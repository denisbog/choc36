#!/usr/bin/env python3
"""Check the choc36 BLE HID peripheral from a Linux host.

usage: python3 tools/ble_check.py [name-substring] [--seconds N]

Connects with BlueZ (via bleak), prints the HID service, subscribes to the
keyboard/mouse input reports and waits for notifications.  The firmware sends an
empty report shortly after connecting, so a notification should arrive even
without pressing a key.
"""
import asyncio
import sys

from bleak import BleakClient, BleakScanner

HID_SERVICE = "00001812-0000-1000-8000-00805f9b34fb"
REPORT_MAP = "00002a4b-0000-1000-8000-00805f9b34fb"
HID_INFO = "00002a4a-0000-1000-8000-00805f9b34fb"
REPORT = "00002a4d-0000-1000-8000-00805f9b34fb"


async def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    want = args[0] if args else "choc36"
    seconds = 15.0
    for i, a in enumerate(sys.argv):
        if a == "--seconds" and i + 1 < len(sys.argv):
            seconds = float(sys.argv[i + 1])

    print(f"scanning for {want!r} ...")
    devices = await BleakScanner.discover(timeout=8.0, return_adv=True)
    target = None
    for dev, adv in devices.values():
        if want.lower() in (dev.name or "").lower():
            target = dev
            print(f"found {dev.name!r} [{dev.address}] rssi={adv.rssi}")
            break
    if target is None:
        print("device not found (is it advertising?)")
        return 1

    async with BleakClient(target) as client:
        print(f"connected: {client.is_connected}")
        reports = []
        for service in client.services:
            if service.uuid.lower() != HID_SERVICE:
                continue
            for ch in service.characteristics:
                props = ",".join(ch.properties)
                print(f"  char {ch.uuid} [{props}]")
                if ch.uuid.lower() == REPORT:
                    reports.append(ch)
        if not reports:
            print("no HID input report characteristic found")
            return 1

        info = client.services.get_characteristic(HID_INFO)
        if info:
            print("hid information:", bytes(await client.read_gatt_char(info)).hex())
        desc = client.services.get_characteristic(REPORT_MAP)
        if desc:
            value = bytes(await client.read_gatt_char(desc))
            print(f"report map: {len(value)} bytes, starts {value[:8].hex()}")

        got = []

        def on_report(_char, data: bytearray) -> None:
            got.append(bytes(data))
            print("  notification:", bytes(data).hex())

        for ch in reports:
            await client.start_notify(ch, on_report)

        print(f"waiting {seconds:.0f}s for notifications ...")
        for _ in range(int(seconds * 10)):
            if got:
                break
            await asyncio.sleep(0.1)

        for ch in reports:
            try:
                await client.stop_notify(ch)
            except Exception:
                pass

        if got:
            print(f"OK: {len(got)} HID report(s) received over BLE")
            return 0
        print("no reports received")
        return 2


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
