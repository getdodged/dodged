#!/usr/bin/env python3
"""Rebuild a launcher version from its sources and compare it with its release.

    python -I tools/rebuild_launcher.py SOURCES RELEASE [--jobs N]

SOURCES is the folder of sources of the version (`payload.source`, written by
tools/export_launcher_source.py); RELEASE is the folder with the file of the
release, or its `content.json`. The script checks the folder against the
export list, takes the pinned toolchain of the version (official addresses,
SHA-256), loads the dependencies, builds in a copy of the folder with the
version's own tools/build_launcher.py (cargo and npm offline), checks the EXE
by this copy's `build_launcher.release_problems`, compares the file of the
release (the EXE: its loader and licenses are inside) by BLAKE3 — a signed EXE by its
Authenticode digest — and prints the verdict with the hashes of every compared file.
Of a release folder only the files of a release (`build_launcher.FILES`) are
compared: DIGESTS.txt of a GitHub release is left aside. SOURCES is not changed.

The build runs the code of the version: run this script from your own trusted
copy, not from SOURCES; it refuses to work for a Windows user who has a
launcher wallet. Where to build: BUILD.md (`BUILD_TEXT` of
tools/export_launcher_source.py).
"""
from __future__ import annotations

import argparse
import ctypes
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tempfile

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))  # `python -I` leaves the folder of the script out
import build_launcher  # noqa: E402
import export_launcher_source  # noqa: E402
import launcher_digest  # noqa: E402
import launcher_toolchain  # noqa: E402

ROOT = TOOLS.parent
RISK = "--wallet-at-risk"


# The data folders of the launcher: today's and that of a developer's testnet
# build (`dodged-ipc` data_root).
DATA_FOLDERS = ("DODGED", "DODGED-testnet")


def local_app_data() -> str:
    """%LOCALAPPDATA%, asked from Windows (Known Folders) as the launcher does."""
    local = os.environ.get("LOCALAPPDATA", "")
    if sys.platform == "win32":
        folder_id = (ctypes.c_ubyte * 16)(  # FOLDERID_LocalAppData
            0x85, 0x27, 0xB3, 0xF1, 0xBA, 0x6F, 0xCF, 0x4F, 0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91)
        found = ctypes.c_wchar_p()
        if ctypes.windll.shell32.SHGetKnownFolderPath(folder_id, 0, None, ctypes.byref(found)) == 0:
            local = found.value
        ctypes.windll.ole32.CoTaskMemFree(found)
    return local


def wallet_store(local: str | None = None) -> Path | None:
    """A wallet folder of the launcher of this Windows user, if it holds keys.

    `dodged-wallet` keeps `vault.json` (the wallet) and `device-key.json`
    (the device key) under DPAPI of the current user in
    `%LOCALAPPDATA%\\<data folder>\\wallet`: any process of the same user can
    decrypt them. Only the names are looked at; the files are not opened.
    """
    local = local_app_data() if local is None else local
    for data in DATA_FOLDERS if local else ():
        wallet = Path(local) / data / "wallet"
        if any((wallet / name).exists() for name in ("vault.json", "device-key.json")):
            return wallet
    return None


def deploy_keys(root: Path = ROOT) -> Path | None:
    """The folder of the deployment phrases of the contracts in this tree
    (`contracts/.deploy`), if there is one: the code of the version under
    check runs with your rights and could read it. Only its name is looked at.
    """
    folder = root / "contracts" / ".deploy"
    return folder if folder.exists() else None


def toolchain_line(listed: dict) -> str:
    return ", ".join(f"{name} {part['version']}" for name, part in listed["parts"].items()) + f"; хост {listed['host']}"


def digests_of(folder: Path) -> dict[str, dict]:
    """The digests of every file under `folder`, by its path with `/`."""
    files = {}
    for directory, _, names in os.walk(folder):
        for name in names:
            file = Path(directory) / name
            files[file.relative_to(folder).as_posix()] = launcher_digest.digests(file)
    return files


