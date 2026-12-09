#!/usr/bin/env python3
"""Stage the complete GitHub release bundle in `launcher/target/release-files/`.

    python -I tools/stage_github_release.py [--output DIR]

Populates `DIR` (default: `launcher/target/release-files/`, where `build_launcher.py`
places `dodged.exe`) with everything needed to push a clean public repository and
publish a GitHub Release:
  - `dodged.exe` (already built by `tools/build_launcher.py`)
  - `build.json` (digests + `sourceSha256` + version)
  - `RELEASE-NOTES-v<version>.md` (copy-paste GitHub Release notes, VirusTotal link, push steps)
  - `github-repo/` (clean public repository tree with `README.md`, `.gitignore`,
    `LICENSE-APACHE`, `LICENSE-MIT`, and strict fail-closed verification that no
    secrets, build artifacts, or unexpected PE executables leak in).
"""
from __future__ import annotations

import argparse
import fnmatch
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import sys
import tomllib

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))  # `python -I` leaves the folder of the script out
import export_launcher_source  # noqa: E402
import launcher_digest  # noqa: E402
import launcher_toolchain  # noqa: E402

BINARY = "dodged.exe"
GITHUB_REPO_DIR = "github-repo"
BUILD_JSON = "build.json"
RELEASE_NOTES_PREFIX = "RELEASE-NOTES-v"

# Explicit allowlist of top-level directories included in the public GitHub repository.
# `contracts/` is intentionally excluded from the public repository.
PUBLIC_TREES = ("docs", "games", "launcher", "site", "spec", "tools")

# Directory names skipped anywhere in the tree.
SKIP_DIR_NAMES = {
    ".git",
    ".deploy",
    ".work",
    ".archive",
    ".toolchain",
    ".toolchain-rebuild",
    ".pytest_cache",
    ".venv-engine",
    ".engine-setup",
    "target",
    "node_modules",
    "__pycache__",
    "test-results",
    "playwright-report",
}

# Exact relative paths skipped in the public repository.
SKIP_PATHS = {
    "launcher/dist",
    "launcher/src-tauri/gen",
    "launcher/test-results",
    "launcher/playwright-report",
}

# Forbidden directory names anywhere in the staged repo (fail-closed audit).
FORBIDDEN_DIR_NAMES = SKIP_DIR_NAMES | {".dodged", "contracts", "contracts-eth"}

# Forbidden file patterns anywhere in the staged repo (fail-closed audit).
FORBIDDEN_FILE_PATTERNS = tuple(
    dict.fromkeys(
        (
            *export_launcher_source.REFUSED_FILES,
            "*.tolk",
            "*.log",
            "*.tmp",
            ".DS_Store",
            "Thumbs.db",
        )
    )
)

PUBLIC_GITIGNORE = """\
/engine/
/.venv-engine/
/.engine-setup/
/.archive/
/dist/
/dist-*/
/.toolchain/
/.toolchain-rebuild/
/.work/
/.pytest_cache/
/contracts/.deploy/
**/target/
**/node_modules/
**/__pycache__/
**/test-results/
**/playwright-report/
*.mnemonic
*.seed
*.key
*.pem
*.pfx
*.p12
.env
.env.*
"""

SITE_URL = "https://getdodged.com/"
GITHUB_URL = "https://github.com/getdodged/dodged"


def scan_badges_markdown(sha256: str) -> str:
    urls = scanner_urls(sha256)
    items = (
        ("VirusTotal", "VirusTotal", "3b61ff", urls["virustotal"]),
        ("Hybrid Analysis", "Hybrid_Analysis", "00b0d7", urls["hybrid_analysis"]),
        ("OPSWAT MetaDefender", "OPSWAT_MetaDefender", "1d5bbf", urls["metadefender"]),
        ("Kaspersky OpenTIP", "Kaspersky_OpenTIP", "009982", urls["kaspersky_opentip"]),
    )
    return "\n".join(
        f"[![{alt}](https://img.shields.io/badge/Scan-{badge}-{color}?style=for-the-badge)]({url})"
        for alt, badge, color, url in items
    )


