#!/usr/bin/env python3
"""The sources of a launcher version as one clean folder (policy §9).

    python -I tools/export_launcher_source.py OUTPUT     write the folder
    python -I tools/export_launcher_source.py --check DIR   is DIR such a folder

The publishing wizard takes OUTPUT as «Папка исходников», and a reviewer
builds from the same folder. It holds exactly the list below; a file that is
not of the list, a key or a ready executable stops the script.
"""
from __future__ import annotations

import argparse
import fnmatch
import hashlib
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import sys

ROOT = Path(__file__).resolve().parents[1]
# The list. Whole trees:
TREES = ("launcher", "spec")
# ...without what is not a source. Folders a build or a test run makes — by
# name anywhere, by path:
MADE_NAMES = {"target", "node_modules", "__pycache__"}
MADE_PATHS = {"launcher/dist", "launcher/test-results", "launcher/playwright-report", "launcher/src-tauri/gen"}
# ...and hidden folders (.git, a scratch folder of a tool), but for the one
# the build reads and those of the vendored crate as it was published:
HIDDEN_FOLDERS = {"launcher/.cargo"} | {
    f"launcher/vendor/iroh-blobs/{name}" for name in (".cargo", ".config", ".github", ".img")}
# The line endings (LF: a checkout with core.autocrlf would change the bytes
# of the embedded texts) and the build scripts, file by file:
FILES = (
    ".gitattributes", "tools/launcher-toolchain.json", "tools/launcher_toolchain.py", "tools/launcher_digest.py",
    "tools/build_launcher.py", "tools/rebuild_launcher.py", "tools/export_launcher_source.py",
    "tools/package_preview.py",
)
# And the instruction this script writes:
BUILD_MD = "BUILD.md"
# What git and the launcher keep in a saved folder, never of the sources
# (the rule of dodged-package, `outside_sources` in
# launcher/crates/dodged-package/src/path.rs): `.git` and `.dodged`, their
# 8.3 names, at any depth; the agents' entry points at the top.
SERVICE_NAMES = (".git", ".dodged")
AGENT_ENTRY_POINTS = ("claude.local.md", "agents.override.md")

# Never published, wherever it lies: a wallet folder, keys.
REFUSED_FILES = ("vault.json", "device-key.json", "wallet.lock", "node.key", ".env", ".env.*",
                 "*.key", "*.pem", "*.pfx", "*.p12", "*.mnemonic", "*.seed")
# The executables in the sources, each by its SHA-256: the 2560-byte test EXE
# of the updater fixture (its source lies next to it) and the setup of the
# WebView2 Runtime of Microsoft that dodged.exe carries (the build pins the
# same SHA-256: WEBVIEW_SETUP_SHA256 of launcher/src-tauri/build.rs). Any
# other PE file, or another file at their paths, is refused: a version brings
# no other ready executables (policy §9).
KNOWN_PE = {
    "launcher/src-tauri/src/core/updater/testnet/dodged.exe":
        "6306370fd7b4fb9bb37fcb4eb37282cdba331749b00e04a1aa652c0cb73c8856",
    "launcher/src-tauri/assets/MicrosoftEdgeWebview2Setup.exe":
        "cf2f2445fef0c5c14e372045f84998771eeb8bb01d59be4afd00692fa160082e",
}
# The texts .gitattributes keeps in CRLF; any other text is LF.
CRLF_KEPT = (".bat", ".cmd")

