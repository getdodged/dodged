#!/usr/bin/env python3
"""The digests a launcher release is compared by: BLAKE3, SHA-256, Authenticode.

    python -I tools/launcher_digest.py FILE...

BLAKE3 names a file in `content.json`. The Authenticode SHA-256 of a PE image
is what a signature covers: it stays the same when the author signs the built
EXE, so a signed release is compared by it. Plain Python, no packages: the
reviewer's check does not depend on the code it checks.
"""
from __future__ import annotations

import hashlib
from pathlib import Path
import struct
import sys

M = 0xFFFFFFFF
IV = (0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19)
CHUNK_START, CHUNK_END, PARENT, ROOT = 1, 2, 4, 8


def _rounds() -> tuple:
    """The message word order of each of the 7 rounds."""
    order, rounds = tuple(range(16)), []
    for _ in range(7):
        rounds.append(order)
        order = tuple(order[i] for i in (2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8))
    return tuple(rounds)


ROUNDS = _rounds()


def _compress(cv: tuple, block: bytes, counter: int, length: int, flags: int) -> tuple:
    """The BLAKE3 compression function: the new chaining value (8 words)."""
    m = struct.unpack("<16I", block)
    v0, v1, v2, v3, v4, v5, v6, v7 = cv
    v8, v9, v10, v11 = IV[:4]
    v12, v13, v14, v15 = counter & M, counter >> 32, length, flags
    for s in ROUNDS:
        v0 = v0 + v4 + m[s[0]] & M; v12 ^= v0; v12 = ((v12 >> 16) | (v12 << 16)) & M
        v8 = v8 + v12 & M; v4 ^= v8; v4 = ((v4 >> 12) | (v4 << 20)) & M
        v0 = v0 + v4 + m[s[1]] & M; v12 ^= v0; v12 = ((v12 >> 8) | (v12 << 24)) & M
        v8 = v8 + v12 & M; v4 ^= v8; v4 = ((v4 >> 7) | (v4 << 25)) & M
        v1 = v1 + v5 + m[s[2]] & M; v13 ^= v1; v13 = ((v13 >> 16) | (v13 << 16)) & M
        v9 = v9 + v13 & M; v5 ^= v9; v5 = ((v5 >> 12) | (v5 << 20)) & M
        v1 = v1 + v5 + m[s[3]] & M; v13 ^= v1; v13 = ((v13 >> 8) | (v13 << 24)) & M
        v9 = v9 + v13 & M; v5 ^= v9; v5 = ((v5 >> 7) | (v5 << 25)) & M
        v2 = v2 + v6 + m[s[4]] & M; v14 ^= v2; v14 = ((v14 >> 16) | (v14 << 16)) & M
        v10 = v10 + v14 & M; v6 ^= v10; v6 = ((v6 >> 12) | (v6 << 20)) & M
        v2 = v2 + v6 + m[s[5]] & M; v14 ^= v2; v14 = ((v14 >> 8) | (v14 << 24)) & M
        v10 = v10 + v14 & M; v6 ^= v10; v6 = ((v6 >> 7) | (v6 << 25)) & M
        v3 = v3 + v7 + m[s[6]] & M; v15 ^= v3; v15 = ((v15 >> 16) | (v15 << 16)) & M
        v11 = v11 + v15 & M; v7 ^= v11; v7 = ((v7 >> 12) | (v7 << 20)) & M
        v3 = v3 + v7 + m[s[7]] & M; v15 ^= v3; v15 = ((v15 >> 8) | (v15 << 24)) & M
        v11 = v11 + v15 & M; v7 ^= v11; v7 = ((v7 >> 7) | (v7 << 25)) & M
        v0 = v0 + v5 + m[s[8]] & M; v15 ^= v0; v15 = ((v15 >> 16) | (v15 << 16)) & M
        v10 = v10 + v15 & M; v5 ^= v10; v5 = ((v5 >> 12) | (v5 << 20)) & M
        v0 = v0 + v5 + m[s[9]] & M; v15 ^= v0; v15 = ((v15 >> 8) | (v15 << 24)) & M
        v10 = v10 + v15 & M; v5 ^= v10; v5 = ((v5 >> 7) | (v5 << 25)) & M
        v1 = v1 + v6 + m[s[10]] & M; v12 ^= v1; v12 = ((v12 >> 16) | (v12 << 16)) & M
        v11 = v11 + v12 & M; v6 ^= v11; v6 = ((v6 >> 12) | (v6 << 20)) & M
        v1 = v1 + v6 + m[s[11]] & M; v12 ^= v1; v12 = ((v12 >> 8) | (v12 << 24)) & M
        v11 = v11 + v12 & M; v6 ^= v11; v6 = ((v6 >> 7) | (v6 << 25)) & M
        v2 = v2 + v7 + m[s[12]] & M; v13 ^= v2; v13 = ((v13 >> 16) | (v13 << 16)) & M
        v8 = v8 + v13 & M; v7 ^= v8; v7 = ((v7 >> 12) | (v7 << 20)) & M
        v2 = v2 + v7 + m[s[13]] & M; v13 ^= v2; v13 = ((v13 >> 8) | (v13 << 24)) & M
        v8 = v8 + v13 & M; v7 ^= v8; v7 = ((v7 >> 7) | (v7 << 25)) & M
        v3 = v3 + v4 + m[s[14]] & M; v14 ^= v3; v14 = ((v14 >> 16) | (v14 << 16)) & M
        v9 = v9 + v14 & M; v4 ^= v9; v4 = ((v4 >> 12) | (v4 << 20)) & M
        v3 = v3 + v4 + m[s[15]] & M; v14 ^= v3; v14 = ((v14 >> 8) | (v14 << 24)) & M
        v9 = v9 + v14 & M; v4 ^= v9; v4 = ((v4 >> 7) | (v4 << 25)) & M
    return v0 ^ v8, v1 ^ v9, v2 ^ v10, v3 ^ v11, v4 ^ v12, v5 ^ v13, v6 ^ v14, v7 ^ v15


