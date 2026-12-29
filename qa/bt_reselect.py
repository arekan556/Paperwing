"""Edit one paused BT job on a private QA desktop. No peers, trackers or payload.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/bt_reselect.py <exe>
"""
import contextlib
import hashlib
import json
import sqlite3
import sys
import time
from urllib.parse import quote

from PIL import Image

from desktop_smoke import ARTIFACTS, wait_for
from list_scroll import ListClient
from magnet_files import encode


GID = "bt-" + "b" * 32
NAME = "飞行摄影 · 教程与素材"


def seed(app):
    app._seed_profile(app.profile_settings(extra={
        "network": {"public_trackers": False}, "updates": {"automatic": False},
        "system": {"clipboard_links": False}}), muted=True)
    files = [
        {"length": 4096, "path": ["01 · 飞行指南.pdf"]},
        {"attr": "p", "length": 1024, "path": [".pad", "1024"]},
        {"length": 8192, "path": ["02 · 高空摄影.mp4"]},
        {"length": 2048, "path": ["03 · 调色素材", "渐变与通道混合器" * 6 + ".tar.gz"]},
        {"length": 512, "path": ["版权说明.txt"]},
    ]
    info = {"files": files, "name": NAME, "piece length": 16384, "pieces": bytes(20)}
    key = hashlib.sha1(encode(info)).hexdigest()
    source = f"magnet:?xt=urn:btih:{key}&dn={quote(NAME)}"
    bt = app.data / "bt"
    bt.mkdir()
    (bt / f"{GID}.torrent").write_bytes(encode({"info": info}))
    task = dict(gid=GID, name=NAME, source=source + "&so=2", path=str(app.dest / NAME),
                status="Paused", total=8192, done=0, speed=0, upload=0, connections=0,
                error="", created=int(time.time()))
    job = dict(task=task, directory=str(app.dest), folder=None, hash=key, files=[2])
    (bt / "queue.json").write_text(json.dumps(dict(version=1, jobs=[job])), encoding="utf-8")
    return source


def run(binary):
    app = ListClient(binary)
    source = seed(app)

    def hit(x, y):
        app.click(app.w / 2 + x, app.hgt / 2 + y)

    def saved(files, size, suffix):
        def committed():
            queue = json.loads((app.data / "bt" / "queue.json").read_text(encoding="utf-8"))
            job, = queue["jobs"]
            task = job["task"]
            assert task["gid"] == GID and task["status"] == "Paused", task
            assert not list(app.dest.iterdir()), "a paused edit touched the payload"
            if (job["files"], task["total"], task["source"]) != (files, size, source + suffix):
                return False
            with contextlib.closing(sqlite3.connect(app.db)) as db:
                return db.execute("SELECT gid,uri,total_length,status FROM download_history").fetchall() == [
                    (GID, source + suffix, size, "paused")]
        wait_for(committed, f"saved BT selection {files}")

    def checked(label, expected):
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as shot:
            values = []
            for y in (-27, 1, 29, 57):
                x0 = round((app.w / 2 - 266) * app.dpi)
                y0 = round((app.hgt / 2 + y) * app.dpi)
                tile = shot.crop((x0 - 7, y0 - 7, x0 + 7, y0 + 7)).convert("RGB")
                values.append(sum(n for n, (r, g, b) in tile.getcolors(256)
                                  if b > r + 78 and b > g + 32) > 60)
            assert values == expected, (label, values, expected)

    def error_visible(label, bounds):
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as shot:
            crop = shot.crop(tuple(round(p * app.dpi) for p in bounds)).convert("RGB")
            colors = crop.getcolors(crop.width * crop.height)
            assert sum(n for n, (r, g, b) in colors if r > g + 65 and r > b + 40) > 8, label

    def details():
        app.row_click("details")
        time.sleep(.3)

    def edit():
        hit(188, -225)
        time.sleep(.35)

    try:
        app.start()
        app.small_window()
        saved([2], 8192, "&so=2")
        details()
        app.snap("bt-reselect-detail")
        edit()
        initial = [False, True, False, False]
        checked("bt-reselect-initial", initial)
        hit(-266, 1)
        hit(236, 106)  # Empty selections cannot be submitted.
        checked("bt-reselect-empty", [False] * 4)
        hit(-266, 29)
        app.key(0x1b)
        saved([2], 8192, "&so=2")
        edit()
        checked("bt-reselect-cancel", initial)

        hit(-266, 57)
        hit(236, 106)
        saved([2, 4], 8704, "&so=2,4")
        app.close()
        app.start()
        app.small_window()
        details()
        edit()
        checked("bt-reselect-restart", [False, True, False, True])
        hit(-266, 1)
        hit(236, 106)
        saved([4], 512, "&so=4")
        details()
        edit()
        checked("bt-reselect-removed", [False, False, False, True])
        hit(-266, -56)
        checked("bt-reselect-all", [True] * 4)
        hit(236, 106)
        saved(None, 14848, "")

        # The manifest can disappear either before the read or before commit.
        # Both cases must explain the problem and leave the old task intact.
        manifest = app.data / "bt" / f"{GID}.torrent"
        aside = app.root / "temporarily-unavailable.torrent"
        details()
        manifest.rename(aside)
        try:
            edit()
            error_visible("bt-reselect-read-error", (380, 185, 480, 310))
        finally:
            aside.rename(manifest)
        hit(236, 116)  # Retry after restoring the local manifest.
        time.sleep(.35)
        checked("bt-reselect-retry", [True] * 4)
        hit(-266, 29)
        manifest.rename(aside)
        try:
            hit(236, 106)
            time.sleep(.65)
            error_visible("bt-reselect-save-error", (100, app.hgt - 133, 760, app.hgt - 78))
            saved(None, 14848, "")
        finally:
            aside.rename(manifest)
        print("PASS paused BT selection, cancel, restart, remove, select all and error recovery")
    finally:
        app.close()


if __name__ == "__main__":
    run(sys.argv[1])
