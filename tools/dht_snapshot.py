#!/usr/bin/env python3
"""Fills the snapshot of DHT node addresses that is built into the launcher.

The snapshot (`launcher/crates/dodged-net/config/dht-snapshot.json`) is a
JSON array of "ip:port" strings: the nodes a clean install asks first when the
public bootstrap names do not resolve. Real addresses exist only in the real
network, so this script takes them from a launcher that has been online: from
its `state/net/dht-contacts.json`, the contacts its network role saved.

It only reads and writes files; it never opens a socket.

    python -I tools/dht_snapshot.py                 # this user's launcher
    python -I tools/dht_snapshot.py a.json b.json   # contacts of several launchers
"""
import argparse
import ipaddress
import json
import os
from pathlib import Path
import sys

STORE = Path(__file__).resolve().parents[1]
SNAPSHOT = STORE / "launcher/crates/dodged-net/config/dht-snapshot.json"
# `MAX_SNAPSHOT_NODES` of `dodged-net/src/net_role/bootstrap.rs`.
MAX_NODES = 128

# What `is_global_unicast` of `dodged-sdk-proto` refuses for IPv4; IPv6 is
# 2000::/3 without the documentation prefix.
NOT_GLOBAL_V4 = [ipaddress.ip_network(net) for net in (
    "0.0.0.0/8", "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8", "169.254.0.0/16",
    "172.16.0.0/12", "192.0.0.0/24", "192.0.2.0/24", "192.168.0.0/16", "198.18.0.0/15",
    "198.51.100.0/24", "203.0.113.0/24", "224.0.0.0/4", "240.0.0.0/4",
)]
GLOBAL_V6 = ipaddress.ip_network("2000::/3")
DOCUMENTATION_V6 = ipaddress.ip_network("2001:db8::/32")


def default_contacts() -> Path:
    local = os.environ.get("LOCALAPPDATA") or str(Path.home() / "AppData/Local")
    return Path(local) / "DODGED/state/net/dht-contacts.json"


def node(entry) -> str | None:
    """The canonical "ip:port" of a usable entry: a global unicast address
    with a port; `None` for anything else."""
    if not isinstance(entry, str):
        return None
    host, colon, port = entry.rpartition(":")
    if not colon or not port.isascii() or not port.isdigit() or not 0 < int(port) <= 65535:
        return None
    bracketed = host.startswith("[") and host.endswith("]")
    try:
        ip = ipaddress.ip_address(host[1:-1] if bracketed else host)
    except ValueError:
        return None
    if ip.version == 4:
        if bracketed or any(ip in net for net in NOT_GLOBAL_V4):
            return None
        return f"{ip}:{int(port)}"
    if not bracketed or ip.scope_id or ip not in GLOBAL_V6 or ip in DOCUMENTATION_V6:
        return None
    return f"[{ip}]:{int(port)}"


def snapshot(files: list[Path]) -> list[str]:
    """The usable nodes of the contact files, each once, at most `MAX_NODES`."""
    nodes: list[str] = []
    for file in files:
        entries = json.loads(file.read_text(encoding="utf-8"))
        if not isinstance(entries, list):
            raise ValueError(f"{file}: not a list of contacts")
        for entry in entries:
            usable = node(entry)
            if usable is not None and usable not in nodes:
                nodes.append(usable)
    return nodes[:MAX_NODES]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("contacts", nargs="*", type=Path, help="dht-contacts.json of a launcher "
                        "that has been online (default: the launcher of this user)")
    parser.add_argument("--output", type=Path, default=SNAPSHOT, help="the snapshot file to write")
    args = parser.parse_args(argv)
    try:
        nodes = snapshot(args.contacts or [default_contacts()])
    except (OSError, ValueError) as error:
        print(f"contacts are not readable: {error}", file=sys.stderr)
        return 1
    if not nodes:
        # An empty result never replaces a filled snapshot.
        print("no usable contacts: run the launcher online first; nothing written", file=sys.stderr)
        return 1
    args.output.write_text(json.dumps(nodes, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(nodes)} nodes -> {args.output}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