def render_public_readme(
    version: str,
    exe_meta: dict,
    *,
    source_sha256: str = "",
    mainnet_meta: dict | None = None,
) -> str:
    sha256 = exe_meta["sha256"]
    blake3 = exe_meta["blake3"]
    authenticode = exe_meta.get("authenticode", "")
    size = exe_meta["bytes"]
    mb = max(1, round(size / 1048576))
    badges = scan_badges_markdown(sha256)
    urls = scanner_urls(sha256)
    contracts_md = render_contracts_markdown(mainnet_meta)

    checksum_lines = [
        f"- **SHA-256:** `{sha256}`",
        f"- **BLAKE3:** `{blake3}`",
    ]
    if authenticode:
        checksum_lines.append(f"- **Authenticode PE SHA-256:** `{authenticode}`")
    if source_sha256:
        checksum_lines.append(f"- **Source Tree SHA-256:** `{source_sha256}`")
    checksums_block = "\n".join(checksum_lines)

    return (
        '<div align="center">\n'
        f'  <a href="{SITE_URL}">\n'
        '    <img src="site/brand/dodged-mark.svg" alt="DODGED" width="88" height="88">\n'
        '  </a>\n'
        '  <h1>DODGED</h1>\n'
        '  <p><b>Open-source P2P desktop client for independent and open-source games on TON.</b></p>\n'
        '  <p>\n'
        f'    <a href="{SITE_URL}"><img src="https://img.shields.io/badge/Website-getdodged.com-0a84ff?style=flat-square" alt="Website"></a>\n'
        f'    <a href="{GITHUB_URL}/releases/latest"><img src="https://img.shields.io/badge/Release-v{version}-10b981?style=flat-square" alt="Release v{version}"></a>\n'
        '    <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078d4?style=flat-square" alt="Windows 10/11 x64">\n'
        '    <a href="#ton-mainnet-smart-contracts"><img src="https://img.shields.io/badge/Network-TON%20Mainnet-0098ea?style=flat-square" alt="TON Mainnet"></a>\n'
        '    <a href="LICENSE-APACHE"><img src="https://img.shields.io/badge/License-Apache--2.0%20%2F%20MIT-6366f1?style=flat-square" alt="License"></a>\n'
        '  </p>\n'
        '</div>\n\n'
        "Players download games peer-to-peer and pay creators straight to their wallets — with no central file servers, middlemen, or store gatekeepers.\n\n"
        "---\n\n"
        "## Download\n\n"
        f"Download **`{BINARY}`** (~{mb} MB, Windows 10 / 11 x64) from [**GitHub Releases**]({GITHUB_URL}/releases/latest) or [**getdodged.com**]({SITE_URL}) and run it — it installs automatically and updates itself after first launch.\n\n"
        "> [!NOTE]\n"
        "> Open-source build without a paid Microsoft signing certificate yet. If Windows SmartScreen prompts on first launch, click **More info → Run anyway**, or verify the file with the independent scan reports below.\n\n"
        f"### Independent File Scans (`v{version}`)\n\n"
        f"{badges}\n\n"
        f"Direct links: [VirusTotal]({urls['virustotal']}) · [Hybrid Analysis]({urls['hybrid_analysis']}) · [OPSWAT MetaDefender]({urls['metadefender']}) · [Kaspersky OpenTIP]({urls['kaspersky_opentip']})\n\n"
        "<details>\n"
        f"<summary>Checksums for <code>{BINARY}</code> (v{version}, {size:,} bytes)</summary>\n\n"
        f"{checksums_block}\n\n"
        "Verify in PowerShell:\n"
        "```powershell\n"
        f"Get-FileHash .\\{BINARY} -Algorithm SHA256\n"
        "```\n"
        "</details>\n\n"
        "## Why DODGED\n\n"
        "- **85%+ straight to creators** — smart contracts forward 85%–100% directly to the developer's wallet at purchase time, with no holds or manual review.\n"
        "- **P2P downloads & fast updates** — files transfer peer-to-peer (with automatic relay fallback through NAT), and updates download only changed blocks when you choose to update.\n"
        "- **Safe, isolated launch** — games run in a Windows sandbox without access to your personal files or wallet.\n"
        "- **You choose what you see** — no built-in default catalog or central moderation; follow independent curators, browse new releases, or open game links directly.\n"
        "- **Earn by seeding** — turn on seeding and set a payout wallet to receive a share of game sales and 30-day VIP support.\n"
        "- **Simple publishing** — select your self-contained game folder (with any runtime DLLs next to its `.exe`) and publish right from the client with no review queue.\n"
        f"{contracts_md}"
        "\n## Build from Source\n\n"
        "Requires Windows 10/11 x64 and Python 3.11+ (pinned build tools are fetched and verified automatically):\n\n"
        "```powershell\n"
        "python -I tools/launcher_toolchain.py\n"
        "python -I tools/build_launcher.py --fetch\n"
        "python -I tools/build_launcher.py --offline --jobs 8\n"
        "```\n\n"
        "Outputs `launcher/target/release-files/dodged.exe` (build in a folder with no `.cargo/config.toml` above it). To verify any release binary against clean sources:\n\n"
        "```powershell\n"
        "python -I tools/rebuild_launcher.py <clean-source-dir> <release-dir-or-exe>\n"
        "```\n\n"
        "## Inside the Repo\n\n"
        "| Folder | What's inside |\n"
        "| --- | --- |\n"
        "| [`launcher/`](launcher/) | Windows desktop client and headless server seeder |\n"
        "| [`tools/`](tools/) | Reproducible build and verification scripts |\n"
        f"| [`site/`](site/) | Project landing page ([getdodged.com]({SITE_URL})) |\n"
        "| [`games/`](games/) | Standalone game asset preparers |\n"
        "| [`docs/`](docs/) & [`spec/`](spec/) | Documentation and protocol specifications |\n\n"
        "## License\n\n"
        "Code is dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT); protocol specifications in [`spec/`](spec/LICENSE) are public domain (`CC0-1.0`). Provided \"AS IS\" — non-custodial software with no operator access to user funds, keys, or files.\n"
    )


