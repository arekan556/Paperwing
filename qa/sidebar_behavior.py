"""Regression checks for the Windows sidebar in the running Paperwing app.

Run through qa_desktop.py with a fresh, hidden desktop. All fixtures, captures
and downloads use desktop_smoke's temporary directory. Only the loopback file
named alpha.mp4 should ever be fetched. No desktop-wide input or clipboard.
"""
import ctypes as c
from ctypes import wintypes as w
from http.server import ThreadingHTTPServer
import os
import re
import sys
import threading
import time

from PIL import ImageChops

from desktop_edges import NamedFiles
from desktop_smoke import READS, SEG, TAB_Y, TINY, U, wait_for
from nav_proximity import Probe, qa_desktop
from qa_desktop import api, checked

attach = api(U, "AttachThreadInput", w.BOOL, w.DWORD, w.DWORD, w.BOOL)
get_focus = api(U, "GetFocus", w.HWND)
keyboard_state = api(U, "GetKeyboardState", w.BOOL, c.POINTER(w.BYTE))
set_keyboard_state = api(U, "SetKeyboardState", w.BOOL, c.POINTER(w.BYTE))
send = api(U, "SendMessageTimeoutW", c.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM,
           w.UINT, w.UINT, c.POINTER(c.c_size_t))

U.ClientToScreen.argtypes = w.HWND, c.POINTER(w.POINT)

CATEGORIES = ("video", "music", "archive", "document", "program", "other")
NAMES = ("alpha.mp4", "bravo.mp3", "charlie.zip", "delta.pdf", "echo.msi", "foxtrot.bin")
FILES = NAMES + tuple(f"g{i:02d}.txt" for i in range(10))


