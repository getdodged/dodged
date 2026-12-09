"""Tests for GitHub release bundle staging (`tools/stage_github_release.py`)."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parents[1]


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, TOOLS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


stage_github_release = load("stage_github_release")
build_launcher = load("build_launcher")


class StageGithubReleaseTests(unittest.TestCase):
    def setUp(self):
        work = TOOLS.parent / ".work"
        work.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="stage-github-test-", dir=work)
        self.store = Path(self.temp.name)
        for rel in (
            "launcher/src-tauri",
            "launcher/src",
            "contracts/src",
            "contracts/.deploy",
            "docs",
            "spec",
            "site",
            "tools/github",
            "launcher/target/release-files",
            "launcher/node_modules/pkg",
            ".archive/old",
            ".work/tmp",
            ".pytest_cache",
            "dist-0.1.0",
        ):
            (self.store / rel).mkdir(parents=True, exist_ok=True)

        (self.store / ".gitattributes").write_text("* text=auto eol=lf\n", encoding="utf-8")
        (self.store / "launcher/LICENSE-APACHE").write_text("Apache-2.0\n", encoding="utf-8")
        (self.store / "launcher/LICENSE-MIT").write_text("MIT\n", encoding="utf-8")
        (self.store / "launcher/src-tauri/Cargo.toml").write_text(
            '[package]\nname = "dodged"\nversion = "0.2.0"\n', encoding="utf-8"
        )
        (self.store / "launcher/src/main.tsx").write_text("export const v = 2;\n", encoding="utf-8")
        (self.store / "contracts/src/store.tolk").write_text("// tolk\n", encoding="utf-8")
        (self.store / "tools/github/release.yml").write_text("name: release\n", encoding="utf-8")
        (self.store / "docs/guide.md").write_text("# Guide\n", encoding="utf-8")
        (self.store / "site/index.php").write_text("<?php\n", encoding="utf-8")
        (self.store / "spec/families/dodged-open-1").mkdir(parents=True, exist_ok=True)
        (self.store / "spec/families/dodged-open-1/mainnet.json").write_text(
            json.dumps(
                {
                    "family": "dodged-open-1",
                    "networkId": -239,
                    "codesHash": "c" * 64,
                    "storeRoot": "0:" + "1" * 64,
                    "treasury": "0:" + "2" * 64,
                    "board": {"address": "0:" + "3" * 64, "code": {"hash": "b" * 64}},
                    "usdRate": {"address": "0:" + "4" * 64, "code": {"hash": "d" * 64}},
                    "vip": {"code": {"hash": "e" * 64}},
                    "codes": {
                        "StoreRoot": {"hash": "5" * 64},
                        "Treasury": {"hash": "6" * 64},
                        "GameSale": {"hash": "7" * 64},
                        "Receipt": {"hash": "8" * 64},
                    },
                    "sources": {"hash": "9" * 64},
                    "compiler": {"package": "@ton/tolk-js", "version": "1.5.0"},
                }
            ),
            encoding="utf-8",
        )
        (self.store / "launcher/src-tauri/config").mkdir(parents=True, exist_ok=True)
        (self.store / "launcher/src-tauri/config/support.json").write_text(
            json.dumps({"ownRecord": "f" * 64}), encoding="utf-8"
        )

        # Forbidden secrets & artifacts that must NEVER enter github-repo/.
        (self.store / "contracts/.deploy/mainnet.mnemonic").write_text("secret words\n", encoding="utf-8")
        (self.store / "launcher/node_modules/pkg/index.js").write_text("x\n", encoding="utf-8")
        (self.store / "docs/.env").write_text("SECRET=1\n", encoding="utf-8")
        (self.store / "docs/private.key").write_text("KEY\n", encoding="utf-8")
        (self.store / "docs/debug.log").write_text("log\n", encoding="utf-8")
        (self.store / ".archive/old/legacy.txt").write_text("old\n", encoding="utf-8")
        (self.store / "dist-0.1.0/dodged.exe").write_bytes(b"dist")
        (self.store / "AGENTS.md").write_text("internal\n", encoding="utf-8")

        self.output = self.store / "launcher/target/release-files"
        (self.output / "dodged.exe").write_bytes(b"inert release fixture")
        (self.output / "RELEASE-NOTES-v0.1.9.md").write_text("stale\n", encoding="utf-8")

    def tearDown(self):
        self.temp.cleanup()

    def test_stage_creates_complete_clean_bundle_and_excludes_secrets(self):
        result = stage_github_release.stage(self.store, self.output, source_sha256="a" * 64)
        self.assertEqual(result["version"], "0.2.0")

        # Stale release notes removed, current notes + build.json created.
        self.assertFalse((self.output / "RELEASE-NOTES-v0.1.9.md").exists())
        notes = (self.output / "RELEASE-NOTES-v0.2.0.md").read_text(encoding="utf-8")
        self.assertIn("DODGED v0.2.0", notes)
        self.assertIn("virustotal.com/gui/file/", notes)
        self.assertIn("hybrid-analysis.com/sample/", notes)
        self.assertNotIn("metadefender.com/results/hash/", notes)
        self.assertIn("opentip.kaspersky.com/", notes)
        self.assertIn("0:" + "1" * 64, notes)
        self.assertIn("f" * 64, notes)

        build = json.loads((self.output / "build.json").read_text(encoding="utf-8"))
        self.assertEqual(build["version"], "0.2.0")
        self.assertEqual(build["sourceSha256"], "a" * 64)
        self.assertEqual(build["executable"]["file"], "dodged.exe")

        repo = self.output / "github-repo"
        self.assertTrue((repo / "README.md").is_file())
        readme = (repo / "README.md").read_text(encoding="utf-8")
        self.assertIn("TON Mainnet Smart Contracts", readme)
        self.assertIn("0:" + "1" * 64, readme)
        self.assertIn("https://getdodged.com/", readme)
        self.assertIn("virustotal.com/gui/file/", readme)
        self.assertIn("hybrid-analysis.com/sample/", readme)
        self.assertNotIn("metadefender.com/results/hash/", readme)
        self.assertIn("opentip.kaspersky.com/", readme)
        self.assertTrue((repo / ".gitignore").is_file())
        self.assertTrue((repo / "LICENSE-APACHE").is_file())
        self.assertTrue((repo / "LICENSE-MIT").is_file())
        self.assertTrue((repo / "tools/github/release.yml").is_file())
        self.assertFalse((repo / ".github/workflows/release.yml").exists())
        self.assertFalse((repo / "contracts").exists())

        # Secrets, build outputs, and internal root files must be absent.
        for forbidden in (
            "contracts",
            "contracts/.deploy",
            "launcher/node_modules",
            "launcher/target",
            "docs/.env",
            "docs/private.key",
            "docs/debug.log",
            ".archive",
            "dist-0.1.0",
            "AGENTS.md",
        ):
            self.assertFalse((repo / forbidden).exists(), f"{forbidden} must not be copied")

    def test_verify_clean_repo_fails_closed_on_secret_or_unexpected_pe(self):
        stage_github_release.stage(self.store, self.output, source_sha256="b" * 64)
        repo = self.output / "github-repo"

        secret = repo / "docs/leaked.mnemonic"
        secret.write_text("bad", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Forbidden file"):
            stage_github_release.verify_clean_repo(repo)
        secret.unlink()

        # Minimal MZ + PE\0\0 header at offset 64.
        pe = repo / "docs/rogue.exe"
        pe.write_bytes(b"MZ" + b"\x00" * 58 + (64).to_bytes(4, "little") + b"PE\x00\x00")
        with self.assertRaisesRegex(ValueError, "Unexpected PE executable"):
            stage_github_release.verify_clean_repo(repo)
        pe.unlink()

        # Passes again once cleaned.
        stage_github_release.verify_clean_repo(repo)

    def test_build_launcher_clear_accepts_managed_release_files_and_rejects_foreign(self):
        stage_github_release.stage(self.store, self.output, source_sha256="c" * 64)
        # Foreign file must still stop clear().
        stranger = self.output / "stranger.txt"
        stranger.write_text("nope", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "постороннее"):
            build_launcher.clear(self.output, {build_launcher.BINARY})
        stranger.unlink()

        # Managed entries (dodged.exe, build.json, github-repo, RELEASE-NOTES-v*.md) clear cleanly.
        build_launcher.clear(self.output, {build_launcher.BINARY})
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