def is_managed_release_entry(name: str) -> bool:
    """True for entries managed by `build_launcher.py` and `stage_github_release.py`."""
    return (
        name in {BINARY, BUILD_JSON, GITHUB_REPO_DIR}
        or (name.startswith(RELEASE_NOTES_PREFIX) and name.endswith(".md"))
    )


def _is_link_or_reparse(path: Path) -> bool:
    attrs = path.lstat()
    return stat.S_ISLNK(attrs.st_mode) or bool(getattr(attrs, "st_file_attributes", 0) & 0x400)


def _is_forbidden_file(name: str) -> bool:
    lower = name.lower()
    if lower in export_launcher_source.AGENT_ENTRY_POINTS:
        return True
    return any(fnmatch.fnmatch(lower, pattern.lower()) for pattern in FORBIDDEN_FILE_PATTERNS)


def _is_pe_file(path: Path) -> bool:
    with path.open("rb") as handle:
        head = handle.read(64)
    if len(head) < 64 or head[:2] != b"MZ":
        return False
    pe_offset = int.from_bytes(head[60:64], "little")
    with path.open("rb") as handle:
        handle.seek(pe_offset)
        return handle.read(4) == b"PE\x00\x00"


def read_version(store: Path) -> str:
    cargo = tomllib.loads((store / "launcher" / "src-tauri" / "Cargo.toml").read_text(encoding="utf-8"))
    return str(cargo["package"]["version"])


