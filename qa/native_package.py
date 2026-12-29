"""Check the native messaging host in an unpacked desktop bundle, with no browser install."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

ORIGIN = "chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/"


def ping(binary: Path, profile: Path, origin: str, browser: str) -> dict:
    data = json.dumps({"op": "ping", "browser": browser, "version": "1.0.0",
                       "automatic": False}).encode()
    process = subprocess.run([str(binary), origin], input=struct.pack("=I", len(data)) + data,
                             env=dict(os.environ, PEREGRINE_HOME=str(profile)),
                             capture_output=True, check=True, timeout=15)
    reply = process.stdout
    if len(reply) < 4 or len(reply) > 4096 or struct.unpack("=I", reply[:4])[0] != len(reply) - 4:
        raise ValueError("Malformed native messaging reply")
    return json.loads(reply[4:])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="paperwing-native-") as folder:
        profile = Path(folder).resolve()
        for origin in ["chrome-extension://unknown/", ORIGIN + "popup.html"]:
            response = ping(binary, profile, origin, "edge")
            if response.get("ok") is not False or any(profile.iterdir()):
                raise RuntimeError("An untrusted origin was accepted or changed the profile")
        for browser in ["edge", "chrome"]:
            response = ping(binary, profile, ORIGIN, browser)
            if (response.get("ok") is not True or not response.get("version")
                    or "draft" not in response.get("features", [])
                    or not (profile / "bridge" / (browser + ".json")).is_file()):
                raise RuntimeError(f"No usable {browser} host in the package")
            print(browser, "native messaging verified", response["version"])
        if (profile / "inbox").exists() or (profile / "profile.lock").exists():
            raise RuntimeError("Connection checks should never start a task or open the desktop UI")


if __name__ == "__main__":
    main()