BUILD_TEXT = """\
# DODGED: как собрать лаунчер и сверить релиз

Эта папка — исходники одной версии лаунчера: `launcher/`, `spec/`, скрипты сборки в `tools/`.
Из неё у всех получается один и тот же файл релиза, байт в байт: `dodged.exe`
(загрузчик WebView2, установщик WebView2 Runtime от Microsoft и лицензии лежат внутри него).

Нужны Windows 10 или 11 x64 и Python 3.11 или новее. Больше ничего ставить не надо: Rust, llvm-mingw
и node скрипт скачивает сам по списку `tools/launcher-toolchain.json`, сверяет SHA-256 и кладёт в
папку `.toolchain`. Visual Studio и Windows SDK не нужны. Системные rustup, cargo и PATH не меняются.

**Сборка исполняет код этой версии** (build.rs, proc-macro, скрипты интерфейса). Не собирайте чужую
версию на ПК и под учётной записью Windows, где есть кошелёк: только под отдельной учётной записью
или на другом ПК. Код версии может изменить toolchain и кеши в `.toolchain`; свой релиз после этого
собирайте с чистым toolchain.

## Проверить чужой релиз — одна команда

```text
python -I tools/rebuild_launcher.py <эта папка> <папка релиза или его content.json>
```

Скрипт берите из своей проверенной копии, а не из проверяемой папки. Он сам скачивает toolchain и
зависимости, собирает в отдельной рабочей папке (cargo и npm без сети), сравнивает файлы и печатает
«СОВПАЛО» или «НЕ СОВПАЛО» — какой файл и какие хеши. Саму
папку исходников он не меняет. Клон зеркала на GitHub сверяйте копией без папки `.github`; из
релиза на GitHub сверяется только `dodged.exe` (`DIGESTS.txt` рядом не сравнивается).

## Собрать самому — три команды

```text
python -I tools/launcher_toolchain.py
python -I tools/build_launcher.py --fetch
python -I tools/build_launcher.py --offline --jobs 8
```

1. Сеть: архивы toolchain, сверка SHA-256.
2. Сеть: зависимости по `launcher/Cargo.lock` и `launcher/package-lock.json`.
3. cargo и npm без сети: сборка. Файл релиза — `launcher/target/release-files/dodged.exe`; для него печатаются
   BLAKE3, SHA-256 и Authenticode SHA-256 (он не меняется, когда автор подписывает EXE).

Собирать можно в любой папке, над которой нет `.cargo` с настройками (cargo прочёл бы их; скрипт
тогда остановится): путь в файлы не попадает. Хост сборки — только Windows x64: с другого
хоста байты другие. Папка после сборки уже не чистая (`.toolchain`, `launcher/target`,
`launcher/node_modules`, `launcher/dist`): публикуйте и сверяйте чистую копию.

Дайджесты любого файла: `python -I tools/launcher_digest.py <файл>`.
"""


def made(path: PurePosixPath) -> bool:
    """The file `path` lies in a folder that is not a source."""
    text, folders = path.as_posix(), path.parts[:-1]
    return (bool(MADE_NAMES.intersection(folders))
            or any(text.startswith(folder + "/") for folder in MADE_PATHS)
            or any(name.startswith(".") and "/".join(folders[:depth + 1]) not in HIDDEN_FOLDERS
                   for depth, name in enumerate(folders)))


def outside_sources(path: PurePosixPath) -> bool:
    """`path` is git's or the launcher's in a saved folder."""
    def service(name: str) -> bool:
        name = name.rstrip(". ").lower()
        stem, short, number = name.partition("~")
        return (name in SERVICE_NAMES
                or (short and "." + stem in SERVICE_NAMES and number.isascii() and number.isdigit()))
    return any(map(service, path.parts)) or path.as_posix().lower() in AGENT_ENTRY_POINTS


def listed(path: PurePosixPath) -> bool:
    """`path` (from the root of the folder) is of the list."""
    text = path.as_posix()
    if text in FILES or text == BUILD_MD:
        return True
    return any(text.startswith(tree + "/") for tree in TREES) and not made(path)


def refused(path: PurePosixPath, file: Path) -> str | None:
    """Why a file of the list must not be published; None — it may."""
    attributes = file.lstat()
    if stat.S_ISLNK(attributes.st_mode) or getattr(attributes, "st_file_attributes", 0) & 0x400:
        return "ссылка или точка повторной обработки"
    if not stat.S_ISREG(attributes.st_mode):
        return "не обычный файл"
    if "wallet" in path.parts[:-1]:
        return "папка кошелька"
    if any(fnmatch.fnmatch(path.name.lower(), pattern) for pattern in REFUSED_FILES):
        return "похоже на ключ или кошелёк"
    if path.name.lower() == ".npmrc":
        return "настройки npm: зависимости грузятся только по package-lock.json"
    data = file.read_bytes()
    if data[:2] == b"MZ":
        known = KNOWN_PE.get(path.as_posix())
        if known is None:
            return "готовый исполняемый файл (PE)"
        if hashlib.sha256(data).hexdigest() != known:
            return "исполняемый файл не тот, что закреплён (SHA-256 не совпал с KNOWN_PE)"
    # A text file (git's text=auto: no NUL in the first 8000 bytes) reaches the
    # GitHub mirror in LF, or in CRLF for CRLF_KEPT (.gitattributes); other line
    # ends here would give another tree hash.
    if b"\0" not in data[:8000]:
        if path.suffix.lower() in CRLF_KEPT:
            if b"\n" in data.replace(b"\r\n", b""):
                return "концы строк LF: в зеркале файл был бы в CRLF (нужны CRLF)"
        elif b"\r\n" in data:
            return "концы строк CRLF: в зеркале файл был бы другим (нужны LF)"
    return None


