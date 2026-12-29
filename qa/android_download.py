"""Paperwing Android download regression. Python 3.9+, standard library only.

Use an isolated, unlocked, idle Android 8+ emulator in portrait mode with the
APK installed, working internet and (on API 26–28) storage permission granted.
Example: python qa/android_download.py --serial emulator-5584 --port 5077

Leaves one sample and its history on the emulator. Restarts Paperwing only.
Does not install, grant permissions, change settings, clear data or delete files.
"""

import argparse
import hashlib
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time
import urllib.parse
import xml.etree.ElementTree as ET


APP = "app.paperwing.mobile"
HOST = "arekan556.github.io"
SAMPLE = f"https://{HOST}/Paperwing/assets/batch.png"
EXPECTED = "7f888046e368789dfa1e61d14b33d6ca1d18efa828be658e6356f9fff72b1ceb"
FOLDER = "/sdcard/Download/Paperwing"
FILENAME = re.compile(r"batch(?: ?\([0-9]+\))?\.png")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def adb_path():
    name = "adb.exe" if os.name == "nt" else "adb"
    for var in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        if os.environ.get(var):
            path = Path(os.environ[var]) / "platform-tools" / name
            if path.is_file():
                return str(path)
    return name


class Emulator:
    def __init__(self, args):
        require(re.fullmatch(r"emulator-[0-9]{4}", args.serial),
                "--serial must be an explicit emulator-xxxx serial")
        require(1 <= args.port <= 65535, "--port must be in 1..65535")
        self.cmd = [args.adb, "-H", "127.0.0.1", "-P", str(args.port), "-s", args.serial]
        require(self.shell("getprop", "ro.kernel.qemu") == "1", "Refusing a non-QEMU device")
        api = int(self.shell("getprop", "ro.build.version.sdk"))
        require(api >= 26, "Android 8 or later required")
        require(self.shell("pm", "path", APP).startswith("package:"), "Install Paperwing first")
        if api < 29:
            package = self.shell("dumpsys", "package", APP)
            require(re.search(r"android\.permission\.WRITE_EXTERNAL_STORAGE:\s+granted=true", package),
                    "Grant Paperwing storage access manually before testing on Android 8/9")
        print(f"Verified {args.serial}, Android API {api}", flush=True)

    def run(self, *args):
        result = subprocess.run([*self.cmd, *args], capture_output=True, timeout=30)
        require(result.returncode == 0, "adb failed: " + result.stderr.decode("utf-8", "replace")[:200])
        return result.stdout

    def shell(self, *args):
        return self.run("shell", shlex.join(args)).decode("utf-8", "replace").strip()

    def names(self):
        listing = self.run("shell", f"[ ! -d {FOLDER} ] || ls -1 {FOLDER}").decode("utf-8", "replace")
        return {line for line in listing.splitlines() if FILENAME.fullmatch(line)}

    def verify_file(self, name):
        require(FILENAME.fullmatch(name), "Unexpected download filename")
        data = self.run("exec-out", shlex.join(["cat", f"{FOLDER}/{name}"]))
        digest = hashlib.sha256(data).hexdigest()
        require(digest == EXPECTED, f"{name} SHA-256 mismatch: {digest}")

    def tap(self, node):
        require(node.get("enabled") == "true" and node.get("package") == APP,
                "Refusing to tap outside an enabled Paperwing control")
        x, y, right, bottom = map(int, re.findall(r"\d+", node.get("bounds", "")))
        require(x < right and y < bottom, "Control is offscreen")
        self.shell("input", "tap", str((x + right) // 2), str((y + bottom) // 2))

    def wait(self, check, message, seconds=30):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            raw = self.run("exec-out", "uiautomator", "dump", "/dev/tty")
            start, end = raw.find(b"<hierarchy"), raw.rfind(b"</hierarchy>")
            if 0 <= start < end:
                tree = ET.fromstring(raw[start:end + len(b"</hierarchy>")])
                nodes = [node for node in tree.iter("node") if node.get("package") == APP]
                if nodes:
                    result = check(nodes)
                    if result is not None:
                        return result
            time.sleep(0.45)
        raise RuntimeError(message + " (check the unlocked screen, network and app permissions)")


def draft_link(version):
    # Two distinct versions of one sample. The duplicate must collapse before confirmation.
    urls = [f"{SAMPLE}?v={value}" for value in (version, version, version + 1)]
    return "paperwing://add?" + urllib.parse.urlencode(
        [("url", url) for url in urls], quote_via=urllib.parse.quote)


def draft(nodes, selected):
    labels = {node.get("text") for node in nodes}
    if not {f"已选 {selected} 项", "已合并 1 条重复链接"} <= labels:
        return None
    boxes = [node for node in nodes if node.get("class") == "android.widget.CheckBox"]
    if len(boxes) != 2 or any(box.get("content-desc") != f"batch.png，{HOST}"
                             or box.get("enabled") != "true" for box in boxes):
        return None
    if [box.get("checked") for box in boxes] != ["true", "true" if selected == 2 else "false"]:
        return None
    buttons = [node for node in nodes if node.get("text") == f"开始下载（{selected}）"
               and node.get("enabled") == "true"]
    return (boxes[1], buttons[0]) if len(buttons) == 1 else None


def completed(nodes, names):
    # Require filename, status and Open action in the *same row*. Neither a
    # completed tab nor an older successful sample can satisfy this assertion.
    for view in nodes:
        if view.get("class") != "android.widget.ListView":
            continue
        for row in view:
            labels = {n.get("text") for n in row.iter("node")}
            matches = names & labels
            if len(matches) != 1 or not {HOST, "已完成"} <= labels:
                continue
            name = next(iter(matches))
            if any(n.get("content-desc") == f"打开，{name}" and n.get("enabled") == "true"
                   for n in row.iter("node")):
                return name
    return None


def exercise(device):
    before = device.names()
    version = time.time_ns() // 1_000_000
    target = draft_link(version)
    device.shell("am", "start", "-W", "-a", "android.intent.action.VIEW", "-d", target, "-p", APP)
    second, _ = device.wait(lambda nodes: draft(nodes, 2), "Expected two selected, unique samples")
    device.tap(second)
    device.wait(lambda nodes: draft(nodes, 1), "Could not deselect the second sample")
    device.shell("am", "start", "-W", "-a", "android.intent.action.SEND", "-t", "text/plain",
                 "--es", "android.intent.extra.TEXT", f"{SAMPLE}?v={version + 1}", "-p", APP)
    _, start = device.wait(lambda nodes: draft(nodes, 1), "Repeat sharing changed the draft or selection")
    require(device.names() == before, "Sample files changed before confirmation")
    print("Draft verified: 3 links, 2 selected by default, 1 retained after another share", flush=True)
    device.tap(start)
    name = device.wait(lambda nodes: completed(nodes, device.names() - before),
                       "No new sample in a completed Paperwing row", seconds=150)
    device.verify_file(name)
    require(device.names() == before | {name}, "Expected precisely one additional sample file")
    print(f"Verified {name} and SHA-256 {EXPECTED}", flush=True)
    device.shell("am", "start", "-S", "-W", "-n", APP + "/.MainActivity",
                 "-a", "android.intent.action.MAIN", "-c", "android.intent.category.LAUNCHER")
    device.wait(lambda nodes: completed(nodes, {name}), "Completed row missing after restart")
    device.verify_file(name)
    require(device.names() == before | {name}, "Sample files changed after restart")
    print(f"PASS: {FOLDER}/{name} is still complete after restarting Paperwing")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--serial", required=True, help="isolated emulator-xxxx (required)")
    parser.add_argument("--port", type=int, default=5037, help="local adb server port (default 5037)")
    parser.add_argument("--adb", default=adb_path(), help="adb executable")
    args = parser.parse_args()
    try:
        exercise(Emulator(args))
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError, ET.ParseError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
