"""Windows appearance regression. Only send app-local messages to our private profile."""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import sqlite3
import time

from PIL import Image, ImageChops, ImageStat
from desktop_smoke import ARTIFACTS, Client, wait_for
from settings_pages import switch


class AppearanceClient(Client):
    def prefs(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            if not db.execute("SELECT 1 FROM sqlite_master WHERE name='gpui_appearance'").fetchone():
                return None
            return db.execute("SELECT transparency, sound_enabled FROM gpui_appearance WHERE id=1").fetchone()

    def edit(self):
        self.click(self.w-173,29)
        switch(self, "appearance")
        time.sleep(.13)

    def drag(self, start, end):
        def pos(percent):
            x = self.w / 2 - 146 + round(471 * percent / 100)
            return round(x*self.dpi) | (round((self.hgt / 2 - 94)*self.dpi) << 16)
        self.post(0x200,0,pos(start))
        time.sleep(.05)
        self.post(0x201,1,pos(start))
        time.sleep(.055)
        for n in range(1,16):
            self.post(0x200,1,pos(start+(end-start)*n/15))
            time.sleep(.021)
        self.post(0x202,0,pos(end))
        time.sleep(.24)

    def save(self, expected):
        self.click(self.w / 2 + 303, self.hgt / 2 + 212)
        wait_for(lambda:self.prefs()==expected, f"settings {expected}", timeout=4)
        time.sleep(.28)

    def run(self):
        self.start()
        self.snap("balanced")
        self.edit()
        self.snap("appearance")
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
        self.edit()
        self.click(self.w / 2 + 305, self.hgt / 2 - 63)
        self.snap("clear-preview")
        self.click(self.w / 2 + 214, self.hgt / 2 + 212)
        time.sleep(.2)
        self.snap("reverted")
        assert self.prefs()==(0,0)
        print("PASS opening the same profile and canceling leave the blur preference intact")
        self.edit()
        self.key(0x23)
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
        self.drag(1,63)
        self.save((63,0))
        self.close()
        self.start()
        self.snap("restored")
        assert self.prefs()==(63,0)
        print("PASS arbitrary percentage survives restart")
        self.edit()
        self.key(0x23)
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
        self.edit()
        self.click(self.w/2-134,self.hgt/2+212)
        self.save((50,1))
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