def load_mainnet_metadata(store: Path) -> dict | None:
    """Load deployed TON mainnet contract addresses, code hashes, and launcher record if present."""
    mainnet_path = store / "spec" / "families" / "dodged-open-1" / "mainnet.json"
    if not mainnet_path.is_file():
        return None
    try:
        family = json.loads(mainnet_path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(family, dict) or "storeRoot" not in family:
        return None

    support_path = store / "launcher" / "src-tauri" / "config" / "support.json"
    support = {}
    if support_path.is_file():
        try:
            parsed = json.loads(support_path.read_text(encoding="utf-8"))
            if isinstance(parsed, dict):
                support = parsed
        except (OSError, ValueError):
            support = {}

    codes = family.get("codes") or {}
    return {
        "family": family.get("family", "dodged-open-1"),
        "networkId": family.get("networkId", -239),
        "codesHash": family.get("codesHash", ""),
        "sourcesHash": (family.get("sources") or {}).get("hash", ""),
        "compiler": family.get("compiler") or {},
        "storeRoot": family.get("storeRoot", ""),
        "storeRootCodeHash": (codes.get("StoreRoot") or {}).get("hash", ""),
        "treasury": family.get("treasury", ""),
        "treasuryCodeHash": (codes.get("Treasury") or {}).get("hash", ""),
        "board": (family.get("board") or {}).get("address", ""),
        "boardCodeHash": ((family.get("board") or {}).get("code") or {}).get("hash", ""),
        "usdRate": (family.get("usdRate") or {}).get("address", ""),
        "usdRateCodeHash": ((family.get("usdRate") or {}).get("code") or {}).get("hash", ""),
        "gameSaleCodeHash": (codes.get("GameSale") or {}).get("hash", ""),
        "receiptCodeHash": (codes.get("Receipt") or {}).get("hash", ""),
        "vipPassCodeHash": ((family.get("vip") or {}).get("code") or {}).get("hash", ""),
        "ownRecord": support.get("ownRecord") or "",
        "publisher": ((support.get("developer") or {}).get("publisher")) or "",
        "guardian": ((support.get("developer") or {}).get("guardian")) or "",
    }


def render_contracts_markdown(meta: dict | None) -> str:
    """Render clean TON Mainnet contracts table with collapsible TVM code hashes."""
    if not meta or not meta.get("storeRoot"):
        return ""
    lines = [
        "\n## TON Mainnet Smart Contracts\n",
        "All payments and listings run on immutable TON smart contracts:\n",
        "| Contract | Address | Explorer |",
        "| --- | --- | --- |",
    ]
    for label, addr_key in (
        ("**StoreRoot**", "storeRoot"),
        ("**Treasury**", "treasury"),
        ("**Board**", "board"),
        ("**UsdRate**", "usdRate"),
    ):
        addr = meta.get(addr_key, "")
        if addr:
            explorer = f"[Tonviewer ↗](https://tonviewer.com/{addr}) · [TONScan ↗](https://tonscan.org/address/{addr})"
            lines.append(f"| {label} | `{addr}` | {explorer} |")

    hash_rows = []
    for label, hash_key in (
        ("`StoreRoot`", "storeRootCodeHash"),
        ("`Treasury`", "treasuryCodeHash"),
        ("`Board`", "boardCodeHash"),
        ("`UsdRate`", "usdRateCodeHash"),
        ("`GameSale` *(per-game)*", "gameSaleCodeHash"),
        ("`Receipt` *(per-purchase)*", "receiptCodeHash"),
        ("`VipPass` *(30-day escrow)*", "vipPassCodeHash"),
    ):
        chash = meta.get(hash_key, "")
        if chash:
            hash_rows.append(f"| {label} | `{chash}` |")

    if hash_rows or meta.get("codesHash") or meta.get("ownRecord"):
        lines.extend(
            [
                "",
                "<details>",
                "<summary>Contract TVM code hashes & verification details (<code>dodged-open-1</code>)</summary>\n",
            ]
        )
        if hash_rows:
            lines.extend(["| Contract | TVM `codeHash` (SHA-256) |", "| --- | --- |", *hash_rows, ""])
        if meta.get("codesHash"):
            lines.append(f"- **Family `codesHash`:** `{meta['codesHash']}`")
        if meta.get("sourcesHash"):
            lines.append(f"- **Tolk `sources.hash`:** `{meta['sourcesHash']}`")
        if meta.get("ownRecord"):
            lines.append(f"- **Canonical Launcher Record (`ownRecord`):** `{meta['ownRecord']}`")
        lines.append("\n</details>")

    return "\n".join(lines) + "\n"


def copy_clean_repo(store: Path, repo_dir: Path, readme_text: str) -> list[str]:
    """Copy the allowlisted public repository tree into `repo_dir`."""
    if repo_dir.exists():
        shutil.rmtree(repo_dir)
    repo_dir.mkdir(parents=True, exist_ok=True)

    copied: list[str] = []
    for tree_name in PUBLIC_TREES:
        tree_root = store / tree_name
        if not tree_root.is_dir():
            continue
        for current, dirs, files in os.walk(tree_root, topdown=True):
            current_path = Path(current)
            rel_dir = current_path.relative_to(store).as_posix()
            # Prune skipped/forbidden directories and symlinks before descending.
            kept_dirs = []
            for d in sorted(dirs):
                d_path = current_path / d
                rel_child = f"{rel_dir}/{d}"
                if d in SKIP_DIR_NAMES or rel_child in SKIP_PATHS or d.startswith("dist-"):
                    continue
                if _is_link_or_reparse(d_path):
                    raise ValueError(f"Refusing symlink/reparse directory in public repo: {rel_child}")
                kept_dirs.append(d)
            dirs[:] = kept_dirs

            for fname in sorted(files):
                src_file = current_path / fname
                rel_file = f"{rel_dir}/{fname}"
                if _is_forbidden_file(fname):
                    continue
                if _is_link_or_reparse(src_file):
                    raise ValueError(f"Refusing symlink/reparse file in public repo: {rel_file}")
                dst_file = repo_dir / PurePosixPath(rel_file)
                dst_file.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(src_file, dst_file)
                copied.append(rel_file)

    # Root files (note: `tools/github/release.yml` stays in `tools/github/` and is
    # intentionally NOT placed in `.github/workflows/` so tag pushes do not collide
    # with manual releases of locally built & VirusTotal-scanned binaries).
    for src_rel, dst_rel in (
        (".gitattributes", ".gitattributes"),
        ("launcher/LICENSE-APACHE", "LICENSE-APACHE"),
        ("launcher/LICENSE-MIT", "LICENSE-MIT"),
    ):
        src = store / PurePosixPath(src_rel)
        if src.is_file():
            dst = repo_dir / PurePosixPath(dst_rel)
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src, dst)
            copied.append(dst_rel)

    (repo_dir / ".gitignore").write_text(PUBLIC_GITIGNORE, encoding="utf-8", newline="\n")
    (repo_dir / "README.md").write_text(readme_text, encoding="utf-8", newline="\n")
    copied.extend((".gitignore", "README.md"))
    return copied


