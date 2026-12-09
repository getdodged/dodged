#!/usr/bin/env python3
"""Maintainer-only: fetch small pinned license texts missing from published packages."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import urllib.request

BASE = Path(__file__).resolve().parent
LAUNCHER = BASE.parents[1] / "launcher"
SPDX_COMMIT = "31846481de7ea17d92f2f46fad76abe58b2e9bb0"
REMOTE = [
    ("cargo", "tonlib-core", "0.26.11", "LICENSE", "https://raw.githubusercontent.com/ston-fi/tonlib-rs/04685e7666c5a45fe4a74fb2cb47fb80adaa5c6a/LICENSE", "pinned-upstream-notice"),
    ("cargo", "alloc-stdlib", "0.3.0", "LICENSE", "https://raw.githubusercontent.com/dropbox/rust-alloc-no-stdlib/0a81fd6928ea3b33c8cd484aa4575d50ffb98012/LICENSE", "pinned-upstream-notice"),
    ("cargo", "webview2-com", "0.39.1", "LICENSE", "https://raw.githubusercontent.com/wravery/webview2-rs/edc2caf886175ccaebe86078c9cfe1ae2a187328/LICENSE", "pinned-upstream-notice"),
    ("cargo", "webview2-com-sys", "0.39.1", "LICENSE", "https://raw.githubusercontent.com/wravery/webview2-rs/edc2caf886175ccaebe86078c9cfe1ae2a187328/LICENSE", "pinned-upstream-notice"),
    ("cargo", "webview2-com-macros", "0.8.1", "LICENSE", "https://raw.githubusercontent.com/wravery/webview2-rs/dffa41a8a46d3f5565eefbff2de57d38d399f158/LICENSE", "pinned-upstream-notice"),
    ("cargo", "bitcoin_hashes", "0.14.101", "CC0-1.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/CC0-1.0.txt", "standard-license-supplement"),
    ("cargo", "selectors", "0.38.0", "MPL-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/MPL-2.0.txt", "standard-license-supplement"),
    # librqbit 9.1.0 (ikatson/rqbit tag v9.1.0): published crates carry no license file; upstream notice + Apache-2.0 text.
    ("cargo", "librqbit", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-bencode", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-bencode", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-buffers", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-buffers", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-clone-to-owned", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-clone-to-owned", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-core", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-core", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-dht", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-dht", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-lsd", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-lsd", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-peer-protocol", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-peer-protocol", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-sha1-wrapper", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-sha1-wrapper", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-tracker-comms", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-tracker-comms", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "librqbit-upnp", "9.1.0", "LICENSE", "https://raw.githubusercontent.com/ikatson/rqbit/4309d38769ef93f6ee4f01a1ab147009a197fa8f/LICENSE", "pinned-upstream-notice"),
    ("cargo", "librqbit-upnp", "9.1.0", "Apache-2.0", f"https://raw.githubusercontent.com/spdx/license-list-data/{SPDX_COMMIT}/text/Apache-2.0.txt", "standard-license-supplement"),
    ("cargo", "governor", "0.10.4", "LICENSE", "https://raw.githubusercontent.com/boinkor-net/governor/9f3a79dd47dd32acd589c562b8d4fefe99b93372/LICENSE", "pinned-upstream-notice"),
    ("cargo", "assert_cfg", "0.1.0", "LICENSE-ZLIB", "https://raw.githubusercontent.com/rodrimati1992/assert_cfg/4799cdc4e5e1a94ef6bdb24d8c5e7a71c72e2601/LICENSE-ZLIB.md", "pinned-upstream-notice"),
    # Linked into the EXE by the release toolchain (tools/launcher-toolchain.json, llvm-mingw 20261104):
    # mingw-w64 and LLVM at the commits that release was built from (its build-mingw-w64.sh, clang --version).
    ("toolchain", "llvm-libunwind", "llvm-mingw-20261104", "LICENSE", "https://raw.githubusercontent.com/llvm/llvm-project/392dfff97d29b59d77e5cac6d4b6ef2585fe7117/libunwind/LICENSE.TXT", "pinned-upstream-notice"),
    ("toolchain", "mingw-w64-runtime", "llvm-mingw-20261104", "COPYING", "https://raw.githubusercontent.com/mingw-w64/mingw-w64/ee9bd87644156c41072a11ad957d1e11831a72df/COPYING.MinGW-w64-runtime/COPYING.MinGW-w64-runtime.txt", "pinned-upstream-notice"),
]
LOCAL = [
    ("npm", "@rolldown/binding-win32-x64-msvc", "1.2.16", "LICENSE", "rolldown", "LICENSE"),
    ("npm", "@rolldown/binding-win32-x64-msvc", "1.2.16", "THIRD-PARTY-LICENSE", "rolldown", "THIRD-PARTY-LICENSE"),
    ("npm", "@tauri-apps/cli-win32-x64-msvc", "2.12.4", "LICENSE-MIT", "@tauri-apps/cli", "LICENSE-MIT"),
    ("npm", "@tauri-apps/cli-win32-x64-msvc", "2.12.4", "LICENSE-APACHE-2.0", "@tauri-apps/cli", "LICENSE-APACHE-2.0"),
]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true", help="Explicitly permit HTTPS retrieval of pinned text files")
    args = parser.parse_args()
    if not args.refresh:
        parser.error("Use --refresh for this explicit maintainer network operation; normal collection is offline")
    manifest = BASE / "overrides.json"
    previous = json.loads(manifest.read_text(encoding="utf-8"))["overrides"] if manifest.exists() else []
    expected = {entry["file"]: entry["sha256"] for entry in previous}
    entries = []
    pending: list[tuple[Path, bytes]] = []
    for ecosystem, name, version, label, source, kind in REMOTE:
        request = urllib.request.Request(source, headers={"User-Agent": "DODGED-notice-maintainer/1"})
        with urllib.request.urlopen(request, timeout=15) as response:
            if response.status != 200 or not response.url.startswith("https://raw.githubusercontent.com/"):
                raise RuntimeError("Unexpected license source response")
            data = response.read(131073)
        if len(data) > 131072 or b"\0" in data:
            raise RuntimeError("License source is not bounded plain text")
        data.decode("utf-8-sig")
        filename = f"overrides/{name.replace('@', '').replace('/', '_')}-{version}-{label}.txt"
        digest = hashlib.sha256(data).hexdigest()
        if filename in expected and expected[filename] != digest:
            raise RuntimeError("Previously pinned notice content changed; manual review required")
        entries.append({"ecosystem": ecosystem, "name": name, "version": version, "file": filename, "sha256": digest, "source": source, "kind": kind})
        pending.append((BASE / filename, data))
    for ecosystem, name, version, label, sibling, source_file in LOCAL:
        source_root = LAUNCHER / "node_modules" / sibling
        metadata = json.loads((source_root / "package.json").read_text(encoding="utf-8"))
        if metadata["version"] != version:
            raise RuntimeError("Local companion package version changed; manual review required")
        data = (source_root / source_file).read_bytes()
        filename = f"overrides/{name.replace('@', '').replace('/', '_')}-{version}-{label}.txt"
        digest = hashlib.sha256(data).hexdigest()
        if filename in expected and expected[filename] != digest:
            raise RuntimeError("Previously pinned companion notice changed")
        entries.append({"ecosystem": ecosystem, "name": name, "version": version, "file": filename, "sha256": digest, "source": f"Local npm companion {sibling}@{version}/{source_file}; same upstream release as its platform-specific binary package", "kind": "same-release-companion-notice"})
        pending.append((BASE / filename, data))
    for path, data in pending:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    entries.sort(key=lambda entry: (entry["ecosystem"], entry["name"], entry["version"], entry["file"]))
    manifest.write_text(json.dumps({"schemaVersion": 1, "overrides": entries}, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"Pinned {len(entries)} notice texts. No package or binary was downloaded.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:
        print("Pinned notice refresh failed: " + type(error).__name__ + ". No generated manifest was committed.")
        raise SystemExit(1)
