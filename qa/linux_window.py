"""Check the extracted Linux program on an isolated Xvfb display in CI."""
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile
import time


def main():
    if os.environ.get("GITHUB_ACTIONS") != "true" or not os.environ.get("DISPLAY"):
        raise SystemExit("Run this check on the dedicated GitHub Actions Xvfb display")
    binary = Path(sys.argv[1]).resolve(strict=True)
    screenshot = Path(sys.argv[2]).absolute()
    with tempfile.TemporaryDirectory(prefix="paperwing-x11-") as folder:
        env = dict(os.environ, PEREGRINE_HOME=folder, XDG_RUNTIME_DIR=folder)
        env.pop("WAYLAND_DISPLAY", None)
        app = subprocess.Popen([str(binary)], env=env)
        try:
            end = time.monotonic() + 45
            while time.monotonic() < end and app.poll() is None:
                found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Paperwing$"],
                                       capture_output=True, text=True, timeout=5)
                for window in found.stdout.splitlines():
                    geometry = subprocess.check_output(["xdotool", "getwindowgeometry", "--shell", window],
                                                       text=True, timeout=5)
                    sizes = dict(re.findall(r"^(WIDTH|HEIGHT)=(\d+)$", geometry, re.M))
                    if int(sizes.get("WIDTH", 0)) < 850 or int(sizes.get("HEIGHT", 0)) < 550:
                        continue
                    time.sleep(2)
                    if app.poll() is not None:
                        raise RuntimeError("Paperwing exited before rendering")
                    subprocess.run(["scrot", str(screenshot)], check=True, timeout=10)
                    if screenshot.stat().st_size < 15000:
                        raise RuntimeError("Unexpectedly small window capture")
                    print("Paperwing X11 window verified", sizes)
                    return
                time.sleep(0.25)
            raise RuntimeError("No stable Paperwing window on the isolated X11 display")
        finally:
            if app.poll() is None:
                app.terminate()
                try:
                    app.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    app.kill()
                    app.wait()


if __name__ == "__main__":
    main()
