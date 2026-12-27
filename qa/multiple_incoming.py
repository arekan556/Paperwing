"""Exercise rapid browser clicks in one confirmation on a private desktop.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/multiple_incoming.py app.exe

Only the test HWND receives input. Native Messaging uses the executable directly,
with an isolated profile, clipboard monitoring off and a non-forwarding proxy.
"""
from __future__ import annotations

import argparse
import ctypes as c
import json
import re
import select
import socket
import time
import uuid

from PIL import Image, ImageChops, ImageStat

from browser_bridge_v2 import BASE, EXTENSION, exchange, expect, history, status
from desktop_smoke import ARTIFACTS, Client, U, enum_func, wait_for
from qa_desktop import checked, desktop_name, get_desktop, get_thread_id


DOWN, SPACE, ESC = 0x28, 0x20, 0x1B
START_SWITCH = (-231, 116)
CONFIRM = (209, 202)


class IncomingClient(Client):
    def __init__(self, binary, port):
        super().__init__(binary)
        self.proxy = f"http://127.0.0.1:{port}"

    def profile_settings(self):
        return super().profile_settings(
            concurrent=1, connections=1,
            extra={"network": {"proxy": self.proxy, "retries": 0},
                   "updates": {"automatic": False},
                   "system": {"clipboard_links": False}})

    def hit(self, offset):
        self.click(self.w / 2 + offset[0], self.hgt / 2 + offset[1])

    def snapshot(self, label):
        windows = []

        @enum_func
        def collect(hwnd, _):
            if U.IsWindowVisible(hwnd):
                title = c.create_unicode_buffer(256)
                U.GetWindowTextW(hwnd, title, len(title))
                if title.value == "Peregrine Falcon":
                    windows.append(hwnd)
            return True

        checked(U.EnumWindows(collect, 0))
        assert windows == [self.h], ("expected only the original window", windows)
        self.snap("multiple-" + label)
        # The sheet is drawn inside the main HWND. Keep a crop for checking
        # that dismissing it reveals the queue without a second sheet.
        with Image.open(ARTIFACTS / f"multiple-{label}.png") as frame:
            cx, cy = frame.width / 2, frame.height / 2
            return frame.convert("L").crop((
                round(cx - 253 * self.dpi), round(cy - 160 * self.dpi),
                round(cx + 253 * self.dpi), round(cy + 150 * self.dpi)))


def burst(app, label, *leaves):
    # A capture closes its native host after one reply. Avoid the per-capture
    # polling and animation delay in browser_bridge_v2.capture().
    receipts = []
    for leaf in leaves:
        assert app.proc.poll() is None
        reply, = exchange(app, dict(EXTENSION, op="capture", url=BASE + leaf))
        assert reply["ok"] is True, reply
        receipt = reply["receipt"]
        assert uuid.UUID(receipt).version == 4 and uuid.UUID(receipt).hex == receipt
        receipts.append(receipt)
    assert len(set(receipts)) == len(leaves), "each click needs its own receipt"
    paths = [app.data / "inbox" / f"capture-{rid}.json" for rid in receipts]
    wait_for(lambda: not any(path.exists() for path in paths), "all captures dequeued")
    time.sleep(2)
    app.snapshot(label)
    for rid in receipts:
        assert status(app, rid, "poll") == ["pending"]
    return receipts


def check_queue(app, *leaves):
    # Compare lists so duplicate admissions cannot be hidden by a dict or set.
    expected = sorted((BASE + leaf, "paused") for leaf in leaves)
    rows = history(app)
    assert rows == expected, ("SQLite history", rows, expected)
    path = app.data / "http" / "queue.json"
    entries = json.loads(path.read_bytes())["entries"] if path.exists() else []
    queued = sorted((e["task"]["source"], e["task"]["status"].lower()) for e in entries)
    assert queued == expected, ("HTTP queue", queued, expected)


def exercise(app):
    app.start()
    a, b = "alpha.zip", "bravo.zip"
    first, skipped, repeat = burst(app, "repeated", a, b, a)
    check_queue(app)
    app.key(DOWN)
    app.key(SPACE)  # Uncheck only B. Both A clicks share the first row.
    app.hit(START_SWITCH)
    app.snapshot("selected")
    check_queue(app)
    app.hit(CONFIRM)
    expect(app, first, "accepted")
    expect(app, repeat, "accepted")
    expect(app, skipped, "cancelled")
    check_queue(app, a)
    print("PASS one A task for two accepted clicks, unchecked B remains in the browser",
          flush=True)

    others = ("charlie.zip", "delta.zip", "echo.zip")
    all_selected = burst(app, "default-all", *others)
    check_queue(app, a)
    app.hit(START_SWITCH)
    app.hit(CONFIRM)  # No selection changes, just one confirmation for C, D, E.
    for rid in all_selected:
        expect(app, rid, "accepted")
    check_queue(app, a, *others)
    time.sleep(.55)
    queue_view = app.snapshot("queued")
    print("PASS one confirmation admitted all three default selections paused", flush=True)

    files = sorted(p.name for p in app.dest.iterdir())
    withdrawn, other, same = burst(app, "withdraw", "foxtrot.zip", "golf.zip", "foxtrot.zip")
    assert status(app, withdrawn, "cancel", "poll") == ["cancelled", "cancelled"]
    time.sleep(.65)  # Let the UI prune the first receipt while its duplicate remains.
    pending = app.snapshot("remaining")
    for rid in (other, same):
        assert status(app, rid, "poll") == ["pending"]
    check_queue(app, a, *others)
    app.key(ESC)
    for rid in (withdrawn, other, same):
        expect(app, rid, "cancelled")
    time.sleep(.55)
    dismissed = app.snapshot("dismissed")
    opened = ImageStat.Stat(ImageChops.difference(queue_view, pending)).mean[0]
    closed = ImageStat.Stat(ImageChops.difference(queue_view, dismissed)).mean[0]
    assert opened > 1 and closed < opened / 2, ("unexpected sheet after Esc", opened, closed)
    app.close()
    check_queue(app, a, *others)
    assert sorted(p.name for p in app.dest.iterdir()) == files, "cancelled batch created files"
    print("PASS withdrawing one click preserved the rest until a single Esc", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    args = parser.parse_args()
    desktop = desktop_name(checked(get_desktop(get_thread_id())))
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop):
        parser.error("Run through qa/qa_desktop.py on a private desktop")
    with socket.socket() as guard:
        guard.bind(("127.0.0.1", 0))
        guard.listen(8)
        app = IncomingClient(args.binary, guard.getsockname()[1])
        try:
            exercise(app)
        except Exception:
            if app.proc and app.proc.poll() is None and hasattr(app, "h"):
                app.snap("multiple-failure")
            if app.db.is_file():
                print("History", history(app), flush=True)
            raise
        finally:
            if app.proc and app.proc.poll() is None:
                app.proc.terminate()
                app.proc.wait(timeout=8)
        assert not select.select([guard], [], [], 0)[0], "paused jobs attempted a connection"
    print("PASS no proxy connections", flush=True)


if __name__ == "__main__":
    main()