def verify_clean_repo(repo_dir: Path) -> None:
    """Fail-closed audit of the staged `github-repo/` directory."""
    required = {"README.md", ".gitignore", "LICENSE-APACHE", "LICENSE-MIT"}
    present_root = {p.name for p in repo_dir.iterdir()}
    missing = sorted(required - present_root)
    if missing:
        raise ValueError(f"Staged github-repo is missing required root files: {', '.join(missing)}")

    for current, dirs, files in os.walk(repo_dir):
        current_path = Path(current)
        for d in dirs:
            d_path = current_path / d
            rel = d_path.relative_to(repo_dir).as_posix()
            if _is_link_or_reparse(d_path):
                raise ValueError(f"Forbidden symlink/reparse directory in github-repo: {rel}")
            if d in FORBIDDEN_DIR_NAMES or d.startswith("dist-"):
                raise ValueError(f"Forbidden directory leaked into github-repo: {rel}")
        for fname in files:
            f_path = current_path / fname
            rel = f_path.relative_to(repo_dir).as_posix()
            if _is_link_or_reparse(f_path):
                raise ValueError(f"Forbidden symlink/reparse file in github-repo: {rel}")
            if _is_forbidden_file(fname):
                raise ValueError(f"Forbidden file leaked into github-repo: {rel}")
            if _is_pe_file(f_path):
                expected_sha = export_launcher_source.KNOWN_PE.get(rel)
                if expected_sha is None:
                    raise ValueError(f"Unexpected PE executable in github-repo: {rel}")
                actual_sha = launcher_toolchain.sha256_of(f_path)
                if actual_sha != expected_sha:
                    raise ValueError(
                        f"PE executable SHA-256 mismatch in github-repo ({rel}): "
                        f"expected {expected_sha}, got {actual_sha}"
                    )


def scanner_urls(sha256: str) -> dict[str, str]:
    return {
        "virustotal": f"https://www.virustotal.com/gui/file/{sha256}",
        "hybrid_analysis": f"https://hybrid-analysis.com/sample/{sha256}",
        "metadefender": f"https://metadefender.com/results/hash/{sha256.upper()}/overview",
        "kaspersky_opentip": f"https://opentip.kaspersky.com/{sha256.upper()}/",
    }


