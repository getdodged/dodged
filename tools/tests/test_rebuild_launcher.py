"""The checks a reviewer's rebuild relies on: the verdict, the checks of the
EXE by the reviewer's own copy, the wallet guard, the export list and its one
fingerprint, the toolchain list and unpacking. No network, no build.
"""
import importlib.util
import json
from pathlib import Path, PurePosixPath
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

TOOLS = Path(__file__).resolve().parents[1]


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, TOOLS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


rebuild = load("rebuild_launcher")
build_launcher = rebuild.build_launcher
export = rebuild.export_launcher_source
toolchain = rebuild.launcher_toolchain
package_preview = load("package_preview")


class Folder(unittest.TestCase):
    def setUp(self):
        work = TOOLS.parent / ".work"
        work.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="rebuild-test-", dir=work)
        self.folder = Path(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()

    def write(self, name: str, data: bytes = b"x") -> Path:
        path = self.folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path


class VerdictTests(Folder):
    def test_a_signed_exe_matches_by_authenticode(self):
        exe = Path(sys.executable).read_bytes()
        optional = struct.unpack_from("<I", exe, 0x3C)[0] + 24
        entry = optional + (112 if struct.unpack_from("<H", exe, optional)[0] == 0x20B else 96) + 32
        address, size = struct.unpack_from("<II", exe, entry)
        if not size:
            self.skipTest("this Python's EXE is not signed")
        unsigned = bytearray(exe[:address])
        struct.pack_into("<II", unsigned, entry, 0, 0)
        built = {"dodged.exe": build_launcher.launcher_digest.digests(self.write("built/dodged.exe", bytes(unsigned)))}
        release = {"dodged.exe": build_launcher.launcher_digest.digests(self.write("release/dodged.exe", exe))}
        same, different = rebuild.compare(built, release)
        self.assertEqual((len(same), different), (1, []))
        self.assertIn("Authenticode", same[0])
        # Bytes appended and named as a signature are not one.
        tail = bytearray(unsigned + b"\xef" * 17000)
        struct.pack_into("<II", tail, entry, len(unsigned), 17000)
        release = {"dodged.exe": build_launcher.launcher_digest.digests(self.write("tail/dodged.exe", bytes(tail)))}
        self.assertEqual(len(rebuild.compare(built, release)[1]), 1)

    def test_a_github_release_folder_is_compared_by_its_exe(self):
        self.write("release/dodged.exe", b"MZ exe")
        self.write("release/DIGESTS.txt", b"digests")
        expected, aside = rebuild.release_files(self.folder / "release")
        self.assertEqual((list(expected), aside), (["dodged.exe"], ["DIGESTS.txt"]))
        built = rebuild.digests_of(self.folder / "release")
        del built["DIGESTS.txt"]
        self.assertEqual(rebuild.compare(built, expected)[1], [])

    def test_content_json_compares_every_file_it_lists(self):
        record = build_launcher.launcher_digest.digests(self.write("dodged.exe", b"MZ exe"))
        content = {"files": [{"path": "dodged.exe", "size": record["bytes"], "blake3": record["blake3"]},
                             {"path": "evil.dll", "size": 1, "blake3": "00" * 32}]}
        expected, aside = rebuild.release_files(self.write("content.json", json.dumps(content).encode()))
        self.assertEqual(aside, [])
        same, different = rebuild.compare({"dodged.exe": record}, expected)
        self.assertEqual((len(same), len(different)), (1, 1))
        self.assertIn("evil.dll", different[0])


class ReleaseProblemsTests(Folder):
    def test_a_build_path_and_a_missing_flag_are_found(self):
        root, cargo_home = self.folder / "src", self.folder / "toolchain" / "cargo-home"
        exe = self.write("dodged.exe", b"MZ ... " + root.as_posix().encode() + b" ...")
        with patch.object(build_launcher, "dependent_load_flags", return_value=0):
            problems = build_launcher.release_problems(Path("llvm"), exe, root, cargo_home)
        self.assertEqual(len(problems), 2)
        self.write("clean.exe", b"MZ clean")
        with patch.object(build_launcher, "dependent_load_flags", return_value=build_launcher.SYSTEM32_ONLY):
            self.assertEqual(build_launcher.release_problems(Path("llvm"), self.folder / "clean.exe", root, cargo_home), [])

    def test_the_sources_are_remapped_to_the_one_name(self):
        env = {"CARGO_HOME": str(self.folder / "cargo-home")}
        text = build_launcher.remap(env, self.folder).read_text(encoding="utf-8")
        self.assertIn("=/dodged", text)
        self.assertNotIn("=/gp", text)


class WalletTests(Folder):
    def test_a_wallet_of_either_data_folder_stops_the_rebuild(self):
        self.assertIsNone(rebuild.wallet_store(str(self.folder)))
        self.write("DODGED/wallet/vault.json")
        self.assertEqual(rebuild.wallet_store(str(self.folder)), self.folder / "DODGED" / "wallet")

    def test_a_wallet_of_the_testnet_build_stops_the_rebuild_too(self):
        self.write("DODGED-testnet/wallet/vault.json")
        self.assertEqual(rebuild.wallet_store(str(self.folder)), self.folder / "DODGED-testnet" / "wallet")

    def test_deployment_keys_in_the_tree_stop_the_rebuild(self):
        self.assertIsNone(rebuild.deploy_keys(self.folder))
        self.write("contracts/.deploy/x")
        self.assertEqual(rebuild.deploy_keys(self.folder), self.folder / "contracts" / ".deploy")


class ExportTests(Folder):
    def test_the_line_endings_go_with_the_sources(self):
        self.assertIn((PurePosixPath(".gitattributes"), TOOLS.parent / ".gitattributes"), export.sources(TOOLS.parent))
        self.assertIn("eol=lf", (TOOLS.parent / ".gitattributes").read_text(encoding="utf-8"))

    def test_one_fingerprint_of_an_export_and_of_a_distribution(self):
        for name in (*export.FILES, "launcher/Cargo.lock", "launcher/package-lock.json", "spec/registry.json",
                     "launcher/src/main.ts"):
            self.write(name, name.encode())
        self.write(export.BUILD_MD, b"instruction")
        count, _, tree = export.check(self.folder)
        self.assertEqual(count, len(export.FILES) + 5)
        self.assertEqual(tree, package_preview.source_hash(self.folder))

    def test_an_export_without_gitattributes_is_checked(self):
        for name in (*export.FILES, "launcher/Cargo.lock", "launcher/package-lock.json", "spec/registry.json"):
            if name != ".gitattributes":
                self.write(name, name.encode())
        self.write(export.BUILD_MD, b"instruction")
        count, _, _ = export.check(self.folder)
        self.assertEqual(count, len(export.FILES) + 3)
        (self.folder / "tools/build_launcher.py").unlink()
        with self.assertRaisesRegex(ValueError, "нет tools/build_launcher.py"):
            export.check(self.folder)

    def test_the_build_copy_holds_only_what_was_checked(self):
        for name in ("launcher/src/main.ts", ".git/config", "launcher/.dodged/state", "GIT~1/x", "CLAUDE.local.md"):
            self.write("sources/" + name)
        rebuild.copy_checked(self.folder / "sources", self.folder / "copy")
        copied = {path.relative_to(self.folder / "copy").as_posix()
                  for path in (self.folder / "copy").rglob("*") if path.is_file()}
        self.assertEqual(copied, {"launcher/src/main.ts"})

    def test_a_mirror_clone_is_checked_without_github(self):
        self.write("launcher/src/main.ts")
        self.write(".github/workflows/release.yml")
        with self.assertRaisesRegex(ValueError, "не из списка"):
            export.check(self.folder)


class ToolchainTests(Folder):
    def test_an_archive_from_another_site_is_refused(self):
        listed = json.loads(toolchain.LIST.read_text(encoding="utf-8"))
        listed["parts"]["node"]["archives"][0]["url"] = "https://example.org/node.zip"
        path = self.write("list.json", json.dumps(listed).encode())
        with self.assertRaisesRegex(ValueError, "официального адреса"):
            toolchain.read_list(path)

    def test_unpack_keeps_inside_its_folder(self):
        for name in ("top/../../escape.txt", "top/C:/escape.txt"):
            archive = self.folder / "a.zip"
            with zipfile.ZipFile(archive, "w") as packed:
                packed.writestr(name, b"x")
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "недопустимый путь"):
                toolchain.unpack(archive, 1, self.folder / "out")
        self.assertFalse((self.folder / "escape.txt").exists())


if __name__ == "__main__":
    unittest.main()
