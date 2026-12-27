"""User-facing paths for site settings and SHA-256 verification."""
import contextlib
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sqlite3
import sys
import threading
import time

from PIL import Image

from desktop_smoke import ARTIFACTS, Client, wait_for
from settings_pages import switch


class Origin(BaseHTTPRequestHandler):
    payload = b"Peregrine Falcon verification reference\n" * 25000
    paths = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.paths.append(self.path)
        self.send_response(200)
        self.send_header("Content-Length", str(len(self.payload)))
        self.end_headers()
        self.wfile.write(self.payload)


def exercise(app, url):
    def hit(dx, dy):
        app.click(app.w/2 + dx, app.hgt/2 + dy)

    def rules():
        with contextlib.closing(sqlite3.connect(app.db)) as db:
            current, = db.execute("SELECT data FROM gpui_settings WHERE id=1").fetchone()
            return json.loads(current).get("extra", {}).get("sites", [])

    def verdict(label, match):
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as img:
            x, y = app.w/2, app.hgt/2
            region = img.crop(tuple(round(n * app.dpi) for n in (x-245, y+30, x+245, y+145)))
            green = red = 0
            for n, (r,g,b) in region.convert("RGB").getcolors(300000):
                green += n if g > r + 70 and g > b + 15 else 0
                red += n if r > g + 70 and r > b + 55 else 0
            assert (green > 28 and green > red) if match else (red > 28 and red > green), (label, green, red)

    app.seed_loopback()
    app.start(url + "/verified.bin")
    hit(181, 188)
    app.wait("verified.bin", "complete")
    app.tab("finished")
    app.row_click("details")
    app.snap("hash-detail")
    app.key(0x1B)
    app.row_click("primary")
    time.sleep(.35)
    app.type(hashlib.sha256(Origin.payload).hexdigest())
    time.sleep(.25)
    verdict("hash-match", True)
    app.key(0x1B)
    app.key(0x1B)
    app.row_click("primary")
    time.sleep(.3)
    app.type("1" * 64)
    time.sleep(.25)
    verdict("hash-mismatch", False)
    app.key(0x1B)
    app.key(0x1B)
    print("PASS SHA-256 match and mismatch from completed task rows", flush=True)
    app.click(app.w-173, 29)
    switch(app, "sites")
    hit(310, -140)
    app.type("https://Media.Example.org/path/file.zip")
    app.snap("site-editor")
    hit(303, 212)
    wait_for(lambda: bool(rules()), "new site rule", timeout=4)
    assert rules() == [{"host":"media.example.org", "concurrent":2, "connections":4, "limit":0}], rules()
    app.click(app.w-173, 29)
    switch(app, "sites")
    app.snap("site-rule")
    hit(309, -88)
    hit(214, 212)
    assert rules(), "cancel unexpectedly removed the rule"
    print("PASS origin-only site rule and cancellation", flush=True)
    app.close()
    before = list(Origin.paths)
    app.start()
    assert app.read()["verified.bin"] == "complete"
    assert rules()[0]["host"] == "media.example.org"
    assert Origin.paths == before
    print("PASS site rule and completed task survive restart without new requests", flush=True)


if __name__ == "__main__":
    client = Client(sys.argv[1])
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(client, f"http://127.0.0.1:{server.server_port}")
        except Exception:
            if client.proc and client.proc.poll() is None:
                client.snap("advanced-failure")
            raise
        finally:
            client.close()
            server.shutdown()