def render_release_body(
    version: str,
    exe_meta: dict,
    *,
    source_sha256: str = "",
    mainnet_meta: dict | None = None,
) -> str:
    sha256 = exe_meta["sha256"]
    blake3 = exe_meta["blake3"]
    authenticode = exe_meta.get("authenticode", "")
    size = exe_meta["bytes"]
    urls = scanner_urls(sha256)
    badges = scan_badges_markdown(sha256)

    desc_lines = [
        f"Single-file Windows 10/11 x64 installer and open-source P2P client (`{BINARY}`).",
        "",
        f"- Run `{BINARY}` to install into `C:\\Program Files\\DODGED` — or `%LOCALAPPDATA%\\Programs\\DODGED` without admin rights (`{BINARY} --portable` to run without installing).",
        "- First launch note: click **More info → Run anyway** if Windows SmartScreen prompts (unsigned open-source build; verify digests and independent scans below).",
        f"- Official website: {SITE_URL}",
        "",
        "### Independent Security Scans (by SHA-256)",
        "",
        badges,
        "",
        f"- **VirusTotal (70+ AV engines):** {urls['virustotal']}",
        f"- **Hybrid Analysis (Falcon Sandbox):** {urls['hybrid_analysis']}",
        f"- **OPSWAT MetaDefender Cloud:** {urls['metadefender']}",
        f"- **Kaspersky OpenTIP:** {urls['kaspersky_opentip']}",
        "",
        f"### Checksums (`{BINARY}`, {size:,} bytes)",
        f"- **SHA-256:** `{sha256}`",
        f"- **BLAKE3:** `{blake3}`",
    ]
    if authenticode:
        desc_lines.append(f"- **Authenticode PE SHA-256:** `{authenticode}`")
    if source_sha256:
        desc_lines.append(f"- **Source Tree SHA-256 (`sourceSha256`):** `{source_sha256}`")
    desc_lines.extend(
        [
            "",
            "Verify locally in Windows PowerShell:",
            "```powershell",
            f"Get-FileHash .\\{BINARY} -Algorithm SHA256",
            "```",
        ]
    )

    if mainnet_meta and mainnet_meta.get("storeRoot"):
        desc_lines.extend(
            [
                "",
                "### TON Mainnet Smart Contracts (`dodged-open-1`)",
                "| Contract | Address (`0:<hex>`) | Explorer |",
                "| --- | --- | --- |",
            ]
        )
        for label, addr_key in (
            ("**StoreRoot**", "storeRoot"),
            ("**Treasury**", "treasury"),
            ("**Board**", "board"),
            ("**UsdRate**", "usdRate"),
        ):
            addr = mainnet_meta.get(addr_key, "")
            if addr:
                desc_lines.append(
                    f"| {label} | `{addr}` | [Tonviewer ↗](https://tonviewer.com/{addr}) · [TONScan ↗](https://tonscan.org/address/{addr}) |"
                )
        if mainnet_meta.get("codesHash"):
            desc_lines.append(f"\n- **Family `codesHash`:** `{mainnet_meta['codesHash']}`")
        if mainnet_meta.get("ownRecord"):
            desc_lines.append(f"- **Launcher Record (`ownRecord`):** `{mainnet_meta['ownRecord']}`")

    return "\n".join(desc_lines)


def render_release_notes(
    version: str,
    exe_meta: dict,
    output_dir: Path,
    *,
    source_sha256: str = "",
    mainnet_meta: dict | None = None,
) -> str:
    size = exe_meta["bytes"]
    repo_path = output_dir / GITHUB_REPO_DIR
    release_body = render_release_body(
        version,
        exe_meta,
        source_sha256=source_sha256,
        mainnet_meta=mainnet_meta,
    )
    return (
        f"# GitHub Publishing & Release Guide (v{version})\n\n"
        "## 1. Repository Metadata (GitHub Settings / About)\n\n"
        "- **Name:** `dodged`\n"
        f"- **Website:** `{SITE_URL}`\n"
        "- **Description (About):**\n"
        "  `Open-source P2P game client on TON. 85%+ payouts straight to creators, "
        "P2P downloads, no central file servers or middlemen.`\n"
        "- **Topics:**\n"
        "  `ton`, `p2p`, `games`, `indie-games`, `open-source`, `windows`, `launcher`\n\n"
        "## 2. Clean Push (first push from `github-repo/`, or use `.work/github-publish/publish_github.ps1` for updates)\n\n"
        "```powershell\n"
        f'cd "{repo_path}"\n'
        "git init -b main\n"
        "git add -A\n"
        f'git commit -m "release: v{version}"\n'
        f"git tag v{version}\n"
        f"git remote add origin {GITHUB_URL}.git\n"
        "git push -u origin main --tags\n"
        "```\n\n"
        f"## 3. GitHub Release `v{version}`\n\n"
        "Upload `dodged.exe` once to VirusTotal, Hybrid Analysis, MetaDefender, and Kaspersky OpenTIP so all SHA-256 report links are live, then attach these two files:\n"
        f"1. `{BINARY}` ({size:,} bytes)\n"
        f"2. `{BUILD_JSON}`\n\n"
        f"**Release Title:** `DODGED v{version}`\n\n"
        "**Release Description (copy-paste):**\n\n"
        f"````markdown\n{release_body}\n````\n\n"
        "## 4. Website Settings (`site/site.php`)\n\n"
        "```php\n"
        f"$SITE   = '{SITE_URL}';\n"
        f"$GITHUB = '{GITHUB_URL}';\n"
        "```\n"
    )


