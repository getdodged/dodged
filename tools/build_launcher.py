#!/usr/bin/env python3
"""The one way to build the file of a launcher release (policy §9): `dodged.exe`.

    python -I tools/launcher_toolchain.py          network: the pinned toolchain
    python -I tools/build_launcher.py --fetch      network: the dependencies named by the lock files
    python -I tools/build_launcher.py --offline    cargo and npm offline: the build

Without --fetch and --offline the script does all three steps. Loading is
`cargo fetch` run outside the tree (no cargo config of the version is read)
and `npm ci --ignore-scripts` (the sources hold no .npmrc); the build runs the
code of the version (build.rs, proc-macros, the scripts of the interface)
with cargo and npm offline. Where to build another's version: BUILD.md
(`BUILD_TEXT` of tools/export_launcher_source.py). The build starts from an
empty target folder, with the environment variables of `environment` only and
no cargo config above its folders (`run`), checks the EXE
(`release_problems`), refuses sources that turn on the feature testnet
(`testnet_features`: the release is mainnet) and a support file whose
`developer.until` is not within 100 days ahead (`support_problems`), and prints BLAKE3,
SHA-256 and the Authenticode digest of the file of the release. The release
is that one file: the WebView2 loader and the licenses are embedded in it
(src-tauri/src/runtime.rs, build.rs).

Rust with host and target x86_64-pc-windows-gnullvm, llvm-mingw and node come
from tools/launcher-toolchain.json; the host is a part of the result.
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))  # `python -I` leaves the folder of the script out
import launcher_digest  # noqa: E402
import launcher_toolchain  # noqa: E402

ROOT = TOOLS.parent
LAUNCHER = ROOT / "launcher"
# Our own folder inside the ignored target/: emptied before every build.
BUILD = LAUNCHER / "target" / "release-build"
OUTPUT = LAUNCHER / "target" / "release-files"
BINARY = "dodged.exe"
# The files of a release, as paths of its `content.json`.
FILES = (BINARY,)
# All that a command of the build inherits from the caller. RUSTFLAGS, CC,
# LINK, TAURI_CONFIG, npm_config_* and the like never reach it.
KEPT = ("SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "TEMP", "TMP", "USERPROFILE",
        "APPDATA", "LOCALAPPDATA", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE")


def environment(toolchain: Path, bins: dict[str, Path]) -> dict[str, str]:
    """PATH is the pinned toolchain and System32; caches live under `toolchain`."""
    env = {name: os.environ[name] for name in KEPT if name in os.environ}
    system = Path(env["SystemRoot"]) / "System32"
    env["PATH"] = os.pathsep.join(str(path) for path in (bins["rust"], bins["llvm-mingw"], bins["node"], system))
    env["CARGO_HOME"] = str(toolchain / "cargo-home")
    env["CARGO_TARGET_DIR"] = str(BUILD)
    env["CARGO_INCREMENTAL"] = "0"
    env["npm_config_cache"] = str(toolchain / "npm-cache")
    # No .npmrc of the user or of the machine: the registry is the one of the lock file.
    env["npm_config_userconfig"] = str(toolchain / "no-user-npmrc")
    env["npm_config_globalconfig"] = str(toolchain / "no-global-npmrc")
    for quiet in ("update_notifier", "fund", "audit"):
        env[f"npm_config_{quiet}"] = "false"
    return env


def foreign_cargo_config(cwd: Path) -> Path | None:
    """A .cargo/config(.toml) above `cwd`: cargo reads them all (~/.cargo/config.toml
    of a folder under the user profile, say). `cwd` itself is the launcher tree,
    whose .cargo is of the sources, or an empty temporary folder."""
    for folder in cwd.resolve().parents:
        for name in ("config", "config.toml"):
            if (config := folder / ".cargo" / name).is_file():
                return config
    return None


def run(command: list, env: dict[str, str], cwd: Path = LAUNCHER) -> None:
    if config := foreign_cargo_config(cwd):
        raise ValueError(f"в {config.parent.parent} лежит настройка cargo ({config}): она вошла бы в сборку. "
                         "Уберите её или соберите в папке, над которой нет .cargo")
    print("> " + " ".join(Path(command[0]).stem if i == 0 else str(part) for i, part in enumerate(command)), flush=True)
    subprocess.run([str(part) for part in command], cwd=cwd, env=env, check=True)


def npm(bins: dict[str, Path]) -> list:
    return [bins["node"] / "node.exe", bins["node"] / "node_modules/npm/bin/npm-cli.js"]


def fetch(bins: dict[str, Path], env: dict[str, str], launcher: Path = LAUNCHER) -> None:
    """Network: crates and npm packages by the lock files.

    `launcher` is the tree whose lock files are read: a reviewer loads the
    dependencies of another tree with this, their own, copy of the script.
    cargo runs in an empty temporary folder: no .cargo of the tree is read
    there, and `run` refuses a .cargo above it. $CARGO_HOME/config.toml of the
    toolchain folder is read: that folder is
    trusted only as long as no code of another version ran with it.
    """
    with tempfile.TemporaryDirectory() as empty:
        run([bins["rust"] / "cargo.exe", "fetch", "--locked", "--target", launcher_toolchain.TARGET,
             "--manifest-path", launcher / "Cargo.toml"], env, Path(empty))
    run([*npm(bins), "ci", "--ignore-scripts"], env, launcher)


def _is_managed_output(name: str, known: set[str]) -> bool:
    return (
        name in known
        or name in {"build.json", "github-repo"}
        or (name.startswith("RELEASE-NOTES-v") and name.endswith(".md"))
    )


def clear(path: Path, known: set[str]) -> None:
    """Removes a folder of ours; anything else found in it stops the build."""
    if path.exists():
        strange = sorted(entry.name for entry in path.iterdir() if not _is_managed_output(entry.name, known))
        if strange:
            raise ValueError(f"в папке {path} лежит постороннее ({', '.join(strange[:5])}): она не тронута")
        shutil.rmtree(path)


def remap(env: dict[str, str], outside: Path) -> Path:
    """A cargo config, written outside the sources, that keeps the folders of
    the sources and of the crates out of the EXE: cargo adds its flags to
    those of launcher/.cargo/config.toml."""
    flags = [f"--remap-path-prefix={ROOT}=/dodged", f"--remap-path-prefix={env['CARGO_HOME']}=/cargo"]
    config = outside / "remap.toml"
    config.write_text(f"[target.{launcher_toolchain.TARGET}]\nrustflags = {json.dumps(flags, ensure_ascii=False)}\n", encoding="utf-8")
    return config


# LOAD_LIBRARY_SEARCH_SYSTEM32, set by `--dependent-load-flag` (launcher/.cargo/config.toml).
SYSTEM32_ONLY = 0x800


def dependent_load_flags(llvm_bin: Path, exe: Path) -> int | None:
    """DependentLoadFlags of the load config of `exe`, by llvm-readobj."""
    shown = subprocess.run([str(llvm_bin / "llvm-readobj.exe"), "--coff-load-config", str(exe)],
                           capture_output=True, text=True, check=True).stdout
    for line in shown.splitlines():
        name, _, value = line.strip().partition(":")
        if name == "DependentLoadFlags":
            return int(value, 16)
    return None


def release_problems(llvm_bin: Path, exe: Path, root: Path, cargo_home: Path) -> list[str]:
    """What is wrong with a built EXE: a path of the build left in it, imports
    not held to System32. The build and a rebuild (tools/rebuild_launcher.py,
    by the reviewer's own copy of this script) check by this one function."""
    problems, built = [], exe.read_bytes()
    for folder in (root, cargo_home, cargo_home.parent):
        for spelling in (str(folder), folder.as_posix()):
            if spelling.encode("utf-8") in built:
                problems.append(f"в {exe.name} остался путь сборки {spelling}: сборка не воспроизводима")
    if dependent_load_flags(llvm_bin, exe) != SYSTEM32_ONLY:
        problems.append(f"в {exe.name} нет DependentLoadFlags 0x800: импорты искались бы в папке EXE")
    return problems


def testnet_features(launcher: Path = LAUNCHER) -> list[str]:
    """Where the sources turn the feature `testnet` on by themselves: the
    `default` features of a crate of the workspace, a dependency named with
    it, or any word `testnet` in the cargo config of the tree (rustflags
    `--cfg feature="testnet"`) or in a build script of the workspace
    (`cargo:rustc-cfg`). The release is mainnet; testnet is only for the tests
    and the stands of a developer (src-tauri/src/ton_reads.rs)."""
    workspace = tomllib.loads((launcher / "Cargo.toml").read_text(encoding="utf-8"))
    found = [f".cargo/{config.name}: testnet" for config in sorted((launcher / ".cargo").glob("config*"))
             if b"testnet" in config.read_bytes()]
    for member in [".", *workspace["workspace"]["members"]]:
        manifest = tomllib.loads((launcher / member / "Cargo.toml").read_text(encoding="utf-8"))
        script = manifest.get("package", {}).get("build", True)
        script = "build.rs" if script is True else script
        if isinstance(script, str) and (launcher / member / script).is_file() \
                and b"testnet" in (launcher / member / script).read_bytes():
            found.append(f"{member}: {script} → testnet")
        features = manifest.get("features", {})
        seen, todo = set(), list(features.get("default", []))
        while todo:
            if (feature := todo.pop()) not in seen:
                seen.add(feature)
                todo += features.get(feature, [])
                if feature == "testnet" or feature.endswith("/testnet"):
                    found.append(f"{member}: default → {feature}")
        tables = [manifest.get(name, {}) for name in ("dependencies", "build-dependencies")]
        tables += [manifest.get("workspace", {}).get("dependencies", {})]
        tables += [target.get(name, {}) for target in manifest.get("target", {}).values()
                   for name in ("dependencies", "build-dependencies")]
        found += [f"{member}: {name} with testnet" for table in tables for name, spec in table.items()
                  if isinstance(spec, dict) and "testnet" in spec.get("features", [])]
    return found


# The canonical support file of a release (policy §2): ownRecord and
# developer.{publisher, guardian} must be filled before a release is built.
SUPPORT = LAUNCHER / "src-tauri" / "config" / "support.json"


def support_problems(path: Path = SUPPORT) -> list[str]:
    """What is wrong with the support file: missing ownRecord or developer keys."""
    data = json.loads(path.read_text(encoding="utf-8"))
    problems = []
    own = data.get("ownRecord")
    if not isinstance(own, str) or len(own) != 64:
        problems.append(f"{path.name}: ownRecord не задан")
    developer = data.get("developer")
    if not isinstance(developer, dict):
        problems.append(f"{path.name}: developer не задан")
    else:
        for field in ("publisher", "guardian"):
            value = developer.get(field)
            if not isinstance(value, str) or not value.startswith("0:"):
                problems.append(f"{path.name}: developer.{field} не задан")
    return problems


def offline(env: dict[str, str]) -> dict[str, str]:
    return dict(env, CARGO_NET_OFFLINE="true", npm_config_offline="true")


def build(bins: dict[str, Path], env: dict[str, str], output: Path, jobs: int | None) -> dict[str, dict]:
    """cargo and npm offline, runs the code of the version: the files of the release in `output`."""
    if found := testnet_features():
        raise ValueError("релиз собирается только для mainnet, а исходники включают фичу testnet: " + "; ".join(found))
    if os.environ.get("DODGED_REBUILD") != "1" and (problems := support_problems(SUPPORT)):
        raise ValueError("; ".join(problems))
    cargo_home, env = Path(env["CARGO_HOME"]), offline(env)
    clear(output, {BINARY})
    for stale in (BUILD, LAUNCHER / "dist", LAUNCHER / "src-tauri" / "gen"):
        if stale.exists():
            shutil.rmtree(stale)
    run([*npm(bins), "ci", "--offline", "--ignore-scripts"], env)
    run([*npm(bins), "run", "build"], env)
    with tempfile.TemporaryDirectory(prefix="launcher-build-") as outside:
        run([bins["rust"] / "cargo.exe", "build", "--locked", "--offline", "--release", "--target", launcher_toolchain.TARGET,
             "--bin", "dodged", "--features", "tauri/custom-protocol", "--config", remap(env, Path(outside)),
             *(["--jobs", jobs] if jobs else [])], env)
    release = BUILD / launcher_toolchain.TARGET / "release"
    if problems := release_problems(bins["llvm-mingw"], release / BINARY, ROOT, cargo_home):
        raise ValueError("; ".join(problems))
    output.mkdir(parents=True)
    shutil.copyfile(release / BINARY, output / BINARY)
    return {name: launcher_digest.digests(output.joinpath(*name.split("/"))) for name in FILES}


def main(arguments: list[str] | None = None) -> dict[str, dict] | None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    steps = parser.add_mutually_exclusive_group()
    steps.add_argument("--fetch", action="store_true", help="only load the dependencies (network)")
    steps.add_argument("--offline", action="store_true", help="only build; everything is loaded already")
    parser.add_argument("--toolchain", type=Path, default=ROOT / ".toolchain", help="the toolchain and the caches")
    parser.add_argument("--output", type=Path, default=OUTPUT, help="where the files of the release go")
    parser.add_argument("--jobs", type=int, help="parallel jobs of cargo (the bytes do not depend on it)")
    args = parser.parse_args(arguments)
    if sys.platform != "win32":
        raise ValueError("релиз собирается на Windows x64: хост сборки входит в результат")
    toolchain, output = args.toolchain.resolve(), args.output.resolve()
    listed = launcher_toolchain.read_list()
    bins = launcher_toolchain.ensure(listed, toolchain, offline=args.offline)
    env = environment(toolchain, bins)
    if not args.offline:
        fetch(bins, env)
    if args.fetch:
        return None
    files = build(bins, env, output, args.jobs)
    if (
        os.environ.get("DODGED_REBUILD") != "1"
        and os.environ.get("GITHUB_ACTIONS") != "true"
        and (TOOLS / "stage_github_release.py").is_file()
    ):
        import stage_github_release  # noqa: E402
        staged = stage_github_release.stage(ROOT, output)
        print(
            f"\nПакет для GitHub — {output} "
            f"(github-repo/: {staged['repo_files']} файлов, {staged['notes']}, build.json)"
        )
    print(f"\nФайл релиза — {output}:")
    for name, record in files.items():
        print(launcher_digest.lines(name, record))
    return files


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        print(f"Сборка лаунчера остановлена: {error}", file=sys.stderr)
        sys.exit(1)
