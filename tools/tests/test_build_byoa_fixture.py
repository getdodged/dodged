"""Authoring acceptance uses our CLI and inert publisher bytes; no game/Steam/TON."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[1] / "build_byoa_fixture.py"
spec = importlib.util.spec_from_file_location("build_byoa_fixture", SOURCE)
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


class ByoaAuthoringTests(unittest.TestCase):
    def setUp(self):
        package.OUTPUT_ROOT.mkdir(parents=True, exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="byoa-authoring-test-", dir=package.OUTPUT_ROOT)
        self.root = Path(self.temp.name)
        self.fixture = self.root / "own-inert-fixture.exe"
        self.fixture.write_bytes(b"MZ own inert publisher fixture; never executed\n")

    def tearDown(self):
        self.temp.cleanup()

    def require_cli(self):
        if not package.DEFAULT_CLI.is_file():
            self.skipTest("Build dodged_net_peer first; this test does not invoke Cargo")

    def test_package_contains_only_publisher_objects_and_projects_notice(self):
        self.require_cli()
        output = self.root / "package"
        receipt = package.build(package.DEFAULT_CLI, self.fixture, output)
        packs = output / "network-state" / "packs"
        blobs = [path.read_bytes() for path in packs.glob("*.pack")]
        self.assertEqual(len(blobs), 5)  # one deduplicated EXE, declaration, content, manifest, catalog
        self.assertIn(self.fixture.read_bytes(), blobs)
        self.assertNotIn(package.ORIGINAL, blobs)
        self.assertNotIn(package.PREPARED_NOTE, blobs)
        self.assertNotIn(package.UNLISTED, blobs)
        self.assertEqual((output / "source/asset.bin").read_bytes(), package.ORIGINAL)
        self.assertEqual((output / "source/neighbor.bin").read_bytes(), package.UNLISTED)
        manifest = json.loads((output / "manifest.json").read_text(encoding="utf-8"))
        self.assertEqual((packs / f'{receipt["manifestHash"]}.pack').read_bytes(),
                         (output / "manifest.json").read_bytes())
        notice = json.loads((output / "catalog-games.json").read_text(encoding="utf-8"))[0]["assetNotice"]
        self.assertEqual(notice, receipt["assetNotice"])
        self.assertEqual(notice["sources"][0]["product"]["appId"], 4294967295)
        self.assertEqual(manifest["payload"]["prepare"]["abi"], 1)
        self.assertEqual(manifest["format"], 3)
        content = json.loads((output / "content.json").read_text(encoding="utf-8"))
        self.assertNotIn("unlisted-private.txt", [file["path"] for file in content["files"]])

    def test_inventory_rejects_traversal_and_aliases_without_creating_a_store(self):
        self.require_cli()
        paths = self.root / "paths.json"
        env = {**os.environ, "DODGED_NET_STATE": str(self.root / "must-not-exist")}
        for files in [["../escape"], ["own-inert-fixture.exe", "OWN-INERT-FIXTURE.EXE"], ["folder", "folder/file"]]:
            paths.write_text(json.dumps(files), encoding="utf-8")
            result = subprocess.run([str(package.DEFAULT_CLI), "inventory-files", str(self.root), str(paths)],
                                    env=env, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((self.root / "must-not-exist").exists())
        invalid_command = subprocess.run([str(package.DEFAULT_CLI), "inventory-files"], env=env, capture_output=True)
        self.assertNotEqual(invalid_command.returncode, 0)
        self.assertFalse((self.root / "must-not-exist").exists())
        self.assertEqual(self.fixture.read_bytes(), b"MZ own inert publisher fixture; never executed\n")

    def test_output_scope_and_existing_data_are_preserved(self):
        with self.assertRaisesRegex(ValueError, "inside"):
            package.checked_output(package.STORE / "unauthorized-fixture-output")
        with self.assertRaisesRegex(ValueError, "already exists"):
            package.build(package.DEFAULT_CLI, self.fixture, self.root)
        self.assertTrue(self.fixture.is_file())


if __name__ == "__main__":
    unittest.main()
