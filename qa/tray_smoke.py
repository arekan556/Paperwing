"""Verify taskbar minimization and tray restore on Windows with Explorer running.

Run python -B -X utf8 qa/tray_smoke.py <exe>. Only the isolated test
instance receives window messages. The test never clicks Explorer or the
user's notification area.
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes as c
import ctypes.wintypes as w
import json
import sqlite3
import threading

from desktop_smoke import (
    Client, NAME, READS, SEG, SIZE, Server, ThreadingHTTPServer, U,
    enum_func, wait_for,
)

WM_SYSCOMMAND = 0x0112
SC_MINIMIZE = 0xF020
TRAY_CALLBACK = 0x8000 + 61
TRAY_ICON = 1
NIN_SELECT = 0x0400


class IconIdentifier(c.Structure):
    if c.sizeof(c.c_void_p) == 4:
        _pack_ = 1
    _fields_ = [
        ("cbSize", w.DWORD),
        ("hWnd", w.HWND),
        ("uID", w.UINT),
        ("guidItem", c.c_ubyte * 16),
    ]


U.EnumWindows.argtypes = enum_func, w.LPARAM
U.GetWindowThreadProcessId.argtypes = w.HWND, c.POINTER(w.DWORD)
U.GetWindowTextW.argtypes = w.HWND, w.LPWSTR, c.c_int
U.GetClientRect.argtypes = w.HWND, c.POINTER(w.RECT)
U.GetDpiForWindow.argtypes = (w.HWND,)
U.IsWindowVisible.argtypes = (w.HWND,)
U.IsIconic.argtypes = (w.HWND,)
get_icon_rect = c.WinDLL("shell32").Shell_NotifyIconGetRect
get_icon_rect.argtypes = c.POINTER(IconIdentifier), c.POINTER(w.RECT)
# A negative HRESULT is expected while polling for icon creation or removal.
# Keep the signed integer instead of having ctypes raise an OSError.
get_icon_rect.restype = c.c_long


def tray_rect(hwnd):
    icon = IconIdentifier(c.sizeof(IconIdentifier), hwnd, TRAY_ICON)
    rect = w.RECT()
    # Overflow icons can have no visible bounds until the flyout opens.
    status = get_icon_rect(c.byref(icon), c.byref(rect))
    return rect if status >= 0 else None


class GatedServer(Server):
    """Hold all payload bytes until the test proves the window is hidden."""

    def end_headers(self):
        super().end_headers()
        if self.headers.get("Range") != "bytes=0-0":
            self.server.requested.set()
            if not self.server.release.wait(25):
                raise TimeoutError("Payload gate was not released")


class TrayClient(Client):
    def visible(self):
        pid = w.DWORD()
        U.GetWindowThreadProcessId(self.h, c.byref(pid))
        if self.proc.poll() is not None or pid.value != self.proc.pid:
            raise AssertionError("Test instance exited or lost its original window")
        return bool(U.IsWindowVisible(self.h))

    def restore(self):
        rect = wait_for(lambda: tray_rect(self.h), "Shell_NotifyIconGetRect")
        x, y = (rect.left + rect.right) // 2, (rect.top + rect.bottom) // 2
        # NOTIFYICON_VERSION_4 packs the screen point into wParam and the
        # notification code and icon ID into the low and high words of lParam.
        self.post(TRAY_CALLBACK, (x & 0xFFFF) | ((y & 0xFFFF) << 16),
                  (TRAY_ICON << 16) | NIN_SELECT)
        wait_for(lambda: self.visible() and not U.IsIconic(self.h), "tray restore")

    def exercise(self, server):
        # Start with a private profile configured to exit on close.
        self.start()
        self.close()
        settings = self.profile_settings(concurrent=1, connections=2,
                                         download_limit=0, upload_limit=0)
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            db.execute("INSERT OR REPLACE INTO gpui_settings(id,data) VALUES(1,?)",
                       (json.dumps(settings),))
            db.commit()

        self.start(f"http://127.0.0.1:{server.server_port}/test.bin")
        self.click(self.w / 2 + 181, self.hgt / 2 + 188)
        wait_for(server.requested.is_set, "loopback payload request")
        wait_for(lambda: "active" in self.read().values(), "active download")
        self.click(self.w - 115, 29)
        wait_for(lambda: self.visible() and U.IsIconic(self.h), "title-bar minimize retains taskbar button")
        wait_for(lambda: tray_rect(self.h), "registered notification icon")
        print("PASS title-bar minimize leaves the taskbar and notification icons available", flush=True)

        server.release.set()
        wait_for(lambda: self.read().get(NAME) == "complete", "background download")
        if not self.visible() or not U.IsIconic(self.h):
            raise AssertionError("A background transfer reopened the window")
        expected = (SEG * (1 + SIZE // len(SEG)))[:SIZE]
        if (self.dest / NAME).read_bytes() != expected:
            raise AssertionError("Incomplete or corrupted background transfer")
        print("PASS transfer completed byte-for-byte while minimized", flush=True)
        self.restore()
        print("PASS NIN_SELECT restores the same application window", flush=True)

        self.post(WM_SYSCOMMAND, SC_MINIMIZE)
        wait_for(lambda: self.visible() and U.IsIconic(self.h), "system minimize keeps taskbar button")
        self.post(WM_SYSCOMMAND, 0xf120)  # SC_RESTORE, the second taskbar click
        wait_for(lambda: self.visible() and not U.IsIconic(self.h), "taskbar restore")
        print("PASS taskbar minimize and taskbar restore", flush=True)
        old = self.h
        self.close()
        wait_for(lambda: tray_rect(old) is None, "icon removed on exit")
        print("PASS normal close removes tray icon", flush=True)

        requests = len(READS)
        self.start()
        if self.read() != {NAME: "complete"} or requests != len(READS):
            raise AssertionError("Relaunch lost or replayed a task in the test profile")
        self.close()
        print("PASS clean relaunch and preserved history", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    client = TrayClient(parser.parse_args().binary)
    with ThreadingHTTPServer(("127.0.0.1", 0), GatedServer) as server:
        server.requested = threading.Event()
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            client.exercise(server)
        finally:
            server.release.set()
            server.shutdown()
            client.close()
