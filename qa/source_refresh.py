"""Check stopped HTTP jobs and one explicit browser refresh on a private desktop.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/source_refresh.py app.exe

The same loopback server is the only origin and a non-forwarding proxy. The
native host receives a reserved HTTPS name without a real browser or clipboard.
"""
from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import re
import sqlite3
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from PIL import Image, ImageChops

from browser_bridge_v2 import EXTENSION, exchange, expect, saved_tasks, status
from desktop_smoke import ARTIFACTS, Client, wait_for
from qa_desktop import checked, desktop_name, get_desktop, get_thread_id


NAME = "refresh-case.bin"
OFFER = "https://downloads.invalid/renewed/" + NAME
MIB = 1024 * 1024
SIZE, PREFIX = 10 * MIB, 9 * MIB
OLD, NEW = b"A" * SIZE, b"B" * SIZE


class Origin(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reject(self):
        self.server.blocked.append((self.command, self.path))
        self.send_error(403)

    do_CONNECT = reject

    def do_GET(self):
        if self.path != "/" + NAME:
            return self.reject()
        version = self.server.version
        etag = f'"version-{version}"'
        body = OLD if version == 1 else NEW
        span = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        if self.headers.get("If-Range", etag) != etag:
            span = None
        start, end = (int(span[1]), int(span[2] or SIZE - 1)) if span else (0, SIZE - 1)
        self.server.calls.append((version, start, end))
        if not 0 <= start <= end < SIZE:
            self.send_error(416)
            return
        self.send_response(206 if span else 200)
        if span:
            self.send_header("Content-Range", f"bytes {start}-{end}/{SIZE}")
        self.send_header("ETag", etag)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(end - start + 1))
        self.end_headers()
        try:
            if version == 1 and start < PREFIX <= end:
                # Hold the last 10% until the app has acknowledged the pause.
                self.wfile.write(body[start:PREFIX])
                self.wfile.flush()
                self.server.sent.set()
                self.server.release.wait(30)
                start = PREFIX
            self.wfile.write(body[start:end + 1])
        except OSError:
            pass  # Probe dropped, or the application cancelled the old range.


