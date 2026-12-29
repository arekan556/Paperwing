"""Real GPUI paper interaction, fixed search, click targets and glass persistence.

    python qa/qa_desktop.py python -B -X utf8 -u qa/paper_ui.py Paperwing.exe
"""
import contextlib
import re
import sqlite3
import sys
import time

from nav_proximity import Probe, change
import qa_desktop


class Paper(Probe):
    def pos(self, x, y):
        return round(x * self.dpi) | (round(y * self.dpi) << 16)

    def move(self, x, y, held=False):
        self.post(0x200, int(held), self.pos(x, y))

    def value(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            return db.execute("SELECT transparency,sound_enabled FROM gpui_appearance WHERE id=1").fetchone()

    def exercise(self):
        self.seed_loopback()
        # Set up clear glass only in the newly seeded, muted test profile,
        # before launching the application. Editing belongs to Settings.
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE gpui_appearance SET transparency=100 WHERE id=1")
            db.commit()
        self.start()
        self.dimensions()
        assert self.value() == (100, 0)
        w, h = self.w, self.hgt
        center, hero = (w + 181) / 2, h / 2 - 85
        assert (w,h)==(1080,700)
        def delta(a,b,box):
            return change(self.area(a,*box),self.area(b,*box))
        def shot(name):
            return self.capture_frame("paper-" + name)
        def spot_diff(a,b,x,y,r):
            return delta(a,b,(x-r,y-r,x+r,y+r))
        glass=self.frame("paper-glass",420,450)
        # Changing focus or typing must not move the outer rim of the search box.
        self.click(w-366,29)
        self.type("paper")
        search=shot("query")
        for bounds in [(w-455,8,w-417,49),(w-430,9,w-216,15),(w-430,45,w-216,49)]:
            amount=delta(search,glass,bounds)
            assert amount<1.2, (bounds,amount)
        self.key(0x1b)
        time.sleep(.45)
        clean=shot("clean")
        assert spot_diff(glass,clean,center,hero,42)<1
        print("PASS search size and fixed material",flush=True)
        self.click(center,hero)
        self.key(0x1b)
        self.move(410,282)
        time.sleep(.54)
        cancelled=shot("early-escape")
        assert spot_diff(clean,cancelled,center,hero,52)<1
        assert spot_diff(clean,cancelled,center,hero-95,50)<1
        print("PASS Esc during the first fold")

        # Sample five separated pieces of glass. A ripple alone decays before
        # the last shot. Only a persistent folded blossom passes at each point.
        points=[(346,179),(912,186),(850,427),(399,470),(705,551)]
        for x,y in points:
            self.click(x,y)
        self.move(410,282)
        time.sleep(.92)
        blooms=shot("flowers")
        samples=[spot_diff(clean,blooms,x,y,42) for x,y in points]
        print("Flowers",samples,flush=True)
        assert min(samples)>4
        self.move(center,hero)
        time.sleep(.18)
        self.post(0x201,1,self.pos(center,hero))
        try:
            time.sleep(.30)
            sheet=shot("sheet")
            time.sleep(.62)
            fold=shot("fold")
            time.sleep(1.06)
            bird=shot("bird")
            flight_box=(center-78,hero-173,center+78,hero-36)
            print("Fold",delta(bird,clean,flight_box),delta(sheet,fold,flight_box),flush=True)
            assert delta(bird,clean,flight_box)>7
            assert delta(sheet,fold,flight_box)>3
            for i in range(18):
                self.move(center+13*(i+1), hero-52-i*3,True)
                time.sleep(.012)
            self.move(920,385,True)
            time.sleep(.10)
            path=shot("guide")
            assert delta(bird,path,(center+75,hero-154,916,385))>.17
        finally:
            self.post(0x202,0,self.pos(920,385))
        time.sleep(.66)
        fly=shot("flight")
        assert delta(bird,fly,flight_box)>6
        self.key(0x1b)
        self.move(419,315)
        time.sleep(3.08)
        home=shot("home")
        assert spot_diff(clean,home,center,hero,54)<1
        assert max(spot_diff(clean,home,x,y,40) for x,y in points)<1
        print("PASS blank clicks, opening flowers, fold from letter, custom route, recall and cleanup",flush=True)

        self.click(center,hero)
        self.move(440,285)
        time.sleep(2.6)
        flight=shot("auto")
        score=delta(clean,flight,(215,64,1055,614))
        assert score>0.27,score
        self.click(center,hero)
        self.move(410,295)
        time.sleep(3.0)
        returned=shot("returned")
        assert spot_diff(clean,returned,center,hero,56)<1
        self.click(100,463)
        petals=shot("petals")
        assert delta(returned,petals,(32,372,161,537))>0.4
        self.tab("trash")
        self.click(center,h/2-54)
        shot("lid")
        assert not self.read()
        self.close()
        self.start()
        self.dimensions(narrow=True)
        assert self.value()==(100,0)
        self.frame("paper-small",380,415)
        assert not self.read()
        print("PASS flight on click, envelope recall, petals, narrow restart and persistence",flush=True)


if __name__=="__main__":
    desktop=qa_desktop.get_desktop(qa_desktop.get_thread_id())
    if not re.fullmatch("PeregrineQA-[0-9a-f]{32}",qa_desktop.desktop_name(desktop)):
        raise SystemExit("Run only on the private QA desktop")
    client=Paper(sys.argv[1])
    try:
        client.exercise()
    finally:
        client.close()
