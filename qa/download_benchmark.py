"""Paperwing's controlled Windows loopback benchmark. No other client is run.

    python -B -X utf8 qa/download_benchmark.py <exe>

Time from receipt of the first GET (including the probe) until the final file
is published. Startup, UI interaction, checksum and SQLite polling are excluded.
"""
import argparse
import contextlib
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import random
import re
import sqlite3
import statistics
import threading
import time

from desktop_smoke import Client, wait_for

MIB = 1024 * 1024
SIZE, RATE, CHUNK = 32 * MIB, 8 * MIB, 64 * 1024
# High-entropy, position-dependent bytes also detect misplaced ranges.
DATA = memoryview(random.Random(20261227).randbytes(SIZE))
SHA = hashlib.sha256(DATA).hexdigest()
ETAG = f'"{SHA}"'
NAME = "payload.bin"


class Origin(ThreadingHTTPServer):
    request_queue_size = 32

    def __init__(self, ranges):
        super().__init__(("127.0.0.1", 0), Request)
        self.ranges = ranges
        self.lock = threading.Lock()
        self.started = None
        self.requests = self.active = self.peak = 0


class Request(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        origin = self.server
        if self.path != "/" + NAME:
            self.send_error(404)
            return
        with origin.lock:
            if origin.started is None:
                origin.started = time.perf_counter()
            origin.requests += 1
        span = None
        if origin.ranges and self.headers.get("If-Range", ETAG) == ETAG:
            span = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        start, stop = (int(span[1]), int(span[2] or SIZE-1)+1) if span else (0, SIZE)
        if not 0 <= start < stop <= SIZE:
            self.send_error(416)
            return
        self.send_response(206 if span else 200)
        if span:
            self.send_header("Content-Range", f"bytes {start}-{stop-1}/{SIZE}")
        self.send_header("Accept-Ranges", "bytes" if origin.ranges else "none")
        self.send_header("ETag", ETAG)
        self.send_header("Content-Length", str(stop - start))
        self.end_headers()
        if stop - start == 1:  # A probe counts in elapsed time, not parallelism.
            self.wfile.write(DATA[start:stop])
            return
        with origin.lock:
            origin.active += 1
            origin.peak = max(origin.active, origin.peak)
        try:
            # Pace the end of each block against an absolute deadline. A new
            # request on a reused socket never receives an initial free burst.
            clock = time.perf_counter()
            for a in range(start, stop, CHUNK):
                b = min(a + CHUNK, stop)
                remaining = clock + (b - start) / RATE - time.perf_counter()
                if remaining > 0:
                    time.sleep(remaining)
                self.wfile.write(DATA[a:b])
        except ConnectionError:
            # A reassigned tail can legitimately close a longer request.
            self.close_connection = True
        finally:
            with origin.lock:
                origin.active -= 1


def sample(exe, connections, ranges):
    app = Client(exe)
    app.data.mkdir()
    settings = app.profile_settings(
        concurrent=1, connections=connections, download_limit=0,
        extra={"network": {"proxy": "direct", "retries": 0}})
    schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
        db.execute("CREATE TABLE gpui_appearance(id INTEGER PRIMARY KEY, transparency INTEGER, sound_enabled INTEGER)")
        db.execute("INSERT INTO gpui_appearance VALUES(1,50,0)")
        db.commit()

    output = app.dest / NAME
    with Origin(ranges) as server:
        threading.Thread(target=server.serve_forever, args=(.03,), daemon=True).start()
        try:
            app.start(f"http://127.0.0.1:{server.server_port}/{NAME}")
            app.click(app.w / 2 + 181, app.hgt / 2 + 188)
            timeout = time.perf_counter() + 30
            while not output.is_file():
                if time.perf_counter() >= timeout or app.proc.poll() is not None:
                    raise RuntimeError(f"Publication failed: {app.read()}")
                time.sleep(.003)
            elapsed = time.perf_counter() - server.started
            wait_for(lambda: app.read().get(NAME) == "complete", "committed download")
            with output.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            if output.stat().st_size != SIZE or digest != SHA:
                raise RuntimeError(f"Content mismatch: {digest}")
            if (server.peak > 1) != (ranges and connections > 1):
                raise RuntimeError(f"Unexpected peak payload requests: {server.peak}")
            if not ranges and server.requests != 1:
                raise RuntimeError("Ignored Range caused more than one full GET")
            print(f"PASS Range={ranges} slots={connections} peak={server.peak} GETs={server.requests} "
                  f"{elapsed:.3f} s  {SIZE / MIB / elapsed:.2f} MiB/s  SHA-256 OK", flush=True)
        finally:
            server.shutdown()
            app.close()
    output.unlink()  # Only the verified fixture in this fresh, private profile.
    return elapsed


def run(exe):
    print("Controlled Paperwing loopback only. No IDM or public-network comparison.", flush=True)
    print(f"{SIZE // MIB} MiB  SHA-256={SHA}  per connection={RATE // MIB} MiB/s")
    times = {1: [], 8: []}
    for _ in range(3):
        for slots in (1, 8):
            times[slots].append(sample(exe, slots, True))
    control = sample(exe, 8, False)
    medians = {k: statistics.median(v) for k, v in times.items()}
    for k, seconds in medians.items():
        print(f"Range {k} slots (n=3): median {seconds:.3f} s, {SIZE / MIB / seconds:.2f} MiB/s")
    print(f"Range median ratio {medians[1] / medians[8]:.2f}x")
    print(f"No Range, 8 slots (n=1): {control:.3f} s, {SIZE / MIB / control:.2f} MiB/s")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    run(parser.parse_args().exe.resolve(strict=True))
