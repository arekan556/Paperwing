"""Check link confirmations on a private, non-displayed Windows desktop.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/minimized_links.py app.exe

Use --browser-only for a release build. The full test needs --features
frame-trace and injects fixed samples into the test HWND only. No real browser,
clipboard, registration, global input or outbound connection is needed.
"""
from __future__ import annotations

import argparse
import re
import select
import socket
import time

from PIL import Image, ImageChops, ImageStat

from browser_bridge_v2 import capture, expect, history, status
from desktop_smoke import ARTIFACTS, U, wait_for
from qa_desktop import checked, desktop_name, get_desktop, get_thread_id
from tray_smoke import SC_MINIMIZE, WM_SYSCOMMAND, TrayClient


QA_CLIPBOARD = 0x8000 + 94
ESC = 0x1B


class LinkClient(TrayClient):
    def __init__(self, binary, port, browser_only):
        super().__init__(binary)
        self.proxy = f"http://127.0.0.1:{port}"
        self.browser_only = browser_only

    def profile_settings(self):
        # Client.start seeds gpui_settings before the first launch, including
        # the private download folder and an explicit exit-on-close choice.
        return super().profile_settings(
            concurrent=1, connections=1,
            extra={"network": {"proxy": self.proxy, "retries": 0},
                   "updates": {"automatic": False},
                   "system": {"clipboard_links": True}})

    def child_env(self):
        env = super().child_env()
        env["PEREGRINE_NO_CLIPBOARD"] = "1"
        for key in ("PEREGRINE_QA_CLIPBOARD_EVENTS", "PEREGRINE_CLIPBOARD_TRACE"):
            env.pop(key, None)
        if not self.browser_only:
            env.update(PEREGRINE_QA_CLIPBOARD_EVENTS="1", PEREGRINE_CLIPBOARD_TRACE="1")
        return env

    def parked(self):
        # visible() also verifies the original HWND still belongs to our PID.
        return not self.visible() or bool(U.IsIconic(self.h))

    def minimize(self, *, caption=False):
        assert not self.parked()
        if caption:
            self.click(self.w - 116, 29)
        else:
            self.post(WM_SYSCOMMAND, SC_MINIMIZE)
        wait_for(self.parked, "main window hidden or iconic")
        time.sleep(.24)
        assert self.visible() and U.IsIconic(self.h), "minimizing must retain the taskbar button"
        # A second SIZE_MINIMIZED must not destroy the saved GPUI frame callback.
        self.post(0x0005, 1, 0)

    def restored(self, reason):
        wait_for(lambda: not self.parked(), reason + " restored the original window", timeout=6)
        time.sleep(.35)  # Allow the sheet animation to settle before Esc or PrintWindow.
        assert not self.parked(), reason + " only briefly showed the window"

    def links_image(self, label):
        # The first checklist row is centered at y - 105 and is 54 px high.
        # This crop also covers the manual form's first line and leaves out
        # the source indicators, preflight footer, window caption and toasts.
        self.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as frame:
            x, y = frame.width / 2, frame.height / 2
            return frame.convert("L").crop((
                round(x - 175 * self.dpi), round(y - 130 * self.dpi),
                round(x + 175 * self.dpi), round(y - 80 * self.dpi)))

    def no_downloads(self):
        assert not history(self), "a link was admitted without confirmation"
        assert not any(self.dest.iterdir()), "a file appeared in the private download folder"


def difference(first, second):
    return ImageStat.Stat(ImageChops.difference(first, second)).mean[0]


def browser_cases(app):
    app.minimize(caption=True)
    receipt = capture(app, "clipboard-fixture.zip")
    app.restored("browser capture")
    reference = app.links_image("minimized-browser")
    app.key(ESC)
    expect(app, receipt, "cancelled")
    app.no_downloads()
    print("PASS minimized browser capture opened a cancellable confirmation", flush=True)

    app.click(90, 100)  # New task gives the links field focus.
    app.type("https://example.invalid/my-unsaved-manual-draft.iso")
    before = app.links_image("minimized-unsaved")
    app.minimize()  # A modal covers the caption, so use the system command.
    queued = capture(app, "next-browser-request.zip", browser="edge")
    app.restored("browser capture behind a draft")
    restored = app.links_image("minimized-preserved")
    assert status(app, queued, "poll") == ["pending"]
    app.key(ESC)
    time.sleep(.45)
    assert status(app, queued, "poll") == ["pending"], "the old draft was replaced"
    next_list = app.links_image("minimized-next")
    # Compare the actual typed text across minimize/restore. A blinking caret
    # can change a few pixels. The next URL must be visibly different.
    unchanged = difference(before, restored)
    changed = difference(before, next_list)
    assert changed > 1 and unchanged < changed / 2, (unchanged, changed)
    # Compare two checklist rows as well. A generic blank sheet must not
    # pass merely because it differs from the manual text field.
    other_link = difference(reference, next_list)
    assert other_link > 1, ("different URLs rendered alike", other_link)
    app.key(ESC)
    expect(app, queued, "cancelled")
    app.no_downloads()
    print("PASS unsaved text survived restore and Esc dismissed the two drafts in order", flush=True)
    return reference, other_link


def clipboard_case(app, reference, other_link):
    trace = app.data / "clipboard-confirmed.txt"
    app.minimize()
    app.post(QA_CLIPBOARD, 2)  # Ordinary prose must not reveal the window.
    deadline = time.monotonic() + 1.2
    while time.monotonic() < deadline:
        assert app.parked(), "ordinary text restored the window"
        time.sleep(.05)
    assert not trace.exists() or not trace.read_bytes()
    app.post(QA_CLIPBOARD, 1)  # Same URL as the first browser capture.
    app.restored("simulated clipboard link (requires frame-trace)")
    wait_for(lambda: trace.is_file() and trace.read_bytes(), "clipboard confirmation")
    actual = app.links_image("minimized-clipboard")
    app.key(ESC)
    time.sleep(.35)
    dismissed = app.links_image("minimized-dismissed")
    same_link = difference(reference, actual)
    closed = difference(reference, dismissed)
    assert same_link < min(other_link, closed) / 2, (same_link, other_link, closed)
    assert trace.read_text(encoding="utf-8").splitlines() == ["draft"]
    app.no_downloads()
    print("PASS ordinary text stayed minimized and a simulated link opened exactly once", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("--browser-only", action="store_true", help="skip frame-trace injection")
    args = parser.parse_args()
    desktop = desktop_name(checked(get_desktop(get_thread_id())))
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop):
        parser.error("Run through qa/qa_desktop.py on a private desktop")

    # Never forward a connection, even if an unconfirmed URL starts a transfer.
    with socket.socket() as guard:
        guard.bind(("127.0.0.1", 0))
        guard.listen(8)
        app = LinkClient(args.binary, guard.getsockname()[1], args.browser_only)
        assert not app.data.exists()
        try:
            app.start()
            reference, other_link = browser_cases(app)
            if not args.browser_only:
                clipboard_case(app, reference, other_link)
            app.close()
        finally:
            if app.proc and app.proc.poll() is None:
                app.proc.terminate()
                app.proc.wait(timeout=8)
        app.no_downloads()
        assert not select.select([guard], [], [], 0)[0], "an unconfirmed link attempted a transfer"
    print("PASS no downloads, output files or proxy connections", flush=True)


if __name__ == "__main__":
    main()
