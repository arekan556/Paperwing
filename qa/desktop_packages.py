"""Archive regressions. Synthetic executable headers live only in temporary test trees."""
from __future__ import annotations

import json
import os
from pathlib import Path
import plistlib
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import package_desktop as desktop

EXTENSION = {
    "manifest.json", "background.js", "capture.js", "common.js", "observer.js",
    "overlay.js", "popup.css", "popup.html", "popup.js", "icons/16.png",
    "icons/32.png", "icons/48.png", "icons/128.png",
}
RESOURCES = {"LICENSE", "THIRD-PARTY-NOTICES.txt"} | {f"browser/extension/{name}" for name in EXTENSION}


def fixture(platform: str, arch: str, version: str) -> bytes:
    # Not runnable. Only the header fields consumed by the packager are populated.
    data = bytearray(256)
    if platform == "linux":
        machine = {"x86_64": 62, "aarch64": 183}[arch]
        data[:7] = b"\x7fELF\x02\x01\x01"
        struct.pack_into("<HHIQQ", data, 16, 3, machine, 1, 0x10e0, 64)
        struct.pack_into("<HHH", data, 52, 64, 56, 2)
        struct.pack_into("<IIQQQQQ", data, 64, 1, 5, 0, 0x1000, 0, 256, 256)
        loader = b"/lib64/ld-linux-x86-64.so.2\0" if arch == "x86_64" else b"/lib/ld-linux-aarch64.so.1\0"
        struct.pack_into("<IIQQQQQ", data, 120, 3, 4, 180, 0, 0, len(loader), len(loader))
        data[180:180 + len(loader)] = loader
    else:
        cpu = {"x86_64": 0x01000007, "aarch64": 0x0100000C}[arch]
        struct.pack_into("<6I", data, 0, 0xFEEDFACF, cpu, 0, 2, 2, 48)
        struct.pack_into("<6I", data, 32, 0x32, 24, 1, 0x0B0102, 0x0E0000, 0)
        struct.pack_into("<IIQQ", data, 56, 0x80000028, 24, 128, 0)
    return bytes(data) + f"Paperwing {version}\n".encode()


