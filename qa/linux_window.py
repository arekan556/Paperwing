"""Check the extracted Linux program on an isolated Ubuntu Xvfb display."""
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile
import time

from PIL import Image


def x11(*args):
    return subprocess.check_output(["xdotool", *args], text=True, timeout=6)


def bounds(window):
    geometry = x11("getwindowgeometry", "--shell", window)
    values = dict(re.findall(r"^(X|Y|WIDTH|HEIGHT)=(-?\d+)$", geometry, re.M))
    return tuple(int(values[key]) for key in ("X", "Y", "WIDTH", "HEIGHT"))


def rendered(app, window, screenshot, prior=None, resized=False):
    deadline = time.monotonic() + 25
    while app.poll() is None and time.monotonic() < deadline:
        time.sleep(0.45)
        x, y, w, h = bounds(window)
        if resized and (w, h) != (900, 600):
            continue
        subprocess.run(["scrot", "-o", str(screenshot)], check=True, timeout=8)
        with Image.open(screenshot) as frame:
            if not (0 <= x <= frame.width - w and 0 <= y <= frame.height - h):
                continue
            samples = [frame.getpixel((i, j))[:3] for i in range(x, x + w, 5)
                       for j in range(y, y + h, 5)]
            # The app has a bright, textured glass background. A newly mapped
            # window, black screen or unpainted flat surface should never pass.
            if sum(min(p) > 70 for p in samples) < len(samples) * 0.7 or len(set(samples)) < 120:
                continue
            if prior is not None:
                changed = sum(sum(abs(a - b) for a, b in zip(p, q)) > 90
                              for p, q in zip(samples, prior))
                if len(samples) != len(prior) or changed < 100:
                    continue
            if resized and x + w + 20 < frame.width and max(frame.getpixel((x + w + 20, y + 50))[:3]) > 24:
                continue
            print("Verified rendered X11 content", screenshot.name, w, h, flush=True)
            return samples
    raise RuntimeError(f"No rendered app content for {screenshot.name}")


def main():
    authority = Path(os.environ.get("XAUTHORITY", ""))
    if not authority.parent.name.startswith("xvfb-run.") or not os.environ.get("DISPLAY"):
        raise SystemExit("Run this check only inside a dedicated xvfb-run display")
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
                    _, _, w, h = bounds(window)
                    if w < 850 or h < 550:
                        continue
                    # Unlike a normal desktop, bare Xvfb has no window manager
                    # to focus a newly mapped window and start frame delivery.
                    x11("windowfocus", "--sync", window)
                    original = rendered(app, window, screenshot)
                    x11("key", "--window", window, "ctrl+2")
                    rendered(app, window, screenshot.with_name("Paperwing-running.png"), prior=original)
                    x11("windowsize", window, "900", "600")
                    rendered(app, window, screenshot.with_name("Paperwing-compact.png"), resized=True)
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
