"""Build the Microsoft Edge Add-ons ZIP without changing the unpacked extension."""
from __future__ import annotations

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import re
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

BROWSER = Path(__file__).resolve().parents[1] / "browser"
LOCAL = BROWSER / "extension"
LISTING = BROWSER / "edge-store"
ICONS = {str(size): f"icons/{size}.png" for size in (16, 32, 48, 128)}
FILES = (
    "background.js", "capture.js", "common.js", "observer.js", "overlay.js",
    "popup.js", "popup.html", "popup.css", *ICONS.values(),
)
PERMISSIONS = {
    "permissions": ["nativeMessaging", "contextMenus", "activeTab", "scripting", "storage", "alarms"],
    "optional_permissions": ["downloads", "webRequest"],
    "optional_host_permissions": ["https://*/*", "http://*/*"],
}
MESSAGES = {"extensionName", "extensionDescription", "requiresDesktop", "setupHelp", "upgradeHelp"}


def store_manifest(source: dict) -> dict:
    """Copy only reviewed properties. Edge signs the store build and manages updates."""
    expected = {
        "manifest_version": 3,
        "name": "Paperwing",
        "incognito": "not_allowed",
        "background": {"service_worker": "background.js", "type": "module"},
        "action": {
            "default_title": "Paperwing",
            "default_popup": "popup.html",
            "default_icon": {key: ICONS[key] for key in ("16", "32", "48")},
        },
        "icons": ICONS,
        **PERMISSIONS,
    }
    if set(source) != set(expected) | {"version", "version_name", "key", "description", "minimum_chrome_version"}:
        raise ValueError("Unexpected portable manifest keys, review the store declaration")
    for key, value in expected.items():
        if source[key] != value:
            raise ValueError(f"Review changed extension setting before submitting: {key}")
    version = source["version"]
    if not re.fullmatch(r"(?:0|[1-9]\d{0,4})(?:\.(?:0|[1-9]\d{0,4})){1,3}", version, re.ASCII):
        raise ValueError("Invalid extension version")
    if not 0 < max(map(int, version.split("."))) < 65536:
        raise ValueError("Extension version out of range")
    return {
        **expected,
        "name": "__MSG_extensionName__",
        "short_name": "Paperwing",
        "description": "__MSG_extensionDescription__",
        "version": version,
        "version_name": source["version_name"],
        "minimum_chrome_version": source["minimum_chrome_version"],
        "default_locale": "zh_CN",
        "homepage_url": "https://arekan556.github.io/Paperwing/",
        "action": {**expected["action"], "default_title": "__MSG_extensionName__"},
    }


def read_asset(root: Path, name: str) -> bytes:
    path = root / name
    if not path.is_file() or path.is_symlink() or path.resolve() != root / name:
        raise ValueError(f"Missing or linked file: {name}")
    data = path.read_bytes()
    if not data:
        raise ValueError(f"Empty file: {name}")
    return data


def build(destination: Path) -> Path:
    manifest = store_manifest(json.loads(read_asset(LOCAL, "manifest.json")))
    entries = {"manifest.json": (json.dumps(manifest, indent=2) + "\n").encode()}
    for name in FILES:
        entries[name] = read_asset(LOCAL, name)
    for lang in ("en", "zh_CN"):
        name = f"_locales/{lang}/messages.json"
        data = read_asset(LISTING, name)
        strings = json.loads(data)
        if set(strings) != MESSAGES or any(not value["message"].strip() for value in strings.values()):
            raise ValueError(f"Incomplete translations in {name}")
        if len(strings["extensionDescription"]["message"]) > 132:
            raise ValueError(f"Short description too long in {name}")
        entries[name] = data
    buf = BytesIO()
    with ZipFile(buf, "w") as archive:
        for name, data in sorted(entries.items()):
            member = ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            member.create_system = 3
            member.external_attr = 0o100644 << 16
            archive.writestr(member, data, compress_type=ZIP_DEFLATED, compresslevel=9)
    with ZipFile(buf) as archive:
        if archive.testzip() or any(archive.read(k) != v for k, v in entries.items()):
            raise ValueError("Archive verification failed")
    destination = destination.resolve()
    if destination.is_relative_to(BROWSER):
        raise ValueError("Save the ZIP outside the browser source tree")
    destination.mkdir(parents=True, exist_ok=True)
    path = destination / f"Paperwing-Edge-{manifest['version']}.zip"
    with path.open("xb") as output:
        output.write(buf.getvalue())
    return path


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("output", type=Path, help="Directory for the verified ZIP")
    package = build(cli.parse_args().output)
    print(sha256(package.read_bytes()).hexdigest(), package)