def release_files(release: Path) -> tuple[dict[str, dict], list[str]]:
    """What the release says of its files, and the files of a folder left aside.

    A folder gives the digests of the files of a release (`build_launcher.FILES`);
    anything else in it (DIGESTS.txt of a GitHub release) is not compared.
    `content.json` gives every file it lists: all of them reach a player.
    """
    if release.is_dir():
        found = digests_of(release)
        return ({name: found[name] for name in build_launcher.FILES if name in found},
                sorted(set(found) - set(build_launcher.FILES)))
    content = json.loads(release.read_text(encoding="utf-8"))
    return {file["path"]: {"bytes": file["size"], "blake3": file["blake3"].lower()} for file in content["files"]}, []


def compare(built: dict[str, dict], release: dict[str, dict]) -> tuple[list[str], list[str]]:
    """The lines of the files that match and of those that do not."""
    same, different = [], []
    for name in sorted(set(built) | set(release)):
        mine, theirs = built.get(name), release.get(name)
        if mine is None:
            different.append(f"{name}: есть в релизе (BLAKE3 {theirs['blake3']}), сборка такого файла не даёт")
        elif theirs is None:
            different.append(f"{name}: сборка даёт этот файл (BLAKE3 {mine['blake3']}), в релизе его нет")
        elif mine["blake3"] == theirs["blake3"]:
            same.append(f"{name}: BLAKE3 {mine['blake3']}")
        elif "authenticode" in mine and mine["authenticode"] == theirs.get("authenticode"):
            same.append(f"{name}: у файла релиза есть подпись (её саму сборка не проверяет); "
                        f"Authenticode SHA-256 без подписи {mine['authenticode']}")
        else:
            line = f"{name}: BLAKE3 моей сборки {mine['blake3']}, в релизе {theirs['blake3']}"
            if "authenticode" in mine and "authenticode" in theirs:
                line += f"; Authenticode моей сборки {mine['authenticode']}, в релизе {theirs['authenticode']}"
            different.append(line)
    return same, different


def verdict(same: list[str], different: list[str], built: str | None) -> str:
    """The verdict of comparing the rebuilt files with the release."""
    if different:
        text = "НЕ СОВПАЛО: из этих исходников получаются другие файлы.\n"
    else:
        text = f"СОВПАЛО: все файлы релиза ({len(same)}) получаются из этих исходников.\n"
    text += "".join(f"  не совпал  {line}\n" for line in different) + "".join(f"  совпал     {line}\n" for line in same)
    if different and built:
        text += f"\nBLAKE3 вашего dodged.exe: {built}\n"
    if not different:
        text += "\nСборка подтверждает соответствие бинарника исходникам; сами изменения исходников проверяйте отдельно.\n"
    return text


