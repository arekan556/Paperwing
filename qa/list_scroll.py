"""Windows list and small-window checks, using only an isolated client HWND.

    python -B -X utf8 qa/list_scroll.py <exe>
"""
import argparse
import contextlib
import ctypes as c
from ctypes import wintypes as w
import json
import select
import sqlite3
import time
from http.server import ThreadingHTTPServer

from PIL import Image, ImageChops
from desktop_smoke import ARTIFACTS, Client, Server, U, wait_for


U.GetWindowRect.argtypes = U.GetClientRect.argtypes = w.HWND, c.POINTER(w.RECT)
U.SetWindowPos.argtypes = w.HWND, w.HWND, w.INT, w.INT, w.INT, w.INT, w.UINT
U.ClientToScreen.argtypes = w.HWND, c.POINTER(w.POINT)


class ListClient(Client):
    def small_window(self):
        outer, inner = w.RECT(), w.RECT()
        assert U.GetWindowRect(self.h, c.byref(outer)) and U.GetClientRect(self.h, c.byref(inner))
        width = round(860 * self.dpi) + outer.right - outer.left - inner.right
        height = round(560 * self.dpi) + outer.bottom - outer.top - inner.bottom
        assert U.SetWindowPos(self.h, None, 0, 0, width, height, 0x16)  # Keep position, z-order, focus.
        time.sleep(.4)
        assert U.GetClientRect(self.h, c.byref(inner))
        self.w, self.hgt = round(inner.right / self.dpi), round(inner.bottom / self.dpi)
        assert abs(self.w - 860) <= 1 and abs(self.hgt - 560) <= 1, (self.w, self.hgt)

    def wheel(self, steps):
        p = w.POINT(round(425 * self.dpi), round(250 * self.dpi))
        self.post(0x200, 0, p.x | (p.y << 16))
        assert U.ClientToScreen(self.h, c.byref(p))
        screen = (p.x & 0xffff) | ((p.y & 0xffff) << 16)
        for _ in range(abs(steps)):
            self.post(0x20A, ((120 if steps > 0 else -120) & 0xffff) << 16, screen)
            time.sleep(.025)
        time.sleep(.35)

    def stripe(self, label, *, compact=None):
        self.snap(label)
        # Compare high-contrast ink in the name column. Ignore the scrollbar,
        # hover shading, button animations, language settings and timestamps.
        box = tuple(round(n * self.dpi) for n in (295, 135, 545, 470))
        with Image.open(ARTIFACTS / (label + ".png")) as image:
            # Only check aligned rows at the top. A wheel stop may clip the first row.
            if compact is not None:
                for index in (0, 1):
                    missing = self.missing_row_icons(image, index, compact=compact)
                    assert not missing, (label, index, missing)
            ink = image.crop(box).convert("L").point(lambda v: 255 if v < 155 else 0)
        assert ink.histogram()[255] > 100, label + " missing row text"
        return ink

    def compare(self, mode, *, compact=False):
        before = self.stripe(mode + "-top", compact=compact)
        self.wheel(-5)
        after = self.stripe(mode + "-down")
        assert ImageChops.difference(before, after).histogram()[255] > 100, mode + " did not scroll"
        self.wheel(9)
        restored = self.stripe(mode + "-return", compact=compact)
        assert ImageChops.difference(before, restored).histogram()[255] < 30, mode + " wrong top"
        print("PASS", mode, "wheel scroll and return to top", flush=True)
        return before

    def run(self, origin):
        self.start()
        self.close()
        settings = self.profile_settings(concurrent=1, connections=2,
                                         download_limit=131072, upload_limit=0)
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            db.execute("INSERT OR REPLACE INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
            db.commit()
        names = [f"{i:02d}-scroll-{chr(i + 65) * 5}.bin" for i in reversed(range(18))]
        self.start(*(origin + "/" + name for name in names))
        self.click(self.w / 2 - 223, self.hgt / 2 + 122)
        self.click(self.w / 2 + 181, self.hgt / 2 + 188)
        paused = dict.fromkeys(names, "paused")
        wait_for(lambda: self.read() == paused, "18 paused rows")
        time.sleep(3.1)  # Let the notification clear the sorting controls.
        self.click(self.w - 113, 92)
        self.click(self.w - 131, 202)  # 文件名称
        normal = self.compare("scroll-full")
        self.click(self.w - 39, 92)
        compact = self.compare("scroll-compact", compact=True)
        assert ImageChops.difference(normal, compact).histogram()[255] > 100
        self.small_window()
        self.tab("finished")
        self.snap("small-empty")
        self.click(self.w - 173, 29)
        self.snap("small-settings")
        self.key(0x1b)
        self.tab("downloading")
        self.stripe("small-queue", compact=True)
        assert self.read() == paused
        # Admitting a paused job reserves its private zero-length part file.
        # No destination data or checkpoint may have been written.
        reserved = list(self.dest.iterdir())
        assert len(reserved) == len(paused)
        assert all(p.match(".peregrine-falcon-http-*.part") and p.stat().st_size == 0
                   for p in reserved)
        print("PASS 860 x 560 empty view, preferences, return to 18 paused tasks", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    app = ListClient(parser.parse_args().binary)
    # Bind a private port, but never serve content. Any spontaneous request
    # would be queued on the socket and detected after the client exits.
    with ThreadingHTTPServer(("127.0.0.1", 0), Server) as server:
        try:
            app.run(f"http://127.0.0.1:{server.server_port}")
        finally:
            app.close()
        assert not select.select([server.socket], [], [], 0)[0], "unexpected connection"
        print("PASS no HTTP connection for paused tasks")
