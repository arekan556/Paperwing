"""Test file selection without a public tracker, peer or live user profile.

Start on a private QA desktop. The preverified manifest includes BEP 47
padding at index 1. It should never appear or shift the real file indices.
"""
import hashlib
import json
import sys
import time
from urllib.parse import quote

from browser_bridge_v2 import exchange
from list_scroll import ListClient
from desktop_smoke import ARTIFACTS, wait_for
from PIL import Image


def encode(value):
    if isinstance(value, int):
        return b"i%de" % value
    if isinstance(value, list):
        return b"l" + b"".join(map(encode, value)) + b"e"
    if isinstance(value, dict):
        return b"d" + b"".join(encode(k) + encode(v) for k, v in sorted(value.items())) + b"e"
    data = value.encode("utf-8") if isinstance(value, str) else value
    return str(len(data)).encode() + b":" + data


def seed(app):
    app._seed_profile(app.profile_settings(extra={
        "network": {"public_trackers": False},
        "system": {"clipboard_links": False}}), muted=True)
    cache = app.data / "bt" / "recycled"
    cache.mkdir(parents=True)
    files = [
        {"length": 6_291_456, "path": ["01 · 飞行指南.pdf"]},
        {"attr": "p", "length": 1024, "path": [".pad", "1024"]},
        {"length": 138_412_032, "path": ["02 · 高空摄影.mp4"]},
        {"length": 18_874_368, "path": ["03 · 调色素材.zip"]},
        {"length": 15_360, "path": ["版权说明.txt"]},
    ]
    size = sum(f["length"] for f in files)
    piece = 1 << 20
    name = "飞行摄影 · 教程与素材"
    info = {"files": files, "name": name, "piece length": piece,
            "pieces": bytes(20 * ((size + piece - 1) // piece))}
    key = hashlib.sha1(encode(info)).hexdigest()
    (cache / f"{key}.bt-{'a'*32}.torrent").write_bytes(encode({"info": info}))
    return f"magnet:?xt=urn:btih:{key}&dn={quote(name)}&xl={size}"


def run(binary):
    app = ListClient(binary)
    source = seed(app)
    try:
        app.start(source+"&so=2")
        app.small_window()
        def hit(x, y):
            app.click(app.w / 2 + x, app.hgt / 2 + y)
        app.snap("bt-manual")
        hit(224, 13)
        time.sleep(.4)
        app.snap("bt-initial-choice")
        app.key(0x1b)
        time.sleep(.3)
        app.key(0x1b)
        time.sleep(.5)
        reply, = exchange(app, {"links": [source, "https://downloads.invalid/photos.zip"]})
        assert reply["ok"] is True
        time.sleep(.7)
        app.snap("bt-draft")
        hit(204, -104)
        time.sleep(.4)
        app.snap("bt-contents")
        hit(-266, -56)
        app.snap("bt-empty")
        hit(236, 106)
        hit(-266, 2)
        app.snap("bt-one")
        hit(236, 106)
        app.snap("bt-saved")
        hit(204, -104)
        hit(-266, -56)
        app.key(0x1b)
        time.sleep(.3)
        hit(-240, -50)
        hit(-231, 116)
        app.snap("bt-paused-ready")
        assert not app.read()
        assert not list(app.dest.iterdir())
        # Only proceed if the immediate-download switch and the HTTP row
        # are both visibly off. Never create a live Internet task in QA.
        with Image.open(ARTIFACTS / "bt-paused-ready.png") as image:
            def blue(x, y):
                u, v = (app.w / 2 + x) * app.dpi, (app.hgt / 2 + y) * app.dpi
                colors = image.crop((round(u)-7, round(v)-7, round(u)+7, round(v)+7)).convert("RGB")
                return sum(n for n, (r, g, b) in colors.getcolors(256) if b > r + 78 and b > g + 32)
            assert blue(-240, -104) > 60
            assert blue(-240, -50) < 10
            assert blue(-231, 116) < 10
        hit(207, 202)
        wait_for(lambda: "paused" in app.read().values(), "paused selection")
        app.close()
        queue = app.data / "bt" / "queue.json"
        def saved():
            job, = json.loads(queue.read_text(encoding="utf-8"))["jobs"]
            assert job["files"] == [2], job["files"]
            assert job["task"]["source"].endswith("&so=2")
            assert job["task"]["total"] == 138_412_032
            assert not list(app.dest.iterdir())
        saved()
        app.start()
        assert list(app.read().values()) == ["paused"]
        saved()
        print("PASS single selected BT file at wire index 2, after cancel, submit and restart")
    finally:
        app.close()


if __name__ == "__main__":
    run(sys.argv[1])
