"""Loading the dependencies of another's version: its settings are not used.

The cargo check runs the pinned cargo (store/.toolchain, or cargo of PATH) on
an own crate without dependencies, in a disposable folder under store/.work:
no network, no code but our own wrapper.
"""
import contextlib
import importlib.util
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parents[1]


def load(name: str):
    spec = importlib.util.spec_from_file_location(name, TOOLS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


build_launcher = load("build_launcher")
export_launcher_source = load("export_launcher_source")
launcher_toolchain = build_launcher.launcher_toolchain


def cargo_folder() -> Path | None:
    listed = launcher_toolchain.read_list()
    pinned = launcher_toolchain.folder(TOOLS.parent / ".toolchain", "rust", listed["parts"]["rust"]) / "bin"
    if (pinned / "cargo.exe").is_file():
        return pinned
    found = shutil.which("cargo")
    return Path(found).parent if found else None


class TempFolder(unittest.TestCase):
    def setUp(self):
        work = TOOLS.parent / ".work"
        work.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="build-launcher-test-", dir=work)
        self.folder = Path(self.temp.name)

    def tearDown(self):
        self.temp.cleanup()


@unittest.skipUnless(sys.platform == "win32" and cargo_folder(), "Windows and cargo are needed")
class FetchTests(TempFolder):
    def test_a_cargo_config_of_the_tree_is_not_run(self):
        launcher = self.folder / "launcher"
        (launcher / "src").mkdir(parents=True)
        (launcher / "src/lib.rs").write_text("", encoding="utf-8")
        (launcher / "Cargo.toml").write_text(
            '[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n', encoding="utf-8")
        (launcher / "Cargo.lock").write_text(
            'version = 4\n\n[[package]]\nname = "probe"\nversion = "0.1.0"\n', encoding="utf-8")
        wrapper, marker = self.folder / "wrap.cmd", self.folder / "marker"
        wrapper.write_text('@echo off\r\necho ran> "%~dp0marker"\r\n%*\r\n', encoding="ascii")
        (launcher / ".cargo").mkdir()
        (launcher / ".cargo/config.toml").write_text(
            f"[build]\nrustc-wrapper = {json.dumps(wrapper.as_posix())}\n", encoding="utf-8")
        cargo = cargo_folder()
        bins = {"rust": cargo, "llvm-mingw": cargo, "node": cargo}
        env = build_launcher.environment(self.folder / "toolchain", bins)

        # The probe works: cargo started in the tree runs the wrapper.
        subprocess.run([cargo / "cargo.exe", "fetch", "--locked", "--target", launcher_toolchain.TARGET],
                       cwd=launcher, env=env, check=True, capture_output=True)
        self.assertTrue(marker.exists(), "cargo of this toolchain does not run rustc-wrapper on fetch")
        marker.unlink()

        with patch.object(build_launcher, "npm", lambda bins: [sys.executable, "-c", "pass"]):
            build_launcher.fetch(bins, env, launcher)
        self.assertFalse(marker.exists())


class AncestorConfigTests(TempFolder):
    """cargo reads .cargo/config.toml of every folder above its own: a config
    of the user profile (~/.cargo) would enter the build. Nothing is run here."""

    def test_a_cargo_config_above_the_folder_is_refused(self):
        if build_launcher.foreign_cargo_config(self.folder):
            self.skipTest("над папкой тестов уже лежит настройка cargo")
        (self.folder / ".cargo").mkdir()
        (self.folder / ".cargo/config.toml").write_text('[build]\nrustflags = ["-Cdebuginfo=2"]\n', encoding="utf-8")
        empty = self.folder / "temp" / "fetch"
        empty.mkdir(parents=True)
        bins = {"rust": self.folder, "llvm-mingw": self.folder, "node": self.folder}
        with patch.object(build_launcher.subprocess, "run") as ran, \
                patch.object(build_launcher.tempfile, "TemporaryDirectory", lambda: contextlib.nullcontext(str(empty))):
            with self.assertRaisesRegex(ValueError, "настройка cargo"):
                build_launcher.fetch(bins, {}, self.folder / "launcher")
            self.assertFalse(ran.called)
            # The .cargo of the folder itself is that of the tree being built.
            build_launcher.run(["cargo"], {}, self.folder)
            self.assertTrue(ran.called)