def stage(store: Path, output_dir: Path, *, source_sha256: str | None = None) -> dict:
    """Populate `output_dir` with `build.json`, `RELEASE-NOTES-v<ver>.md`, and clean `github-repo/`."""
    exe_path = output_dir / BINARY
    if not exe_path.is_file():
        raise FileNotFoundError(f"Expected built release binary at {exe_path}")

    version = read_version(store)
    exe_meta = {"file": BINARY, **launcher_digest.digests(exe_path)}
    if source_sha256 is None:
        for candidate in (store / "dist" / BUILD_JSON, store / ".work" / f"dist-{version}" / BUILD_JSON):
            if candidate.is_file():
                existing = json.loads(candidate.read_text(encoding="utf-8-sig"))
                if existing.get("executable", {}).get("sha256") == exe_meta["sha256"] and existing.get("sourceSha256"):
                    source_sha256 = str(existing["sourceSha256"])
                    break
    if source_sha256 is None:
        source_sha256 = export_launcher_source.tree_hash(export_launcher_source.sources(store))
    build_data = {
        "product": "DODGED",
        "version": version,
        "channel": "release",
        "target": launcher_toolchain.TARGET,
        "paymentsEnabled": True,
        "runtimeSandboxReady": True,
        "sourceSha256": source_sha256,
        "executable": exe_meta,
    }
    (output_dir / BUILD_JSON).write_text(
        json.dumps(build_data, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )

    # Remove stale RELEASE-NOTES-v*.md from previous versions before writing the current one.
    for stale in output_dir.glob(f"{RELEASE_NOTES_PREFIX}*.md"):
        stale.unlink()
    mainnet_meta = load_mainnet_metadata(store)
    notes_name = f"{RELEASE_NOTES_PREFIX}{version}.md"
    (output_dir / notes_name).write_text(
        render_release_notes(
            version,
            exe_meta,
            output_dir,
            source_sha256=source_sha256,
            mainnet_meta=mainnet_meta,
        ),
        encoding="utf-8",
        newline="\n",
    )

    repo_dir = output_dir / GITHUB_REPO_DIR
    readme_text = render_public_readme(
        version,
        exe_meta,
        source_sha256=source_sha256,
        mainnet_meta=mainnet_meta,
    )
    copied = copy_clean_repo(store, repo_dir, readme_text)
    verify_clean_repo(repo_dir)
    return {
        "version": version,
        "output": str(output_dir),
        "notes": notes_name,
        "repo_files": len(copied),
        "executable": exe_meta,
    }


def main(arguments: list[str] | None = None) -> dict:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument(
        "--output",
        type=Path,
        default=ROOT / "launcher" / "target" / "release-files",
        help="Release files directory (default: launcher/target/release-files)",
    )
    args = parser.parse_args(arguments)
    result = stage(ROOT, args.output.resolve())
    print(
        f"GitHub release bundle staged for DODGED v{result['version']} in {result['output']} "
        f"({result['repo_files']} clean repo files, {result['notes']})"
    )
    return result


if __name__ == "__main__":
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, FileNotFoundError) as error:
        print(f"Подготовка GitHub-релиза остановлена: {error}", file=sys.stderr)
        sys.exit(1)
