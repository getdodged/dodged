"""The digests of tools/launcher_digest.py: BLAKE3 by the published vectors,
Authenticode on a broken or padded PE — None, as in Rust.

The Authenticode cases are in `authenticode::digest` of the launcher too
(launcher/src-tauri/src/authenticode.rs). The PE is this Python's own EXE.
"""
import importlib.util
from pathlib import Path
import struct
import sys
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "launcher_digest.py"
spec = importlib.util.spec_from_file_location("launcher_digest", SOURCE)
digest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(digest)


def entry_of(exe: bytes) -> int:
    """The offset of the certificate table entry of the data directory."""
    optional = struct.unpack_from("<I", exe, 0x3C)[0] + 24
    magic = struct.unpack_from("<H", exe, optional)[0]
    return optional + (112 if magic == 0x20B else 96) + 8 * 4


def with_table(exe: bytes, table: bytes) -> bytes:
    """`exe` with `table` appended and named as its certificate table."""
    signed = bytearray(exe + table)
    struct.pack_into("<II", signed, entry_of(exe), len(exe), len(table))
    return bytes(signed)


class Blake3Tests(unittest.TestCase):
    def test_published_vectors(self):
        # The official test vectors (input byte i is i % 251): one block, one chunk + 1, a tree of 4.
        vectors = {
            0: "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
            1: "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213",
            1025: "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
            4097: "9b4052b38f1c5fc8b1f9ff7ac7b27cd242487b3d890d15c96a1c25b8aa0fb995",
        }
        for length, expected in vectors.items():
            with self.subTest(length=length):
                self.assertEqual(digest.blake3(bytes(i % 251 for i in range(length))), expected)


class AuthenticodeTests(unittest.TestCase):
    def setUp(self):
        exe = Path(sys.executable).read_bytes()
        self.assertIsNotNone(digest.authenticode(exe), "the EXE of Python is a PE image")
        # Without its signature, if it has one: the image as a build gives it.
        address, size = struct.unpack_from("<II", exe, entry_of(exe))
        unsigned = bytearray(exe[:address] if size else exe)
        struct.pack_into("<II", unsigned, entry_of(exe), 0, 0)
        self.exe, self.unsigned = exe, bytes(unsigned)
        self.assertEqual(len(self.unsigned) % 8, 0)
        self.assertEqual(digest.authenticode(self.exe), digest.authenticode(self.unsigned))

    def test_a_cut_file_is_not_hashed(self):
        self.assertIsNone(digest.authenticode(self.unsigned[:len(self.unsigned) // 2]))

    def test_certificates_larger_than_the_file_are_refused(self):
        broken = bytearray(self.unsigned)
        struct.pack_into("<I", broken, entry_of(self.unsigned) + 4, len(self.unsigned))
        self.assertIsNone(digest.authenticode(bytes(broken)))

    def test_a_signature_leaves_the_digest(self):
        certificate = struct.pack("<IHH", 64, 0x0200, 0x0002) + b"\xa5" * 56
        self.assertEqual(digest.authenticode(with_table(self.unsigned, certificate)),
                         digest.authenticode(self.unsigned))

    def test_bytes_appended_are_not_a_signature(self):
        self.assertIsNone(digest.authenticode(with_table(self.unsigned, b"\xef" * 17000)))
        # A table that does not reach the end of the file, or starts off the 8-byte grid.
        certificate = struct.pack("<IHH", 64, 0x0200, 0x0002) + b"\xa5" * 56
        self.assertIsNone(digest.authenticode(with_table(self.unsigned, certificate) + b"\0" * 8))
        shifted = bytearray(with_table(self.unsigned + b"\0" * 4, certificate))
        self.assertIsNone(digest.authenticode(bytes(shifted)))


if __name__ == "__main__":
    unittest.main()
