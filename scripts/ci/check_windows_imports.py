#!/usr/bin/env python3
"""Fail when a Windows binary links a library of the desktop.

The loader maps every library in the import table each time the program starts,
and `shell32.dll` alone brings in about ten more. One call in one dependency is
enough: `SHGetKnownFolderPath`, to find the home folder, cost 3 MB of memory and
the time to load them in every run.

usage: check_windows_imports.py <program.exe>...
"""

from __future__ import annotations

import struct
import sys
from pathlib import Path

DESKTOP = {"combase.dll", "gdi32.dll", "ole32.dll", "oleaut32.dll", "shell32.dll", "shlwapi.dll", "user32.dll"}


def imports(image: bytes) -> list[str]:
    """The libraries in the import table of a 64-bit PE file, in lower case."""
    (header,) = struct.unpack_from("<I", image, 0x3C)
    if image[header : header + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    (sections,) = struct.unpack_from("<H", image, header + 6)
    (optional_size,) = struct.unpack_from("<H", image, header + 20)
    optional = header + 24
    if struct.unpack_from("<H", image, optional) != (0x20B,):
        raise ValueError("not a 64-bit PE file")
    (table,) = struct.unpack_from("<I", image, optional + 120)

    def offset(address: int) -> int:
        for number in range(sections):
            section = optional + optional_size + 40 * number
            _, start, size, file_start = struct.unpack_from("<IIII", image, section + 8)
            if start <= address < start + size:
                return address - start + file_start
        raise ValueError(f"address {address:#x} is in no section")

    found = []
    at = offset(table) if table else None
    while at is not None:
        (name,) = struct.unpack_from("<I", image, at + 12)
        if not name:
            break
        start = offset(name)
        found.append(image[start : image.index(b"\0", start)].decode("ascii").lower())
        at += 20
    return found


def main(paths: list[str]) -> int:
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    failed = False
    for path in paths:
        found = imports(Path(path).read_bytes())
        desktop = sorted(DESKTOP.intersection(found))
        print(f"{path}: {len(found)} libraries, of the desktop: {', '.join(desktop) or 'none'}")
        failed |= bool(desktop) or not found
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
