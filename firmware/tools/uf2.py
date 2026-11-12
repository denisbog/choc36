#!/usr/bin/env python3
"""Wrap a raw firmware binary in a UF2 image for the nRF52 UF2 bootloader.

usage:
  python3 tools/uf2.py firmware.bin firmware.uf2 [--base 0x27000]

The Adafruit/Seeed nRF52 bootloader ("double tap reset" -> USB mass storage)
accepts UF2 files for the nRF52840 family (ID 0xADA52840).  The application has
to be linked at 0x27000, which is what `fw/memory.x` does, and that is also the
default `--base` here.
"""
import argparse
import struct
import sys

MAGIC_START0 = 0x0A324655
MAGIC_START1 = 0x9E5D5157
MAGIC_END = 0x0AB16F30
FLAG_FAMILY_ID_PRESENT = 0x00002000
FAMILY_NRF52840 = 0xADA52840

PAYLOAD = 256  # bytes of firmware per UF2 block
BLOCK = 512  # UF2 block size


def convert(data: bytes, base: int) -> bytes:
    blocks = [data[i:i + PAYLOAD] for i in range(0, len(data), PAYLOAD)]
    out = bytearray()
    for number, chunk in enumerate(blocks):
        chunk = chunk + b"\x00" * (PAYLOAD - len(chunk))
        header = struct.pack(
            "<IIIIIIII",
            MAGIC_START0,
            MAGIC_START1,
            FLAG_FAMILY_ID_PRESENT,
            base + number * PAYLOAD,
            PAYLOAD,
            number,
            len(blocks),
            FAMILY_NRF52840,
        )
        block = header + chunk
        block += b"\x00" * (BLOCK - 4 - len(block))  # 4 = trailing magic
        block += struct.pack("<I", MAGIC_END)
        assert len(block) == BLOCK
        out += block
    return bytes(out)


def verify(uf2: bytes, base: int) -> None:
    assert len(uf2) % BLOCK == 0
    count = len(uf2) // BLOCK
    for number in range(count):
        block = uf2[number * BLOCK:(number + 1) * BLOCK]
        fields = struct.unpack("<IIIIIIII", block[:32])
        assert fields[0] == MAGIC_START0 and fields[1] == MAGIC_START1
        assert struct.unpack("<I", block[-4:])[0] == MAGIC_END
        assert fields[3] == base + number * PAYLOAD, "bad target address"
        assert fields[5] == number and fields[6] == count, "bad block numbering"
        assert fields[7] == FAMILY_NRF52840
    print("uf2 ok: %d blocks, %d bytes at 0x%05x" % (count, count * PAYLOAD, base))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("input")
    ap.add_argument("output")
    ap.add_argument("--base", default="0x27000")
    args = ap.parse_args()

    base = int(args.base, 0)
    data = open(args.input, "rb").read()
    if not data:
        print("%s is empty" % args.input, file=sys.stderr)
        return 1
    uf2 = convert(data, base)
    open(args.output, "wb").write(uf2)
    verify(uf2, base)
    return 0


if __name__ == "__main__":
    sys.exit(main())
