"""Contract tests for scripts/ci/check_windows_imports.py against a hand-made program."""

import contextlib
import io
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_windows_imports as subject  # noqa: E402

HEADER, SECTION, FILE = 0x80, 0x3000, 0x400


def program(*libraries: str) -> bytes:
    """A PE file of one section that holds the import table of `libraries`."""
    names = 20 * (len(libraries) + 1)
    table, text = b"", b""
    for library in libraries:
        table += struct.pack("<IIIII", 0, 0, 0, SECTION + names + len(text), 0)
        text += library.encode() + b"\0"
    body = table.ljust(names, b"\0") + text
    optional = struct.pack("<H", 0x20B).ljust(120, b"\0") + struct.pack("<II", SECTION, names)
    optional = optional.ljust(240, b"\0")
    image = b"MZ".ljust(0x3C, b"\0") + struct.pack("<I", HEADER)
    image = image.ljust(HEADER, b"\0") + b"PE\0\0"
    image += struct.pack("<HHIIIHH", 0x8664, 1, 0, 0, 0, len(optional), 0) + optional
    image += b".rdata\0\0" + struct.pack("<IIII", len(body), SECTION, len(body), FILE) + b"\0" * 16
    return image.ljust(FILE, b"\0") + body


class WindowsImports(unittest.TestCase):
    def check(self, *libraries: str) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "agent.exe")
            path.write_bytes(program(*libraries))
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                code = subject.main([str(path)])
        return code, output.getvalue()

    def test_a_program_of_the_console_passes(self) -> None:
        code, output = self.check("KERNEL32.dll", "ws2_32.dll")
        self.assertEqual(code, 0)
        self.assertIn("2 libraries, of the desktop: none", output)

    def test_a_library_of_the_desktop_fails_in_any_case(self) -> None:
        code, output = self.check("KERNEL32.dll", "Shell32.DLL", "ws2_32.dll")
        self.assertEqual(code, 1)
        self.assertIn("of the desktop: shell32.dll", output)

    def test_a_program_without_a_readable_table_fails(self) -> None:
        self.assertEqual(self.check()[0], 1)
        with self.assertRaises(ValueError):
            subject.imports(b"MZ".ljust(0x40, b"\0") + b"not a program")


if __name__ == "__main__":
    unittest.main()
