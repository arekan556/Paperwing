"""Build deterministic mobile extension ZIPs and sync the flat Safari resources."""
from __future__ import annotations

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import re
from zipfile import ZIP_STORED, ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "browser" / "mobile"
SAFARI = ROOT / "mobile" / "apple" / "WebExtension"
ICONS = {str(size): f"icon{size}.png" for size in (16, 32, 48, 128)}
PACKAGES = {
    "safari-ios": "Paperwing-Safari-iOS.zip",
    "firefox-android": "Paperwing-Firefox-Android.zip",
    "edge-mobile": "Paperwing-Edge-Mobile.zip",
}


def read(path: Path) -> bytes:
    if not path.is_file() or path.resolve() != path:
        raise ValueError(f"Missing or linked file: {path}")
    data = path.read_bytes()
    if not data:
        raise ValueError(f"Empty file: {path}")
    if path.suffix == ".png":
        if not data.startswith(b"\x89PNG\r\n\x1a\n"):
            raise ValueError(f"Invalid PNG: {path}")
        return data
    return data.decode("utf-8").replace("\r\n", "\n").encode("utf-8")


def resources() -> dict[str, dict[str, bytes]]:
    shared = {name: read(SOURCE / "shared" / name)
              for name in ("links.js", "popup.js", "popup.html", "popup.css")}
    for size, name in ICONS.items():
        shared[name] = read(ROOT / "browser" / "extension" / "icons" / f"{size}.png")
    result = {}
    versions = set()
    for platform in PACKAGES:
        raw = read(SOURCE / "manifests" / f"{platform}.json")
        manifest = json.loads(raw)
        keys = {"manifest_version", "name", "version", "description", "action", "icons",
                "permissions", "content_security_policy"}
        if platform != "edge-mobile":
            keys.add("browser_specific_settings")
        permissions = ["activeTab", "scripting"]
        if platform == "safari-ios":
            permissions.append("nativeMessaging")
        if (set(manifest) != keys or manifest["permissions"] != permissions
                or manifest["manifest_version"] != 3 or manifest["icons"] != ICONS
                or manifest["action"]["default_popup"] != "popup.html"):
            raise ValueError(f"Review changed manifest or permissions: {platform}")
        version = manifest["version"]
        if (not re.fullmatch(r"(?:0|[1-9][0-9]{0,4})(?:\.(?:0|[1-9][0-9]{0,4})){2}", version)
                or not 0 < max(map(int, version.split("."))) < 65536):
            raise ValueError(f"Invalid extension version: {platform}")
        versions.add(version)
        result[platform] = {"manifest.json": raw, **shared}
    if len(versions) != 1:
        raise ValueError("Mobile extension versions disagree")
    return result


def archive(entries: dict[str, bytes]) -> bytes:
    # Stored entries keep the bytes identical across zlib versions.
    buffer = BytesIO()
    with ZipFile(buffer, "w") as bundle:
        for name, data in sorted(entries.items()):
            member = ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            member.create_system = 3
            member.external_attr = 0o100644 << 16
            bundle.writestr(member, data, compress_type=ZIP_STORED)
    with ZipFile(buffer) as bundle:
        if (bundle.testzip() or bundle.namelist() != sorted(entries)
                or any(bundle.read(name) != data for name, data in entries.items())):
            raise ValueError("ZIP verification failed")
    return buffer.getvalue()


def write(path: Path, data: bytes) -> None:
    if path.is_symlink() or path.resolve() != path:
        raise ValueError(f"Refusing linked destination: {path}")
    if not path.exists() or path.read_bytes() != data:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    if path.read_bytes() != data:
        raise ValueError(f"Verification failed: {path}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "dist" / "mobile",
                        help="ZIP directory (default: dist/mobile)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true",
                      help="Verify checked-in Safari resources and build ZIPs in memory only")
    mode.add_argument("--sync-only", action="store_true", help="Only sync Apple resources")
    args = parser.parse_args()
    output = args.output.resolve()
    if output.is_relative_to(ROOT / "browser") or output.is_relative_to(SAFARI):
        raise ValueError("Choose an output directory outside the extension sources")
    packages = resources()
    safari = packages["safari-ios"]
    if not args.check:
        for name, data in safari.items():
            write(SAFARI / name, data)
    if ({path.name for path in SAFARI.iterdir()} != set(safari)
            or any(read(SAFARI / name) != data for name, data in safari.items())):
        raise ValueError("Safari resources differ. Run package_mobile_extensions.py --sync-only")
    print("Verified Safari resources:", SAFARI)
    if args.sync_only:
        return
    for platform, name in PACKAGES.items():
        data = archive(packages[platform])
        if not args.check:
            write(output / name, data)
        print(sha256(data).hexdigest(), name if args.check else output / name)


if __name__ == "__main__":
    main()
