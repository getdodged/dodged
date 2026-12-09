"""The snapshot script reads contact files it is given and opens no socket."""
import ast
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "dht_snapshot.py"
spec = importlib.util.spec_from_file_location("dht_snapshot", SOURCE)
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)

# Global addresses of well-known resolvers and of the documentation prefix
# 3fff::/20; nothing is sent to them.
KEPT = ["8.8.8.8:6881", "[2a00:1450::4]:6881", "9.9.9.9:1", "[3fff::1]:65535"]
DROPPED = [
    "192.168.1.1:6881", "10.0.0.1:6881", "172.16.0.1:6881", "127.0.0.1:6881", "100.64.0.1:6881",
    "169.254.1.1:6881", "192.0.2.1:6881", "198.51.100.1:6881", "203.0.113.1:6881",
    "198.18.0.1:6881", "192.0.0.1:6881", "224.0.0.1:6881", "240.0.0.1:6881", "0.0.0.0:6881",
    "255.255.255.255:6881", "[::1]:6881", "[fe80::1]:6881", "[fd00::1]:6881",
    "[2001:db8::1]:6881", "[::ffff:8.8.8.8]:6881", "2a00:1450::4:6881", "[8.8.4.4]:6881",
    "8.8.4.4:0", "8.8.4.4:65536", "8.8.4.4", "8.8.4.4:port", "router.example:6881",
    "udp://8.8.4.4:6881", "", 7, None, ["8.8.4.4:6881"], {"node": "8.8.4.4:6881"},
]


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="dht-snapshot-test-")
        self.root = Path(self.temp.name)
        self.addCleanup(self.temp.cleanup)

    def contacts(self, name, entries):
        file = self.root / name
        file.write_text(json.dumps(entries), encoding="utf-8")
        return file

    def run_tool(self, *files):
        output = self.root / "snapshot.json"
        code = tool.main([*map(str, files), "--output", str(output)])
        return code, output

    def test_only_global_addresses_are_kept_once_and_in_order(self):
        mixed = [KEPT[0], *DROPPED[:9], KEPT[1], KEPT[0], KEPT[2], *DROPPED[9:], KEPT[3]]
        code, output = self.run_tool(self.contacts("contacts.json", mixed))
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(output.read_text(encoding="utf-8")), KEPT)
        self.assertTrue(output.read_text(encoding="utf-8").endswith("]\n"))
        for entry in DROPPED:
            self.assertIsNone(tool.node(entry), entry)

    def test_several_launchers_fill_one_snapshot_up_to_the_limit(self):
        first = [f"8.8.{n // 250}.{n % 250 + 1}:6881" for n in range(100)]
        second = [f"9.9.{n // 250}.{n % 250 + 1}:6881" for n in range(100)]
        code, output = self.run_tool(
            self.contacts("a.json", first), self.contacts("b.json", [*first[:5], *second]))
        self.assertEqual(code, 0)
        nodes = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(len(nodes), tool.MAX_NODES)
        self.assertEqual(nodes, (first + second)[:tool.MAX_NODES])

    def test_nothing_usable_writes_nothing(self):
        output = self.root / "snapshot.json"
        output.write_text('["8.8.8.8:6881"]\n', encoding="utf-8")
        for files in (
            [self.contacts("private.json", DROPPED)],
            [self.contacts("empty.json", [])],
            [self.contacts("object.json", {"nodes": KEPT})],
            [self.root / "missing.json"],
        ):
            code, output = self.run_tool(*files)
            self.assertEqual(code, 1, files)
            self.assertEqual(output.read_text(encoding="utf-8"), '["8.8.8.8:6881"]\n')
        broken = self.root / "broken.json"
        broken.write_text("[", encoding="utf-8")
        self.assertEqual(self.run_tool(broken)[0], 1)

    def test_the_script_imports_nothing_that_opens_a_socket(self):
        tree = ast.parse(SOURCE.read_text(encoding="utf-8"))
        imported = set()
        for item in ast.walk(tree):
            if isinstance(item, ast.Import):
                imported.update(alias.name.split(".")[0] for alias in item.names)
            elif isinstance(item, ast.ImportFrom):
                imported.add((item.module or "").split(".")[0])
        self.assertEqual(imported, {"argparse", "ipaddress", "json", "os", "pathlib", "sys"})

    def test_the_default_output_is_the_file_the_launcher_embeds(self):
        self.assertTrue(tool.SNAPSHOT.is_file(), tool.SNAPSHOT)
        shipped = json.loads(tool.SNAPSHOT.read_text(encoding="utf-8"))
        self.assertEqual([tool.node(entry) for entry in shipped], shipped)


if __name__ == "__main__":
    unittest.main()
