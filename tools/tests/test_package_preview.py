"""Packaging tests use only inert files in a disposable Store-local workspace."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1] / "package_preview.py"
spec = importlib.util.spec_from_file_location("package_preview", SOURCE)
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


class PackagingTests(unittest.TestCase):
    def setUp(self):
        self.work = package.STORE / ".work"
        self.temp = tempfile.TemporaryDirectory(prefix="package-preview-test-", dir=self.work)
        self.store = Path(self.temp.name)
        self.launcher = self.store / "launcher"
        self.assets = self.launcher / "assets"
        for name in ("assets/licenses", "src-tauri", "src"):
            (self.launcher / name).mkdir(parents=True)
        (self.store / ".work").mkdir()
        (self.store / "dist").mkdir()
        self.version = "1.2.3"
        self.write_json(self.launcher / "src-tauri/tauri.conf.json", {
            "bundle": {"active": False, "icon": ["icons/icon.ico"]},
        })
        (self.launcher / "src-tauri/Cargo.toml").write_text('[package]\nversion = "1.2.3"\n')
        (self.launcher / "src/main.tsx").write_text("export const current = 1;\n")
        (self.assets / "licenses/.gitattributes").write_text("source metadata, never shipped\n")
        self.release = self.launcher / "target/release-files"
        self.release.mkdir(parents=True)
        # These are inert bytes, never executed or installed.
        for name in package.build_launcher.FILES:
            (self.release / name).write_bytes(b"own inert fixture")
        self.stage = Path(tempfile.mkdtemp(prefix="package-preview-", dir=self.store / ".work"))

    def tearDown(self):
        package.contained(self.store, self.work)
        self.temp.cleanup()

    @staticmethod
    def write_json(path, data):
        path.write_text(json.dumps(data), encoding="utf-8")

    def stage_current(self):
        self.fingerprint = package.source_hash(self.store)
        package.make_stage(self.stage, self.store, self.release, self.version, self.fingerprint)

    def test_versions_fail_closed(self):
        self.assertEqual(package.version_and_inputs(self.store, None), "1.2.3")
        with self.assertRaisesRegex(ValueError, "is not the version of Cargo.toml"):
            package.version_and_inputs(self.store, "1.2.4")
        # Cargo.toml is the one place of the version.
        config = self.launcher / "src-tauri/tauri.conf.json"
        self.write_json(config, {"version": self.version, "bundle": {}})
        with self.assertRaisesRegex(ValueError, "must not name a version"):
            package.version_and_inputs(self.store, None)

    def test_the_config_may_not_make_an_installer(self):
        config = self.launcher / "src-tauri/tauri.conf.json"
        for key in ("targets", "resources", "windows"):
            self.write_json(config, {"bundle": {key: ["nsis"]}})
            with self.assertRaisesRegex(ValueError, "must not make an installer"):
                package.version_and_inputs(self.store, None)

    def test_one_version_is_shipped_from_one_set_of_sources(self):
        fingerprint = package.source_hash(self.store)
        package.same_version_same_sources(self.store, self.version, fingerprint)
        self.write_json(self.store / "dist/build.json", {"version": self.version, "sourceSha256": fingerprint})
        package.same_version_same_sources(self.store, self.version, fingerprint)
        package.same_version_same_sources(self.store, "1.2.4", "other")
        with self.assertRaisesRegex(ValueError, "raise the version in Cargo.toml"):
            package.same_version_same_sources(self.store, self.version, "other")

    def test_the_release_is_one_file_and_the_distribution_three(self):
        self.assertEqual(package.build_launcher.FILES, ("dodged.exe",))
        self.assertEqual(package.inventory(), {"dodged.exe", "build.json", "README.txt"})

    def test_godot_bootstrap_is_not_part_of_the_package(self):
        self.stage_current()
        names = {p.relative_to(self.stage).as_posix() for p in package.files(self.stage)}
        self.assertFalse(any("bootstrap" in name or "godot" in name.lower() for name in names))

    def test_exact_inventory_excludes_source_metadata_and_rejects_extra_file(self):
        self.stage_current()
        self.assertEqual({p.relative_to(self.stage).as_posix() for p in package.files(self.stage)}, package.inventory())
        (self.stage / "debug.log").write_text("own test log")
        with self.assertRaisesRegex(ValueError, "Unexpected package inventory"):
            package.check_package(self.stage, self.store, self.version, self.fingerprint)

    def test_source_change_invalidates_package_but_generated_outputs_do_not(self):
        self.stage_current()
        for name in ("dist/output.js", "src-tauri/gen/generated.json", "target/build.log",
                     "node_modules/own/index.js", "test-results/own.txt", ".scratch/own.txt"):
            path = self.launcher / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("own generated output")
        self.assertEqual(package.source_hash(self.store), self.fingerprint)
        (self.launcher / "src/main.tsx").write_text("export const current = 2;\n")
        with self.assertRaisesRegex(ValueError, "source fingerprint is stale"):
            package.check_package(self.stage, self.store, self.version, package.source_hash(self.store))

    def test_the_readme_says_how_to_start_and_how_to_remove(self):
        self.stage_current()
        text = (self.stage / "README.txt").read_text(encoding="utf-8")
        for part in ("Запуск = установка", "C:\\Program Files\\DODGED", "%LOCALAPPDATA%\\Programs\\DODGED",
                     "%LOCALAPPDATA%\\DODGED; ", "Завершить DODGED", "dodged.exe --uninstall",
                     "запуск при входе в Windows", "--portable", "сети TON"):
            self.assertIn(part, text)
        self.assertNotIn("testnet", text.lower())
        self.assertNotIn("development preview", text.lower())
        metadata = json.loads((self.stage / "build.json").read_text(encoding="utf-8"))
        self.assertEqual(metadata["channel"], "release")
        self.assertTrue(metadata["runtimeSandboxReady"])

    def test_success_replaces_the_previous_files_and_uses_current_inventory(self):
        self.stage_current()
        dist = self.store / "dist"
        (dist / "dodged.exe").write_bytes(b"previous exe")
        package.publish_stage(self.stage, self.store)
        self.assertEqual((dist / "dodged.exe").read_bytes(), b"own inert fixture")
        package.check_package(dist, self.store, self.version, self.fingerprint)
        package.remove_stage(self.stage, self.store / ".work")
        self.assertFalse(self.stage.exists())

    def test_a_distribution_of_the_earlier_layout_is_left_untouched(self):
        self.stage_current()
        dist = self.store / "dist"
        (dist / "DODGED").mkdir()
        (dist / "DODGED/dodged.exe").write_bytes(b"earlier")
        (dist / "DODGED-0.0.1-setup.exe").write_bytes(b"earlier installer")
        with self.assertRaisesRegex(ValueError, "Unexpected existing distribution entry"):
            package.publish_stage(self.stage, self.store)
        self.assertEqual((dist / "DODGED/dodged.exe").read_bytes(), b"earlier")
        self.assertEqual((dist / "DODGED-0.0.1-setup.exe").read_bytes(), b"earlier installer")

    def test_failed_publication_restores_every_previous_artifact(self):
        self.stage_current()
        dist = self.store / "dist"
        for name in ("dodged.exe", "build.json", "README.txt"):
            (dist / name).write_bytes(("previous " + name).encode())
        before = {p.relative_to(dist).as_posix(): p.read_bytes() for p in package.files(dist)}
        replace = os.replace
        failed = False

        def fail_once(source, destination):
            nonlocal failed
            if Path(source) == self.stage / "README.txt" and not failed:
                failed = True
                raise PermissionError("own simulated locked destination")
            return replace(source, destination)

        with patch.object(package.os, "replace", side_effect=fail_once):
            with self.assertRaises(PermissionError):
                package.publish_stage(self.stage, self.store)
        self.assertTrue(failed)
        self.assertEqual({p.relative_to(dist).as_posix(): p.read_bytes() for p in package.files(dist)}, before)

    def test_alternate_distribution_does_not_replace_the_running_version(self):
        self.stage_current()
        current = self.store / "dist/dodged.exe"
        current.write_bytes(b"current running release")
        destination = self.store / "dist-1.2.3"
        package.publish_stage(self.stage, self.store, destination)
        self.assertEqual(current.read_bytes(), b"current running release")
        self.assertEqual(list((self.store / "dist").iterdir()), [current])
        package.check_package(destination, self.store, self.version, self.fingerprint)
        metadata = json.loads((destination / "build.json").read_text())
        # The network is named in one place, the launcher's code: not here.
        self.assertNotIn("tonNetwork", metadata)
        self.assertNotIn("mainnetPaymentsEnabled", metadata)
        self.assertTrue(metadata["paymentsEnabled"])

    def test_fingerprint_covers_the_exported_list(self):
        """One list: what the export writes is what the packaging fingerprints."""
        (self.store / "spec").mkdir()
        (self.store / "spec/registry.json").write_text("{}")
        before = package.source_hash(self.store)
        listed = {path.as_posix() for path, _ in package.export_launcher_source.sources(self.store)}
        self.assertIn("spec/registry.json", listed)
        self.assertIn("launcher/src/main.tsx", listed)
        (self.store / "spec/registry.json").write_text('{"changed": true}')
        self.assertNotEqual(package.source_hash(self.store), before)

    def test_check_passes_over_what_git_and_the_launcher_keep_in_a_saved_folder(self):
        """A folder the launcher saved (`.dodged/`, entry points, its own .git) checks as the export."""
        source = package.export_launcher_source
        folder = self.store / "saved"
        for name in (*source.FILES, source.BUILD_MD, "launcher/Cargo.lock",
                     "launcher/package-lock.json", "spec/registry.json", "launcher/src/main.rs"):
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            (folder / name).write_bytes(b"inert\n")  # LF: a CRLF text is refused
        before = source.check(folder)
        for name in (".dodged/AGENTS.md", ".dodged/.gitignore", "CLAUDE.local.md",
                     "AGENTS.override.md", ".git/config", "launcher/.GIT/hooks/x", "GIT~1/x"):
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            (folder / name).write_text("not of the sources\n")
        self.assertEqual(source.check(folder), before)
        (folder / "launcher/CLAUDE.local.md").write_bytes(b"of the sources\n")
        self.assertNotEqual(source.check(folder), before)
        (folder / "notes.txt").write_text("not of the list\n")
        with self.assertRaisesRegex(ValueError, "не из списка"):
            source.check(folder)

    def test_cleanup_scope(self):
        with self.assertRaisesRegex(ValueError, "outside the managed output"):
            package.remove_stage(self.store / "dist", self.store / ".work")
        self.assertTrue((self.store / "dist").exists())


if __name__ == "__main__":
    unittest.main()