class ListTests(TempFolder):
    def test_another_host_or_target_is_refused(self):
        listed = json.loads(launcher_toolchain.LIST.read_text(encoding="utf-8"))
        path = self.folder / "launcher-toolchain.json"
        for field in ("host", "target"):
            path.write_text(json.dumps(dict(listed, **{field: "x86_64-pc-windows-msvc"})), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "хост и цель"):
                launcher_toolchain.read_list(path)
        path.write_text(json.dumps(listed), encoding="utf-8")
        self.assertEqual(launcher_toolchain.read_list(path)["target"], launcher_toolchain.TARGET)


class ExportTests(TempFolder):
    def test_an_npmrc_in_the_sources_is_refused(self):
        (self.folder / "launcher").mkdir()
        (self.folder / "launcher/.npmrc").write_text("node-options=--require ./x.js\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "настройки npm"):
            export_launcher_source.check(self.folder)

    def test_a_text_in_crlf_is_refused(self):
        """The mirror stores texts in LF (.gitattributes): a CRLF text would give another tree hash."""
        def reason(name: str, data: bytes):
            file = self.folder / name
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(data)
            return export_launcher_source.refused(PurePosixPath(name), file)
        self.assertRegex(reason("launcher/src/a.css", b"a {}\r\nb {}\r\n") or "", "CRLF")
        self.assertIsNone(reason("launcher/src/b.css", b"a {}\nb {}\n"))
        self.assertIsNone(reason("launcher/run.cmd", b"@echo off\r\n"))
        self.assertRegex(reason("launcher/lf.cmd", b"@echo off\nexit\n") or "", "LF")
        self.assertIsNone(reason("launcher/icon.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"))

    def test_the_setup_of_webview2_is_exported_and_no_other_pe(self):
        """dodged.exe embeds the setup of Microsoft: a version without it would rebuild to other bytes."""
        name = "launcher/src-tauri/assets/MicrosoftEdgeWebview2Setup.exe"
        found = dict(export_launcher_source.sources(export_launcher_source.ROOT))
        self.assertIn(PurePosixPath(name), found)
        self.assertIsNone(export_launcher_source.refused(PurePosixPath(name), found[PurePosixPath(name)]))
        other = self.folder / "launcher/src-tauri/assets/other.exe"
        other.parent.mkdir(parents=True)
        other.write_bytes(b"MZ another executable")
        self.assertRegex(export_launcher_source.refused(PurePosixPath("launcher/src-tauri/assets/other.exe"), other)
                         or "", "PE")

    def test_a_replaced_setup_of_webview2_is_refused(self):
        """KNOWN_PE pins each executable by its SHA-256: another file at the path of the setup is refused."""
        name = "launcher/src-tauri/assets/MicrosoftEdgeWebview2Setup.exe"
        replaced = self.folder / name
        replaced.parent.mkdir(parents=True)
        replaced.write_bytes(b"MZ" + bytes(1024))
        self.assertRegex(export_launcher_source.refused(PurePosixPath(name), replaced) or "", "SHA-256")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            export_launcher_source.check(self.folder)

    def test_the_export_and_the_build_pin_one_setup(self):
        """The SHA-256 of KNOWN_PE is the one launcher/src-tauri/build.rs stops the build with."""
        build = (build_launcher.LAUNCHER / "src-tauri" / "build.rs").read_text(encoding="utf-8")
        pinned = build.split("WEBVIEW_SETUP_SHA256: &str =", 1)[1].split('"')[1]
        self.assertEqual(export_launcher_source.KNOWN_PE["launcher/src-tauri/assets/MicrosoftEdgeWebview2Setup.exe"],
                         pinned)

    def test_the_sources_of_this_tree_are_in_lf(self):
        crlf = [str(path) for path, file in export_launcher_source.sources(export_launcher_source.ROOT)
                if (export_launcher_source.refused(path, file) or "").startswith("концы строк")]
        self.assertEqual(crlf, [])


class DependentLoadFlagsTests(unittest.TestCase):
    """B-04: the build stops on an EXE without DependentLoadFlags 0x800; the
    check is tried on two tiny EXEs linked by the pinned llvm-mingw."""

    FLAG = f"link-arg=-Wl,--dependent-load-flag={build_launcher.SYSTEM32_ONLY:#x}"

    def test_the_release_target_links_with_the_flag(self):
        config = tomllib.loads((build_launcher.LAUNCHER / ".cargo" / "config.toml").read_text(encoding="utf-8"))
        self.assertIn(self.FLAG, config["target"][launcher_toolchain.TARGET]["rustflags"])

    def test_the_check_reads_the_flag_of_a_linked_exe(self):
        part = launcher_toolchain.read_list()["parts"]["llvm-mingw"]
        llvm = launcher_toolchain.folder(TOOLS.parent / ".toolchain", "llvm-mingw", part) / part["bin"]
        if not (llvm / "llvm-readobj.exe").is_file():
            self.skipTest("нет закреплённого llvm-mingw в .toolchain (python -I tools/launcher_toolchain.py)")
        with tempfile.TemporaryDirectory(prefix="load-flags-") as folder:
            folder = Path(folder)
            (folder / "main.c").write_text("int main(void) { return 0; }\n", encoding="ascii")
            system32 = Path(os.environ.get("SystemRoot", "C:/Windows")) / "System32"
            env = dict(os.environ, PATH=f"{llvm}{os.pathsep}{system32}")
            for name, extra in (("with.exe", [self.FLAG.removeprefix("link-arg=")]), ("without.exe", [])):
                subprocess.run([str(llvm / "x86_64-w64-mingw32-clang.exe"), "main.c", "-o", name, *extra],
                               cwd=folder, env=env, check=True, capture_output=True)
            self.assertEqual(build_launcher.dependent_load_flags(llvm, folder / "with.exe"), build_launcher.SYSTEM32_ONLY)
            self.assertEqual(build_launcher.dependent_load_flags(llvm, folder / "without.exe"), 0)


class TestnetTests(TempFolder):
    """The release is mainnet: sources that turn on the feature testnet by
    themselves are refused before anything is built."""

    IPC = '[package]\nname = "dodged-ipc"\n'

    def workspace(self, app: str, ipc: str = IPC) -> Path:
        launcher = self.folder / "launcher"
        shutil.rmtree(launcher, ignore_errors=True)
        for member, text in (("crates/dodged-ipc", ipc), ("src-tauri", app)):
            (launcher / member).mkdir(parents=True)
            (launcher / member / "Cargo.toml").write_text(text, encoding="utf-8")
        (launcher / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/dodged-ipc", "src-tauri"]\n', encoding="utf-8")
        return launcher

    def test_the_sources_of_this_tree_are_mainnet(self):
        self.assertEqual(build_launcher.testnet_features(), [])

    def test_a_feature_only_named_is_not_turned_on(self):
        app = '[features]\ntestnet = ["dodged-ipc/testnet"]\n[dependencies]\ndodged-ipc = { path = "x" }\n'
        self.assertEqual(build_launcher.testnet_features(self.workspace(app)), [])

    def test_testnet_turned_on_by_default_or_by_a_dependency_is_found(self):
        cases = [
            ('[features]\ndefault = ["testnet"]\ntestnet = []\n', "src-tauri: default → testnet"),
            ('[features]\ndefault = ["dev"]\ndev = ["dodged-ipc/testnet"]\n', "src-tauri: default → dodged-ipc/testnet"),
            ('[dependencies]\ndodged-ipc = { path = "x", features = ["testnet"] }\n', "src-tauri: dodged-ipc with testnet"),
            ("[target.'cfg(windows)'.dependencies]\ndodged-ipc = { path = \"x\", features = [\"testnet\"] }\n",
             "src-tauri: dodged-ipc with testnet"),
        ]
        for app, found in cases:
            with self.subTest(app=app):
                self.assertEqual(build_launcher.testnet_features(self.workspace(app)), [found])
        ipc = self.IPC + '[features]\ndefault = ["testnet"]\ntestnet = []\n'
        self.assertEqual(build_launcher.testnet_features(self.workspace("", ipc)),
                         ["crates/dodged-ipc: default → testnet"])

    def test_testnet_turned_on_by_the_cargo_config_or_a_build_script_is_found(self):
        launcher = self.workspace("")
        (launcher / ".cargo").mkdir()
        (launcher / ".cargo/config.toml").write_text(
            '[build]\nrustflags = ["--cfg", "feature=\\"testnet\\""]\n', encoding="utf-8")
        self.assertEqual(build_launcher.testnet_features(launcher), [".cargo/config.toml: testnet"])
        (launcher / ".cargo/config.toml").unlink()
        (launcher / "src-tauri/build.rs").write_text(
            'fn main() { println!("cargo:rustc-cfg=feature=\\"testnet\\""); }\n', encoding="utf-8")
        self.assertEqual(build_launcher.testnet_features(launcher), ["src-tauri: build.rs → testnet"])
        app = '[package]\nname = "dodged"\nbuild = "make.rs"\n'
        launcher = self.workspace(app)
        (launcher / "src-tauri/make.rs").write_text('fn main() { /* testnet */ }\n', encoding="utf-8")
        self.assertEqual(build_launcher.testnet_features(launcher), ["src-tauri: make.rs → testnet"])

    def test_the_build_refuses_before_it_touches_anything(self):
        touched = AssertionError("the build went on")
        with patch.object(build_launcher, "testnet_features", return_value=["src-tauri: default → testnet"]), \
                patch.object(build_launcher, "clear", side_effect=touched), \
                patch.object(build_launcher, "run", side_effect=touched):
            with self.assertRaisesRegex(ValueError, "только для mainnet.*default → testnet"):
                build_launcher.build({}, {"CARGO_HOME": str(self.folder)}, self.folder / "out", None)


class SupportTests(TempFolder):
    """The support file of a release names ownRecord and developer.{publisher,
    guardian}; a missing field is refused before anything is built unless
    rebuilding."""

    def file(self, own="11" * 32, developer=None) -> Path:
        path = self.folder / "support.json"
        path.write_text(json.dumps({"ownRecord": own, "developer": developer}), encoding="utf-8")
        return path

    def test_valid_support_passes_and_missing_fields_are_refused(self):
        key = "0:" + "33" * 32
        self.assertEqual(build_launcher.support_problems(self.file(developer={"publisher": key, "guardian": key})), [])
        self.assertRegex(" ".join(build_launcher.support_problems(self.file(own=None, developer={"publisher": key, "guardian": key}))), "ownRecord")
        self.assertRegex(" ".join(build_launcher.support_problems(self.file(developer=None))), "developer")
        self.assertRegex(" ".join(build_launcher.support_problems(self.file(developer={"publisher": key}))), "guardian")

    def test_the_support_files_of_this_tree_are_valid(self):
        self.assertEqual(build_launcher.SUPPORT, TOOLS.parent / "launcher" / "src-tauri" / "config" / "support.json")
        self.assertEqual(build_launcher.support_problems(build_launcher.SUPPORT), [])
        testnet = build_launcher.SUPPORT.with_name("support-testnet.json")
        self.assertEqual(build_launcher.support_problems(testnet), [])

    def test_the_build_refuses_an_incomplete_support_unless_it_rebuilds(self):
        touched = AssertionError("the build went on")
        incomplete = self.file(developer=None)
        with patch.object(build_launcher, "testnet_features", return_value=[]), \
                patch.object(build_launcher, "SUPPORT", incomplete), \
                patch.object(build_launcher, "clear", side_effect=touched), \
                patch.object(build_launcher, "run", side_effect=touched):
            with patch.dict(os.environ, {"DODGED_REBUILD": ""}):
                with self.assertRaisesRegex(ValueError, "developer"):
                    build_launcher.build({}, {"CARGO_HOME": str(self.folder)}, self.folder / "out", None)
            with patch.dict(os.environ, {"DODGED_REBUILD": "1"}):
                with self.assertRaisesRegex(AssertionError, "the build went on"):
                    build_launcher.build({}, {"CARGO_HOME": str(self.folder)}, self.folder / "out", None)


if __name__ == "__main__":
    unittest.main()
