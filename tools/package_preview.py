#!/usr/bin/env python3
"""Build and stage the Windows preview; --check leaves the distribution untouched.

The release is one file, `dodged.exe`, from tools/build_launcher.py, the one
way to build it (its WebView2 loader, the WebView2 Runtime setup of Microsoft
and the licenses are inside). This script
stages the distribution: `dodged.exe`, `build.json` and `README.txt`. There
is no separate installer: the file installs itself when it is opened.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib

STORE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(STORE / "tools"))  # `python -I` leaves the folder of the script out
import build_launcher  # noqa: E402
import export_launcher_source  # noqa: E402
import launcher_digest  # noqa: E402
import launcher_toolchain  # noqa: E402

# Keys of `bundle` in tauri.conf.json that make an installer.
INSTALLER_KEYS = {"targets", "resources", "windows"}


def read_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def contained(path: Path, root: Path) -> Path:
    """Check resolved scope and reject links before recursive file operations."""
    root = root.resolve(strict=True)
    absolute = Path(os.path.abspath(path))
    if not absolute.is_relative_to(root) or absolute == root:
        raise ValueError(f"Path is outside the managed output: {path}")
    for current in (absolute, *absolute.parents):
        if current.exists() or current.is_symlink():
            attrs = current.lstat()
            if stat.S_ISLNK(attrs.st_mode) or getattr(attrs, "st_file_attributes", 0) & 0x400:
                raise ValueError(f"Reparse point is not allowed: {current}")
        if current == root:
            break
    if not absolute.resolve().is_relative_to(root):
        raise ValueError(f"Resolved path is outside the managed output: {path}")
    return absolute


def walk_error(error: OSError) -> None:
    raise error


def files(root: Path):
    for directory, directories, names in os.walk(root, onerror=walk_error):
        for name in directories:
            contained(Path(directory) / name, root)
        for name in names:
            yield contained(Path(directory) / name, root)


def remove_stage(stage: Path, work: Path) -> None:
    stage = contained(stage, work)
    if stage.parent != work.resolve() or not stage.name.startswith("package-preview-"):
        raise ValueError("Refusing to remove an unmanaged staging directory")
    list(files(stage))
    shutil.rmtree(stage)


def version_and_inputs(store: Path, requested: str | None) -> str:
    """The one version: `src-tauri/Cargo.toml`. Tauri writes it into the EXE's resources too."""
    launcher = store / "launcher"
    config = read_json(launcher / "src-tauri/tauri.conf.json")
    cargo = tomllib.loads((launcher / "src-tauri/Cargo.toml").read_text(encoding="utf-8"))
    version = cargo["package"]["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Expected a plain semantic version")
    if "version" in config:
        raise ValueError("tauri.conf.json must not name a version: Cargo.toml is the one place")
    if requested not in (None, version):
        raise ValueError(f"Requested version {requested} is not the version of Cargo.toml ({version})")
    if INSTALLER_KEYS & set(config.get("bundle", {})):
        raise ValueError(f"tauri.conf.json bundle must not make an installer: {sorted(INSTALLER_KEYS & set(config['bundle']))}")
    # The licenses are embedded by include_bytes! (src-tauri/src/runtime.rs): the build fails without them.
    return version


def source_hash(store: Path) -> str:
    """Fingerprint of the sources of the version: the list of tools/export_launcher_source.py.

    The same files the export writes and a reviewer builds from, so a
    distribution is stale exactly when its sources are.
    """
    found = export_launcher_source.sources(store)
    for _, file in found:
        contained(file, store)
    return export_launcher_source.tree_hash(found)


def artifacts() -> tuple[tuple[str, str], ...]:
    """The files `build.json` vouches for: its key and the path in the distribution."""
    return (("executable", build_launcher.BINARY),)


def inventory() -> set[str]:
    return {"build.json", "README.txt", *build_launcher.FILES}


def check_package(root: Path, store: Path, version: str, fingerprint: str) -> None:
    contained(root, store)
    expected = inventory()
    actual = {path.relative_to(root).as_posix() for path in files(root)}
    if actual != expected:
        raise ValueError(f"Unexpected package inventory: extra={sorted(actual - expected)}, missing={sorted(expected - actual)}")
    build = read_json(root / "build.json")
    if build.get("version") != version or build.get("sourceSha256") != fingerprint:
        raise ValueError("Packaged launcher source fingerprint is stale or absent; rebuild required")
    for kind, name in artifacts():
        record = build[kind]
        path = root / name
        if record["file"] != name or record["bytes"] != path.stat().st_size or record["sha256"] != launcher_toolchain.sha256_of(path):
            raise ValueError(f"Packaged {kind} differs from build.json")


def same_version_same_sources(store: Path, version: str, fingerprint: str) -> None:
    """One version, one set of sources: a distribution of this version from other sources refuses."""
    for build in sorted(store.glob("dist*/build.json")):
        shipped = read_json(build)
        if shipped.get("version") == version and shipped.get("sourceSha256") != fingerprint:
            raise ValueError(f"{build.parent.name} holds DODGED {version} of other sources: raise the version in Cargo.toml")


