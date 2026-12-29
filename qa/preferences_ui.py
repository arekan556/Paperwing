"""Exercise the settings editor, rules, validation and history on an isolated profile."""
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sqlite3
import sys
import threading
import time
from pathlib import Path

from PIL import Image

from browser_bridge_v2 import exchange, EXTENSION
from desktop_smoke import ARTIFACTS, Client, wait_for
from settings_pages import switch


class Origin(BaseHTTPRequestHandler):
    paths = []
    data = b"Test for directory policy." * 1300

    def log_message(self, *_):
        pass

    def do_GET(self):
        Origin.paths.append(self.path)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.data)))
        self.end_headers()
        self.wfile.write(self.data)


def verify(app, origin):
    app.data.mkdir()
    schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
    base = app.profile_settings(concurrent=3, connections=2, download_limit=0, upload_limit=0)
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(base),))
        db.execute("CREATE TABLE gpui_appearance(id INTEGER PRIMARY KEY,transparency INTEGER,sound_enabled INTEGER)")
        db.execute("INSERT INTO gpui_appearance VALUES(1,50,0)")
        db.commit()

    def prefs():
        with contextlib.closing(sqlite3.connect(app.db)) as con:
            return json.loads(con.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()[0])

    app.start()
    x, y = app.w/2, app.hgt/2

    def hit(dx, dy):
        app.click(x+dx, y+dy)

    def gear():
        app.click(app.w-173, 29)

    modes = {"manual": -105, "check": 24, "download": 154, "install": 282}

    def check_mode(name, label):
        # Only the selected policy uses bright blue text. Check the actual
        # segment so that a missed click cannot pass just by leaving Manual on.
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as frame:
            selected = []
            for mode, dx in modes.items():
                left, right = (round(frame.width / 2 + (dx + n) * app.dpi) for n in (-48, 48))
                top, bottom = (round(frame.height / 2 + n * app.dpi) for n in (84, 116))
                region = frame.crop((left, top, right, bottom)).convert("RGB")
                blue = sum(count for count, (r, g, b) in region.getcolors(300000)
                           if b - r > 110 and b - g > 65)
                if blue >= 8:
                    selected.append(mode)
            assert selected == [name], (label, selected)

    def edit(dx, dy, old_length, new_value):
        hit(dx, dy)
        app.key(0x24)
        for _ in range(old_length):
            app.post(0x100, 0x2e, 1)
            app.post(0x101, 0x2e, 0xc0000001)
            time.sleep(.035)
        app.type(new_value)

    gear()
    switch(app, "network")
    edit(-25, -110, 0, "direct")
    edit(-110, -40, 2, "9")
    edit(23, -40, 2, "25")
    edit(156, -40, 1, "1")
    edit(289, -40, 3, "800")
    edit(-88, 31, 3, "90")
    edit(90, 31, 1, "6")
    edit(267, 31, 1, "4")
    app.snap("prefs-network")
    switch(app, "files")
    for dy in [-117, -40, 37]:
        hit(316, dy)
    app.snap("prefs-files")
    switch(app, "schedule")
    hit(316, -117)
    edit(-100, -17, 5, "22:00")
    edit(85, -17, 5, "06:30")
    edit(270, -17, 4, "8192")
    app.snap("prefs-schedule")
    switch(app, "browser")
    reply, = exchange(app, dict(op="ping", automatic=True, **EXTENSION))
    assert reply["ok"] and reply["version"]
    hit(132, 74)  # read-only status refresh
    app.snap("prefs-heartbeat")
    switch(app, "update")
    # An empty field can resolve to the publisher's built-in feed.
    # An explicit invalid URL must fail even on builds with that default.
    edit(0, 8, 0, "bad")
    hit(modes["check"], 100)
    hit(303, 212)
    check_mode("check", "prefs-feed-error")
    assert prefs() == base, prefs()
    for name in ("download", "install"):
        hit(modes[name], 100)
        check_mode(name, "prefs-update-" + name)
    hit(modes["manual"], 100)  # Only Manual is committed and used on restart.
    manifest = "https://example.invalid/manifest.json"
    package = "https://example.invalid/full.pff"
    edit(0, 8, 3, manifest)
    edit(0, 52, 0, package)
    check_mode("manual", "prefs-update")
    hit(303, 212)
    wait_for(lambda: prefs().get("extra"), "save advanced settings")
    saved = prefs()
    assert {k: saved[k] for k in base} == base
    extra = saved["extra"]
    assert extra["network"] == {
        "proxy": "direct", "connect_timeout_s": 9, "idle_timeout_s": 25, "retries": 1,
        "retry_delay_ms": 800, "hls_parallel": 6, "hls_retries": 4, "magnet_timeout_s": 90,
        "public_trackers": True, "ed2k_kad": False
    }, extra
    assert extra["files"] == {"remember": True, "categorize": True, "reject_duplicate": True}, extra
    assert extra["schedule"] == {
        "enabled": True, "start_minute": 22*60, "end_minute": 6*60+30, "download_limit": 8192*1024
    }, extra
    assert extra["updates"] == {"source": manifest, "full_url": package, "automatic": False}, extra
    print("PASS cross-page validation and atomic save", flush=True)
    app.close()
    app.start(origin+"/report.pdf", origin+"/archive.zip")
    hit(181, 188)
    app.wait("report.pdf", "complete")
    app.wait("archive.zip", "complete")
    assert (app.dest/"文档/report.pdf").read_bytes() == Origin.data
    assert (app.dest/"压缩包/archive.zip").read_bytes() == Origin.data
    assert (app.data/"last-directory.txt").is_file()
    assert prefs() == saved
    print("PASS categorization and saved preferences after restart", flush=True)
    app.close()
    before = list(Origin.paths)
    app.start(origin+"/report.pdf")
    hit(181, 188)
    time.sleep(.3)
    app.snap("prefs-same-name")
    assert Origin.paths == before and not (app.dest/"文档/report (1).pdf").exists()
    app.key(0x1B)
    gear()
    switch(app, "files")
    hit(316, -40)
    hit(214, 212)
    assert saved == prefs()
    print("PASS duplicate rejected before network I/O, cancellation keeps committed values", flush=True)


if __name__ == "__main__":
    client = Client(sys.argv[1])
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            verify(client, f"http://127.0.0.1:{server.server_port}")
        except Exception:
            if client.proc and client.proc.poll() is None:
                client.snap("prefs-failure")
            raise
        finally:
            client.close()
            server.shutdown()
