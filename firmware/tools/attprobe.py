#!/usr/bin/env python3
"""ATT-level probe of the choc36 BLE HID service (one connection, no cache).

Prints every service/characteristic/descriptor with its handle and flags, reads
every value it is allowed to read, then tries StartNotify on the report
characteristics.  Every step's result/error is printed so a failure can be
attributed to a specific attribute.
"""
import asyncio
import sys

from dbus_fast.aio import MessageBus
from dbus_fast import BusType, Variant

BLUEZ = "org.bluez"
OM = "org.freedesktop.DBus.ObjectManager"
PROPS = "org.freedesktop.DBus.Properties"
DEV = "org.bluez.Device1"
GATT_CHR = "org.bluez.GattCharacteristic1"
GATT_DESC = "org.bluez.GattDescriptor1"

ADDR = sys.argv[1] if len(sys.argv) > 1 else "FF:E4:05:08:8F:FE"
DEV_PATH = "/org/bluez/hci0/dev_" + ADDR.replace(":", "_")


async def main() -> int:
    bus = await MessageBus(bus_type=BusType.SYSTEM).connect()
    om = bus.get_proxy_object(BLUEZ, "/", await bus.introspect(BLUEZ, "/"))
    objects = await om.get_interface(OM).call_get_managed_objects()

    async def _iface(path, name):
        xml = await bus.introspect(BLUEZ, path)
        return bus.get_proxy_object(BLUEZ, path, xml).get_interface(name)

    def prop(iface, path, name, default=None):
        o = objects.get(path, {}).get(iface, {})
        v = o.get(name)
        return v.value if isinstance(v, Variant) else (v if v is not None else default)

    # -- connect ---------------------------------------------------------
    d1 = await _iface(DEV_PATH, DEV)
    if not prop(DEV, DEV_PATH, "Connected", False):
        try:
            await d1.call_connect()
        except Exception as e:  # noqa: BLE001
            print(f"connect: {e}")
    for _ in range(40):
        if prop(DEV, DEV_PATH, "ServicesResolved", False):
            break
        await asyncio.sleep(0.25)
    print(f"connected={prop(DEV, DEV_PATH, 'Connected')} "
          f"resolved={prop(DEV, DEV_PATH, 'ServicesResolved')}")

    # -- inventory -------------------------------------------------------
    rows = []
    for path, ifaces in objects.items():
        if not path.startswith(DEV_PATH + "/"):
            continue
        if GATT_CHR in ifaces:
            rows.append((prop(GATT_CHR, path, "Handle", 0), "char", path))
        elif GATT_DESC in ifaces:
            rows.append((prop(GATT_DESC, path, "Handle", 0), "desc", path))
    rows.sort()

    print("\nhandle kind uuid                                     flags")
    for handle, kind, path in rows:
        iface = GATT_CHR if kind == "char" else GATT_DESC
        uuid = prop(iface, path, "UUID", "?")
        flags = prop(iface, path, "Flags", [])
        print(f"{handle:6} {kind:5} {uuid:40} {' '.join(flags)}")

    # -- reads -----------------------------------------------------------
    print("\n--- ReadValue")
    for handle, kind, path in rows:
        iface = GATT_CHR if kind == "char" else GATT_DESC
        if "read" not in (prop(iface, path, "Flags", []) or []):
            continue
        api = await _iface(path, iface)
        try:
            val = await api.call_read_value({})
            raw = bytes(val)
            print(f"{handle:6} ok   {raw.hex()[:64]}")
        except Exception as e:  # noqa: BLE001
            print(f"{handle:6} FAIL {e}")
            if prop(DEV, DEV_PATH, "Connected", False) is False:
                print("       (link dropped)")
                return 1

    # -- notifications ---------------------------------------------------
    print("\n--- StartNotify")
    for handle, kind, path in rows:
        if kind != "char":
            continue
        if "notify" not in (prop(GATT_CHR, path, "Flags", []) or []):
            continue
        api = await _iface(path, GATT_CHR)
        try:
            await api.call_start_notify()
            print(f"{handle:6} ok   notifying={prop(GATT_CHR, path, 'Notifying')}")
        except Exception as e:  # noqa: BLE001
            print(f"{handle:6} FAIL {e}")

    await asyncio.sleep(1.0)
    await d1.call_disconnect()
    print("\ndisconnected")
    return 0


sys.exit(asyncio.run(main()))