class DesktopPackages(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.source = self.base / "repo"
        self.output = self.base / "archives"
        self.binary = self.base / "paperwing"
        for name in RESOURCES | {"Cargo.toml", "assets/app.ico", "assets/app.png",
                                 "packaging/linux/install-desktop.py"}:
            path = self.source / name
            path.parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(ROOT / name, path)
        for name in ("browser/register.ps1", "browser/extension/secrets.pem",
                     "browser/extension/__pycache__/module.pyc", "browser/extension/test.js",
                     "browser/extension/icons/.DS_Store", ".env", "assets/update-key.bin"):
            path = self.source / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(b"do not ship")
        self.enterContext(mock.patch.object(desktop, "ROOT", self.source))
        self.notices = self.enterContext(mock.patch.object(
            desktop.desktop_notices, "generate",
            side_effect=lambda root, platform, arch: f"{platform}-{arch} notices".encode(),
        ))
        self.version = desktop.release_version(None)

    def build(self, platform="linux", arch="x86_64", **kwargs):
        return desktop.build(platform=platform, arch=arch, binary=self.binary,
                             output=kwargs.pop("output", self.output), **kwargs)

    def twice(self, platform, arch):
        self.binary.write_bytes(fixture(platform, arch, self.version))
        first = self.build(platform, arch, version=self.version)
        self.binary.chmod(0o755)
        os.utime(self.binary, (1000000000, 1000000000))
        second = self.build(platform, arch, output=self.base / "second")
        self.assertEqual(first.read_bytes(), second.read_bytes())
        return first

    def test_linux_layout_permissions_and_reproducibility(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                path = self.twice("linux", arch)
                self.assertEqual(path.name, f"Paperwing-{self.version}-linux-{arch}.tar.gz")
                self.assertEqual(path.read_bytes()[4:8], bytes(4))
                with tarfile.open(path, "r:gz") as archive:
                    files = {}
                    for info in archive:
                        self.assertTrue(info.isreg() or info.isdir())
                        self.assertEqual((info.uid, info.gid, info.mtime), (0, 0, 0))
                        executable = info.name in ("Paperwing/paperwing", "Paperwing/install-desktop.py")
                        self.assertEqual(info.mode, 0o755 if executable or info.isdir() else 0o644)
                        if info.isreg():
                            files[info.name] = archive.extractfile(info).read()
                    self.assertEqual(set(files), {"Paperwing/" + name for name in
                                                RESOURCES | {"paperwing", "paperwing.png", "install-desktop.py"}})
                    self.assertEqual(files["Paperwing/paperwing"], self.binary.read_bytes())
                    self.assertEqual(files["Paperwing/paperwing.png"], (ROOT / "assets/app.png").read_bytes())
                    self.assertNotIn(b"\r", files["Paperwing/install-desktop.py"])
                    self.notices.assert_called_with(self.source, "linux", arch)
                    self.assertEqual(files["Paperwing/THIRD-PARTY-NOTICES.txt"], f"linux-{arch} notices".encode())
                    for name in RESOURCES - {"THIRD-PARTY-NOTICES.txt"}:
                        self.assertEqual(files["Paperwing/" + name], (ROOT / name).read_bytes())

    def test_macos_layout_plist_icon_permissions_and_reproducibility(self):
        base = "Paperwing.app/Contents/"
        assets = base + "Resources/"
        exe = base + "MacOS/Paperwing"
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                path = self.twice("macos", arch)
                self.assertEqual(path.name, f"Paperwing-{self.version}-macos-{arch}.zip")
                with zipfile.ZipFile(path) as archive:
                    self.assertIsNone(archive.testzip())
                    names = [member.filename for member in archive.infolist() if not member.is_dir()]
                    self.assertCountEqual(names, {exe, base + "Info.plist", assets + "Paperwing.icns"} |
                                          {assets + name for name in RESOURCES})
                    for member in archive.infolist():
                        self.assertEqual(member.create_system, 3)
                        self.assertEqual(member.date_time, (1980, 1, 1, 0, 0, 0))
                        expected = (stat.S_IFDIR | 0o755 if member.is_dir() else
                                    stat.S_IFREG | (0o755 if member.filename == exe else 0o644))
                        self.assertEqual(member.external_attr >> 16, expected)
                    self.assertEqual(archive.read(exe), self.binary.read_bytes())
                    self.notices.assert_called_with(self.source, "macos", arch)
                    self.assertEqual(archive.read(assets + "THIRD-PARTY-NOTICES.txt"), f"macos-{arch} notices".encode())
                    for name in RESOURCES - {"THIRD-PARTY-NOTICES.txt"}:
                        self.assertEqual(archive.read(assets + name), (ROOT / name).read_bytes())
                    plist = plistlib.loads(archive.read(base + "Info.plist"))
                    self.assertEqual(plist["CFBundleIdentifier"], "io.github.arekan556.paperwing")
                    self.assertEqual(plist["CFBundleExecutable"], "Paperwing")
                    self.assertEqual(plist["CFBundlePackageType"], "APPL")
                    self.assertEqual(plist["CFBundleVersion"], self.version)
                    self.assertEqual(plist["CFBundleShortVersionString"], self.version)
                    self.assertEqual(plist["LSMinimumSystemVersion"], "11.1.2")
                    icon = archive.read(assets + plist["CFBundleIconFile"])
                    self.assertEqual(struct.unpack_from(">4sI", icon), (b"icns", len(icon)))
                    pos = 8
                    frames = {}
                    while pos < len(icon):
                        tag, length = struct.unpack_from(">4sI", icon, pos)
                        self.assertGreater(length, 8)
                        frames[tag] = icon[pos + 8:pos + length]
                        self.assertTrue(frames[tag].startswith(b"\x89PNG\r\n\x1a\n"))
                        pos += length
                    self.assertEqual(pos, len(icon))
                    self.assertEqual(frames[b"ic07"], (ROOT / "assets/app.png").read_bytes())
                    self.assertEqual(struct.unpack_from(">II", frames[b"ic08"], 16), (256, 256))

    def test_linux_launcher_in_isolated_data_directory(self):
        self.binary.write_bytes(fixture("linux", "x86_64", self.version))
        directory = self.base / "便携 Paperwing $HOME 25% off"
        directory.mkdir()
        with tarfile.open(self.build()) as archive:
            for name in ("install-desktop.py", "paperwing", "paperwing.png"):
                (directory / name).write_bytes(archive.extractfile("Paperwing/" + name).read())
        (directory / "paperwing").chmod(0o755)
        data = self.base / "xdg"
        entry = data / "applications/paperwing.desktop"
        env = dict(os.environ, XDG_DATA_HOME=str(data), HOME=str(self.base), USERPROFILE=str(self.base),
                   PYTHONUTF8="1")
        command = [sys.executable, "-B", directory / "install-desktop.py"]
        for _ in range(2):
            subprocess.run(command, env=env, cwd=self.base, check=True, capture_output=True)
        contents = entry.read_text(encoding="utf-8")
        escaped = str(directory / "paperwing").replace("\\", "\\\\\\\\").replace("$", r"\\$").replace("%", "%%")
        self.assertIn(f'Exec="{escaped}"\n', contents)
        self.assertIn("Icon=" + str(directory / "paperwing.png").replace("\\", "\\\\") + "\n", contents)
        self.assertIn("StartupWMClass=paperwing\n", contents)
        if sys.platform.startswith("linux") and shutil.which("desktop-file-validate"):
            subprocess.run(["desktop-file-validate", entry], check=True)
        entry.write_bytes(b"another application")
        self.assertNotEqual(subprocess.run(command, env=env, cwd=self.base, capture_output=True).returncode, 0)
        self.assertEqual(entry.read_bytes(), b"another application")

    def test_target_version_and_header_rejections(self):
        elf = fixture("linux", "x86_64", self.version)
        android = bytearray(elf)
        loader = b"/system/bin/linker64\0"
        android[180:180 + len(loader)] = loader
        struct.pack_into("<Q", android, 152, len(loader))
        mach = fixture("macos", "aarch64", self.version)
        ios = bytearray(mach)
        struct.pack_into("<I", ios, 40, 2)
        shared = bytearray(elf)
        struct.pack_into("<Q", shared, 24, 0)
        invalid_commands = bytearray(mach)
        struct.pack_into("<I", invalid_commands, 36, 0)
        for platform, arch, content in (
            ("windows", "x86_64", elf), ("linux", "../x86_64", elf),
            ("linux", "x86_64", b"MZ"), ("linux", "aarch64", elf),
            ("linux", "x86_64", shared), ("linux", "aarch64", mach), ("linux", "x86_64", android),
            ("macos", "x86_64", elf), ("macos", "x86_64", mach),
            ("macos", "aarch64", ios), ("macos", "aarch64", invalid_commands),
            ("linux", "x86_64", fixture("linux", "x86_64", self.version + "1")),
            ("macos", "aarch64", fixture("macos", "aarch64", self.version + "-rc")),
        ):
            self.binary.write_bytes(content)
            with self.subTest(platform=platform, arch=arch), self.assertRaises(ValueError):
                self.build(platform, arch)
        self.binary.write_bytes(elf)
        for version in ("", self.version + "1", "../../bad"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                self.build(version=version)
        (self.source / "Cargo.toml").write_text('[package]\nname="paperwing"\nversion="../bad"\n')
        with self.assertRaises(ValueError):
            self.build()
        self.assertEqual(list(self.output.glob("*")), [])

    def test_cli_resolves_resources_outside_the_checkout(self):
        self.binary.write_bytes(fixture("linux", "x86_64", self.version))
        tools = self.source / "tools"
        tools.mkdir()
        for filename in ("package_desktop.py", "package_edge.py"):
            shutil.copyfile(ROOT / "tools" / filename, tools / filename)
        # This synthetic project has no dependency graph. Exercise the real CLI
        # without reading the calling machine's Cargo registry in a child process.
        (tools / "desktop_notices.py").write_text(
            "def generate(root, platform, arch):\n    return (platform + '-' + arch).encode()\n",
            encoding="utf-8",
        )
        command = [sys.executable, "-B", tools / "package_desktop.py", "--platform", "linux",
                   "--arch", "x86_64", "--binary", "paperwing", "--output", "out", "--version", self.version]
        result = subprocess.run(command, check=True, capture_output=True, text=True, cwd=self.base)
        archive = self.base / "out" / f"Paperwing-{self.version}-linux-x86_64.tar.gz"
        self.assertEqual(Path(result.stdout.strip()), archive)
        self.assertEqual(list(archive.parent.iterdir()), [archive])
        result = subprocess.run(command, capture_output=True, text=True, cwd=self.base)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Package already exists", result.stderr)

    def test_input_and_destination_conflicts(self):
        self.binary.write_bytes(fixture("linux", "x86_64", self.version))
        existing = self.build()
        before = existing.read_bytes()
        with self.assertRaises(FileExistsError):
            self.build()
        self.assertEqual(existing.read_bytes(), before)
        with self.assertRaises(ValueError):
            self.build(output=self.source / "browser/extension")
        with mock.patch.object(desktop, "write_tar", side_effect=OSError("disk full")), self.assertRaises(OSError):
            self.build(output=self.base / "interrupted")
        self.assertEqual(list((self.base / "interrupted").iterdir()), [])
        manifest = self.source / "browser/extension/manifest.json"
        values = json.loads(manifest.read_bytes())
        manifest.write_text(json.dumps(dict(values, key="AAAA")))
        with self.assertRaisesRegex(ValueError, "extension ID"):
            self.build(output=self.base / "wrong-id")
        manifest.write_text(json.dumps(values))
        for name in ("LICENSE", "browser/extension/observer.js"):
            asset = self.source / name
            asset.write_bytes(b"")
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "Empty file"):
                self.build(output=self.base / "invalid")
            shutil.copyfile(ROOT / name, asset)
        self.notices.side_effect = ValueError("Missing dependency notices")
        with self.assertRaisesRegex(ValueError, "Missing dependency notices"):
            self.build(output=self.base / "missing-notices")
        self.assertEqual(list((self.base / "missing-notices").iterdir()), [])

    def test_symlinked_assets_are_not_shipped(self):
        self.binary.write_bytes(fixture("linux", "x86_64", self.version))
        linked = self.source / "browser/extension/popup.js"
        linked.unlink()
        try:
            linked.symlink_to(self.source / ".env")
        except OSError as error:
            if getattr(error, "winerror", None) != 1314:
                raise
            # An unprivileged Windows checkout can still exercise the rejection
            # branch. Linux and macOS always check the actual filesystem link.
            shutil.copyfile(self.source / ".env", linked)
            self.enterContext(mock.patch.object(type(linked), "is_symlink", autospec=True,
                                                side_effect=lambda path: path == linked))
        with self.assertRaisesRegex(ValueError, "Missing or linked file"):
            self.build()

    def test_ad_hoc_signing_runs_before_archiving_and_fails_closed(self):
        self.binary.write_bytes(fixture("macos", "aarch64", self.version))
        with mock.patch.object(sys, "platform", "linux"), self.assertRaises(ValueError):
            self.build("macos", "aarch64", codesign=True)
        with mock.patch.object(sys, "platform", "darwin"), self.assertRaises(ValueError):
            self.build("linux", "aarch64", codesign=True)

        def sign(args, *, check):
            self.assertTrue(check)
            self.assertEqual(args[0], "/usr/bin/codesign")
            app = args[-1]
            self.assertTrue((app / "Contents/Resources/browser/extension/manifest.json").is_file())
            if "--sign" in args:
                self.assertEqual(args[args.index("--sign") + 1], "-")
                self.assertIn("--timestamp=none", args)
                signature = app / "Contents/_CodeSignature/CodeResources"
                signature.parent.mkdir()
                signature.write_bytes(b"test resource seal")
                (app / ".DS_Store").write_bytes(b"discard")
            else:
                self.assertIn("--verify", args)
                self.assertIn("--strict", args)

        with mock.patch.object(sys, "platform", "darwin"), mock.patch.object(subprocess, "run") as run:
            run.side_effect = [None, subprocess.CalledProcessError(1, "codesign")]
            with self.assertRaises(subprocess.CalledProcessError):
                self.build("macos", "aarch64", codesign=True)
            self.assertEqual(list(self.output.iterdir()), [])
            run.reset_mock()
            run.side_effect = sign
            package = self.build("macos", "aarch64", codesign=True)
            self.assertEqual(run.call_count, 2)
            with zipfile.ZipFile(package) as archive:
                self.assertEqual(archive.read("Paperwing.app/Contents/_CodeSignature/CodeResources"),
                                 b"test resource seal")
                self.assertNotIn("Paperwing.app/.DS_Store", archive.namelist())


if __name__ == "__main__":
    unittest.main()
