"""The testnet fixtures of the curator and of the launcher (their records come right after
those of contracts/scripts/e2e-testnet.mjs; the numbers — the table of docs/testnet-state.md) after a
redeploy of the family: the GameKeys in the fixture files, in the tests and in the
launcher's own record and the curator by default (`ownRecord` and `defaultCurator.record` of the
testnet support file `config/support-testnet.json`) are replaced by
those of the new deployment, and every hash that follows is computed again. The publishers, the
guardians and `until` in that file are not touched: set them by hand. The old keys are
read from the fixture files themselves, the new ones are the arguments
(`node publish.mjs keys` prints them). Run with a Python that has `blake3`; prints the two
manifest hashes for publish.mjs. The curator approves release 2 of the launcher record (a
fresh record published twice); when the record is at another release, name it last.

    python rekey.py <store/launcher> <A> <B> <curator> <launcher> [launcher release]
"""
import json
import re
import sys
from pathlib import Path

import blake3

root = Path(sys.argv[1])
NEW = dict(zip(["a", "b", "curator", "launcher"], sys.argv[2:6]))
assert len(NEW) == 4 and all(re.fullmatch(r"[0-9a-f]{64}", k) for k in NEW.values()), __doc__
assert len(set(NEW.values())) == 4, "four different records"

catalog = root / "src-tauri/src/catalog/testnet"
updater = root / "src-tauri/src/core/updater/testnet"
b3 = lambda data: blake3.blake3(data).hexdigest()
load = lambda path: json.loads(path.read_text(encoding="utf-8"))

RELEASE = int(sys.argv[6]) if len(sys.argv) > 6 else 2
picks = load(catalog / "list.json")["picks"]
OLD = {
    "a": picks[0]["game"],
    "b": picks[1]["game"],
    "curator": load(catalog / "manifest.json")["gameKey"],
    "launcher": load(updater / "manifest.json")["gameKey"],
}


def rewrite(path, pairs):
    text = path.read_bytes().decode("utf-8")   # bytes as they are: the hashes name these bytes
    for old, new in pairs:
        assert text.count(old) >= 1, (path.name, old)
        text = text.replace(old, new)
    path.write_bytes(text.encode("utf-8"))
    return text.encode("utf-8")


keys = [(OLD[k], NEW[k]) for k in OLD]

# The launcher release: its root names the new record.
old_launcher = b3((updater / "manifest.json").read_bytes())
launcher = b3(rewrite(updater / "manifest.json", [(OLD["launcher"], NEW["launcher"])]))

# The curator list: the new records, the new launcher root and its release; then its root.
approve = next(l for l in load(catalog / "list.json")["labels"] if l["target"] == OLD["launcher"])
release = (f'"release":{approve["release"]},', f'"release":{RELEASE},')
list_bytes = rewrite(catalog / "list.json", [k for k in keys if k[0] != OLD["curator"]] + [(old_launcher, launcher), release])
assert next(l for l in json.loads(list_bytes)["labels"] if l["target"] == NEW["launcher"])["release"] == RELEASE
named = lambda blake3_hex, size: f'"list":{{"blake3":"{blake3_hex}","size":{size}}}'
old_list = load(catalog / "manifest.json")["payload"]["list"]
new_list = named(b3(list_bytes), len(list_bytes))
curator = b3(rewrite(catalog / "manifest.json", [(OLD["curator"], NEW["curator"]), (named(old_list["blake3"], old_list["size"]), new_list)]))
manifest = load(catalog / "manifest.json")
assert manifest["payload"]["list"] == {"blake3": b3(list_bytes), "size": len(list_bytes)}

# The tests name the records; the support file names the build's own launcher record and the
# curator by default. Every replacement asserts count >= 1 via rewrite().
for rel, names in [
    ("src-tauri/src/core/updater/tests.rs", ["curator", "launcher"]),
    ("src-tauri/config/support-testnet.json", ["launcher"]),
]:
    rewrite(root / rel, [(OLD[name], NEW[name]) for name in names])

print(json.dumps({"curator": curator, "launcher": launcher, "old": OLD}))
