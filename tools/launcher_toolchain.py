#!/usr/bin/env python3
"""The pinned toolchain of the launcher release: download, check SHA-256, unpack.

    python -I tools/launcher_toolchain.py [--toolchain DIR]

The list is tools/launcher-toolchain.json: the archives of Rust, llvm-mingw and
node with their addresses, SHA-256 and sizes. Each part is unpacked to
DIR/<part>-<version> (DIR is .toolchain next to tools/ by default); a part
that is already there is not downloaded again. Nothing outside DIR is touched:
no rustup, no cargo home, no PATH of the user.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import shutil
import sys
import tarfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
LIST = Path(__file__).with_name("launcher-toolchain.json")
# The parts a list may name and the official source each one comes from: a
# list cannot send the builder for a compiler to another site.
OFFICIAL = {
    "rust": "https://static.rust-lang.org/dist/",
    "llvm-mingw": "https://github.com/mstorsjo/llvm-mingw/releases/download/",
    "node": "https://nodejs.org/dist/",
}
STAMP = ".archives"
# The one host and target of a release: a list cannot name others.
TARGET = "x86_64-pc-windows-gnullvm"


def read_list(path: Path = LIST) -> dict:
    """The list, checked: only the known parts, only their official sources."""
    listed = json.loads(path.read_text(encoding="utf-8"))
    if listed["host"] != TARGET or listed["target"] != TARGET:
        raise ValueError(f"список toolchain должен называть хост и цель {TARGET}")
    parts = listed["parts"]
    if set(parts) != set(OFFICIAL):
        raise ValueError(f"список toolchain должен называть ровно {sorted(OFFICIAL)}")
    for name, part in parts.items():
        if not re.fullmatch(r"[0-9A-Za-z][0-9A-Za-z.]*", part["version"]):
            raise ValueError(f"{name}: версия записана неверно")
        if type(part["strip"]) is not int or not isinstance(part["bin"], str) or not part["archives"]:
            raise ValueError(f"{name}: запись части неполная")
        for archive in part["archives"]:
            if not archive["url"].startswith(OFFICIAL[name]) or ".." in archive["url"]:
                raise ValueError(f"{name}: архив не с официального адреса {OFFICIAL[name]}")
            if not re.fullmatch(r"[0-9a-f]{64}", archive["sha256"]) or type(archive["size"]) is not int:
                raise ValueError(f"{name}: у архива нет SHA-256 или размера")
    return listed


def folder(toolchain: Path, name: str, part: dict) -> Path:
    return toolchain / f"{name}-{part['version']}"


def stamp(part: dict) -> str:
    return "".join(archive["sha256"] + "\n" for archive in part["archives"])


def sha256_of(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fetch(archive: dict, downloads: Path) -> Path:
    """The archive in `downloads`, with the pinned size and SHA-256."""
    path = downloads / archive["url"].rsplit("/", 1)[1]
    if path.is_file() and path.stat().st_size == archive["size"] and sha256_of(path) == archive["sha256"]:
        return path
    print(f"  скачиваю {archive['url']} ({archive['size']} байт)", flush=True)
    downloads.mkdir(parents=True, exist_ok=True)
    digest, size = hashlib.sha256(), 0
    with urllib.request.urlopen(archive["url"], timeout=120) as response, path.open("wb") as output:
        while size <= archive["size"] and (chunk := response.read(1 << 20)):
            digest.update(chunk)
            output.write(chunk)
            size += len(chunk)
    if size != archive["size"] or digest.hexdigest() != archive["sha256"]:
        path.unlink()
        raise ValueError(
            f"архив {path.name} не совпал с закреплённым: ожидались {archive['size']} байт и SHA-256 "
            f"{archive['sha256']}, получены {size} байт и {digest.hexdigest()}")
    print(f"  SHA-256 совпал: {archive['sha256']}", flush=True)
    return path


def members(archive: Path):
    """(path inside the archive, stream) of every file of a .zip or a .tar.*."""
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as packed:
            for info in packed.infolist():
                if not info.is_dir():
                    with packed.open(info) as stream:
                        yield info.filename, stream
    else:
        with tarfile.open(archive) as packed:
            for info in packed:
                if info.isfile():
                    yield info.name, packed.extractfile(info)
                elif not info.isdir():
                    raise ValueError(f"{archive.name}: {info.name} — не файл и не папка")


def unpack(archive: Path, strip: int, dest: Path) -> None:
    """Files of `archive` without their first `strip` path components."""
    for name, stream in members(archive):
        parts = PurePosixPath(name.replace("\\", "/")).parts[strip:]
        if not parts:
            continue
        if any(part in ("..", "/") or ":" in part for part in parts):
            raise ValueError(f"{archive.name}: недопустимый путь {name}")
        output = dest.joinpath(*parts)
        output.parent.mkdir(parents=True, exist_ok=True)
        with output.open("wb") as out:
            shutil.copyfileobj(stream, out, 1 << 20)


def ensure(listed: dict, toolchain: Path, offline: bool = False) -> dict[str, Path]:
    """Every part of the list unpacked under `toolchain`: its `bin` folders.

    A part lies in <part>-<version> with the SHA-256 of its archives written
    last; a folder without that record is unpacked anew.
    """
    bins = {}
    for name, part in listed["parts"].items():
        home = folder(toolchain, name, part)
        bins[name] = home / part["bin"]
        record = home / STAMP
        if record.is_file() and record.read_text(encoding="ascii") == stamp(part):
            print(f"{name} {part['version']}: на месте, {home}", flush=True)
            continue
        if offline:
            raise ValueError(f"{name} {part['version']} не установлен: запустите tools/launcher_toolchain.py (нужна сеть)")
        print(f"{name} {part['version']}:", flush=True)
        archives = [fetch(archive, toolchain / "downloads") for archive in part["archives"]]
        partial = home.with_name(home.name + ".part")
        for stale in (partial, home):
            if stale.exists():
                shutil.rmtree(stale)
        for archive in archives:
            unpack(archive, part["strip"], partial)
        (partial / STAMP).write_text(stamp(part), encoding="ascii")
        partial.rename(home)
        for archive in archives:
            archive.unlink()
        if not any(archive.parent.iterdir()):
            archive.parent.rmdir()
        print(f"  распакован в {home}", flush=True)
    return bins


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--toolchain", type=Path, default=ROOT / ".toolchain", help="where the toolchain lies")
    args = parser.parse_args()
    ensure(read_list(), args.toolchain.resolve())


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, tarfile.TarError, zipfile.BadZipFile) as error:
        print(f"Toolchain не готов: {error}", file=sys.stderr)
        sys.exit(1)
