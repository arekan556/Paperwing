"""Exercise the two independent discovery switches on a private QA desktop.

No tasks, bootstrap list, remote services, or existing profiles are needed.
"""
import argparse
import contextlib
import json
import os
import re
import sqlite3

from PIL import Image


TRACKER_Y, KAD_Y = 84, 137
SWITCH_X = 315


def check_panel(frame, dpi, tracker, kad):
    """Check both switch tracks and the clear gap above the fixed footer."""
    def count(box, predicate):
        x, y = frame.width / 2, frame.height / 2
        left, top, right, bottom = box
        region = frame.crop((round(x + left * dpi), round(y + top * dpi),
                             round(x + right * dpi), round(y + bottom * dpi))).convert("RGB")
        colors = region.getcolors(region.width * region.height)
        return sum(n for n, rgb in colors if predicate(*rgb)) / (dpi * dpi)

    ink = count((-165, 166, 343, 189), lambda r, g, b: r < 160 and g < 180)
    assert ink < 5, ("network controls overlap footer", ink)
    for dy, on in ((TRACKER_Y, tracker), (KAD_Y, kad)):
        track = (SWITCH_X - 19, dy - 13, SWITCH_X + 19, dy + 13)
        blue = count(track, lambda r, g, b: b > r + 110 and b > g + 55)
        gray = count(track, lambda r, g, b: r < 217 and r < g < b and 16 < b - r < 62)
        assert (blue > 100 if on else blue < 5 and gray > 100), (dy, on, blue, gray)


def run(app):
    from desktop_smoke import ARTIFACTS, wait_for
    from settings_pages import switch

    # A pre-Kad profile lacks both discovery keys. Observe the actual
    # defaults on screen before committing any changes.
    app._seed_profile(app.profile_settings(extra={
        "network": {"proxy": "direct"},
        "updates": {"automatic": False},
        "system": {"clipboard_links": False},
    }), muted=True)

    def stored():
        with contextlib.closing(sqlite3.connect(app.db)) as db:
            data, = db.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()
        return json.loads(data)["extra"]["network"]

    def hit(x, y):
        app.click(app.w / 2 + x, app.hgt / 2 + y)

    def network():
        app.click(app.w - 173, 29)
        switch(app, "network")

    def check(label, tracker, kad):
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as frame:
            check_panel(frame, app.dpi, tracker, kad)

    def save(tracker, kad):
        hit(303, 212)

        def committed():
            values = stored()
            return (values.get("public_trackers") is tracker
                    and values.get("ed2k_kad") is kad and values.get("proxy") == "direct")

        wait_for(committed, f"saved public_trackers={tracker} ed2k_kad={kad}")
        assert not app.read() and not (app.data / "nodes.dat").exists()
        app.close()

    app.start()
    before = stored()
    network()
    check("kad-default", True, False)
    hit(SWITCH_X, KAD_Y)
    switch(app, "files")
    switch(app, "network")
    check("kad-draft", True, True)
    hit(214, 212)
    assert stored() == before, "cancel committed the draft"

    network()
    check("kad-cancelled", True, False)
    hit(SWITCH_X, KAD_Y)
    hit(SWITCH_X, TRACKER_Y)
    check("kad-enabled", False, True)
    save(False, True)

    app.start()
    network()
    check("kad-restarted", False, True)
    hit(SWITCH_X, KAD_Y)
    check("kad-both-off", False, False)
    save(False, False)

    app.start()
    network()
    check("kad-disabled", False, False)
    app.key(0x1B)
    print("PASS default off, independent switches, cancel, restart, disable and footer clearance",
          flush=True)


def main():
    from desktop_smoke import Client
    from qa_desktop import checked, desktop_name, get_desktop, get_thread_id

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    args = parser.parse_args()
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop_name(checked(get_desktop(get_thread_id())))):
        parser.error("Run through qa/qa_desktop.py on a private desktop")
    os.environ.update(PEREGRINE_NO_CLIPBOARD="1", PEREGRINE_QA_MUTE="1")
    app = Client(args.binary)
    try:
        run(app)
    except Exception:
        if app.proc and app.proc.poll() is None and hasattr(app, "h"):
            app.snap("kad-options-failure")
        raise
    finally:
        app.close()


if __name__ == "__main__":
    main()