def _chunk(chunk: bytes, counter: int) -> tuple:
    """The last block of a chunk of up to 1024 bytes, not compressed yet."""
    cv, last = IV, max(len(chunk) - 1, 0) // 64
    for i in range(last):
        cv = _compress(cv, chunk[64 * i:64 * i + 64], counter, 64, 0 if i else CHUNK_START)
    block = chunk[64 * last:]
    return cv, block.ljust(64, b"\0"), counter, len(block), (0 if last else CHUNK_START) | CHUNK_END


def _parent(left: tuple, right: tuple) -> tuple:
    return IV, struct.pack("<16I", *left, *right), 0, 64, PARENT


def blake3(data: bytes) -> str:
    """BLAKE3 (32 bytes, hex) of `data`."""
    stack, node = [], _chunk(data[:1024], 0)
    for counter in range(1, -(-len(data) // 1024)):
        # `counter` chunks are complete: merge the subtrees that are full.
        cv, total = _compress(*node), counter
        while total & 1 == 0:
            cv, total = _compress(*_parent(stack.pop(), cv)), total >> 1
        stack.append(cv)
        node = _chunk(data[1024 * counter:1024 * counter + 1024], counter)
    while stack:
        node = _parent(stack.pop(), _compress(*node))
    cv, block, counter, length, flags = node
    return struct.pack("<8I", *_compress(cv, block, counter, length, flags | ROOT)).hex()


def authenticode(data: bytes) -> str | None:
    """Authenticode SHA-256 of a PE image; None — not a PE image.

    By Microsoft's «Windows Authenticode Portable Executable Signature
    Format»: the file without the CheckSum field, the certificate table entry
    of the data directory and the certificates themselves. A range outside
    the file gives None, and so does a certificate table that is not
    WIN_CERTIFICATE entries (revision 2.0, 8-aligned) running exactly to the
    end of the file: bytes appended to a PE are not taken for a signature.
    The same rule is `authenticode::digest` of the launcher.
    """
    def part(start: int, end: int) -> bytes:
        if not 0 <= start <= end <= len(data):
            raise struct.error("a range outside the file")
        return data[start:end]

    try:
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        if data[:2] != b"MZ" or data[pe:pe + 4] != b"PE\0\0":
            return None
        sections, optional_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
        optional = pe + 24
        magic = struct.unpack_from("<H", data, optional)[0]
        if magic not in (0x10B, 0x20B):
            return None
        checksum = optional + 64
        headers = struct.unpack_from("<I", data, optional + 60)[0]
        entry = optional + (112 if magic == 0x20B else 96) + 8 * 4
        address, certificates = struct.unpack_from("<II", data, entry)
        if certificates:
            if address + certificates != len(data) or address % 8:
                return None
            at = address
            while at < len(data):
                length, revision = struct.unpack_from("<IH", data, at)
                if length < 8 or revision != 0x0200:
                    return None
                at += -(-length // 8) * 8
            if at != len(data):
                return None
        digest = hashlib.sha256()
        digest.update(part(0, checksum))
        digest.update(part(checksum + 4, entry))
        digest.update(part(entry + 8, headers))
        table, hashed = optional + optional_size, headers
        raw = sorted(struct.unpack_from("<II", data, table + 40 * i + 16)[::-1] for i in range(sections))
        for pointer, size in raw:
            digest.update(part(pointer, pointer + size))
            hashed += size
        digest.update(part(hashed, len(data) - certificates))
        return digest.hexdigest()
    except struct.error:
        return None


def digests(path: Path) -> dict:
    """Size, BLAKE3 and SHA-256 of a file; the Authenticode digest of a PE."""
    data = path.read_bytes()
    record = {"bytes": len(data), "blake3": blake3(data), "sha256": hashlib.sha256(data).hexdigest()}
    if (pe := authenticode(data)) is not None:
        record["authenticode"] = pe
    return record


def lines(name: str, record: dict) -> str:
    text = f"{name}\n  байт          {record['bytes']}\n  BLAKE3        {record['blake3']}\n  SHA-256       {record['sha256']}"
    if "authenticode" in record:
        text += f"\n  Authenticode  {record['authenticode']}  (SHA-256 PE без подписи)"
    return text


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    for argument in sys.argv[1:]:
        print(lines(argument, digests(Path(argument))))
