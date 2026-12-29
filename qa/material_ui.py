"""Windows appearance regression. Only send app-local messages to our private profile."""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import sqlite3
import time

from PIL import Image, ImageChops, ImageStat
from desktop_smoke import ARTIFACTS, wait_for
from nav_proximity import Probe, change
from settings_pages import switch


class AppearanceClient(Probe):
    def effects(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            data = json.loads(db.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()[0])
            flags = data.get("extra", {}).get("effects", {})
            return tuple(flags.get(key, True) for key in ("flair", "flowers", "motion"))

    def prefs(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            if not db.execute("SELECT 1 FROM sqlite_master WHERE name='gpui_appearance'").fetchone():
                return None
            return db.execute("SELECT transparency, sound_enabled FROM gpui_appearance WHERE id=1").fetchone()

    def edit(self):
        self.click(self.w-173,29)
        switch(self, "appearance")
        time.sleep(.13)

    def track_point(self, percent, dy=0):
        x = self.w / 2 - 146 + round(471 * percent / 100)
        y = self.hgt / 2 - 94 + dy
        return round(x * self.dpi) | (round(y * self.dpi) << 16)

    def drag(self, start, end, *, dy=0):
        self.post(0x200, 0, self.track_point(start))
        time.sleep(.05)
        self.post(0x201, 1, self.track_point(start))
        time.sleep(.055)
        for n in range(1, 16):
            self.post(0x200, 1, self.track_point(start + (end - start) * n / 15, dy * n / 15))
            time.sleep(.021)
        self.post(0x202, 0, self.track_point(end, dy))
        time.sleep(.78)  # 440 ms release delay followed by the 220 ms fade.

    def check_preview(self, bare):
        x, y = self.w / 2, self.hgt / 2
        point = self.track_point(50)
        self.post(0x200, 0, point)
        time.sleep(.32)
        opened = self.capture_frame("material-settings")
        self.post(0x201, 1, point)
        try:
            # Move outside the hitbox, then back. Both frames must reflect
            # the live thumb without needing a mouse-up.
            time.sleep(.21)
            self.post(0x200, 1, self.track_point(78, dy=45))
            time.sleep(.23)
            moved = self.capture_frame("material-moved")
            self.post(0x200, 1, point)
            # A debounce on the last move would restore the dialog here.
            time.sleep(.96)
            held = self.capture_frame("material-held")
        finally:
            self.post(0x202, 0, point)
        # A hidden save button must never apply a click while we inspect the
        # underlying window. Keep the sample well inside the release delay.
        save = round((x + 303) * self.dpi) | (round((y + 212) * self.dpi) << 16)
        for msg, button in ((0x200, 0), (0x201, 1), (0x202, 0)):
            time.sleep(.04)
            self.post(msg, button, save)
        self.post(0x200, 0, point)
        time.sleep(.13)
        released = self.capture_frame("material-released")
        time.sleep(.57)
        restored = self.capture_frame("material-restored")
        # Back to 50% with two overlapping keys. Letting go of just one must
        # not reveal the sheet while the first key is still held.
        self.post(0x100, 0x25, 1)
        try:
            self.key(0x27)
            time.sleep(.65)
            key_held = self.capture_frame("material-key-held")
        finally:
            self.post(0x101, 0x25, 0xc0000001)
        previews = (("held", held), ("released", released), ("key held", key_held))
        boxes = {
            "scrim": (10, 54, min(x - 395, 145), 289),
            "rail": (x - 356, y - 213, x - 212, y + 174),
            "title": (x - 157, y - 231, x + 294, y - 165),
            "sounds and switches": (x - 155, y - 9, x + 336, y + 143),
            "actions": (x + 167, y + 184, x + 343, y + 239),
        }
        for name, box in boxes.items():
            def delta(a, b):
                return change(self.area(a, *box), self.area(b, *box))
            full = delta(bare, opened)
            assert full > 3, (name, "missing settings or scrim", full)
            for label, frame in previews:
                error = delta(bare, frame)
                assert error < max(1.8, full * .14), (name, label, error, full)
            error = delta(opened, restored)
            assert error < max(1.8, full * .14), (name, "restore", error, full)

        # Only the Settings preview strip and its shadow may cover the main UI.
        for label, frame in previews:
            for box in ((7, 7, self.w - 7, y - 135),
                        (7, y - 135, x - 197, y - 16),
                        (x + 371, y - 135, self.w - 7, y - 16),
                        (7, y - 16, self.w - 7, self.hgt - 7)):
                error = change(self.area(frame, *box), self.area(bare, *box))
                assert error < 2, (label, "unexpected overlay", box, error)

        # Both the filled track and the numeric readout must stay blue and
        # fixed in place. A fully hidden dialog alone must not pass.
        track = (x - 126, y - 96, x + 69, y - 92)
        percent = (x + 62, y - 74, x + 116, y - 52)
        extension = (x + 114, y - 96, x + 191, y - 92)
        assert change(self.area(moved, *extension), self.area(held, *extension)) > 35
        assert change(self.area(moved, *percent), self.area(held, *percent)) > 3
        for label, frame in (("open", opened), *previews, ("restored", restored)):
            for name, box, minimum in (("track", track, 330), ("percent", percent, 36)):
                region = self.area(frame, *box)
                ink = sum(n for n, (r, g, b) in region.getcolors(region.width * region.height)
                          if b - r > 105 and g < 195)
                assert ink >= minimum * self.dpi ** 2, (label, name, ink)
        assert self.prefs() is None
        time.sleep(.78)
        print("PASS live drag, overlapping keys, stationary hold, click blocking and release delay")

    def check_footer(self):
        # Exercise the former endpoints, percentage and track at the default
        # size. These gestures must neither preview nor persist a new value.
        assert (self.w, self.hgt) == (1080, 700)
        y = self.hgt - 43
        before = self.frame("footer-55", 420, 450)

        def ink(frame, left, right):
            # Dark type and the blue track both stand out on the pale footer.
            band = self.area(frame, left, y - 15, right, y + 15)
            return sum(band.convert("L").histogram()[:180]) / self.dpi ** 2

        # The speed indicators, limits and folder controls must still be there.
        for left, right in ((220, 310), (325, 395), (855, 935), (955, 1040)):
            assert ink(before, left, right) > 40, ("missing footer content", left, right)
        readings = {}
        reference = self.area(before, 219, 88, 395, 227)

        def sample(label, frame):
            drift = change(reference, self.area(frame, 219, 88, 395, 227))
            readings[label] = self.prefs(), ink(frame, 425, 830), drift

        sample("initial", before)
        for label, x in (("frost", 516), ("glass", 716), ("percent", 752)):
            self.click(x, y)
            sample(label, self.capture_frame("footer-" + label))

        def point(x, dy=0):
            return round(x * self.dpi) | (round((y + dy) * self.dpi) << 16)

        self.post(0x200, 0, point(580))
        time.sleep(.05)
        self.post(0x201, 1, point(580))
        try:
            time.sleep(.09)
            self.post(0x200, 1, point(654, -87))
            time.sleep(.23)
            sample("drag", self.capture_frame("footer-drag"))
        finally:
            self.post(0x202, 0, point(654, -87))
        sample("release", self.frame("footer-released", 420, 450))
        print("Footer saved values, ink and material change", readings)
        for label, (prefs, marks, drift) in readings.items():
            assert prefs == (55, 0), (label, "footer saved a value", prefs)
            assert marks < 5, (label, "footer controls visible", marks)
            assert drift < 1, (label, "footer changed material", drift)
        print("PASS clear footer and inert former controls at saved 55%")

    def toggle_effects(self):
        for dx in (-92, 102, 288):
            self.click(self.w / 2 + dx, self.hgt / 2 + 119)

    def save(self, expected):
        self.click(self.w / 2 + 303, self.hgt / 2 + 212)
        wait_for(lambda:self.prefs()==expected, f"settings {expected}", timeout=4)
        time.sleep(.28)

    def run(self):
        self.start()
        self.dimensions()
        self.snap("balanced")
        bare = self.frame("material-main", self.w - 29, 93)
        self.edit()
        self.snap("appearance")
        self.check_preview(bare)
        if os.getenv("PEREGRINE_SOUND_TRACE") == "1" and b"PEREGRINE_SOUND_TRACE" in self.exe.read_bytes():
            for dx in (0,220):
                self.click(self.w/2 + dx, self.hgt/2 + 47)
            events = [line.split()[-1] for line in (self.root/"ui.err").read_text(
                encoding="utf-8", errors="replace").splitlines() if line.startswith("PEREGRINE_SOUND ")]
            assert events == ["complete", "error"], events
            print("PASS only completion and failure previews are available")
        self.drag(50, 0)
        self.snap("frost-preview")
        assert self.prefs() is None
        self.click(self.w/2 + 314, self.hgt / 2 + 4)
        self.save((0,0))
        self.snap("frost")
        print("PASS drag to full Gaussian, preview before commit, save muted")
        self.click(self.w-173,29)
        self.snap("frost-settings")
        self.key(0x1b)
        self.close()
        self.start()
        assert self.prefs()==(0,0)
        self.dimensions()
        frosted = self.frame("material-frosted", self.w - 29, 93)
        self.edit()
        self.click(self.w / 2 - 131, self.hgt / 2 - 63)
        frost_endpoint = self.capture_frame("material-frost-endpoint")
        side = (self.w / 2 - 350, self.hgt / 2 - 175, self.w / 2 - 210, self.hgt / 2 + 180)
        assert change(self.area(frosted, *side), self.area(frost_endpoint, *side)) < 2
        time.sleep(.60)
        self.click(self.w / 2 + 305, self.hgt / 2 - 63)
        time.sleep(.60)
        self.snap("clear-preview")
        self.click(self.w / 2 + 214, self.hgt / 2 + 212)
        time.sleep(.2)
        self.snap("reverted")
        assert self.prefs()==(0,0)
        print("PASS opening the same profile and canceling leave the blur preference intact")
        self.edit()
        self.key(0x23)
        time.sleep(.60)
        self.save((100,0))
        self.snap("clear")
        self.click(self.w-173,29)
        self.snap("clear-settings")
        self.key(0x1b)
        self.edit()
        self.key(0x24)
        self.key(0x27)
        self.key(0x0d)
        wait_for(lambda:self.prefs()==(1,0),"keyboard precision")
        print("PASS keyboard control of transparency and sound preference independence")
        self.close()
        self.start()
        self.edit()
        self.drag(1,55,dy=56)  # Capture must continue beyond the row's hitbox.
        self.save((55,0))
        self.close()
        self.start()
        self.dimensions()
        self.snap("restored")
        self.check_footer()
        self.edit()
        self.key(0x23)
        time.sleep(.60)
        switch(self, "download")
        self.click(self.w/2-52,self.hgt/2-51)
        self.key(0x24)  # Home in the concurrency field
        self.key(0x2e)
        self.type("3")
        switch(self, "appearance")
        self.snap("combined-draft")
        self.save((100,0))
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            data = json.loads(db.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()[0])
            assert data["concurrent"] == 3, data
        print("PASS both settings pages preserve and commit edits together")
        assert self.effects() == (True, True, True)
        self.edit()
        self.toggle_effects()
        assert self.effects() == (True, True, True)
        self.click(self.w / 2 + 214, self.hgt / 2 + 212)
        assert self.effects() == (True, True, True)
        self.edit()
        self.toggle_effects()
        self.click(self.w / 2 + 303, self.hgt / 2 + 212)
        wait_for(lambda: self.effects() == (False, False, False), "save effects")
        self.close()
        self.start()
        assert self.effects() == (False, False, False) and self.prefs() == (100, 0)
        print("PASS effects preview, cancellation and persistence across restart")
        self.edit()
        self.click(self.w/2-134,self.hgt/2+212)
        self.save((50,1))
        assert self.effects() == (True, True, True)
        print("PASS restore default appearance and sounds")
        def sample(label):
            with Image.open(ARTIFACTS/(label+".png")) as frame:
                # No text or controls in this portion of the sidebar.
                return frame.convert('RGB').crop(tuple(round(self.dpi*x) for x in (12,440,135,665)))
        frost = sample("frost")
        def divergence(label):
            return sum(ImageStat.Stat(ImageChops.difference(frost,sample(label))).mean)/3
        assert divergence("clear") > 3.0
        assert divergence("reverted") < 1.0
        for mode in ("clear", "frost"):
            error = ImageStat.Stat(ImageChops.difference(sample(mode+"-preview"),sample(mode+"-settings")))
            assert sum(error.mean) / 3 < 1.0, (mode, error.mean)
        assert 0.5 < divergence("balanced") < divergence("clear")
        print("PASS endpoint materials, live preview and visual cancellation in the sidebar")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe")
    app = AppearanceClient(parser.parse_args().exe)
    try:
        app.run()
    except Exception:
        if app.proc is not None and app.proc.poll() is None:
            app.snap('material-failure')
            print("last saved",app.prefs())
        raise
    finally:
        app.close()
