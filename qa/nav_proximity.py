"""Check the real GPUI navigation and footer on a private Windows desktop.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/nav_proximity.py <exe>

Only the spawned, muted test profile receives input. Capture its client area
directly with PrintWindow so the pointer stays at the requested position.
"""
import contextlib
import ctypes as c
from ctypes import wintypes as w
import re
import sys
import time

from PIL import Image, ImageChops, ImageStat
from desktop_smoke import ARTIFACTS, Client, TAB_Y, U, app_window
import qa_desktop
from qa_desktop import api, checked

WM_MOUSEMOVE = 0x200
G = c.WinDLL("gdi32", use_last_error=True)
api(G, "CreateCompatibleDC", w.HDC, w.HDC)
api(G, "CreateDIBSection", w.HBITMAP, w.HDC, w.LPVOID, w.UINT, c.POINTER(w.LPVOID), w.HANDLE, w.DWORD)
api(G, "SelectObject", w.HANDLE, w.HDC, w.HANDLE)
api(G, "DeleteObject", w.BOOL, w.HANDLE)
api(G, "DeleteDC", w.BOOL, w.HDC)
api(G, "GdiFlush", w.BOOL)
api(U, "PrintWindow", w.BOOL, w.HWND, w.HDC, w.UINT)
api(U, "GetWindowThreadProcessId", w.DWORD, w.HWND, c.POINTER(w.DWORD))
U.GetWindowRect.argtypes = U.GetClientRect.argtypes = w.HWND, c.POINTER(w.RECT)
U.SetWindowPos.argtypes = w.HWND, w.HWND, w.INT, w.INT, w.INT, w.INT, w.UINT


def blue(area):
    # A neutral brightness change contributes zero. Avoid icons and text.
    red, green, blue = ImageStat.Stat(area).mean
    return blue - (red + green) / 2


def change(before, after):
    return sum(ImageStat.Stat(ImageChops.difference(before, after)).mean) / 3


