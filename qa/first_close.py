"""First window close, Ctrl-free keyboard handling and persistent tray/exit choices.

Run on qa_desktop.py with a temporary profile. No global input is sent.
"""
import contextlib
import ctypes as c
from ctypes import wintypes as w
import json
import sqlite3
import subprocess
import sys
import time

from desktop_smoke import Client, U, wait_for

U.IsIconic.argtypes = [w.HWND]
U.IsIconic.restype = w.BOOL
U.GetPropW.argtypes = [w.HWND, w.LPCWSTR]
U.GetPropW.restype = w.HANDLE

WM_CLOSE = 0x10
PREFERENCE = "PeregrineFalcon.CloseToTray"


def settings(app):
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        row = db.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()
    return json.loads(row[0]) if row else {}


def first_press(app):
    app.post(WM_CLOSE)
    time.sleep(.45)
    assert app.proc.poll() is None, "the first close exited without offering a choice"
    assert U.IsWindowVisible(app.h) and not U.IsIconic(app.h), "the first close hid the prompt"
    assert not settings(app).get("close_choice_made"), "opening the dialog must not commit"
    app.snap("close-choice")


def parked(app):
    return app.proc.poll() is None and (not U.IsWindowVisible(app.h) or U.IsIconic(app.h))


def exercise_exit(app):
    app.start(seed_close=False)
    first_press(app)
    app.post(WM_CLOSE)
    app.key(0x1b)
    assert app.proc.poll() is None and not parked(app)
    assert not settings(app).get("close_choice_made")
    app.snap("close-cancel")
    app.click(app.w - 28, 29)
    time.sleep(.2)
    app.key(0x28)  # Down selects exit.
    app.snap("close-exit")
    app.key(0x0d)
    assert app.proc.wait(timeout=8) == 0
    saved = settings(app)
    assert saved["close_to_tray"] is False and saved["close_choice_made"] is True
    app.start(seed_close=False)
    app.close()
    print("PASS Esc, repeated close, caption X, explicit exit and persistence", flush=True)


def wake(app):
    result = subprocess.run([str(app.exe)], env=app.child_env(), timeout=8, check=True)
    assert result.returncode == 0
    wait_for(lambda: U.IsWindowVisible(app.h) and not U.IsIconic(app.h), "restore same window")
    time.sleep(.32)


def exercise_tray(app):
    app.start("https://downloads.invalid/keep-this-draft.iso", seed_close=False)
    first_press(app)
    app.key(0x1b)
    app.snap("close-draft-cancel")
    app.post(0x112, 0xf060, 0)  # SC_CLOSE, as for Alt+F4.
    time.sleep(.35)
    app.key(0x0d)
    wait_for(lambda: parked(app), "default option keeps the process running")
    assert U.GetPropW(app.h, PREFERENCE)
    assert not app.read()
    saved = settings(app)
    assert saved["close_to_tray"] is True and saved["close_choice_made"] is True
    wake(app)
    app.snap("close-draft-restored")
    app.key(0x1b)
    time.sleep(.26)
    app.post(WM_CLOSE)
    wait_for(lambda: parked(app), "second close goes to tray without asking")
    wake(app)
    app.click(app.w - 173, 29)
    app.snap("close-setting-checked")
    app.click(app.w / 2 - 154, app.hgt / 2 + 212)
    app.click(app.w / 2 + 303, app.hgt / 2 + 212)
    wait_for(lambda: not U.GetPropW(app.h, PREFERENCE), "turn tray off in Settings")
    assert settings(app)["close_choice_made"] is True and settings(app)["close_to_tray"] is False
    app.close()
    print("PASS default tray, restore draft, second close, preference change", flush=True)


if __name__ == "__main__":
    for run in (exercise_exit, exercise_tray):
        client = Client(sys.argv[1])
        try:
            run(client)
        finally:
            # Only an instance started here with its own ephemeral PEREGRINE_HOME.
            if client.proc and client.proc.poll() is None:
                client.proc.terminate()
                client.proc.wait(timeout=8)
