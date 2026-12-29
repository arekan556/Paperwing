"""Verify the real new-task dialog through a local, non-forwarding HTTP proxy.

Only the dedicated test application is addressed. All example links use the
reserved .invalid domain. The proxy generates every response in memory.
"""
import contextlib
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import threading
import time
from urllib.parse import urlsplit

from desktop_smoke import Client, wait_for


SITE = "http://media-test.invalid"
INSPECT_BUTTON = (-12, -135)
MASTER = b"""#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="ext",NAME="English",LANGUAGE="en",URI="alternate.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=1500000,AUDIO="ext"
external.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080,CODECS="avc1.42E01E,mp4a.40.2"
movie/1080.m3u8
"""
CLIP = b"""#EXTM3U
#EXTINF:4,
part01.ts
#EXTINF:4,
part02.ts
#EXT-X-ENDLIST
"""


class Proxy(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        self.server.paths.append((url.path, self.headers.get("Range")))
        if url.hostname != "media-test.invalid" or url.query or any(
                self.headers.get(h) for h in ("Authorization", "Cookie", "Referer")):
            self.send_error(400)
            return
        if url.path == "/download":
            self.send_response(206)
            self.send_header("Content-Type", "application/zip")
            self.send_header("Content-Range", "bytes 0-0/16777216")
            self.send_header("Content-Disposition", 'attachment; filename="resolved.zip"')
            self.send_header("ETag", '"preview"')
            body = b"P"
        elif url.path in ("/master.m3u8", "/movie/1080.m3u8"):
            self.send_response(200)
            self.send_header("Content-Type", "application/vnd.apple.mpegurl")
            body = MASTER if url.path == "/master.m3u8" else CLIP
        elif url.path == "/slow":
            self.server.release.wait(10)
            return
        else:
            self.send_error(404)
            return
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def seed(app, port):
    app.data.mkdir()
    schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
    settings = app.profile_settings(
        concurrent=1, connections=4,
        extra={"network": {"proxy": f"http://127.0.0.1:{port}", "retries": 0},
               "updates": {"automatic": False}, "system": {"clipboard_links": False}})
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
        db.execute("CREATE TABLE gpui_appearance(id INTEGER PRIMARY KEY, transparency INTEGER, sound_enabled INTEGER)")
        db.execute("INSERT INTO gpui_appearance VALUES(1,50,0)")
        db.commit()


def records(app):
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        return {uri: (name, status) for uri, name, status in db.execute(
            "SELECT uri, name, status FROM download_history")}


def run(app, server):
    seed(app, server.server_port)

    def click(dx, dy):
        app.click(app.w / 2 + dx, app.hgt / 2 + dy)

    def preview(path, expected):
        calls = len(server.paths)
        app.start(SITE + path)
        assert len(server.paths) == calls, "Opening a draft made a request"
        click(*INSPECT_BUTTON)
        wait_for(lambda: len(server.paths) > calls, "explicit preview request", timeout=4)
        assert server.paths[-1] == (path, expected), server.paths
        time.sleep(.25)

    def admit_paused(url):
        assert SITE + url not in records(app)
        click(-223, 122)
        click(181, 188)
        wait_for(lambda: records(app).get(SITE + url, ("", ""))[1] == "paused",
                 "admit only after confirmation", timeout=4)
        app.close()

    preview("/download", "bytes=0-0")
    app.snap("inspect-range")
    click(196, 181)
    app.snap("inspect-filled")
    admit_paused("/download")
    assert records(app)[SITE + "/download"] == ("resolved.zip", "paused")
    print("PASS one-byte preview and explicit filename adoption", flush=True)

    preview("/master.m3u8", None)
    app.snap("inspect-streams")
    assert len(server.paths) == 2, "A child playlist was requested without a selection"
    click(191, -81)
    wait_for(lambda: len(server.paths) >= 4, "chosen stream", timeout=4)
    assert server.paths[2:] == [("/master.m3u8", None), ("/movie/1080.m3u8", None)], server.paths
    time.sleep(.25)
    app.snap("inspect-vod")
    click(196, 181)
    digest = hashlib.sha256((SITE + "/master.m3u8").encode() + b"\0" + MASTER).hexdigest()
    chosen = "/master.m3u8#pf-v1=0-" + digest
    admit_paused(chosen)
    assert len(server.paths) == 4 and SITE + "/master.m3u8" not in records(app)
    print("PASS explicit HLS choice without probing unrelated playlists or segments", flush=True)

    preview("/slow", "bytes=0-0")
    app.key(0x1B)
    server.release.set()
    time.sleep(.25)
    app.snap("inspect-cancelled")
    admit_paused("/slow")
    assert len(server.paths) == 5
    assert set(records(app)) == {SITE + p for p in ("/download", chosen, "/slow")}
    print("PASS Escape cancels the pending request and keeps the original draft", flush=True)


if __name__ == "__main__":
    client = Client(sys.argv[1])
    with ThreadingHTTPServer(("127.0.0.1", 0), Proxy) as proxy:
        proxy.paths = []
        proxy.release = threading.Event()
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
        try:
            run(client, proxy)
        except Exception:
            print("HTTP requests", proxy.paths, flush=True)
            print("Admissions", records(client) if client.db.exists() else {}, flush=True)
            if client.proc and client.proc.poll() is None:
                client.snap("inspect-failure")
            raise
        finally:
            proxy.release.set()
            client.close()
            proxy.shutdown()