def readme(version: str) -> str:
    return (
        f"DODGED {version} — Windows x64\n\n"
        "Запуск = установка: откройте dodged.exe из любой папки. Он сам установит DODGED в\n"
        "C:\\Program Files\\DODGED (или в %LOCALAPPDATA%\\Programs\\DODGED без прав администратора),\n"
        "добавит ярлыки в меню «Пуск» и на рабочий стол и откроется.\n"
        "Скачанный файл после этого можно удалить.\n"
        "Нужны Windows 10 или 11. Если в Windows нет Microsoft Edge WebView2 Runtime, DODGED предложит\n"
        "установить его установщиком Microsoft, который лежит внутри dodged.exe (нужен интернет).\n"
        "При первом входе в аккаунт DODGED включает запуск при входе в Windows; выключатель в «Настройках».\n"
        "Данные (аккаунт, библиотека, настройки): %LOCALAPPDATA%\\DODGED. Лицензии: «Настройки» → «Лицензии».\n"
        "Как удалить: закройте DODGED значком в трее («Завершить DODGED»), затем «Параметры» Windows →\n"
        "«Установленные приложения» → DODGED → «Удалить» (или dodged.exe --uninstall). Игры и аккаунт\n"
        "останутся в %LOCALAPPDATA%\\DODGED; чтобы стереть и их, удалите эту папку (сначала сохраните\n"
        "seed-фразу).\n"
        "Новую версию установка из сети не берёт: её предлагает страница «Лаунчер».\n"
        "Без установки: dodged.exe --portable (такая копия не обновляет себя и не открывает ссылки dodged://).\n"
        "Игры — из записей в TON: подборки кураторов, на которых вы подписаны.\n"
        "Для BYOA-игр нужны установленные оригиналы; их данные подготавливаются локально.\n"
        "Платежи — в GRAM в сети TON, каждый — только после окна с суммой и адресом.\n"
        "Кошелёк и приложение не прошли независимый внешний аудит.\n"
        "Файл не подписан: Windows SmartScreen может спросить подтверждение.\n"
        "Размеры и хеши (BLAKE3, SHA-256, Authenticode): build.json.\n")


def make_stage(stage: Path, store: Path, release: Path, version: str, fingerprint: str) -> None:
    """`release` holds the files of build_launcher.py."""
    contained(stage, store / ".work")
    for name in build_launcher.FILES:
        shutil.copyfile(contained(release.joinpath(*name.split("/")), store), stage / name)
    build = {"product": "DODGED", "version": version, "channel": "release",
             "target": launcher_toolchain.TARGET,
             "paymentsEnabled": True, "runtimeSandboxReady": True, "sourceSha256": fingerprint}
    for kind, name in artifacts():
        build[kind] = {"file": name, **launcher_digest.digests(stage / name)}
    (stage / "build.json").write_text(json.dumps(build, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    (stage / "README.txt").write_text(readme(version), encoding="utf-8")
    check_package(stage, store, version, fingerprint)


def publish_stage(stage: Path, store: Path, destination: Path | None = None) -> None:
    destination = contained(destination or store / "dist", store)
    destination.mkdir(exist_ok=True)
    list(files(destination))
    names = tuple(sorted(inventory()))
    for path in destination.iterdir():
        if path.name not in names:
            raise ValueError(f"Unexpected existing distribution entry; leaving it untouched: {path.name} "
                             "(a distribution of an earlier layout: move it to dist-<version> first)")
    contained(stage, store / ".work")
    backup = stage / "previous"
    backup.mkdir()
    old, published = [], []
    try:
        for name in names:
            target = contained(destination / name, store)
            if target.exists():
                os.replace(target, backup / name)
                old.append(name)
            os.replace(stage / name, target)
            published.append(name)
    except BaseException:
        for name in reversed(published):
            os.replace(destination / name, stage / name)
        for name in reversed(old):
            os.replace(backup / name, destination / name)
        raise


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--version", help="Must match the version of src-tauri/Cargo.toml")
    parser.add_argument("--check", action="store_true", help="Read-only check of the existing distribution")
    parser.add_argument("--output", type=Path, help="Distribution directory inside store (default: dist)")
    parser.add_argument("--toolchain", type=Path, default=STORE / ".toolchain", help="The pinned toolchain and its caches")
    parser.add_argument("--jobs", help="Parallel jobs of cargo")
    args = parser.parse_args()
    version = version_and_inputs(STORE, args.version)
    destination = contained(args.output.absolute() if args.output else STORE / "dist", STORE)
    toolchain = args.toolchain.resolve()
    if args.check:
        check_package(destination, STORE, version, source_hash(STORE))
        print(f"DODGED {version}: current inputs and files verified")
        return
    fingerprint = source_hash(STORE)
    same_version_same_sources(STORE, version, fingerprint)
    release = build_launcher.OUTPUT
    build_launcher.main(["--toolchain", str(toolchain), "--output", str(release), *(["--jobs", args.jobs] if args.jobs else [])])
    if source_hash(STORE) != fingerprint:
        raise ValueError("Build inputs changed while building; previous distribution is untouched")
    work = contained(STORE / ".work", STORE)
    work.mkdir(exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix="package-preview-", dir=work))
    try:
        make_stage(stage, STORE, release, version, fingerprint)
        publish_stage(stage, STORE, destination)
    except BaseException:
        # Preserve recovery files even when the rollback itself fails.
        print(f"Packaging failed; staging/recovery files retained at {stage}", file=sys.stderr)
        raise
    remove_stage(stage, work)
    print(f"DODGED {version}: built and packaged in {destination}")


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        print(f"Preview packaging refused: {error}", file=sys.stderr)
        sys.exit(1)
