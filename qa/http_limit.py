"""Change one HTTP task's ceiling on a private QA desktop using only loopback.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/http_limit.py <exe>
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from PIL import Image

from desktop_smoke import ARTIFACTS, wait_for
from list_scroll import ListClient
from qa_desktop import checked, desktop_name, get_desktop, get_thread_id


GID = "http-" + "d" * 32
NAME = "task-limit.bin"
MIB = 1024 * 1024
DATA = b"".join(bytes([65+i]) * MIB for i in range(4))
# Centers of the six choices in the existing status section at 860 x 560.
POS = {None: 184, 1: 220, 2: 250, 4: 280, 8: 310, 16: 340}


class Source(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reject(self):
        self.server.blocked.append((self.command, self.path))
        self.send_error(403)

    do_CONNECT = reject

    def do_GET(self):
        if self.path != "/" + NAME:
            return self.reject()
        bounds = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("Range", ""))
        if not bounds:
            return self.reject()
        start, end = int(bounds[1]), int(bounds[2]) + 1
        if not 0 <= start < end <= len(DATA):
            return self.reject()
        probe = (start, end) == (0, 1)
        if not probe and self.headers.get("If-Range") != '"stable"':
            return self.reject()
        self.server.calls.append((start, end))
        self.send_response(206)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Range", f"bytes {start}-{end - 1}/{len(DATA)}")
        self.send_header("Content-Length", str(end - start))
        self.send_header("ETag", '"stable"')
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            if not probe and not self.server.free.is_set():
                cut = min(start + 8192, end)
                self.wfile.write(DATA[start:cut])
                self.wfile.flush()
                release = threading.Event()
                sent = threading.Event()
                self.server.held.append((start, end, release, sent))
                if not release.wait(60):
                    return
                self.wfile.write(DATA[cut:end])
                self.wfile.flush()
                sent.set()
            else:
                self.wfile.write(DATA[start:end])
        except OSError:
            pass  # A paused body or discarded one-byte probe is expected.


class LimitClient(ListClient):
    def __init__(self, binary, port):
        super().__init__(binary)
        self.origin = f"http://127.0.0.1:{port}"
        self._seed_profile(self.profile_settings(
            concurrent=1, connections=4,
            extra={"network": {"proxy": self.origin, "public_trackers": False,
                               "retries": 0, "idle_timeout_s": 90},
                   "updates": {"automatic": False}, "system": {"clipboard_links": False}},
        ), muted=True)
        self.queue = self.data / "http" / "queue.json"
        self.queue.parent.mkdir()
        self.part = self.dest / f".peregrine-falcon-{GID}.part"
        self.part.touch()
        task = dict(gid=GID, source=self.origin + "/" + NAME, name=NAME,
                    path=str(self.dest / NAME), status="Paused", total=0, done=0,
                    speed=0, upload=0, connections=0, error="", created=int(time.time()))
        entry = dict(task=task, directory=str(self.dest), filename=NAME)
        self.queue.write_text(json.dumps(dict(version=1, entries=[entry])), encoding="utf-8")

    def child_env(self):
        return dict(super().child_env(), HTTP_PROXY=self.origin, HTTPS_PROXY=self.origin,
                    ALL_PROXY=self.origin, NO_PROXY="localhost,127.0.0.1")

    def task(self):
        entry, = json.loads(self.queue.read_bytes())["entries"]
        task = entry["task"]
        assert task["gid"] == GID and task["source"] == self.origin + "/" + NAME
        return task

    def open_paused(self):
        self.start()
        self.small_window()
        self.wait(NAME, "paused")
        self.tab("downloading")
        time.sleep(.3)

    def details(self):
        self.row_click("details")
        time.sleep(.35)

    def dismiss(self):
        self.key(0x1B)
        time.sleep(.35)

    def choose(self, value):
        self.click(self.w / 2 + POS[value], self.hgt / 2 + 22)
        wait_for(lambda: self.task().get("http_limit") == value, f"persist {value!r}")
        time.sleep(.3)

    def selected(self, value, label):
        assert self.task().get("http_limit") == value
        self.snap(label)
        with Image.open(ARTIFACTS / f"{label}.png") as frame:
            chosen = []
            for key, dx in POS.items():
                x, y = frame.width / 2 + dx * self.dpi, frame.height / 2 + 22 * self.dpi
                w, h = 10 * self.dpi, 8 * self.dpi
                rect = tuple(round(p) for p in (x-w, y-h, x+w, y+h))
                chip = frame.crop(rect).convert("RGB")
                blue = sum(n for n, (r, g, b) in chip.getcolors(chip.width * chip.height)
                           if b > r + 82 and b > g + 45)
                if blue > chip.width * chip.height * .38:
                    chosen.append(key)
            assert chosen == [value], (label, chosen, value)


def exercise(app, server):
    app.open_paused()
    app.details()
    app.selected(None, "http-limit-automatic")
    app.choose(1)
    app.selected(1, "http-limit-one")
    app.close()
    assert not server.calls

    app.open_paused()
    app.details()
    app.selected(1, "http-limit-restarted")
    app.dismiss()
    app.row_click("primary")
    app.wait(NAME, "active")
    wait_for(lambda: len(server.held) == 1, "single lane")
    app.details()
    assert len(server.held) == 1 and server.held[0][:2] == (0, MIB), server.calls

    # Raising the limit must open another range without a second probe.
    app.choose(2)
    wait_for(lambda: len(server.held) == 2, "raise to two")
    app.selected(2, "http-limit-live-two")
    app.choose(1)
    server.held[0][2].set()
    assert server.held[0][3].wait(5)
    app.selected(1, "http-limit-live-one")
    assert len(server.held) == 2, server.calls
    app.choose(None)
    wait_for(lambda: len(server.held) == 3, "return to automatic")
    app.selected(None, "http-limit-live-auto")
    assert server.calls.count((0, 1)) == 1, server.calls
    app.dismiss()
    app.row_click("primary")
    app.wait(NAME, "paused")
    assert app.task()["done"] >= MIB and app.part.read_bytes()[:MIB] == DATA[:MIB]
    checkpoint = app.part.with_suffix(".part.map")
    prior = checkpoint.read_bytes(), app.part.read_bytes()
    for _, _, release, _ in server.held:
        release.set()

    app.details()
    for option in (4, 8, 16, 2):
        app.choose(option)
    assert prior == (checkpoint.read_bytes(), app.part.read_bytes())
    app.close()
    app.open_paused()
    app.details()
    app.selected(2, "http-limit-checkpoint")
    app.choose(None)
    assert prior == (checkpoint.read_bytes(), app.part.read_bytes())
    app.dismiss()
    server.free.set()
    before = len(server.calls)
    app.row_click("primary")
    app.wait(NAME, "complete")
    resumed = server.calls[before:]
    assert resumed[0] == (0, 1) and all(a >= MIB for a, _ in resumed[1:]), resumed
    final = (app.dest / NAME).read_bytes()
    assert final == DATA and not server.blocked
    assert not app.part.exists() and not checkpoint.exists()
    assert app.task().get("http_limit") is None
    print("PASS live HTTP limits, automatic, restart and retained checkpoint. SHA-256",
          hashlib.sha256(final).hexdigest(), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    args = parser.parse_args()
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop_name(checked(get_desktop(get_thread_id())))):
        parser.error("Run through qa/qa_desktop.py on a private desktop")
    with ThreadingHTTPServer(("127.0.0.1", 0), Source) as server:
        server.blocked, server.calls, server.held = [], [], []
        server.free = threading.Event()
        app = LimitClient(args.binary, server.server_port)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(app, server)
        except Exception:
            print("Requests", server.calls, "Blocked", server.blocked, "Task", app.task(), flush=True)
            if app.proc and app.proc.poll() is None and hasattr(app, "h"):
                app.snap("http-limit-failure")
            raise
        finally:
            server.free.set()
            for _, _, release, _ in server.held:
                release.set()
            server.shutdown()
            app.close()


if __name__ == "__main__":
    main()
