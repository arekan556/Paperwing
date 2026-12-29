"""Exercise the store packager outside the normal portable release pipeline."""
from pathlib import Path
import hashlib
import json
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import package_edge as edge


class StorePackage(unittest.TestCase):
    def test_release_is_reproducible_and_keeps_portable_identity_separate(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            before = (ROOT / "browser/extension/manifest.json").read_bytes()
            a = edge.build(directory / "first")
            b = edge.build(directory / "second")
            self.assertEqual(a.read_bytes(), b.read_bytes())
            self.assertEqual(before, (ROOT / "browser/extension/manifest.json").read_bytes())
            self.assertIn("key", json.loads(before))
            with zipfile.ZipFile(a) as z:
                self.assertEqual(len(z.infolist()), 15)
                self.assertIsNone(z.testzip())
                m = json.loads(z.read("manifest.json"))
                self.assertEqual(m["name"], "__MSG_extensionName__")
                self.assertEqual(m["description"], "__MSG_extensionDescription__")
                self.assertEqual(m["default_locale"], "zh_CN")
                self.assertEqual(m["manifest_version"], 3)
                self.assertEqual(m["version"], json.loads(before)["version"])
                self.assertEqual(m["action"]["default_title"], m["name"])
                self.assertEqual(m["permissions"], json.loads(before)["permissions"])
                self.assertEqual(m["optional_permissions"], ["downloads", "webRequest"])
                self.assertEqual(m["optional_host_permissions"], json.loads(before)["optional_host_permissions"])
                self.assertEqual(m["incognito"], "not_allowed")
                self.assertTrue({"key", "update_url", "host_permissions", "content_scripts"}.isdisjoint(m))
                for lang in ("zh_CN", "en"):
                    desc = json.loads(z.read(f"_locales/{lang}/messages.json"))
                    self.assertEqual(desc["extensionName"]["message"], "Paperwing Download Manager")
                    self.assertLessEqual(len(desc["extensionDescription"]["message"]), 132)
                    for key in ("extensionDescription", "requiresDesktop", "setupHelp"):
                        for platform in ("Windows x64", "macOS", "Linux"):
                            self.assertIn(platform, desc[key]["message"])
                    for browser in ("Edge", "Chrome"):
                        self.assertIn(browser, desc["setupHelp"]["message"])
                for name in z.namelist():
                    if name == "manifest.json":
                        continue
                    base = "edge-store" if name.startswith("_locales/") else "extension"
                    self.assertEqual(z.read(name), (ROOT / "browser" / base / name).read_bytes())
            digest = hashlib.sha256(a.read_bytes()).digest()
            with self.assertRaises(FileExistsError):
                edge.build(a.parent)
            self.assertEqual(hashlib.sha256(a.read_bytes()).digest(), digest)

    def test_unreviewed_permission_changes_fail_closed(self):
        source = json.loads((ROOT / "browser/extension/manifest.json").read_bytes())
        for field, change in (
            ("permissions", ["cookies"]),
            ("optional_permissions", ["debugger"]),
            ("optional_host_permissions", ["<all_urls>"]),
            ("host_permissions", ["https://*/*"]),
            ("content_scripts", [{"matches": ["<all_urls>"]}]),
            ("update_url", "https://example.org/updates"),
            ("background", {"service_worker": "else.js"}),
        ):
            with self.subTest(field=field), self.assertRaises(ValueError):
                edge.store_manifest({**source, field: change})


if __name__ == "__main__":
    unittest.main()
