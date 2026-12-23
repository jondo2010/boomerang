#!/usr/bin/env python3
"""Check RP2350 Arm ELF load segments against the Pico package memory regions."""

import struct
import sys
import tomllib
from pathlib import Path


def count_bytes(ranges, regions):
    """Check placement and count unique bytes in the load ranges."""
    used = 0
    previous_end = 0
    for start, end in sorted(ranges):
        if not any(base <= start < end <= base + size for base, size in regions):
            raise ValueError(f"range {start:#010x}..{end:#010x} exceeds its memory region")
        used += max(0, end - max(start, previous_end))
        previous_end = max(previous_end, end)
    return used


def check(elf, manifest):
    """Read loadable ranges from a little-endian 32-bit Arm executable."""
    if elf[:6] != b"\x7fELF\x01\x01" or struct.unpack_from("<HH", elf, 16) != (2, 40):
        raise ValueError("expected an RP2350 Arm ELF executable")
    offset = struct.unpack_from("<I", elf, 28)[0]
    entry_size, entry_count = struct.unpack_from("<HH", elf, 42)
    if entry_size < 32 or offset + entry_size * entry_count > len(elf):
        raise ValueError("invalid program header table")
    regions = {
        name: [tuple(int(value, 0) for value in region.split(":")) for region in items]
        for name, items in manifest["package"]["metadata"]["boomerang"]["resources"].items()
    }
    flash, ram = [], []
    for index in range(entry_count):
        kind, file_offset, virtual, physical, file_size, memory_size = struct.unpack_from(
            "<6I", elf, offset + index * entry_size
        )
        if kind != 1:
            continue
        if file_size > memory_size or (file_size and file_offset + file_size > len(elf)):
            raise ValueError("invalid load segment extent")
        if file_size:
            flash.append((physical, physical + file_size))
        if memory_size and physical != virtual:
            ram.append((virtual, virtual + memory_size))
        elif memory_size > file_size:
            ram.append((virtual + file_size, virtual + memory_size))
    if not flash or not ram:
        raise ValueError("expected linked flash and RAM ranges")
    print(f"Flash load bytes = {count_bytes(flash, regions['flash'])}")
    print(f"Linked RAM bytes = {count_bytes(ram, regions['ram'])}")


if __name__ == "__main__":
    try:
        artifact = Path(sys.argv[1]).read_bytes()
        with Path(__file__).with_name("Cargo.toml").open("rb") as config:
            check(artifact, tomllib.load(config))
    except (OSError, ValueError, struct.error) as error:
        sys.exit(f"Linked memory check failed. {error}")
