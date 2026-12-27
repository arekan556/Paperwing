"""Window-only tray menu tests. No global keyboard or mouse events."""
import argparse
import ctypes as c
import ctypes.wintypes as w
import json
import sqlite3
import subprocess
import time

from tray_smoke import TrayClient, TRAY_CALLBACK, TRAY_ICON, tray_rect, U, enum_func
from desktop_smoke import wait_for

WM_CONTEXTMENU = 0x007B
WM_CLOSE = 0x0010
CLOSE_PREF = "PeregrineFalcon.CloseToTray"
U.EnumThreadWindows.argtypes = w.DWORD, enum_func, w.LPARAM
U.GetClassNameW.argtypes = w.HWND, w.LPWSTR, c.c_int
U.GetPropW.argtypes = w.HWND, w.LPCWSTR
U.GetPropW.restype = w.HANDLE
U.RemovePropW.argtypes = w.HWND, w.LPCWSTR
U.RegisterWindowMessageW.argtypes = (w.LPCWSTR,)


def popup(app):
    handles = []

    @enum_func
    def inspect(h, _):
        name = c.create_unicode_buffer(96)
        U.GetClassNameW(h, name, 96)
        if name.value == "#32768" and U.IsWindowVisible(h):
            handles.append(h)
        return True

    tid = U.GetWindowThreadProcessId(app.h, None)
    U.EnumThreadWindows(tid, inspect, 0)
    return handles[0] if handles else 0


def open_menu(app):
    # Exercise the native popup, using the tray notification delivered by Explorer.
    app.post(TRAY_CALLBACK, 380 | (360 << 16), (TRAY_ICON << 16) | WM_CONTEXTMENU)
    wait_for(lambda: popup(app), "native tray menu")


def menu_command(app, command_index):
    open_menu(app)
    # Native popup menus start with no selection. Down selects the first
    # enabled item, skipping separators, without touching the system cursor.
    for _ in range(command_index + 1):
        app.key(0x28)
    app.post(0x100, 0x0D, 1)
    wait_for(lambda: app.proc.poll() is not None or not popup(app), "tray menu dismiss")


def exercise(app):
    app.start()
    hwnd = app.h
    wait_for(lambda: tray_rect(hwnd), "notification icon on launch")
    app.click(app.w - 115, 29)
    wait_for(lambda: app.visible() and U.IsIconic(app.h), "minimize to the taskbar")
    second = subprocess.Popen([str(app.exe)], env=app.child_env())
    try:
        assert second.wait(timeout=5) == 0
    except subprocess.TimeoutExpired:
        # Only the newly started test process may own the error dialog.
        @enum_func
        def dismiss(h, _):
            pid = w.DWORD()
            U.GetWindowThreadProcessId(h, c.byref(pid))
            if pid.value == second.pid:
                U.PostMessageW(h, WM_CLOSE, 0, 0)
            return True
        U.EnumWindows(dismiss, 0)
        raise
    wait_for(lambda: app.visible() and not U.IsIconic(app.h), "second launch restored the initial instance")
    print("PASS second launch restores the original window")
    app.click(app.w - 173, 29)
    app.click(app.w / 2 - 154, app.hgt / 2 + 212)
    app.snap("tray-setting")
    app.click(app.w / 2 + 303, app.hgt / 2 + 212)
    wait_for(lambda: U.GetPropW(hwnd, CLOSE_PREF), "close-to-tray preference applied")
    with sqlite3.connect(app.db) as db:
        record = json.loads(db.execute("SELECT data FROM gpui_settings").fetchone()[0])
        assert record.get("close_to_tray") is True
        assert record.get("close_choice_made") is True
    db.close()
    app.click(app.w - 30, 29)
    wait_for(lambda: not app.visible(), "close button hides window")
    print("PASS saved close-to-tray preference and caption close")
    app.post(U.RegisterWindowMessageW("TaskbarCreated"))
    time.sleep(.2)
    assert tray_rect(hwnd) and not app.visible()
    print("PASS TaskbarCreated handling preserves hidden state")
    menu_command(app, 0)
    wait_for(app.visible, "show menu command")
    print("PASS context menu restores window")
    app.post(WM_CLOSE)
    wait_for(lambda: not app.visible(), "normal close hides to tray when enabled")
    menu_command(app, 1)
    assert app.proc.wait(timeout=10) == 0
    wait_for(lambda: tray_rect(hwnd) is None, "tray cleanup after explicit exit")
    print("PASS explicit menu exit overrides close-to-tray and removes icon")
    app.start()
    assert U.GetPropW(app.h, CLOSE_PREF)
    app.post(WM_CLOSE)
    wait_for(lambda: not app.visible(), "persistent preference on restart")
    app.restore()
    app.click(app.w - 173, 29)
    app.click(app.w / 2 - 154, app.hgt / 2 + 212)
    app.click(app.w / 2 + 303, app.hgt / 2 + 212)
    wait_for(lambda: not U.GetPropW(app.h, CLOSE_PREF), "exit on close restored")
    app.close()
    print("PASS close behavior can be switched back after a restart")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    client = TrayClient(parser.parse_args().binary)
    try:
        exercise(client)
    finally:
        if client.proc and client.proc.poll() is None:
            if popup(client):
                client.key(0x1B)
            U.RemovePropW(client.h, CLOSE_PREF)
            client.close()