def unreadable(error: OSError) -> None:
    raise error


def walk(top: Path, base: Path, skip_made: bool):
    """(path from `base`, file) of everything under `top`.

    A link to a folder is not followed: it comes out as a file, to be
    refused. `skip_made` leaves out the folders that are not sources.
    """
    for directory, names, files in os.walk(top, onerror=unreadable):
        for name in list(names):
            entry = Path(directory) / name
            path = PurePosixPath(entry.relative_to(base).as_posix())
            attributes = entry.lstat()
            if skip_made and made(path / name):
                names.remove(name)
            elif stat.S_ISLNK(attributes.st_mode) or getattr(attributes, "st_file_attributes", 0) & 0x400:
                names.remove(name)
                yield path, entry
        for name in files:
            entry = Path(directory) / name
            yield PurePosixPath(entry.relative_to(base).as_posix()), entry


def tree_hash(found: list[tuple[PurePosixPath, Path]]) -> str:
    """SHA-256 of the sources of a version: the paths and the contents, in the
    order of paths. The one fingerprint: of an exported folder (`check`, without
    BUILD.md, which this script writes) and of a distribution (`sourceSha256`
    of tools/package_preview.py)."""
    tree = hashlib.sha256()
    for path, file in sorted(found):
        with file.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").digest()
        tree.update(path.as_posix().encode("utf-8") + b"\0" + digest)
    return tree.hexdigest()


def check(folder: Path) -> tuple[int, int, str]:
    """`folder` holds the list and nothing else (but git's and the launcher's
    own files): files, bytes, SHA-256 of the tree (`tree_hash`).
    """
    found = []
    for path, file in walk(folder, folder, skip_made=False):
        if outside_sources(path):
            continue
        if not listed(path):
            raise ValueError(f"файл не из списка выгрузки: {path}")
        if reason := refused(path, file):
            raise ValueError(f"{path}: {reason}")
        found.append((path, file))
    # .gitattributes matters only to a checkout from git; versions exported
    # before 16.11 have none and are still checked.
    for name in (*FILES, BUILD_MD, "launcher/Cargo.lock", "launcher/package-lock.json", "spec/registry.json"):
        if name != ".gitattributes" and not (folder / name).is_file():
            raise ValueError(f"в выгрузке нет {name}")
    sources = [(path, file) for path, file in found if path.as_posix() != BUILD_MD]
    return len(found), sum(file.stat().st_size for _, file in found), tree_hash(sources)


def sources(root: Path) -> list[tuple[PurePosixPath, Path]]:
    """(path from `root`, file) of the list in the working tree `root`, in the order of paths.

    The one answer to «what are the sources of a version»: the export copies
    these files, and the packaging (tools/package_preview.py) fingerprints them.
    """
    found = [(PurePosixPath(name), root / name) for name in FILES if (root / name).is_file()]
    for tree in TREES:
        if (root / tree).is_dir():
            found += [(path, file) for path, file in walk(root / tree, root, skip_made=True) if listed(path)]
    return sorted(found)


def export(output: Path) -> tuple[int, int, str]:
    """Writes the list from the tree this script lies in to a new folder `output`."""
    if output.exists() and any(output.iterdir()):
        raise ValueError(f"папка {output} не пуста: выгрузка пишется только в новую папку")
    if output.resolve().is_relative_to(ROOT):
        raise ValueError("папка выгрузки должна лежать вне дерева исходников")
    for path, file in sources(ROOT):
        if reason := refused(path, file):
            raise ValueError(f"в выгрузку попал {path}: {reason}. Уберите файл или исправьте список в {Path(__file__).name}")
        target = output.joinpath(*path.parts)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(file, target)
    (output / BUILD_MD).write_text(BUILD_TEXT, encoding="utf-8", newline="\n")
    return check(output)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("folder", type=Path, help="the new folder of sources, or the one to check")
    parser.add_argument("--check", action="store_true", help="write nothing: check an existing folder")
    args = parser.parse_args()
    count, size, tree = check(args.folder) if args.check else export(args.folder)
    print(f"Исходники лаунчера — {args.folder.resolve()}\n  файлов {count}, байт {size}\n  SHA-256 дерева {tree}")


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        main()
    except (ValueError, OSError) as error:
        print(f"Выгрузка исходников остановлена: {error}", file=sys.stderr)
        sys.exit(1)