class Probe(Client):
    def post(self, msg, a=0, b=0):
        owner = w.DWORD()
        checked(U.GetWindowThreadProcessId(self.h, c.byref(owner)))
        if owner.value != self.proc.pid:
            raise RuntimeError("Test HWND changed owner")
        super().post(msg, a, b)

    def frame(self, label, x, y):
        point = round(x * self.dpi) | (round(y * self.dpi) << 16)
        self.post(WM_MOUSEMOVE, 0, point)
        time.sleep(.5)  # Allow the hover, fade or sheet transition to settle.
        return self.capture_frame(label)

    def capture_frame(self, label):
        """Capture just our client without moving the pointer or waiting."""
        if self.proc.poll() is not None or app_window(self.proc.pid) != self.h:
            raise RuntimeError("Missing the private test window")
        width, height = self.width_px, self.height_px
        # Top-down 32-bit BI_RGB. No desktop DC or screen capture fallback.
        header = (c.c_int32 * 10)(40, width, -height, (32 << 16) | 1)
        bits = w.LPVOID()
        with contextlib.ExitStack() as cleanup:
            dc = checked(G.CreateCompatibleDC(None))
            cleanup.callback(G.DeleteDC, dc)
            bmp = checked(G.CreateDIBSection(dc, header, 0, c.byref(bits), None, 0))
            cleanup.callback(G.DeleteObject, bmp)
            previous = checked(G.SelectObject(dc, bmp))
            cleanup.callback(G.SelectObject, dc, previous)
            checked(U.PrintWindow(self.h, dc, 3))  # PW_CLIENTONLY | PW_RENDERFULLCONTENT
            checked(G.GdiFlush())
            data = c.string_at(bits.value, width * height * 4)
        image = Image.frombytes("RGB", (width, height), data, "raw", "BGRX")
        image.save(ARTIFACTS / f"{self.w}x{self.hgt}-{label}.png")
        return image

    def area(self, frame, *box):
        return frame.crop(tuple(round(n * self.dpi) for n in box))

    def dimensions(self, narrow=False):
        inner, outer = w.RECT(), w.RECT()
        checked(U.GetClientRect(self.h, c.byref(inner)))
        if narrow:
            checked(U.GetWindowRect(self.h, c.byref(outer)))
            width = round(860 * self.dpi) + outer.right - outer.left - inner.right
            height = round(560 * self.dpi) + outer.bottom - outer.top - inner.bottom
            # Keep position, z-order and activation of this private HWND.
            checked(U.SetWindowPos(self.h, None, 0, 0, width, height, 0x16))
            time.sleep(.4)
            checked(U.GetClientRect(self.h, c.byref(inner)))
        self.width_px, self.height_px = inner.right, inner.bottom
        self.dpi = U.GetDpiForWindow(self.h) / 96
        self.w, self.hgt = round(inner.right / self.dpi), round(inner.bottom / self.dpi)
        if narrow:
            assert abs(self.w - 860) <= 1 and abs(self.hgt - 560) <= 1, (self.w, self.hgt)
        print(f"Testing {self.w}x{self.hgt} at {self.dpi:.0%}")

    def check(self, ok, message):
        if not ok:
            self.failures.append(f"{self.w}x{self.hgt}: {message}")

    def navigation(self):
        far_x, near_x, inside_x = self.w / 2, 206, 93
        target = TAB_Y["downloading"]
        far = self.frame("far", far_x, target)

        def levels(frame):
            return {key: blue(self.area(frame, 120, y - 8, 164, y + 8))
                    for key, y in TAB_Y.items()}

        def markers(frame):
            # Only the selected row has a narrow blue stripe at its left edge.
            return {key: blue(self.area(frame, 18, y - 5, 21, y + 5))
                    - blue(self.area(frame, 23, y - 5, 26, y + 5))
                    for key, y in TAB_Y.items()}

        initial = levels(far)
        stripe = markers(far)["all"]
        self.check(stripe > 10, f"missing initial selection stripe ({stripe:.2f})")
        print("Baseline blue", {k: round(v, 2) for k, v in initial.items()})
        for row in ("downloading", "all"):
            prev = 0
            for label, x in (("near", near_x), ("inside", inside_x)):
                shot = self.frame(f"{row}-{label}", x, TAB_Y[row])
                selected = [key for key, v in markers(shot).items() if v > stripe / 2]
                self.check(selected == ["all"], f"{row} {label} selected {selected}")
                delta = {key: v - initial[key] for key, v in levels(shot).items()}
                print(f"{row} {label} blue gain", {k: round(v, 2) for k, v in delta.items()})
                gain = delta[row]
                others = max(v for key, v in delta.items() if key != row)
                self.check(gain > prev + 1, f"{row} {label} blue gain {gain:.2f} vs {prev:.2f}")
                self.check(gain > others + .5, f"{row} {label} is not the strongest response")
                prev = gain
            reset = self.frame(f"{row}-reset", far_x, TAB_Y[row])
            box = (14, TAB_Y["all"] - 20, 178, TAB_Y["trash"] + 20)
            residual = change(self.area(far, *box), self.area(reset, *box))
            print(f"{row} fade residual {residual:.3f}")
            self.check(residual < .6, f"{row} did not fade back ({residual:.2f})")
        return far

    def footer(self, frame):
        # Detect the bright lower rim against its own shadow. The panel's
        # outer border (11 DIP from the bottom) is outside the search band.
        def edge(left, right):
            band = self.area(frame, left, self.hgt - 30, right, self.hgt - 15).convert("L")
            light = [ImageStat.Stat(band.crop((0, y, band.width, y + 1))).mean[0]
                     for y in range(band.height)]
            return max((light[y] - light[y + 1], 30 - y / self.dpi)
                       for y in range(len(light) - 1))

        # At the two rounded ends the lower rim turns upward before the edge.
        for name, start, inward in (("left", 202, 1), ("right", self.w - 21, -1)):
            def sample(a, b):
                return edge(*sorted((start + inward * a, start + inward * b)))

            strength, bottom = sample(17, 32)
            corner_strength, corner = sample(2, 4)
            print(f"{name} lower rim {bottom:.1f} DIP ({strength:.1f}), "
                  f"corner {corner:.1f} DIP ({corner_strength:.1f})")
            self.check(strength > 2 and corner_strength > 1 and corner > bottom + 1,
                       f"missing inset rounded footer at {name} end")

    def settings(self, far):
        cx, cy = self.w / 2, self.hgt / 2
        # Keep both pointer locations outside the sheet even at minimum width.
        backdrop = (14, 180, min(152, cx - 385), 240)
        body = (cx - 345, cy - 95, cx + 335, cy + 105)

        def diff(a, b, box):
            return change(self.area(a, *box), self.area(b, *box))

        self.click(self.w - 173, 29)
        gear = self.frame("settings", 32, 395)
        self.check(diff(far, gear, body) > 3, "settings did not open")
        over = self.frame("settings-over-nav", 32, TAB_Y["downloading"])
        drift = diff(gear, over, backdrop)
        self.check(drift < .5, f"navigation lit behind settings ({drift:.2f})")
        self.key(0x1B)
        closed = self.frame("settings-closed", 32, 395)
        self.check(diff(far, closed, backdrop) < .6, "settings did not close")
        self.click(self.w - 180, self.hgt - 43)
        limits = self.frame("limits", 32, 395)
        distance = diff(gear, limits, body)
        print(f"Settings backdrop change {drift:.3f}, limits page difference {distance:.3f}")
        self.check(distance < .6, f"limits button did not open download settings ({distance:.2f})")
        self.key(0x1B)

    def run(self):
        self.failures = []
        self.seed_loopback()
        self.start()
        for narrow in (False, True):
            self.dimensions(narrow)
            far = self.navigation()
            self.footer(far)
            self.settings(far)
        assert not self.read()
        if self.failures:
            raise AssertionError("\n" + "\n".join(self.failures))
        print("PASS graded proximity, selection, fade, inset footer, settings and limits")


if __name__ == "__main__":
    desktop = qa_desktop.get_desktop(qa_desktop.get_thread_id())
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", qa_desktop.desktop_name(desktop)):
        raise SystemExit("Launch through qa/qa_desktop.py on a private QA desktop")
    client = Probe(sys.argv[1])
    try:
        client.run()
    finally:
        client.close()
