"""Exercise Win32 file pickers on a dedicated Paperwing profile.

Only the test application's own modal windows receive messages. Never send
global input, read the clipboard, or accept a file in the cancellation tests.
"""
import contextlib
import ctypes as c
from ctypes import wintypes as w
import json
from pathlib import Path
import sqlite3
import sys

from desktop_smoke import Client, U, enum_func, wait_for
from settings_pages import switch

MANIFEST_TITLE = "选择签名更新清单 manifest.json"
FOLDER_TITLE = "选择下载目录"
TORRENT_TITLE = "选择 BT 种子"

U.GetWindowThreadProcessId.argtypes = (w.HWND, c.POINTER(w.DWORD))
U.GetClassNameW.argtypes = (w.HWND, w.LPWSTR, c.c_int)
U.GetWindowTextW.argtypes = (w.HWND, w.LPWSTR, c.c_int)
U.IsWindowVisible.argtypes = (w.HWND,)
U.IsWindowEnabled.argtypes = (w.HWND,)
U.EnumWindows.argtypes = (enum_func, w.LPARAM)


def check_alive(app, stage):
    code = app.proc.poll()
    if code is not None:
        log = app.root / "ui.err"
        detail = ""
        if log.is_file():
            detail = " ".join(log.read_text("utf-8", errors="replace").strip().splitlines()[:2])
        raise AssertionError(f"Application exited during {stage} (code {code}). {detail}")


def belongs_to(app, hwnd):
    pid = w.DWORD()
    return bool(hwnd and app.proc.poll() is None and
                U.GetWindowThreadProcessId(hwnd, c.byref(pid)) and pid.value == app.proc.pid)


def picker_handle(app, title):
    check_alive(app, title)
    dialogs = []

    @enum_func
    def visit(hwnd, _):
        if not belongs_to(app, hwnd) or not U.IsWindowVisible(hwnd):
            return True
        klass = c.create_unicode_buffer(64)
        name = c.create_unicode_buffer(256)
        if (U.GetClassNameW(hwnd, klass, len(klass)) and klass.value == "#32770"
                and U.GetWindowTextW(hwnd, name, len(name)) and name.value == title):
            dialogs.append(hwnd)
        return True

    U.EnumWindows(visit, 0)
    assert len(dialogs) <= 1, ("duplicate modal picker", title)
    return dialogs[0] if dialogs else None


@contextlib.contextmanager
def picker(app, title, dx, dy):
    """Click inside this child process and cancel any picker left open."""
    assert belongs_to(app, app.h) and not picker_handle(app, title)
    app.click(app.w / 2 + dx, app.hgt / 2 + dy)
    hwnd = wait_for(lambda: picker_handle(app, title), f"open {title}")
    try:
        assert belongs_to(app, hwnd)
        yield hwnd
    finally:
        if app.proc.poll() is None and picker_handle(app, title) == hwnd:
            if not U.PostMessageW(hwnd, 0x0010, 0, 0):  # WM_CLOSE
                raise c.WinError(c.get_last_error())
        wait_for(lambda: not picker_handle(app, title) and U.IsWindowEnabled(app.h),
                 f"dismiss {title} and re-enable the original window")
        check_alive(app, f"dismiss {title}")


def exercise(app):
    app.data.mkdir()
    schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
    settings = app.profile_settings(concurrent=3, connections=2)
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
        db.commit()

    def cancel(title, dx, dy):
        with picker(app, title, dx, dy):
            pass
        print("PASS opened and cancelled", title, flush=True)

    app.start()
    app.click(90, 100)
    app.snap("picker-new")
    cancel(TORRENT_TITLE, 188, -134)
    cancel(FOLDER_TITLE, 196, 82)
    app.snap("picker-new-cancelled")
    app.key(0x1B)
    app.click(app.w - 173, 29)
    cancel(FOLDER_TITLE, 317, -138)
    switch(app, "update")
    cancel(MANIFEST_TITLE, -16, -50)
    app.snap("picker-update-cancelled")
    app.key(0x1B)
    app.close()
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        assert json.loads(db.execute("SELECT data FROM gpui_settings").fetchone()[0]) == settings
        assert db.execute("SELECT COUNT(*) FROM download_history").fetchone() == (0,)
    assert not list(app.dest.iterdir())
    print("PASS no tasks, settings or files changed by cancellation", flush=True)


if __name__ == "__main__":
    client = Client(sys.argv[1])
    try:
        exercise(client)
    except Exception:
        if client.proc and client.proc.poll() is None:
            client.snap("picker-failure")
        raise
    finally:
        client.close()
