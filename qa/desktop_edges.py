"""Additional window-only regression checks for Peregrine Falcon.

Invoke this next to desktop_smoke.py and gui-test.ps1 with the executable
path as the only argument. No keyboard, clipboard, or global mouse events.
The server, client profile and every download are local to this test run.
"""
from __future__ import annotations

import argparse
import contextlib
import json
import sqlite3
import threading
import time
from pathlib import Path
from urllib.parse import urlsplit

from PIL import Image

from desktop_smoke import Client, ARTIFACTS, READS, Server, ThreadingHTTPServer, wait_for


class NamedFiles(Server):
    """Keep HTTP names stable as a task changes from paused to downloading."""

    def send_header(self, key, value):
        if key.lower() == "content-disposition":
            name = Path(urlsplit(self.path).path).name
            value = f'attachment; filename="{name}"'
        super().send_header(key, value)


def check(condition: bool, message: str):
    if not condition:
        raise AssertionError(message)
    print("PASS", message, flush=True)


class EdgeCases(Client):
    def photo(self, label):
        label = "edge-" + label
        self.snap(label)
        return ARTIFACTS / (label + ".png")

    def red_bounds(self, label, *, button=False):
        # Measure the validation text or destructive confirmation inside
        # the app's own client area. Ignore icons along the outer frame.
        with Image.open(self.photo(label)) as picture:
            px = picture.load()
            cx, cy = picture.width // 2, picture.height // 2
            left = round(cx + (35 if button else -232) * self.dpi)
            right = round(cx + 223 * self.dpi)
            bottom = min(round(cy + (245 if label == "invalid-settings" else 192) * self.dpi), picture.height)
            hits = []
            for y in range(cy, bottom):
                for x in range(left, right):
                    r, g, b = px[x, y][:3]
                    if r > 155 and r > g + 58 and r > b + 41:
                        hits.append((x, y))
            check(len(hits) > (600 if button else 12), label + " is visible")
            xs, ys = zip(*hits)
            return tuple(value / self.dpi for value in (min(xs), min(ys), max(xs), max(ys)))

    def confirm(self, label, *, cancel=False):
        x0, y0, x1, y1 = self.red_bounds(label, button=True)
        self.click(x0 - 38 if cancel else (x0 + x1) / 2, (y0 + y1) / 2)

    def settings(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            row = db.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()
            return json.loads(row[0]) if row is not None else None

    def expect_state(self, expected, description):
        wait_for(lambda: self.read() == expected, description, timeout=6)
        time.sleep(0.25)
        check(self.read() == expected, description)

    def run(self, origin):
        self.start()
        mx, my = self.w / 2, self.hgt / 2
        self.click(90, 100)
        self.type("not-a-download")
        self.click(mx + 181, my + 188)
        self.red_bounds("invalid-url")
        check(not self.read() and not READS, "invalid links cannot create tasks or requests")
        self.key(0x1B)
        self.close()

        # Seed a test-only private download directory, before creating tasks.
        # It must never be necessary to select a user's real Downloads folder.
        fixture = self.profile_settings(concurrent=1, connections=2,
                                        download_limit=128 * 1024, upload_limit=0)
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            db.execute("INSERT OR REPLACE INTO gpui_settings(id,data) VALUES(1,?)",
                       (json.dumps(fixture),))
            db.commit()
        self.start()
        self.click(self.w - 173, 29)
        self.click(mx - 52, my - 51)
        self.type("999")
        self.click(mx + 303, my + 212)
        self.red_bounds("invalid-settings")
        check(self.settings() == fixture, "invalid preferences leave saved settings untouched")
        self.key(0x1B)
        self.click(self.w - 173, 29)
        self.click(mx - 52, my - 51)
        self.type("2")
        self.photo("valid-settings")
        self.click(mx + 303, my + 212)
        wait_for(lambda: self.settings()["concurrent"] > 1, "saving preferences", timeout=4)
        saved = self.settings()
        check(saved["concurrent"] == 12 and saved == dict(fixture, concurrent=12),
              "saving one setting preserves other values")
        self.close()
        names = ("keep.bin", "focus-b.bin", "focus-a.bin")
        self.start(*(f"{origin}/test/{name}" for name in names))
        check(self.settings() == saved, "preferences survive restart")
        self.click(mx - 223, my + 122)
        self.photo("add-paused")
        self.click(mx + 181, my + 188)
        paused = dict.fromkeys(names, "paused")
        self.expect_state(paused, "three new tasks admitted paused")
        check(not READS, "no speculative HTTP for a paused batch")
        self.click(self.w - 303, 29)
        self.type("focus")
        self.photo("filtered-before")
        self.click(379, 92)
        filtered = dict(paused, **{"focus-a.bin":"active", "focus-b.bin":"active"})
        self.expect_state(filtered, "bulk resume starts visible items only")
        self.photo("filtered-active")
        self.click(379, 92)
        self.expect_state(paused, "bulk pause stops the visible batch")
        check({path for path, _, _ in READS} == {"/test/focus-a.bin", "/test/focus-b.bin"},
              "hidden task never contacted the server")
        self.key(0x1B)
        self.click(self.w - 113, 92)
        self.photo("sort-menu")
        self.click(self.w - 131, 202)
        self.click(self.w - 39, 92)
        self.photo("compact-by-name")
        # Each row is 60 logical pixels when compact, versus 88 normally.
        # The second row under ascending filename sort must be focus-b.bin.
        self.row_click("primary", 1, compact=True)
        self.expect_state(dict(paused, **{"focus-b.bin":"active"}),
                          "compact second row addresses the name-sorted task")
        self.row_click("primary", 1, compact=True)
        self.expect_state(paused, "compact pause targets the original row")
        self.click(224, 92)
        self.key(0x2E)
        self.confirm("cancel-delete", cancel=True)
        self.expect_state(paused, "cancel deletion leaves every record in place")
        self.key(0x2E)
        self.confirm("accept-delete")
        removed = dict.fromkeys(names, "removed")
        self.expect_state(removed, "confirmed deletion moves only task records to trash")
        self.close()
        self.start()
        self.expect_state(removed, "trash survives restart without reactivating tasks")
        self.tab("trash")
        self.photo("trash-restored")
        self.click(377, 92)
        self.confirm("purge-trash")
        self.expect_state({}, "empty trash removes all three records")
        count = len(READS)
        self.close()
        self.start()
        self.expect_state({}, "deleted tasks stay deleted on next launch")
        check(self.settings() == saved and len(READS) == count,
              "settings retained and no transfer resurrected")
        self.photo("after-restart")
        check(not any(self.dest.iterdir()), "no leftover partial files in isolated destination")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    app = EdgeCases(parser.parse_args().binary)
    with ThreadingHTTPServer(("127.0.0.1", 0), NamedFiles) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            app.run("http://127.0.0.1:" + str(server.server_port))
        except Exception:
            if app.proc is not None and app.proc.poll() is None:
                app.photo("failure")
            if app.db.is_file():
                print(app.read(), app.settings(), READS[-8:], flush=True)
            raise
        finally:
            app.close()
            server.shutdown()

