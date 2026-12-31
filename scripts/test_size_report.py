"""Small in-memory PE fixtures keep the report tests independent of MSVC."""
from hashlib import sha256
import struct
import unittest
from unittest.mock import patch

from size_report import Image, ROOT, report, symbols


def image(name="native", raw_offset=512):
    data = bytearray(1024)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 60, 128)
    struct.pack_into("<4sHHI", data, 128, b"PE\0\0", 0x8664, 1, 0xCAFE)
    struct.pack_into("<H", data, 148, 240)
    struct.pack_into("<H", data, 152, 0x20B)
    struct.pack_into("<Q", data, 176, 0x140000000)
    section = b".text" if name == "native" else b"UPX1"
    struct.pack_into("<8s4I", data, 392, section, 48, 4096, 512, raw_offset)
    path = ROOT / f"{name}.exe"
    with patch.object(type(path), "read_bytes", return_value=data):
        result = Image(path)
    return result, sha256(data).hexdigest()


MAP = """ Timestamp is cafe
 0001:00000000 _RNvNtCs123_7sftpier2ui4draw 0000000140001000 f test.obj
 0001:00000000 folded 0000000140001000 f test.obj
 0001:00000020 connect 0000000140001020 f liblibssh2_sys-test:session.obj
 0002:00000004 data 0000000140002004 obj
"""


class SizeReport(unittest.TestCase):
    def setUp(self):
        self.native, self.native_hash = image()

    def test_folded_aliases_and_non_code_are_not_double_counted(self):
        rows = list(symbols(self.native, MAP))
        self.assertEqual([(row[0], row[4]) for row in rows],
                         [(32, "sftpier::ui::draw"), (16, "libssh2")])

    def test_rejects_wrong_timestamp_address_and_empty_map(self):
        for content in (MAP.replace("cafe", "bad"), MAP.replace("1020", "2020"),
                        " Timestamp is cafe\n"):
            with self.subTest(content=content), self.assertRaises(ValueError):
                list(symbols(self.native, content))

    def test_disk_sizes_include_padding_but_symbol_totals_do_not(self):
        packed, packed_hash = image("packed")
        rows = list(symbols(self.native, MAP))
        text = report(self.native, packed, rows)
        for value in (self.native_hash, packed_hash, ".text 0.5", "UPX1 0.5", "66.7%"):
            self.assertIn(value, text)
        with self.assertRaises(ValueError):
            report(self.native, packed, rows[:-1])

    def test_rejects_sections_overlapping_headers_or_extending_past_eof(self):
        for offset in (16, 513):
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                image(raw_offset=offset)


if __name__ == "__main__":
    unittest.main()