class Sidebar(Probe):
    def shot(self, label):
        # Keep pointer off both the sidebar and the rows for stable ink masks.
        return self.frame(label, self.w / 2, 123)

    def ink(self, im, *box):
        return self.area(im, *box).convert("L").point(lambda v: 255 if v < 133 else 0)

    def dark(self, im, *box):
        return self.ink(im, *box).histogram()[255] / self.dpi**2

    def blue(self, im, *box):
        region = self.area(im, *box)
        return sum(n for n, (r, g, b) in region.getcolors(region.width * region.height)
                   if b > 158 and b - r > 110 and g < 138) / self.dpi**2

    def positions(self, im, *, scrolled=False):
        # Discover row centers from the category labels, independent of the
        # chosen row height. The sparse decoration below isn't a label.
        bands = []
        for y in range(330 if scrolled else 365, self.hgt):
            if self.dark(im, 54, y, 114, y + 1) >= 1:
                if bands and y - bands[-1][1] < 5:
                    bands[-1][1] = y
                else:
                    bands.append([y, y])
        centers = [round((a + b) / 2) for a, b in bands
                   if 8 < b - a < 19 and self.dark(im, 54, a, 114, b + 1) > 69]
        return centers

    def stationary(self, before, after):
        a = self.positions(before, scrolled=True)
        b = self.positions(after, scrolled=True)
        return len(a) == len(b) and all(abs(x - y) < 2 for x, y in zip(a, b))

    def highlights(self, im):
        return [name for name, y in self.rows.items()
                if self.blue(im, 54, y - 5, 117, y + 5) > 24]

    def focus(self, im, expected):
        highlighted = self.highlights(im)
        self.check(highlighted == [expected], f"expected only {expected} highlighted, got {highlighted}")

    def badges(self, im, expected):
        # Compare the visible width of the digit ink. Counts deliberately use
        # narrow 1s, single digits, and two-digit totals. Zero may be hidden.
        for name, n in expected.items():
            y = self.rows[name]
            box = self.ink(im, 126, y - 10, 171, y + 10).getbbox()
            width = (box[2] - box[0]) / self.dpi if box else 0
            if n == 0:
                ok = width == 0
            elif n == 1:
                ok = 1 < width <= 5
            elif n < 10:
                ok = 4 <= width < 9
            else:
                ok = 9 <= width < 19
            self.check(ok, f"{name} expected {n} badge, saw {width:.1f} DIP of ink")

    def checked_rows(self, im, expected):
        selected = [i for i, y in enumerate((92, 171, 259, 347))
                    if self.blue(im, 215, y - 9, 234, y + 9) > 55]
        self.check(selected == expected, f"expected checked header/rows {expected}, got {selected}")

    def first_name(self, im, index=0):
        # Measure the filename itself. Discard the icon, date and progress.
        y = 133 + index * 88
        text = self.area(im, 304, y, 468, y + 31).convert("L").point(lambda v: 255 if v < 90 else 0)
        return text.crop(text.getbbox())

    def expect_name(self, im, category):
        name = self.first_name(im)
        reference = self.reference[category]
        changed = min(self.changed(name, ImageChops.offset(reference, dx, 0))
                      for dx in (-1, 0, 1))
        self.check(abs(name.width - reference.width) <= 2 and changed < 65,
                   f"expected first filename from {category}, changed {changed:.0f} pixels")

    def names(self, im):
        return self.ink(im, 300, 132, 467, 373)

    def changed(self, a, b):
        return ImageChops.difference(a, b).histogram()[255] / self.dpi**2

    def wheel(self, x, y, steps):
        p = w.POINT(round(x * self.dpi), round(y * self.dpi))
        self.post(0x200, 0, p.x | (p.y << 16))
        qa_desktop.checked(U.ClientToScreen(self.h, c.byref(p)))
        screen = (p.x & 0xffff) | ((p.y & 0xffff) << 16)
        for _ in range(abs(steps)):
            self.post(0x20A, ((120 if steps > 0 else -120) & 0xffff) << 16, screen)
            time.sleep(.025)
        time.sleep(.35)

    def prepare(self, origin):
        options = self.profile_settings(concurrent=3, connections=1, extra={
            "network": {"proxy": "direct", "retries": 0},
            "updates": {"automatic": False}, "system": {"clipboard_links": False}})
        self._seed_profile(options, muted=True)
        self.start()
        self.dimensions()
        self.rows = TAB_Y
        empty = self.shot("empty")
        self.focus(empty, "all")
        self.check(not self.positions(empty), "categories in empty profile")
        self.ctrl_digit("2")  # No preceding click needed for initial keyboard focus.
        self.focus(self.shot("startup-ctrl-2"), "downloading")
        self.close()
        self.start(*(origin + "/" + name for name in FILES))
        self.click(self.w / 2 - 223, self.hgt / 2 + 122)  # Admit paused.
        self.click(self.w / 2 + 181, self.hgt / 2 + 188)
        paused = dict.fromkeys(FILES, "paused")
        wait_for(lambda: self.read() == paused, "16 paused tasks")
        assert not READS
        time.sleep(3.1)  # Wait for the admission notification to clear the toolbar.
        self.click(self.w - 113, 92)
        self.click(self.w - 131, 202)  # Sort by filename.
        # The menu can still cover the first row while its last frame is on screen.
        wait_for(lambda: not self.missing_row_icons(self.capture_frame("after-sort")),
                 "the sorted first row is unobstructed", timeout=5)
        self.row_click("primary")
        self.wait(NAMES[0], "complete")
        self.baseline = {**paused, NAMES[0]: "complete"}
        assert self.read() == self.baseline
        assert {path for path, _, _ in READS} == {"/" + NAMES[0]}
        self.requests = READS.copy()

    def geometry(self, narrow):
        self.dimensions(narrow)
        initial = self.shot("all")
        positions = self.positions(initial)
        print("Category centers", positions, flush=True)
        self.check(len(positions) == 6 and positions[-1] + 11 < self.hgt,
                   f"expected six fully visible categories, got {positions}")
        self.rows = {**TAB_Y, **dict(zip(CATEGORIES, positions))}
        self.focus(initial, "all")
        if not narrow:
            # All six names are visible in this window, sorted alphabetically.
            self.reference = {k: self.first_name(initial, i) for i, k in enumerate(CATEGORIES)}
        self.badges(initial, {"all": 16, "downloading": 15, "finished": 1, "trash": 0,
                              **{k: 11 if k == "document" else 1 for k in self.rows if k in CATEGORIES}})
        self.wheel(88, 423, -7)
        moved = self.shot("sidebar-wheel")
        self.focus(moved, "all")
        self.check(self.positions(moved) == positions, "sidebar wheel moved categories")
        self.check(self.changed(self.ink(initial, 68, 86, 151, 111),
                                self.ink(moved, 68, 86, 151, 111)) < 30, "sidebar wheel hid New Download")
        self.check(self.changed(self.names(initial), self.names(moved)) < 30, "sidebar wheel scrolled list")
        self.wheel(88, 423, 7)
        if len(positions) == 6:
            for category in CATEGORIES:
                self.click(88, self.rows[category])
                im = self.shot(category)
                self.focus(im, category)
                self.expect_name(im, category)
                second = self.dark(im, 303, 223, 433, 246) > 40
                self.check(second == (category == "document"), category + " unexpected result length")
                self.check((self.dark(im, 313, 79, 412, 104) > 40) == (category != "video"),
                           category + " wrong resume toolbar")
            self.tab("all")
        return initial

    def query_ink(self, im):
        # Compare the letters of "delta" without the blinking insertion caret.
        return self.ink(im, self.w - 406, 19, self.w - 375, 40)

    def select_and_search(self, initial):
        self.click(224, 171)
        one = self.shot("selected-complete")
        self.checked_rows(one, [0, 1])
        self.check(self.dark(one, 397, 79, 473, 104) < 10, "unexpected extra action on complete selection")
        self.click(224, 259)
        two = self.shot("selected-mixed")
        self.checked_rows(two, [0, 1, 2])
        self.check(self.dark(two, 397, 79, 473, 104) > 65, "mixed selection missing second action")
        heading = (242, 78, 308, 105)
        self.check(self.changed(self.ink(one, *heading), self.ink(two, *heading)) > 8,
                   "selection count did not change from one to two")
        self.tab("all")
        repeated = self.shot("repeat-selected")
        self.checked_rows(repeated, [0, 1, 2])
        self.click(self.w - 303, 29)
        self.type("delta")
        filtered = self.shot("query")
        self.checked_rows(filtered, [])
        self.expect_name(filtered, "document")
        self.badges(filtered, {"all": 1, "downloading": 1, "finished": 0, "document": 1, "video": 0})
        self.check(self.dark(filtered, 303, 135, 433, 158) > 40 and
                   self.dark(filtered, 303, 223, 433, 246) < 10, "search should show delta.pdf only")
        self.click(224, 171)
        self.tab("all")
        repeated = self.shot("repeat-query")
        self.checked_rows(repeated, [0, 1])
        self.check(self.changed(self.names(filtered), self.names(repeated)) < 30, "same tab cleared search")
        self.tab("downloading")
        next_tab = self.shot("query-downloading")
        self.focus(next_tab, "downloading")
        self.checked_rows(next_tab, [])
        self.check(self.changed(self.names(filtered), self.names(next_tab)) < 30, "switch cleared search")
        self.click(88, self.rows["document"])
        docs = self.shot("query-document")
        self.focus(docs, "document")
        self.check(self.changed(self.names(filtered), self.names(docs)) < 30, "category cleared search")
        self.tab("finished")
        empty = self.shot("query-finished")
        self.focus(empty, "finished")
        self.check(self.dark(empty, 212, 75, 407, 111) < 10, "finished should have no matches")
        self.key(0x1b)
        finished = self.shot("escape")
        self.focus(finished, "finished")
        self.expect_name(finished, "video")
        self.tab("all")
        self.click(self.w - 303, 29)
        self.type("delta")
        self.click(self.w - 222, 29)
        reset = self.shot("reset-query")
        self.check(self.changed(self.names(initial), self.names(reset)) < 30, "X failed to clear search")
        return self.query_ink(filtered)

    def scroll_and_switch(self, initial):
        self.wheel(430, 260, -8)
        down = self.shot("list-down")
        self.focus(down, "all")
        self.check(self.changed(self.names(initial), self.names(down)) > 100, "task list failed to scroll")
        self.tab("all")
        repeated = self.shot("repeat-scrolled")
        self.check(self.changed(self.names(down), self.names(repeated)) < 30, "same tab reset list scroll")
        for tab in ("downloading", "trash", "all", "finished", "all", "downloading", "finished"):
            p = round(88 * self.dpi) | (round(TAB_Y[tab] * self.dpi) << 16)
            self.post(0x200, 0, p)
            self.post(0x201, 1, p)
            self.post(0x202, 0, p)
            time.sleep(.05)
        rapid = self.shot("rapid")
        self.focus(rapid, "finished")
        self.check(self.dark(rapid, 303, 135, 433, 158) > 40 and
                   self.dark(rapid, 303, 223, 433, 246) < 10, "rapid clicks ended on wrong list")
        self.tab("all")
        top = self.shot("return-top")
        self.check(self.changed(self.names(initial), self.names(top)) < 30, "tab change failed to return to top")

    def ctrl_digit(self, digit):
        # GPUI checks GetKeyState. Share only these two private input queues
        # while dispatching to our HWND. Never generate global key events.
        owner = w.DWORD()
        target = checked(U.GetWindowThreadProcessId(self.h, c.byref(owner)))
        here = qa_desktop.get_thread_id()
        name = qa_desktop.desktop_name(checked(qa_desktop.get_desktop(here)))
        if (self.proc.poll() is not None or owner.value != self.proc.pid or
                not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", name) or
                qa_desktop.desktop_name(checked(qa_desktop.get_desktop(target))) != name):
            raise RuntimeError("Shortcut target is not on our private desktop")
        checked(attach(here, target, True))
        try:
            if get_focus() != self.h:
                raise RuntimeError("Private window lost input focus")
            saved = (w.BYTE * 256)()
            checked(keyboard_state(saved))
            ctrl = (w.BYTE * 256)(*saved)
            ctrl[0x11] = ctrl[0xA2] = 0x80  # VK_CONTROL, VK_LCONTROL
            checked(set_keyboard_state(ctrl))
            try:
                key = ord(digit)
                flags = U.MapVirtualKeyW(key, 0) << 16 | 1
                reply = c.c_size_t()
                for msg, bits in ((0x100, flags), (0x101, flags | 0xc0000000)):
                    checked(send(self.h, msg, key, bits, 2, 2000, c.byref(reply)))
            finally:
                checked(set_keyboard_state(saved))
        finally:
            checked(attach(here, target, False))

    def icon_edge(self, im, tab):
        # Detect a detached blue scanline below the scaled navigation glyph.
        # The four icons have different silhouettes, so use their own bottom
        # edge and check for a gap instead of assuming fixed physical pixels.
        y = TAB_Y[tab]
        icon = self.area(im, 26, y, 53, y + 16)
        rows = [sum(b - r > 38 and g < 205 for r, g, b in
                    (icon.getpixel((x, n)) for x in range(icon.width))) for n in range(icon.height)]
        while rows and not rows[-1]:
            rows.pop()
        self.check(len(rows) >= 6 * self.dpi and (rows[-1] < 3 or rows[-2] > 0),
                   f"{tab} missing icon or stray scanline below it")

    def shortcuts(self, expected_query):
        self.tab("all")
        for digit, tab, first in (("2", "downloading", "music"), ("3", "finished", "video"),
                                  ("4", "trash", None), ("1", "all", "video")):
            self.ctrl_digit(digit)
            page = self.shot("ctrl-" + digit)
            self.focus(page, tab)
            self.icon_edge(page, tab)
            if first:
                self.expect_name(page, first)
            else:
                self.check(self.dark(page, 212, 75, 407, 111) < 10, "shortcut expected empty Trash")
        # Begin outside every primary tab. Any stolen shortcut will move away.
        self.click(88, self.rows["document"])
        self.click(self.w - 303, 29)
        self.type("d")
        for digit, letter in zip("1234", "elta"):
            self.ctrl_digit(digit)
            self.type(letter)
            query = self.shot("editor-ctrl-" + digit)
            self.focus(query, "document")
        self.check(self.changed(self.query_ink(query), expected_query) < 10,
                   "shortcut interrupted the typed query")
        self.expect_name(query, "document")
        self.badges(query, {"all": 1, "downloading": 1, "document": 1, "finished": 0})
        self.check(self.dark(query, 303, 223, 433, 246) < 10, "typed query did not narrow the list")
        self.key(0x1b)
        self.tab("all")

    def can_restore(self, im):
        # Ordinary rows have a Copy control in place of the blue Restore arrow.
        x, y = self.row_point("restore")
        ok = (self.highlights(im) == ["trash"] and
              self.blue(im, x - 12, y - 12, x + 12, y + 12) >= 12 and
              not self.missing_row_icons(im, trash=True))
        self.check(ok, "missing Trash restore controls")
        return ok

    def confirm_archive(self):
        # Wait for the animated sheet to expose the target before sending a single click.
        x, y = self.w / 2 + 130, self.hgt / 2 + 84

        def button_ready():
            image = self.capture_frame("archive-confirmation")
            sample = self.area(image, x - 18, y - 10, x + 18, y + 10)
            ink = sum(n for n, (r, g, b) in sample.getcolors(sample.width * sample.height)
                      if r > 155 and r > g + 58 and r > b + 41)
            return ink > sample.width * sample.height * 0.45

        wait_for(button_ready, "archive confirmation at the expected position", timeout=5)
        self.click(x, y)

    def archive(self):
        # Only remove the private paused fixture. Never send a permanent delete.
        if "other" not in self.rows:
            # Reproduce a previous bug even if the last category started below
            # the viewport. Its disappearance shifted Trash onto Finished.
            self.wheel(88, 423, -7)
            positions = self.positions(self.shot("reveal-other"), scrolled=True)
            if len(positions) != 6 or "video" not in self.rows:
                self.check(False, "could not reveal all six categories")
                return
            shift = positions[0] - self.rows["video"]
            self.rows = {name: y + shift for name, y in TAB_Y.items()}
            self.rows.update(zip(CATEGORIES, positions))
        self.click(88, self.rows["other"])
        other = self.shot("before-delete")
        self.focus(other, "other")
        if self.highlights(other) != ["other"]:
            return
        self.row_click("delete")
        self.confirm_archive()
        self.wait(NAMES[-1], "removed")
        assert self.read() == {**self.baseline, NAMES[-1]: "removed"}
        deleted = self.shot("after-delete")
        self.focus(deleted, "other")
        self.badges(deleted, {"all": 15, "downloading": 14, "trash": 1, "other": 0})
        self.check(self.stationary(other, deleted), "deleting last item moved categories")
        for label in ("trash", "trash-again"):
            self.click(88, self.rows["trash"])
            trash = self.shot(label)
            self.focus(trash, "trash")
            self.expect_name(trash, "other")
            self.check(self.stationary(other, trash), "leaving empty category shifted sidebar")
        if not self.can_restore(trash):
            return
        self.row_click("restore")
        wait_for(lambda: self.read().get(NAMES[-1]) in ("paused", "error"), "restore unfinished task")
        restored = self.shot("restored")
        self.focus(restored, "trash")
        self.badges(restored, {"all": 16, "downloading": 15, "trash": 0, "other": 1})
        self.check(self.stationary(other, restored), "restore shifted categories")
        time.sleep(2.6)
        self.click(88, self.rows["other"])
        returned = self.shot("other-returned")
        self.focus(returned, "other")
        self.expect_name(returned, "other")
        self.tab("downloading")
        self.click(self.w - 304, 29)
        self.type("foxtrot")
        unfinished = self.shot("restored-unfinished")
        self.expect_name(unfinished, "other")
        assert (self.dest / NAMES[0]).read_bytes() == SEG[:TINY]
        assert READS == self.requests, "unexpected HTTP during navigation or restore"

    def bulk_archive(self):
        # A selected row in Trash must never get a Delete key. Only send it
        # from All with the unfiltered list and every visible box checked.
        self.key(0x1b)
        self.tab("all")
        self.click(224, 92)
        selected = self.shot("select-all")
        self.focus(selected, "all")
        self.checked_rows(selected, [0, 1, 2, 3])
        self.expect_name(selected, "video")
        if self.highlights(selected) != ["all"] or self.failures:
            return
        self.key(0x2e)
        self.confirm_archive()
        removed = dict.fromkeys(FILES, "removed")
        wait_for(lambda: self.read() == removed, "all 16 tasks moved to Trash")
        previous = self.rows
        self.rows = TAB_Y  # The vine occupies the space of the hidden category rows.
        empty = self.shot("all-archived")
        self.focus(empty, "all")
        self.check(not self.positions(empty), "categories shown with only Trash records")
        self.tab("trash")
        trash = self.shot("all-in-trash")
        self.focus(trash, "trash")
        self.expect_name(trash, "video")
        if not self.can_restore(trash):
            return
        self.row_click("restore")
        wait_for(lambda: self.read() == {**removed, NAMES[0]: "complete"}, "restore one completed task")
        self.rows = previous
        single = self.shot("single-category")
        self.badges(single, {"all": 1, "downloading": 0, "finished": 1, "trash": 15, "video": 1})
        self.check(len(self.positions(single)) == 6, "single remaining file should expose all six categories")
        assert (self.dest / NAMES[0]).read_bytes() == SEG[:TINY]

    def exercise(self, origin):
        self.failures = []
        self.prepare(origin)
        self.geometry(False)
        initial = self.geometry(True)
        expected_query = self.select_and_search(initial)
        self.scroll_and_switch(initial)
        self.shortcuts(expected_query)
        self.archive()
        if not self.failures:
            self.bulk_archive()
        assert READS == self.requests
        if self.failures:
            raise AssertionError("\n" + "\n".join(self.failures))
        print("PASS stable sidebar, six categories, search, selection, Ctrl+1..4, editor, scrolling, Trash and restore")


if __name__ == "__main__":
    desktop = qa_desktop.get_desktop(qa_desktop.get_thread_id())
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", qa_desktop.desktop_name(desktop)):
        raise SystemExit("Run through qa_desktop.py on a private Windows desktop")
    os.environ["PEREGRINE_NO_CLIPBOARD"] = "1"
    app = Sidebar(sys.argv[1])
    with ThreadingHTTPServer(("127.0.0.1", 0), NamedFiles) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            app.exercise(f"http://127.0.0.1:{server.server_port}")
        finally:
            app.close()
            server.shutdown()
