#!/usr/bin/env python3
"""Assemble/stage our synthetic BYOA package v3. No TON, Steam, game execution or keys."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess

STORE = Path(__file__).resolve().parents[1]
OUTPUT_ROOT = STORE / ".work"
DEFAULT_CLI = STORE / "launcher" / "target" / "debug" / "dodged_net_peer.exe"
DEFAULT_FIXTURE = STORE / "launcher" / "target" / "debug" / "examples" / "byoa_fixture.exe"
ORIGINAL = b"own original fixture\n"
PREPARED_NOTE = b"prepared by own fixture\n"
UNLISTED = b"own unlisted fixture: never distribute this file\n"
# Schema placeholder, not the GameSale of a published record.
GAME_KEY = "5a" * 32


def no_links(path: Path) -> None:
    for item in (path, *path.parents):
        try:
            info = item.lstat()
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise ValueError(f"Linked paths are not supported: {item}")


def checked_output(output: Path) -> Path:
    output = Path(os.path.abspath(output))
    no_links(OUTPUT_ROOT)
    no_links(output)
    root = OUTPUT_ROOT.resolve()
    resolved = output.resolve()
    if resolved == root or not resolved.is_relative_to(root):
        raise ValueError(f"Output must be a new directory inside {OUTPUT_ROOT}")
    if output.exists():
        raise ValueError(f"Output already exists; choose a new directory: {output}")
    return output


def write_json(path: Path, value: object, compact: bool = False) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8", newline="\n") as stream:
        if compact:
            json.dump(value, stream, ensure_ascii=False, separators=(",", ":"))
        else:
            json.dump(value, stream, ensure_ascii=False, indent=2)
            stream.write("\n")


def build(cli: Path, fixture: Path, output: Path) -> dict:
    output = checked_output(output)
    cli, fixture = cli.resolve(strict=True), fixture.resolve(strict=True)
    if not cli.is_file() or not fixture.is_file():
        raise ValueError("Build the Store CLI and our byoa_fixture example first")
    output.mkdir(parents=True)
    env = os.environ.copy()
    # Every staging call has its own fresh store, never the user's launcher cache.
    env["DODGED_NET_STATE"] = str(output / "network-state")

    def command(*args: object) -> str:
        result = subprocess.run([str(cli), *(str(arg) for arg in args)],
                                env=env, capture_output=True, text=True, encoding="utf-8")
        if result.returncode:
            raise RuntimeError(f"{args[0]} failed: {result.stderr.strip()}")
        return result.stdout.strip()

    def inventory(label: str, root: Path, paths: list[str]) -> list[dict]:
        path_list = output / "authoring" / f"{label}-paths.json"
        write_json(path_list, paths)
        return json.loads(command("inventory-files", root, path_list))

    source = output / "source"
    expected = output / "expected-output"
    payload = output / "payload"
    source.mkdir()
    expected.mkdir()
    (payload / "prepare").mkdir(parents=True)
    (source / "asset.bin").write_bytes(ORIGINAL)
    (source / "neighbor.bin").write_bytes(UNLISTED)
    (expected / "original.bin").write_bytes(ORIGINAL)
    (expected / "fixture.txt").write_bytes(PREPARED_NOTE)
    shutil.copyfile(fixture, payload / "game.exe")
    shutil.copyfile(fixture, payload / "prepare" / "helper.exe")
    (payload / "unlisted-private.txt").write_bytes(UNLISTED)

    inputs = inventory("source", source, ["asset.bin"])
    outputs = inventory("outputs", expected, ["original.bin", "fixture.txt"])
    files = inventory("payload", payload, ["game.exe", "prepare/helper.exe"])
    declaration = {
        "schema": 1, "profile": "own-byoa-fixture-1",
        "sources": [{
            "id": "fixture", "product": {"provider": "steam", "appId": 4294967295},
            "variants": [{"id": "own-fixture", "files": inputs}],
        }],
        "assets": [
            {"id": "fixture-direct", "source": "fixture", "path": "asset.bin", "usage": "direct"},
            {"id": "fixture-prepared", "source": "fixture", "path": "asset.bin", "usage": "prepared"},
        ],
        "outputs": outputs,
    }
    declaration_path = output / "original-assets.json"
    write_json(declaration_path, declaration)
    declaration_file = inventory("declaration", output, ["original-assets.json"])[0]
    # The explicit inventory is the content: the unlisted file stays out.
    content_path = output / "content.json"
    write_json(content_path, {"files": files, "packs": []}, compact=True)
    content_file = inventory("content", output, ["content.json"])[0]
    manifest = {
        "format": 3, "kind": "game", "gameKey": GAME_KEY, "version": "own-byoa-fixture-1",
        "requires": ["native-windows-x64/1", "byoa/1"], "permissions": {},
        "page": {"title": "Own BYOA integration fixture", "attribution": {
            "independentProject": False, "sources": [{
                "source": "fixture", "title": "Synthetic original fixture", "studio": "DODGED test fixture",
            }]}},
        "payload": {"entrypoint": "game.exe",
                    "content": {key: content_file[key] for key in ("blake3", "size")},
                    "prepare": {"directory": "prepare", "entrypoint": "prepare/helper.exe", "abi": 1},
                    "originalAssets": {key: declaration_file[key] for key in ("blake3", "size")}},
    }
    manifest_path = output / "manifest.json"
    write_json(manifest_path, manifest)
    staged = json.loads(command("stage-package", manifest_path, content_path, payload, declaration_path))
    catalog = [{"gameId": 0, "title": "Own BYOA integration fixture", "genre": "Synthetic test",
                "price": "0", "preview": None, "page": None, "assetNotice": staged["assetNotice"]}]
    catalog_path = output / "catalog-games.json"
    write_json(catalog_path, catalog)
    catalog_result = command("stage-catalog", catalog_path)
    prefix = "catalogHash="
    if not catalog_result.startswith(prefix):
        raise ValueError("Unexpected stage-catalog response")
    catalog_hash = catalog_result[len(prefix):]
    packs = output / "network-state" / "packs"
    expected_hashes = {file["blake3"] for file in files}
    expected_hashes.update((declaration_file["blake3"], content_file["blake3"], staged["manifestHash"], catalog_hash))
    actual_hashes = {path.stem for path in packs.glob("*.pack")}
    if actual_hashes != expected_hashes:
        raise ValueError("Staged objects differ from the publisher-only inventory")
    private = {file["blake3"] for file in inputs + outputs}
    if private & actual_hashes:
        raise ValueError("Original/prepared fixture data entered the network store")
    if (packs / f'{staged["manifestHash"]}.pack').read_bytes() != manifest_path.read_bytes():
        raise ValueError("Staged manifest differs from the authored bytes")
    receipt = {
        "schema": 1, "fixtureOnly": True, "manifestHash": staged["manifestHash"],
        "catalogHash": catalog_hash, "assetNotice": staged["assetNotice"],
        "networkObjects": sorted(actual_hashes),
        "note": "Local staging only; no TON publication or native authorization. AppID, gameId and gameKey are synthetic placeholders.",
    }
    write_json(output / "fixture-package.json", receipt)
    return receipt


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=DEFAULT_CLI)
    parser.add_argument("--fixture-exe", type=Path, default=DEFAULT_FIXTURE,
                        help="Our compiled byoa_fixture executable; copied, never executed by this tool")
    parser.add_argument("--output", type=Path, required=True,
                        help=f"New directory under {OUTPUT_ROOT}; existing directories are never overwritten")
    args = parser.parse_args()
    receipt = build(args.cli, args.fixture_exe, args.output)
    print(json.dumps({"output": str(args.output.resolve()), **receipt}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
