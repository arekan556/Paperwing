"""Exercise two-stage deletion in a real Paperwing window on a private desktop.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/purge_files.py app.exe

The test owns the profile, downloads, loopback origin and non-forwarding proxy.
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes as c
from ctypes import wintypes as w
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import sqlite3
import threading

from PIL import Image

from desktop_edges import EdgeCases, NamedFiles
from desktop_smoke import ARTIFACTS, SEG, TINY, app_window, wait_for
from qa_desktop import (api, checked, close_handle, desktop_name, get_desktop,
                        get_thread_id, k)


DONE = ("a-default.bin", "b-keep.bin", "c-locked.bin", "d-replaced.bin", "e-edited.bin")
FAILED = ("f-unrelated.bin", "g-missing.bin")
BODY = SEG[:TINY]


class Origin(NamedFiles):
    def reject(self):
        self.server.blocked.append((self.command, self.path))
        self.send_error(403)

    do_CONNECT = reject

    def do_GET(self):
        if self.path not in {"/" + name for name in DONE + FAILED}:
            return self.reject()
        self.server.requests.append(self.path)
        if self.path[1:] in FAILED:
            self.send_error(404)
        else:
            super().do_GET()


@contextlib.contextmanager
def exclusive(path):
    # GENERIC_READ, no sharing, OPEN_EXISTING. A Python reader typically
    # permits other readers, which would miss a failed preflight open.
    open_file = api(k, "CreateFileW", w.HANDLE, w.LPCWSTR, w.DWORD, w.DWORD,
                    w.LPVOID, w.DWORD, w.DWORD, w.HANDLE)
    handle = open_file(str(path), 0x80000000, 0, None, 3, 0, None)
    if handle == w.HANDLE(-1).value:
        raise c.WinError(c.get_last_error())
    try:
        yield
    finally:
        checked(close_handle(handle))


class PurgeClient(EdgeCases):
    def __init__(self, binary, origin):
        super().__init__(binary)
        self.origin = origin
        self._seed_profile(self.profile_settings(
            concurrent=3, connections=1,
            extra={"network": {"proxy": origin, "retries": 0, "public_trackers": False},
                   "updates": {"automatic": False}, "system": {"clipboard_links": False}},
        ), muted=True)

    def child_env(self):
        return dict(super().child_env(), HTTP_PROXY=self.origin, HTTPS_PROXY=self.origin,
                    ALL_PROXY=self.origin, NO_PROXY="localhost,127.0.0.1")

    def post(self, msg, a=0, b=0):
        if self.proc is None or self.proc.poll() is not None or app_window(self.proc.pid) != self.h:
            raise RuntimeError("Expected this test's live Paperwing window")
        super().post(msg, a, b)

    def history(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            rows = db.execute("SELECT name,gid,uri,status,meta FROM download_history").fetchall()
        result = {}
        for name, gid, uri, status, meta in rows:
            assert name in DONE + FAILED and name not in result, rows
            assert uri == self.origin + "/" + name and Path(json.loads(meta)["path"]) == self.dest / name
            result[name] = (gid, status, meta)
        return result

    def sort_trash(self):
        self.tab("trash")
        self.wait_for_trash()
        self.click(self.w - 113, 92)
        self.click(self.w - 131, 202)  # Ascending filename, even with tied timestamps.
        self.wait_for_trash()

    def checkbox(self, label):
        # Locate the blue check inside the body. The footer moves when the
        # name or warning wraps, and is located independently by red_bounds.
        with Image.open(ARTIFACTS / f"edge-{label}.png") as frame:
            cx, cy = frame.width / 2, frame.height / 2
            body = frame.crop(tuple(round(p) for p in (
                cx - 204 * self.dpi, cy - 78 * self.dpi,
                cx - 118 * self.dpi, cy + 78 * self.dpi))).convert("RGB")
            pixels = body.load()
            blue = []
            for y in range(body.height):
                for x in range(body.width):
                    r, g, b = pixels[x, y]
                    if b > r + 82 and b > g + 36:
                        blue.append((x, y))
        if len(blue) < 70 * self.dpi ** 2:
            return None
        xs, ys = zip(*blue)
        return (self.w / 2 - 204 + (min(xs) + max(xs)) / (2 * self.dpi),
                self.hgt / 2 - 78 + (min(ys) + max(ys)) / (2 * self.dpi))

    def wait_for_trash(self):
        # Cancellation leaves the database unchanged even during the exit
        # animation. Wait for the controls without repeating the delete action.
        def ready():
            with Image.open(self.photo("visible-trash")) as frame:
                return not self.missing_row_icons(frame, trash=True)
        wait_for(ready, "unobstructed Trash controls", timeout=8)

    def purge(self, label, *, keep=False, cancel=False, all_rows=False):
        if all_rows:
            self.click(377, 92)
        else:
            self.row_click("delete")
        label = "purge-" + label
        bounds = self.red_bounds(label, button=True)
        box = self.checkbox(label)
        assert box, (label, "delete local files must default to checked on every open")
        if keep:
            self.click(*box)
            label += "-unchecked"
            bounds = self.red_bounds(label, button=True)
            assert self.checkbox(label) is None, (label, "checkbox did not toggle")
        x0, y0, x1, y1 = bounds
        self.click(x0 - 38 if cancel else (x0 + x1) / 2, (y0 + y1) / 2)

    def expect_error(self, label, rows):
        # An unchanged database alone could mean the click missed the button.
        def alert():
            with Image.open(self.photo("purge-error-" + label)) as frame:
                area = (self.w / 2 - 320, self.hgt - 135, self.w / 2, self.hgt - 76)
                toast = frame.crop(tuple(round(n * self.dpi) for n in area)).convert("RGB")
                colors = toast.getcolors(toast.width * toast.height)
                return sum(n for n, (r, g, b) in colors if r > g + 65 and r > b + 40) > 8
        wait_for(alert, label + " error notification", timeout=4)
        assert self.history() == rows, (label, "failed deletion changed history")
        self.click(self.w / 2, self.hgt - 101)  # Dismiss before checking the next error.
        with Image.open(self.photo("purge-dismiss-" + label)) as frame:
            area = (214, 82, 235, 104)
            box = frame.crop(tuple(round(n * self.dpi) for n in area)).convert("RGB")
            colors = box.getcolors(box.width * box.height)
            # Clicking the alert must never select a row behind it and turn
            # Clear Trash into Restore Selected.
            blue = sum(n for n, (r, g, b) in colors if b > r + 96 and b > g + 40)
            assert blue < 25, (label, "dismissal selected a task under the alert", blue)


def exercise(app, server):
    app.start(*(app.origin + "/" + name for name in DONE + FAILED))
    app.click(app.w / 2 + 181, app.hgt / 2 + 188)
    app.expect_state({**dict.fromkeys(DONE, "complete"), **dict.fromkeys(FAILED, "error")},
                     "five completed transfers and two HTTP failures")
    requests = list(server.requests)
    assert set(requests) == {"/" + name for name in DONE + FAILED}
    files = dict.fromkeys(DONE, BODY)

    def intact():
        assert {p.name for p in app.dest.iterdir()} == files.keys()
        for name, content in files.items():
            assert (app.dest / name).read_bytes() == content, name
        assert not server.blocked and server.requests == requests, (server.blocked, server.requests)

    app.history()  # Verify every recorded output path before any deletion.
    for name in DONE:
        assert (app.dest / name).read_bytes() == BODY, name
    for name in FAILED:
        assert not (app.dest / name).exists(), name
    app.click(224, 92)
    app.key(0x2E)
    app.confirm("purge-archive-all")
    removed = dict.fromkeys(DONE + FAILED, "removed")
    app.expect_state(removed, "archive all tasks without deleting outputs")
    intact()
    default, keep, busy, replaced, edited = DONE
    app.sort_trash()
    app.row_click("restore")
    app.expect_state({**removed, default: "complete"}, "restore without another transfer")
    intact()
    app.tab("finished")
    app.row_click("delete")
    x0, y0, x1, y1 = app.red_bounds("purge-archive-one", button=True)
    x, y = app.w / 2 + 130, app.hgt / 2 + 84
    assert x0 <= x <= x1 and y0 <= y <= y1 and not app.checkbox("purge-archive-one")
    app.click(x, y)  # The original single-task archive action stays in place.
    app.expect_state(removed, "archive the restored file")
    intact()
    rows = app.history()
    app.close()
    app.start()
    assert app.history() == rows
    intact()
    app.sort_trash()

    def deleted(name, *, kept=False):
        rows.pop(name)
        removed.pop(name)
        if not kept:
            del files[name]
        app.expect_state(removed, "permanently deleted " + name)
        assert app.history() == rows
        intact()

    # Retain the original elsewhere. Match both size and mtime on the new file.
    path = app.dest / replaced
    original = app.root / "original.bin"
    before = path.stat()
    path.rename(original)
    files[replaced] = b"R" * TINY
    path.write_bytes(files[replaced])
    os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns))
    assert path.stat().st_ino != before.st_ino and path.stat().st_mtime_ns == before.st_mtime_ns
    app.purge("batch", all_rows=True)
    app.expect_error("batch", rows)
    intact()  # A later conflict must protect even the first, valid output.
    app.purge("cancel", keep=True, cancel=True)
    app.wait_for_trash()
    assert app.history() == rows
    intact()
    app.purge("default")
    deleted(default)
    app.purge("keep", keep=True)
    deleted(keep, kept=True)

    with exclusive(app.dest / busy):
        app.purge("locked")
        app.expect_error("locked", rows)
    intact()
    app.purge("retry")
    deleted(busy)
    app.purge("replaced")
    app.expect_error("replaced", rows)
    intact()
    app.purge("replaced-record", keep=True)
    deleted(replaced, kept=True)

    path = app.dest / edited
    before = path.stat()
    files[edited] = b"E" * TINY
    path.write_bytes(files[edited])
    os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns + 10_000_000_000))
    assert path.stat().st_ino == before.st_ino and path.stat().st_mtime_ns != before.st_mtime_ns
    app.purge("edited")
    app.expect_error("edited", rows)
    intact()
    app.purge("edited-record", keep=True)
    deleted(edited, kept=True)
    # The success notification must leave Clear Trash usable on narrow windows.

    # An unfinished task has no claim to a new file at its proposed path.
    files[FAILED[0]] = b"unrelated local data"
    (app.dest / FAILED[0]).write_bytes(files[FAILED[0]])
    app.purge("failed", all_rows=True)
    app.expect_state({}, "clear failed records with and without a same-name file")
    intact()
    app.close()
    app.start()
    app.expect_state({}, "no deleted task reappears on restart")
    app.close()
    intact()
    assert original.read_bytes() == BODY
    print("PASS two-stage removal, checkbox, protected files, failed batch and retry", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    args = parser.parse_args()
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop_name(checked(get_desktop(get_thread_id())))):
        parser.error("Run through qa/qa_desktop.py on a private desktop")
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        server.requests, server.blocked = [], []
        app = PurgeClient(args.binary, f"http://127.0.0.1:{server.server_port}")
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(app, server)
        except Exception:
            print("History", app.read(), "Requests", server.requests, server.blocked, flush=True)
            if app.proc and app.proc.poll() is None and hasattr(app, "h"):
                app.snap("purge-failure")
            raise
        finally:
            server.shutdown()
            app.close()


if __name__ == "__main__":
    main()
