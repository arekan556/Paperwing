"""Exercise both GPUI and Windows caption events on a private test window."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import time

from desktop_smoke import Client, U, wait_for

WM_SYSCOMMAND, SC_MINIMIZE, SC_RESTORE = 0x112, 0xF020, 0xF120
WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCLBUTTONDBLCLK = 0xA1, 0xA2, 0xA3
HTCAPTION, HTMAXBUTTON = 2, 9
REVEAL = 0x8000 + 62  # the application's second-launch and tray restore logic

U.GetWindowRect.argtypes = w.HWND, c.POINTER(w.RECT)
U.ClientToScreen.argtypes = w.HWND, c.POINTER(w.POINT)
U.IsZoomed.argtypes = (w.HWND,)
U.ShowWindowAsync.argtypes = w.HWND, c.c_int
U.SetWindowPos.argtypes = w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT
U.SendMessageTimeoutW.argtypes = (w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT,
                                 w.UINT, c.POINTER(c.c_size_t))


def rect(hwnd):
    r = w.RECT()
    assert U.GetWindowRect(hwnd, c.byref(r))
    return r.left, r.top, r.right, r.bottom


def pack(x, y):
    return (x & 0xFFFF) | ((y & 0xFFFF) << 16)


def press(app, path):
    bounds = w.RECT()
    assert U.GetClientRect(app.h, c.byref(bounds))
    dpi = U.GetDpiForWindow(app.h) / 96
    x = round(300 * dpi) if path == "title" else bounds.right - round(72 * dpi)
    y = round(29 * dpi)
    if path == "client":
        app.click(x / app.dpi, y / app.dpi)
        return
    pt = w.POINT(x, y)
    assert U.ClientToScreen(app.h, c.byref(pt))
    point = pack(pt.x, pt.y)
    app.post(0x200, 0, pack(x, y))  # hover the caption before a non-client press
    time.sleep(.10)
    hit = c.c_size_t()
    assert U.SendMessageTimeoutW(app.h, 0x84, 0, point, 2, 2500, c.byref(hit))
    expected = HTCAPTION if path == "title" else HTMAXBUTTON
    assert hit.value == expected, (path, hit.value, expected)
    if path == "title":
        app.post(WM_NCLBUTTONDBLCLK, HTCAPTION, point)
        app.post(WM_NCLBUTTONUP, HTCAPTION, point)
    else:
        app.post(WM_NCLBUTTONDOWN, HTMAXBUTTON, point)
        time.sleep(.05)
        if path == "cancel":
            app.post(0x200, 1, pack(round(300 * dpi), y))
            time.sleep(.05)
            app.post(WM_NCLBUTTONUP, HTCAPTION, pack(pt.x - x + round(300 * dpi), pt.y))
            return
        app.post(WM_NCLBUTTONUP, HTMAXBUTTON, point)


def exercise(app):
    app.seed_loopback()
    app.start()
    h = app.h
    # Move the window away from the app's default rectangle. A hard-coded
    # reset to the launch size should fail this check.
    assert U.SetWindowPos(h, None, 39, 51, round(932*app.dpi), round(600*app.dpi), 0x14)
    time.sleep(.3)
    normal = rect(h)
    assert not U.IsZoomed(h)
    press(app, "cancel")
    time.sleep(.3)
    assert not U.IsZoomed(h) and rect(h) == normal
    print("PASS release outside maximize button", flush=True)
    for start, end, via in [
        ("client", "client", None),
        ("native", "native", None),
        ("title", "title", None),
        ("native", "client", "minimize"),
        ("title", "native", "hide"),
    ]:
        press(app, start)
        wait_for(lambda: U.IsZoomed(h), "maximize via " + start)
        time.sleep(.3)
        assert U.IsZoomed(h) and rect(h) != normal
        if via == "minimize":
            app.post(WM_SYSCOMMAND, SC_MINIMIZE)
            wait_for(lambda: U.IsIconic(h), "minimize zoomed window")
            app.post(WM_SYSCOMMAND, SC_RESTORE)
        elif via == "hide":
            # The isolated desktop has no Explorer. Exercise the same hidden
            # HWND and REVEAL path without installing an icon in the real tray.
            assert U.ShowWindowAsync(h, 0)
            wait_for(lambda: not U.IsWindowVisible(h), "hide zoomed window")
            app.post(REVEAL)
        wait_for(lambda: U.IsWindowVisible(h) and not U.IsIconic(h) and U.IsZoomed(h),
                 "return to maximized state")
        time.sleep(.25)
        press(app, end)
        wait_for(lambda: not U.IsZoomed(h), f"restore via {end} after {start}", timeout=3)
        time.sleep(.3)
        assert U.IsWindowVisible(h) and not U.IsIconic(h) and not U.IsZoomed(h)
        assert rect(h) == normal, (normal, rect(h))
        print("PASS", start, via or "direct", end, normal, flush=True)
    press(app, "native")
    wait_for(lambda: U.IsZoomed(h), "zoom before cancelled restore")
    time.sleep(.3)
    press(app, "cancel")
    time.sleep(.3)
    assert U.IsZoomed(h)
    press(app, "client")
    wait_for(lambda: not U.IsZoomed(h), "restore after cancelled click")
    time.sleep(.3)
    assert rect(h) == normal
    print("PASS release outside restore button, then restore", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    client = Client(parser.parse_args().binary)
    try:
        exercise(client)
    finally:
        client.close()
