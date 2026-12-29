"""Exercise the desktop notice generator without a Rust toolchain or network."""
from __future__ import annotations

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import desktop_notices as notices


class DesktopNotices(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.root = self.base / "Paperwing 工作区"
        self.packages = []
        self.tree = []
        self.add("paperwing", self.root)
        (self.root / "LICENSE").write_text("first party")
        (self.root / "THIRD-PARTY-NOTICES.txt").write_text("Windows only")
        self.lib = self.base / "registry" / "library-1.0.0"
        self.add("library", self.lib, registry=True)
        self.commands = []
        self.enterContext(mock.patch.object(notices.subprocess, "run", side_effect=self.cargo))

    def add(self, name, directory, version="1.0.0", *, registry=False, selected=True):
        directory.mkdir(parents=True)
        manifest = directory / "Cargo.toml"
        manifest.touch()
        item = {
            "name": name, "version": version, "manifest_path": str(manifest),
            "id": f"path+file://{directory}#{name}@{version}",
            "source": "registry+https://github.com/rust-lang/crates.io-index" if registry else None,
            "license": "MIT OR Apache-2.0", "license_file": None,
            "repository": "https://user:never-print-this@example.invalid/project",
        }
        self.packages.append(item)
        if selected:
            self.tree.append(f"{name} v{version}" + ("" if registry else f" ({directory})"))
        return item

    def cargo(self, args, **kwargs):
        self.commands.append(args)
        self.assertEqual(kwargs["cwd"], self.root)
        self.assertTrue(kwargs["check"])
        self.assertEqual(args[0], "cargo")
        self.assertIn("--locked", args)
        self.assertIn("--offline", args)
        self.assertIn(args[1], {"tree", "metadata"})
        if args[1] == "tree":
            self.assertEqual(args[args.index("--edges") + 1], "normal")
            self.assertEqual(args[args.index("--prefix") + 1], "none")
            output = "\n".join(self.tree)
        else:
            output = json.dumps({"packages": self.packages, "resolve": {"root": self.packages[0]["id"]}})
        return subprocess.CompletedProcess(args, 0, output)

    def generate(self, platform="linux", arch="x86_64"):
        return notices.generate(self.root, platform, arch).decode("utf-8")

    def test_locked_graph_and_deterministic_text(self):
        (self.lib / "LICENSE-MIT").write_bytes(b"shared text\r\nsecond line\r\n")
        (self.lib / "NOTICE.txt").write_text("Crédit", encoding="utf-8")
        other = self.base / "registry" / "library-2"
        self.add("library", other, "2.0.0+rev.1", registry=True)
        (other / "COPYING").write_bytes(b"shared text\nsecond line\n")
        self.tree[-1] += " (proc-macro)"
        self.tree.append("library v1.0.0 (*)")
        self.add("test-only", self.base / "test-only", registry=True, selected=False)
        (self.base / "test-only" / "LICENSE").write_text("dev content")
        for name in ("README", ".env", "NOTICE.key", "LICENSE-secret.pem", "LICENSE-secret",
                     "LICENSE.txt.bak", "tests/LICENSE", "src/NOTICE", "signing.pem"):
            path = self.lib / name
            path.parent.mkdir(exist_ok=True)
            path.write_text("do not include")
        output = self.generate()
        self.assertIn("x86_64-unknown-linux-gnu", output)
        self.assertEqual(output.count("library 1.0.0"), 1)
        self.assertIn("library 2.0.0+rev.1", output)
        self.assertIn("MIT OR Apache-2.0", output)
        self.assertIn("Crédit", output)
        self.assertEqual(output.count("shared text\nsecond line"), 1)
        for value in (str(self.base), "never-print-this", "first party", "Windows only",
                      "test-only", "dev content", "do not include", "\r"):
            self.assertNotIn(value, output)
        self.packages[1:] = reversed(self.packages[1:])
        self.tree[1:] = reversed(self.tree[1:])
        self.assertEqual(output, self.generate())

    def test_target_is_passed_to_both_queries(self):
        for platform, suffix in (("macos", "apple-darwin"), ("linux", "unknown-linux-gnu")):
            for arch in ("aarch64", "x86_64"):
                self.commands.clear()
                target = f"{arch}-{suffix}"
                self.assertIn(target, self.generate(platform, arch))
                self.assertCountEqual([cmd[1] for cmd in self.commands], ["metadata", "tree"])
                for cmd in self.commands:
                    flag = "--target" if cmd[1] == "tree" else "--filter-platform"
                    self.assertEqual(cmd[cmd.index(flag) + 1], target)
        with self.assertRaises(ValueError):
            self.generate("windows")
        with self.assertRaises(ValueError):
            self.generate("linux", "bogus")

    def test_vendored_workspace_and_xattr(self):
        rqbit = self.root / "vendor/rqbit"
        for name in ("librqbit", "librqbit-dht"):
            self.add(name, rqbit / "crates" / name)["license"] = "Apache-2.0"
        (rqbit / "LICENSE").write_text("workspace license")
        local = self.root / "vendor/xattr"
        self.add("xattr", local, "0.2.3")["license"] = "MIT/Apache-2.0"
        (local / "LICENSE-MIT").write_text("local MIT")
        (local / "LICENSE-APACHE").write_text("local Apache")
        output = self.generate("macos", "aarch64")
        for value in ("librqbit 1.0.0", "librqbit-dht 1.0.0", "workspace license",
                      "xattr 0.2.3", "local MIT", "local Apache"):
            self.assertEqual(output.count(value), 1)
        self.assertNotIn(str(self.root), output)

    def test_declarations_and_explicit_files(self):
        self.assertIn("declaration only", self.generate())
        pkg = self.packages[1]
        pkg["license"] = None
        with self.assertRaises(ValueError):
            self.generate()
        pkg["license_file"] = "legal/LICENSE.md"
        (self.lib / "legal").mkdir()
        (self.lib / "legal/LICENSE.md").write_text("special conditions")
        self.assertIn("special conditions", self.generate())
        pkg["license_file"] = str(self.lib / "legal/LICENSE.md")
        self.assertIn("special conditions", self.generate())
        for bad in ("../LICENSE", str(self.root / "LICENSE"), "secret.pem", "legal/MISSING"):
            pkg["license_file"] = bad
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.generate()

    def test_reviewed_nested_files_and_public_links(self):
        self.add("home", self.base / "registry/home", registry=True)
        wayland = self.base / "registry/wayland-protocols"
        self.add("wayland-protocols", wayland, registry=True)
        (wayland / "protocols").mkdir()
        (wayland / "protocols/COPYING").write_text("protocol contributors")
        (wayland / "protocols/NOTICE").write_text("unreviewed file")
        (self.lib / "NOTICE").write_text("https://example.org/home/legal")
        output = self.generate()
        self.assertIn("https://crates.io/crates/home/1.0.0", output)
        self.assertIn("https://example.org/home/legal", output)
        self.assertIn("protocol contributors", output)
        self.assertNotIn("unreviewed file", output)

    def test_missing_cargo_cache_does_not_fall_back_to_windows(self):
        with mock.patch.object(notices.subprocess, "run", side_effect=subprocess.CalledProcessError(101, "cargo")):
            with self.assertRaises(subprocess.CalledProcessError):
                self.generate("macos", "aarch64")

    def test_incomplete_or_ambiguous_graph_is_rejected(self):
        self.tree.append("absent v1.0.0")
        with self.assertRaises(ValueError):
            self.generate()
        self.tree.pop()
        self.add("library", self.base / "another", registry=True, selected=False)
        with self.assertRaises(ValueError):
            self.generate()
        self.tree = self.tree[:1]
        with self.assertRaises(ValueError):
            self.generate()

    def test_unsafe_text_or_license_is_rejected(self):
        for data in (b"", b"\x00\x01binary", b"\xff\xff", b"-----BEGIN PRIVATE KEY-----",
                     b"-----BEGIN PGP PRIVATE KEY BLOCK-----", b"local file /home/runner/private",
                     b"file:///home/runner/private", b"C:\\Users\\runner\\private"):
            (self.lib / "LICENSE").write_bytes(data)
            with self.subTest(data=data), self.assertRaises(ValueError):
                self.generate()
        (self.lib / "LICENSE").write_text("regular terms")
        self.packages[1]["license"] = "MIT\nsecret"
        with self.assertRaises(ValueError):
            self.generate()

    def test_linked_notice_is_rejected(self):
        linked = self.lib / "NOTICE"
        try:
            linked.symlink_to(self.root / "LICENSE")
        except OSError as error:
            if getattr(error, "winerror", None) != 1314:
                raise
            # Windows may not grant this account permission to create links.
            linked.write_text("linked content")
            self.enterContext(mock.patch.object(type(linked), "is_symlink", autospec=True,
                                                side_effect=lambda path: path == linked))
        with self.assertRaises(ValueError):
            self.generate()


if __name__ == "__main__":
    unittest.main()
