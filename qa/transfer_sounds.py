"""Test cue dispatch on loopback, with playback replaced by diagnostic events.

    cargo build --release --locked --features frame-trace
    python -B -X utf8 qa/transfer_sounds.py <exe>
"""
import argparse
import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sqlite3
import threading
import time
from unittest.mock import patch

from desktop_smoke import Client, wait_for


class Origin(BaseHTTPRequestHandler):
    data = b"local sound fixture\n" * 1024
    release = threading.Event()

    def log_message(self, *args):
        pass

    def do_GET(self):
        # Keep even a tiny download active until the UI has seen its start.
        if not self.release.wait(15):
            self.send_error(503)
        elif self.path.endswith("missing.bin"):
            self.send_error(404)
        else:
            self.send_response(200)
            self.send_header("Content-Length", str(len(self.data)))
            self.end_headers()
            self.wfile.write(self.data)


def run(exe):
    binary = exe.read_bytes()
    if b"PEREGRINE_SOUND_TRACE" not in binary or b"PEREGRINE_SOUND " not in binary:
        raise SystemExit("Refusing playback. Use a --features frame-trace build.")
    app = Client(exe)
    app.data.mkdir()
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        settings = app.profile_settings(concurrent=3, connections=1)
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
        db.commit()

    def cues():
        text = (app.root / "ui.err").read_text(encoding="utf-8", errors="replace")
        return [s.split()[-1] for s in text.splitlines() if s.startswith("PEREGRINE_SOUND ")]

    def cycle(names, expected):
        before = cues() if (app.root / "ui.err").exists() else []
        Origin.release.clear()
        try:
            with patch.dict(os.environ, PEREGRINE_SOUND_TRACE="1"):
                app.start(*(url + name for name in names))
            assert cues() == before, "History replayed on startup"
            if names:
                app.click(app.w / 2 + 181, app.hgt / 2 + 188)
                wait_for(lambda: all(app.read().get(n) == "active" for n in names), "active batch")
                time.sleep(.32)
                assert cues() == before, "Starting a transfer must be silent"
                Origin.release.set()
                for name in names:
                    missing = name.endswith("missing.bin")
                    app.wait(name, "error" if missing else "complete")
                    if not missing:
                        assert (app.dest / name).read_bytes() == Origin.data
            time.sleep(.45)
        finally:
            Origin.release.set()
            app.close()
        assert cues() == before + expected, (names, cues(), before + expected)

    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        url = f"http://127.0.0.1:{server.server_port}/"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            cycle(["first.bin", "second.bin"], ["complete"])
            print("PASS simultaneous downloads start silently and share one finish cue")
            cycle(["missing.bin"], ["error"])
            print("PASS HTTP error triggers one failure cue")
            cycle([], [])
            print("PASS restarting with completed and failed transfers is silent")
            with contextlib.closing(sqlite3.connect(app.db)) as db:
                db.execute("CREATE TABLE IF NOT EXISTS gpui_appearance "
                           "(id INTEGER PRIMARY KEY, transparency INTEGER, sound_enabled INTEGER)")
                db.execute("INSERT OR REPLACE INTO gpui_appearance VALUES(1,50,0)")
                db.commit()
            cycle(["quiet.bin", "quiet-missing.bin"], [])
            print("PASS mute suppresses all transfer cues")
        finally:
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    run(parser.parse_args().exe.resolve(strict=True))