def copy_checked(sources: Path, copy: Path) -> None:
    """Copies what `export_launcher_source.check` checked and hashed: git's and
    the launcher's own files of a saved folder stay behind."""
    def ignore(directory: str, names: list[str]) -> set[str]:
        base = PurePosixPath(Path(directory).relative_to(sources).as_posix())
        return {name for name in names if export_launcher_source.outside_sources(base / name)}
    shutil.copytree(sources, copy, ignore=ignore)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sources", type=Path, help="the folder of sources of the version")
    parser.add_argument("release", type=Path, help="the folder of the release or its content.json")
    parser.add_argument("--toolchain", type=Path, default=ROOT / ".toolchain-rebuild", help="the toolchain and the caches")
    parser.add_argument("--jobs", type=int, help="parallel jobs of cargo")
    parser.add_argument("--keep", action="store_true", help="keep the working copy with the build")
    parser.add_argument(RISK, action="store_true", help="build although this Windows user has a launcher wallet")
    args = parser.parse_args()
    if (wallet := wallet_store()) and not args.wallet_at_risk:
        raise ValueError(
            f"у этого пользователя Windows есть кошелёк лаунчера: {wallet}.\n"
            "Сборка исполняет код проверяемой версии (build.rs, proc-macro, скрипты интерфейса) с вашими правами.\n"
            "Кошелёк защищён DPAPI текущего пользователя: такой код может расшифровать его и подписать что угодно\n"
            "от вашего имени.\n"
            "Соберите под другой учётной записью Windows или на другом ПК. Если исходники ваши собственные\n"
            f"и вы принимаете риск — добавьте флаг {RISK}.")
    if wallet:
        print(f"ВНИМАНИЕ: у этого пользователя есть кошелёк лаунчера ({wallet}); сборка идёт по флагу {RISK}.")
    if (keys := deploy_keys()) and not args.wallet_at_risk:
        raise ValueError(
            f"в этом дереве лежат ключи развёртывания контрактов: {keys}.\n"
            "Сборка исполняет код проверяемой версии с вашими правами: он может их прочитать.\n"
            "Пересоберите из копии дерева без contracts/.deploy или на другом ПК. Если исходники ваши собственные\n"
            f"и вы принимаете риск — добавьте флаг {RISK}.")
    sources, release, toolchain = args.sources.resolve(), args.release.resolve(), args.toolchain.resolve()
    count, size, tree = export_launcher_source.check(sources)
    print(f"Исходники: {sources}\n  файлов {count}, байт {size}, SHA-256 дерева {tree}")
    expected, aside = release_files(release)
    if aside:
        print(f"Не сверяются (не файлы релиза): {', '.join(aside)}")

    # The toolchain the version names, checked by this copy of the scripts.
    listed = launcher_toolchain.read_list(sources / "tools" / launcher_toolchain.LIST.name)
    print(f"Toolchain версии: {toolchain_line(listed)}")
    if listed != launcher_toolchain.read_list():
        print("ВНИМАНИЕ: версия называет другой toolchain, чем ваша копия скриптов: "
              f"{toolchain_line(launcher_toolchain.read_list())}. Смена toolchain — отдельный повод для проверки.")
    bins = launcher_toolchain.ensure(listed, toolchain)

    work = Path(tempfile.mkdtemp(prefix="launcher-rebuild-")).resolve()
    try:
        copy = work / "src"
        copy_checked(sources, copy)
        print("\nЗагрузка зависимостей (сеть; команды даёт эта копия скриптов)")
        env = build_launcher.environment(toolchain, bins)
        build_launcher.fetch(bins, env, copy / "launcher")
        print("\nСборка (cargo и npm без сети; исполняется код версии, начиная с её tools/build_launcher.py)")
        script = [sys.executable, "-I", str(copy / "tools" / "build_launcher.py"), "--offline",
                  "--toolchain", str(toolchain), "--output", str(work / "release")]
        # A rebuild compares bytes on any day: the support window of a release
        # (`build_launcher.support_problems`) is not checked again.
        subprocess.run([*script, *(["--jobs", str(args.jobs)] if args.jobs else [])], check=True,
                       env=dict(os.environ, DODGED_REBUILD="1"))
        mine = digests_of(work / "release")
        same, different = compare(mine, expected)
        # The checks of the EXE are this copy's, not the version's.
        if (exe := work / "release" / build_launcher.BINARY).is_file():
            different += build_launcher.release_problems(bins["llvm-mingw"], exe, copy, Path(env["CARGO_HOME"]))
    finally:
        if args.keep:
            print(f"Рабочая копия оставлена: {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    print("\n" + verdict(same, different, mine.get("dodged.exe", {}).get("blake3")))
    if different and not release.is_dir():
        print("Если EXE релиза подписан автором, дайте папку релиза, а не content.json:\n"
              "подписанный файл сверяется по Authenticode-дайджесту, а его видно только в самом файле.")
    return 1 if different else 0


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        print(f"Пересборка остановлена: {error}", file=sys.stderr)
        sys.exit(2)