class RefreshClient(Client):
    def __init__(self, binary, port):
        super().__init__(binary)
        self.proxy = f"http://127.0.0.1:{port}"
        self._seed_profile(self.profile_settings(
            concurrent=1, connections=1,
            extra={"network": {"proxy": self.proxy, "public_trackers": False, "retries": 0},
                   "updates": {"automatic": False}, "system": {"clipboard_links": False}},
        ), muted=True)

    def child_env(self):
        return dict(super().child_env(), HTTP_PROXY=self.proxy, HTTPS_PROXY=self.proxy,
                    ALL_PROXY=self.proxy, NO_PROXY="localhost,127.0.0.1")

    def hit(self, x, y):
        self.click(self.w / 2 + x, self.hgt / 2 + y)

    def editor(self):
        self.row_click("details")
        time.sleep(.28)
        self.hit(188, -225)  # Change link, to the left of Copy link.
        time.sleep(.32)

    def panel(self, label, *, warning=False):
        """Find the footer even if a localized explanation wraps to another line."""
        self.snap(label)
        with Image.open(ARTIFACTS / f"{label}.png") as frame:
            x, y = frame.width / 2, frame.height / 2
            rect = (x - 270 * self.dpi, y - 200 * self.dpi,
                    x + 270 * self.dpi, y + 200 * self.dpi)
            panel = frame.crop(tuple(map(round, rect))).convert("RGB").resize((540, 400))
        rows = []
        for y in range(270, 376):
            pixels = (panel.getpixel((x, y)) for x in range(447, 500))
            if sum(b > r + 85 and b > g + 38 for r, g, b in pixels) > 24:
                rows.append(y)
        assert len(rows) >= 18, (label, "no primary action in the link editor", rows)
        y = (rows[0] + rows[-1]) // 2
        if warning:
            # Only the conflict footer has a red destructive action.
            tile = panel.crop((178, y - 14, 320, y + 14))
            red = sum(n for n, (r, g, b) in tile.getcolors(tile.width * tile.height)
                      if r > g + 55 and r > b + 45)
            assert red > 25, (label, "restart confirmation absent", red)
        return panel, y - 200

    def rows(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            return {gid: (uri, state, total, json.loads(meta)["done"], added)
                    for gid, uri, state, total, meta, added in db.execute(
                        "SELECT gid,uri,status,total_length,meta,added_at FROM download_history")}

    def jobs(self):
        return {task["gid"]: task for task in saved_tasks(self)}


def field(panel, footer):
    # Crop the input glyphs without its border. Compare with a known rendering
    # of exactly this address, avoiding system-wide Copy or keyboard hooks.
    y = 200 + 91 - footer
    return panel.crop((34, y - 13, 495, y + 13)).convert("L").point(
        lambda value: 255 if value < 135 else 0)


def browser_refresh(app, server):
    before = list(server.calls)
    app.editor()
    empty = field(*app.panel("refresh-editor"))
    app.type(OFFER)
    reference = field(*app.panel("refresh-typed"))
    app.key(0x1B)
    time.sleep(.32)
    app.editor()
    app.hit(-164, 5)  # From browser.
    app.snap("refresh-armed")
    reply, = exchange(app, dict(EXTENSION, op="capture", url=OFFER))
    assert reply["ok"] and reply.get("receipt"), reply
    receipt = reply["receipt"]
    expect(app, receipt, "cancelled")  # The browser keeps its download.
    time.sleep(.35)
    offered = field(*app.panel("refresh-filled"))
    difference = lambda a, b: ImageChops.difference(a, b).histogram()[255]
    baseline = difference(reference, empty)
    delta = difference(reference, offered)
    assert baseline > 160 and delta < baseline * .25 + 30, ("editor text", baseline, delta)
    app.key(0x1B)
    time.sleep(.35)
    assert status(app, receipt, "poll") == ["cancelled"]
    assert not server.blocked and server.calls == before, (server.blocked, server.calls)
    print("PASS browser offer filled only the editor and left the browser download intact", flush=True)


def exercise(app, server):
    url = app.proxy + "/" + NAME
    app.start(url)
    app.hit(181, 188)
    app.wait(NAME, "active")
    assert server.sent.wait(8), server.calls
    app.tab("downloading")
    time.sleep(.45)
    app.row_click("primary")
    app.wait(NAME, "paused")
    server.release.set()
    job, = saved_tasks(app)
    gid = job["gid"]
    part = app.dest / f".peregrine-falcon-{gid}.part"
    checkpoint = part.with_suffix(".part.map")
    original_map = checkpoint.read_bytes()
    assert job["done"] == PREFIX and job["total"] == SIZE and part.read_bytes() == OLD[:PREFIX]
    assert job["source"] == url and job["path"] == str(app.dest / NAME)
    paused = app.rows()
    assert list(paused) == [gid] and paused[gid][:4] == (url, "paused", SIZE, PREFIX), paused
    app.snap("refresh-paused")

    def intact(expected):
        task = app.jobs()[gid]
        assert task["source"] == url and task["path"] == job["path"] and task["done"] == PREFIX
        assert task["status"].lower() == expected[1] and app.rows()[gid] == expected
        assert not (app.dest / NAME).exists()
        assert checkpoint.read_bytes() == original_map and part.read_bytes() == OLD[:PREFIX]
        assert not server.blocked, server.blocked

    browser_refresh(app, server)
    assert saved_tasks(app) == [job] and app.rows() == paused
    intact(paused[gid])

    server.version = 2
    app.row_click("primary")
    app.wait(NAME, "error")
    failed = app.rows()[gid]
    assert failed == (url, "error", SIZE, PREFIX, paused[gid][4]), failed
    intact(failed)
    app.snap("refresh-blocked")

    def conflict(label):
        app.editor()
        before = len(server.calls)
        app.hit(-16, 5)  # Verify the current URL.
        wait_for(lambda: len(server.calls) > before, "current address probe")
        time.sleep(.35)
        _, y = app.panel(label, warning=True)
        assert server.calls[before:] == [(2, 0, 0)], server.calls
        intact(failed)
        return y

    app.hit(196, conflict("refresh-keep"))  # Keep the old checkpoint.
    time.sleep(.35)
    assert len(app.jobs()) == 1 and len(app.rows()) == 1
    intact(failed)
    print("PASS version change stopped at 90%, cancellation preserved map, bytes and history", flush=True)

    app.hit(94, conflict("refresh-copy"))
    copy = app.dest / "副本" / NAME
    wait_for(lambda: copy.exists() and len(app.rows()) == 2, "independent copy")
    copy_id, = set(app.jobs()) - {gid}
    wait_for(lambda: app.rows()[copy_id][1] == "complete", "copy committed")
    assert app.jobs()[copy_id]["path"] == str(copy) and copy.read_bytes() == NEW
    intact(failed)
    print("PASS independent copy completed with a distinct ID and preserved the failed job", flush=True)

    app.tab("downloading")  # Only the original failed task is visible.
    time.sleep(.3)
    app.hit(-22, conflict("refresh-restart"))
    wait_for(lambda: app.rows()[gid][1:4] == ("paused", 0, 0), "acknowledged restart")
    assert app.jobs()[gid]["source"] == url and app.jobs()[gid]["path"] == job["path"]
    assert not checkpoint.exists() and part.stat().st_size == 0 and copy.read_bytes() == NEW
    time.sleep(.3)
    before = len(server.calls)
    app.row_click("primary")
    wait_for(lambda: app.rows()[gid][1] == "complete", "original completed from zero")
    final = (app.dest / NAME).read_bytes()
    assert final == NEW and copy.read_bytes() == NEW
    assert (2, 0, SIZE - 1) in server.calls[before:], server.calls
    assert not part.exists() and not checkpoint.exists()
    app.tab("finished")
    app.snap("refresh-complete")
    app.close()
    assert app.rows()[gid] == (url, "complete", SIZE, SIZE, paused[gid][4])
    assert set(app.rows()) == {gid, copy_id} and not server.blocked
    print("PASS confirmed restart kept the original ID, name and folder. SHA-256",
          hashlib.sha256(final).hexdigest(), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    args = parser.parse_args()
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop_name(checked(get_desktop(get_thread_id())))):
        parser.error("Run through qa/qa_desktop.py on a private desktop")
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        server.version = 1
        server.sent, server.release = threading.Event(), threading.Event()
        server.calls, server.blocked = [], []
        app = RefreshClient(args.binary, server.server_port)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(app, server)
        except Exception:
            print("Requests", server.calls, "Unexpected", server.blocked, flush=True)
            print("History", app.rows(), "Queue", saved_tasks(app), flush=True)
            if app.proc and app.proc.poll() is None and hasattr(app, "h"):
                app.snap("refresh-failure")
            raise
        finally:
            server.release.set()
            server.shutdown()
            app.close()


if __name__ == "__main__":
    main()
