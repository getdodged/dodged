#!/usr/bin/env python3
"""Collect local dependency notices without downloading or executing package code."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

STORE = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(STORE / "tools"))  # `python -I` leaves the folders of scripts out
import build_launcher  # noqa: E402
import launcher_toolchain  # noqa: E402

# Code of the pinned toolchain that the linker puts into the EXE (startup code
# and CRT glue of mingw-w64, the unwinder of LLVM). No lock file names it: the
# record carries the llvm-mingw release, so a new toolchain needs new pins.
LINKED = (
    ("llvm-libunwind", "Apache-2.0 WITH LLVM-exception"),
    ("mingw-w64-runtime", "ZPL-2.1 and the notices listed in its text"),
)
NO_TEXT = "No local LICENSE/COPYING/NOTICE/COPYRIGHT text found; metadata alone is not a full notice"
MAX_NOTICE = 4 * 1024 * 1024
NOTICE_NAME = re.compile(r"^(?:licen[cs]e|copying|notice|copyright)(?:$|[._-])|^third.?party.*(?:notice|licen[cs]e)", re.I)
NOTICE_DIRECTORIES = {"licenses", "licences", "notices", "third-party-licenses"}
SKIP_DIRECTORIES = {".git", "node_modules", "target", "__pycache__", ".cache"}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def spdx(value) -> str | None:
    if isinstance(value, str):
        return value
    if isinstance(value, dict) and isinstance(value.get("type"), str):
        return value["type"]
    if isinstance(value, list):
        return " / ".join(filter(None, (spdx(entry) for entry in value))) or None
    return None


def notice_paths(root: Path, declared: str | None = None) -> tuple[list[Path], list[str]]:
    paths: set[Path] = set()
    issues: list[str] = []
    root = root.resolve()
    if declared:
        candidate = (root / declared).resolve()
        if not candidate.is_relative_to(root):
            issues.append("Declared license file is outside the package root; it was not read")
        elif candidate.is_file() and not candidate.is_symlink():
            paths.add(candidate)
        else:
            issues.append("Declared license file is missing")
    for directory, children, files in os.walk(root, followlinks=False):
        parent = Path(directory)
        children[:] = sorted(name for name in children if name not in SKIP_DIRECTORIES and not (parent / name).is_symlink())
        inside_notices = bool(NOTICE_DIRECTORIES.intersection(part.lower() for part in parent.relative_to(root).parts))
        for name in sorted(files):
            path = parent / name
            if path.is_symlink():
                continue
            if NOTICE_NAME.search(name) or name.lower().endswith(".license") or (inside_notices and path.suffix.lower() in {"", ".txt", ".md", ".rst", ".html"}):
                paths.add(path)
    return sorted(paths, key=lambda path: path.relative_to(root).as_posix().lower()), issues


def collect_record(root: Path | None, record: dict, texts: dict[str, str], declared: str | None = None) -> dict:
    record = {**record, "notices": [], "issues": []}
    if root is None or not root.is_dir():
        record["issues"].append("Package source is not present locally; no download was attempted")
        return record
    root = root.resolve()
    paths, issues = notice_paths(root, declared)
    record["issues"].extend(issues)
    for path in paths:
        relative = path.relative_to(root).as_posix()
        if path.stat().st_size > MAX_NOTICE:
            record["issues"].append(f"Notice exceeds {MAX_NOTICE} byte limit: {relative}")
            continue
        raw = path.read_bytes()
        try:
            content = raw.decode("utf-8-sig")
        except UnicodeDecodeError:
            record["issues"].append(f"Notice is not UTF-8 text; review separately: {relative}")
            continue
        if "\0" in content:
            record["issues"].append(f"Notice contains binary data; review separately: {relative}")
            continue
        content = content.replace("\r\n", "\n").replace("\r", "\n").rstrip() + "\n"
        text_id = sha256(content.encode("utf-8"))
        texts[text_id] = content
        record["notices"].append({"file": relative, "fileSha256": sha256(raw), "textId": text_id})
    if not record["notices"]:
        # Some published npm packages keep the complete MIT/BSD text in README only.
        # Extract a clearly headed license section, not an arbitrary entire README.
        for readme in sorted(root.iterdir(), key=lambda item: item.name.lower()):
            if not readme.is_file() or readme.is_symlink() or not readme.name.lower().startswith("readme") or readme.stat().st_size > MAX_NOTICE:
                continue
            raw = readme.read_bytes()
            try:
                content = raw.decode("utf-8-sig").replace("\r\n", "\n")
            except UnicodeDecodeError:
                continue
            heading = re.search(r"(?im)^(?:#{1,6}\s+)?(?:License|Licensing|Copyright)\s*$", content)
            if not heading:
                continue
            section = content[heading.start():]
            next_heading = re.search(r"(?m)^#{1,6}\s+", section[section.find("\n") + 1:])
            if next_heading:
                section = section[:section.find("\n") + 1 + next_heading.start()]
            if not any(marker in section for marker in ["Permission is hereby granted", "Redistribution and use in source and binary forms", "Mozilla Public License", "Apache License", "Creative Commons"]):
                continue
            section = section.rstrip() + "\n"
            text_id = sha256(section.encode("utf-8"))
            texts[text_id] = section
            record["notices"].append({"file": readme.name + "#license-section", "fileSha256": sha256(raw), "textId": text_id})
    if not record["notices"]:
        record["issues"].append(NO_TEXT)
    return record


def cargo_records(launcher: Path, target: str, toolchain: Path, texts: dict[str, str]) -> tuple[list[dict], str]:
    """The dependency graph of the release target, read by the pinned cargo
    from the crates `tools/build_launcher.py --fetch` has loaded."""
    bins = launcher_toolchain.ensure(launcher_toolchain.read_list(), toolchain, offline=True)
    command = [str(bins["rust"] / "cargo.exe"), "metadata", "--offline", "--locked", "--format-version", "1", "--filter-platform", target]
    result = subprocess.run(command, cwd=launcher, env=build_launcher.environment(toolchain, bins), stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90, check=False)
    if result.returncode != 0:
        raise RuntimeError("cargo metadata failed: load the dependencies first (tools/build_launcher.py --fetch)")
    metadata = json.loads(result.stdout)
    members = set(metadata["workspace_members"])
    resolved = {node["id"] for node in metadata["resolve"]["nodes"]}
    records = []
    for package in metadata["packages"]:
        if package["id"] in members or package["id"] not in resolved:
            continue
        record = {"ecosystem": "cargo", "collection": "Windows workspace dependency graph, including build/dev dependencies", "name": package["name"], "version": package["version"], "licenseMetadata": package.get("license")}
        records.append(collect_record(Path(package["manifest_path"]).parent, record, texts, package.get("license_file")))
    return records, "cargo metadata --offline --locked --filter-platform " + target


def toolchain_records(listed: dict) -> list[dict]:
    """What the release toolchain links into the EXE; the texts are pinned overrides."""
    version = "llvm-mingw-" + listed["parts"]["llvm-mingw"]["version"]
    collection = "Linked into the EXE by the release toolchain: startup code, CRT glue, unwinder"
    return [{"ecosystem": "toolchain", "collection": collection, "name": name, "version": version, "licenseMetadata": license, "notices": [], "issues": [NO_TEXT]} for name, license in LINKED]


def platform_allowed(values: list[str] | None, wanted: str) -> bool:
    if not values:
        return True
    if "!" + wanted in values:
        return False
    positives = [value for value in values if not value.startswith("!")]
    return not positives or wanted in positives or "any" in positives


def npm_records(lock_path: Path, label: str, platform: str, arch: str, texts: dict[str, str]) -> tuple[list[dict], list[dict]]:
    lock = read_json(lock_path)
    if lock.get("lockfileVersion", 0) < 2 or not isinstance(lock.get("packages"), dict):
        raise RuntimeError("npm lockfile version 2/3 with a packages map is required")
    records, skipped = [], []
    for location, package in sorted(lock["packages"].items()):
        if not location or not location.startswith("node_modules/") or package.get("link"):
            continue
        root = lock_path.parent / location
        fallback_name = re.search(r"node_modules/((?:@[^/]+/)?[^/]+)$", location).group(1)
        if not platform_allowed(package.get("os"), platform) or not platform_allowed(package.get("cpu"), arch):
            skipped.append({"ecosystem": "npm", "collection": label, "name": fallback_name, "version": package.get("version"), "reason": "Not selected for " + platform + "/" + arch})
            continue
        if root.is_symlink() or not root.resolve().is_relative_to(lock_path.parent.resolve()):
            root = None
        manifest_path = root / "package.json" if root else None
        manifest = read_json(manifest_path) if manifest_path and manifest_path.is_file() else {}
        record = {"ecosystem": "npm", "collection": label, "name": manifest.get("name", package.get("name", fallback_name)), "version": package.get("version", "unknown"), "licenseMetadata": spdx(manifest.get("license", manifest.get("licenses", package.get("license")))), "development": bool(package.get("dev")), "packagePath": location}
        declared = None
        license_value = record["licenseMetadata"] or ""
        if license_value.upper().startswith("SEE LICENSE IN "):
            declared = license_value[len("SEE LICENSE IN "):]
        collected = collect_record(root, record, texts, declared)
        if manifest and manifest.get("version") != package.get("version"):
            collected["issues"].append("Installed package version differs from package-lock.json; regenerate after a consistent install")
        records.append(collected)
    return records, skipped


def render(report: dict, texts: dict[str, str]) -> str:
    lines = ["DODGED — THIRD-PARTY DEPENDENCY NOTICES", "", "Generated from locally installed dependency manifests and notice files.", "This inventory includes build/development dependencies as well as application dependencies.", "License identifiers are upstream metadata, not a legal determination or a guarantee of completeness.", "The separate product notices in this folder must accompany this file.", "No package source was downloaded by this generator; own workspace crates are excluded.", "Code of the release toolchain that is linked into the EXE is listed as `toolchain`.", "Absolute machine paths and user configuration are not included.", "", "LOCKED INPUTS"]
    for name, digest in sorted(report["lockfiles"].items()):
        lines.append(f"{name}: SHA256 {digest}")
    lines += ["", "COLLECTION", report["cargoCollection"], "npm platform: " + report["npmPlatform"], ""]
    lines.extend(report["warnings"])
    lines += ["", "PACKAGE INDEX"]
    for record in report["packages"]:
        lines += ["", f"{record['ecosystem']}: {record['name']}@{record['version']}", "Collection: " + record["collection"], "License metadata: " + (record["licenseMetadata"] or "UNSPECIFIED")]
        for notice in record["notices"]:
            lines.append(f"  {notice['file']} -> text SHA256 {notice['textId']}")
            if notice.get("provenance"):
                lines.append("    Provenance: " + notice["provenance"])
        for issue in record["issues"]:
            lines.append("  REVIEW REQUIRED: " + issue)
    lines += ["", "NOTICE TEXTS (identical texts are included once)"]
    for text_id, content in sorted(texts.items()):
        lines += ["", "=" * 78, "TEXT SHA256 " + text_id, "=" * 78, content.rstrip()]
    return "\n".join(lines).rstrip() + "\n"


def apply_overrides(records: list[dict], texts: dict[str, str]) -> None:
    manifest = Path(__file__).with_name("overrides.json")
    if not manifest.is_file():
        return
    base = manifest.parent.resolve()
    for override in read_json(manifest)["overrides"]:
        matches = [record for record in records if all(record[field] == override[field] for field in ["ecosystem", "name", "version"])]
        if not matches:
            continue  # An old pinned override is not applied to a new dependency version.
        path = (base / override["file"]).resolve()
        if not path.is_relative_to(base) or not path.is_file() or path.is_symlink():
            raise RuntimeError("Invalid pinned notice override path")
        raw = path.read_bytes()
        if len(raw) > MAX_NOTICE or sha256(raw) != override["sha256"]:
            raise RuntimeError("Pinned notice override digest mismatch")
        content = raw.decode("utf-8-sig").replace("\r\n", "\n").replace("\r", "\n").rstrip() + "\n"
        text_id = sha256(content.encode("utf-8"))
        texts[text_id] = content
        for record in matches:
            record["notices"].append({"file": "pinned-override/" + path.name, "fileSha256": override["sha256"], "textId": text_id, "provenance": override["source"], "kind": override["kind"]})
            record["issues"] = [issue for issue in record["issues"] if issue != NO_TEXT]
            if override["kind"] == "standard-license-supplement":
                record["issues"].append("Upstream package omits a standalone license text; the declared SPDX standard text is included as a supplement, not an upstream file")


def atomic_write(path: Path, content: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".notices-", delete=False) as output:
        temporary = Path(output.name)
        output.write(content)
        output.flush()
        os.fsync(output.fileno())
    try:
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", type=Path, default=STORE / "launcher")
    parser.add_argument("--toolchain", type=Path, default=STORE / ".toolchain", help="The pinned toolchain and its cargo home")
    parser.add_argument("--npm-platform", default="win32")
    parser.add_argument("--npm-arch", default="x64")
    parser.add_argument("--check", action="store_true", help="Compare generated output without writing")
    parser.add_argument("--strict", action="store_true", help="Exit 2 if any source/notice/review issue is missing")
    args = parser.parse_args()
    launcher = args.launcher.resolve()
    npm_inputs = [(launcher / "package-lock.json", "Launcher npm packages, including build/dev")]
    listed = launcher_toolchain.read_list()
    target = launcher_toolchain.TARGET
    lock_paths = [launcher / "Cargo.lock", *(path for path, _ in npm_inputs)]
    lock_hashes = {path.relative_to(launcher).as_posix(): sha256(path.read_bytes()) for path in lock_paths}
    lock_hashes["tools/launcher-toolchain.json"] = sha256(launcher_toolchain.LIST.read_bytes())
    texts: dict[str, str] = {}
    records, cargo_mode = cargo_records(launcher, target, args.toolchain.resolve(), texts)
    records.extend(toolchain_records(listed))
    warnings: list[str] = []
    skipped = []
    for lock_path, label in npm_inputs:
        packages, excluded = npm_records(lock_path, label, args.npm_platform, args.npm_arch, texts)
        records.extend(packages)
        skipped.extend(excluded)
    apply_overrides(records, texts)
    for path in lock_paths:
        if sha256(path.read_bytes()) != lock_hashes[path.relative_to(launcher).as_posix()]:
            raise RuntimeError("A lockfile changed during collection; rerun after dependency updates finish")
    records.sort(key=lambda record: (record["ecosystem"], record["name"].lower(), record["version"], record["collection"]))
    missing = [{"ecosystem": record["ecosystem"], "name": record["name"], "version": record["version"], "issues": record["issues"]} for record in records if record["issues"]]
    report = {"schemaVersion": 1, "generator": "store/tools/licenses/collect_notices.py", "cargoCollection": cargo_mode, "target": target, "npmPlatform": args.npm_platform + "/" + args.npm_arch, "lockfiles": lock_hashes, "warnings": warnings, "summary": {"cargoPackages": sum(record["ecosystem"] == "cargo" for record in records), "npmPackages": sum(record["ecosystem"] == "npm" for record in records), "toolchainComponents": sum(record["ecosystem"] == "toolchain" for record in records), "uniqueNoticeTexts": len(texts), "packagesRequiringReview": len(missing), "platformPackagesSkipped": len(skipped)}, "missingOrReviewRequired": missing, "skipped": skipped, "packages": records}
    artifacts = {launcher / "assets/licenses/THIRD-PARTY-NOTICES.txt": render(report, texts).encode("utf-8"), launcher / "assets/licenses/third-party-notices-report.json": (json.dumps(report, ensure_ascii=False, indent=2) + "\n").encode("utf-8")}
    # Never emit current user's absolute checkout or home directory into the shipped artifacts.
    private_paths = [str(launcher), str(Path.home()), launcher.as_posix(), Path.home().as_posix(), str(args.toolchain.resolve()), args.toolchain.resolve().as_posix()]
    for content in artifacts.values():
        rendered = content.decode("utf-8")
        if any(private_path and private_path in rendered for private_path in private_paths):
            raise RuntimeError("Refusing to include an absolute machine path in generated notices")
    if args.check:
        stale = [path.name for path, content in artifacts.items() if not path.is_file() or path.read_bytes() != content]
        if stale:
            print("Out of date: " + ", ".join(stale))
            return 1
    else:
        for path, content in artifacts.items():
            atomic_write(path, content)
    print(json.dumps(report["summary"], ensure_ascii=False))
    for item in missing:
        print(f"REVIEW {item['ecosystem']}:{item['name']}@{item['version']}: " + "; ".join(item["issues"]))
    return 2 if args.strict and missing else 0


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        raise SystemExit(main())
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.TimeoutExpired) as error:
        # Do not dump subprocess output or tracebacks containing local/private paths.
        print("Notice collection failed: " + type(error).__name__ + ". Check local lockfiles and installed sources.", file=sys.stderr)
        raise SystemExit(1)
