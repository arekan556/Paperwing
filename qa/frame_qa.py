"""Windows GPUI render cadence QA. No screen capture, global input or clipboard.

    cargo build --release --locked --features frame-trace
    python -B qa/frame_qa.py target/release/peregrine-falcon.exe frames.csv [--ui-only]
    python -B qa/frame_qa.py --analyze frames.csv

Keep the test window in front. Use a new CSV filename for each run.
The Python standard library suffices for capture and offline analysis.

FRAME_TRACE is private to the child process. One row per Render invocation:
time_us,active,animating,stage,refresh_hz. This measures application render
callbacks, not DXGI presents or physical scans. No long interval is discarded.
"""
from __future__ import annotations

import argparse
import contextlib
import csv
import ctypes as c
from ctypes import wintypes as w
from collections import defaultdict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import re
import sqlite3
import statistics
import subprocess
import tempfile
import threading
from time import perf_counter, sleep
from typing import NamedTuple


ROOT = Path(__file__).resolve().parents[1]


class Frame(NamedTuple):
    time_us: int
    active: bool
    animating: bool
    stage: str
    hz: float


def flag(value):
    return {"1": True, "0": False, "true": True, "false": False}[value.strip().lower()]


def read_trace(path):
    frames = []
    with path.open("r", newline="", encoding="utf-8-sig") as stream:
        for row in csv.reader(stream, skipinitialspace=True):
            if not row or row[0].strip() == "time_us":
                continue
            stamp, active, animating, stage, hz = row[:5]
            item = Frame(int(stamp), flag(active), flag(animating), stage.strip(), float(hz))
            if not math.isfinite(item.hz) or item.hz < 0:
                raise ValueError(f"Invalid refresh rate in row {len(frames)+1}")
            if frames and item.time_us < frames[-1].time_us:
                raise ValueError("Frame trace clock went backwards")
            frames.append(item)
    if len(frames) < 2:
        raise ValueError("Missing Render events. Check the FRAME_TRACE build.")
    return frames


def percentile(ordered, q):
    index = (len(ordered) - 1) * q
    lo = int(index)
    return ordered[lo] + (ordered[math.ceil(index)] - ordered[lo]) * (index - lo)


def metrics(label, values, hz=None):
    if not values:
        return
    times = sorted(values)
    n = len(times)
    mean = statistics.fmean(times)
    p50, p95, p99 = (percentile(times, q) for q in (.5, .95, .99))
    rate = f"{1000 / mean:6.1f}" if mean and hz else "    --"
    info = (f"{label:<24} {n:5} {mean:8.3f} {p50:8.3f} {p95:8.3f}"
            f" {p99:8.3f} {times[-1]:8.3f} {rate}")
    if hz:
        # Short intervals can otherwise inflate the apparent frame rate.
        short = sum(t < 500 / hz for t in times)
        long = sum(t > 1500 / hz for t in times)
        info += f" {short:5} {long:5}"
    print(info)


def analyze(path):
    frames = read_trace(path)
    print(f"{len(frames)} renders, elapsed {(frames[-1].time_us-frames[0].time_us)*1e-6:.3f}s,"
          f" {sum(not f.active for f in frames)} inactive renders")
    stages = defaultdict(list)
    active = defaultdict(list)
    idle, inactive, changed = [], [], []
    rows = defaultdict(list)
    for a, b in zip(frames, frames[1:]):
        dt = (b.time_us - a.time_us) * .001
        if not a.active or not b.active:
            inactive.append(dt)
        elif a.hz != b.hz:
            changed.append(dt)
        else:
            # Predecessor requested a frame, even if the current frame landed
            # on the terminal value. Do not count idle -> new input as motion.
            if a.animating:
                stages[a.hz, a.stage].append(dt)
                active[a.hz].append(dt)
            else:
                idle.append(dt)
            # Row-local GPUI canvases may request frames outside motion_frame.
            if a.stage == b.stage == "rows":
                rows[a.hz].append(dt)
    print("intervals (ms)              n     mean      p50      p95      p99      max    fps short  long")
    for hz in sorted(set(active) | set(rows)):
        print(f"screen {hz:g} Hz" + (f" ({1000/hz:.4f} ms), short <0.5 period, long >1.5 periods" if hz else ""))
        for (refresh, stage), values in sorted(stages.items()):
            if refresh == hz:
                metrics(stage, values, hz)
        metrics("animated overall", active[hz], hz)
        metrics("rows incl. data gaps*", rows[hz], hz)
    metrics("not requesting frames", idle)
    metrics("inactive boundary", inactive)
    metrics("refresh-rate change", changed)
    if any(rows.values()):
        print("* Diagnostic rows sample overlaps the previous groups, not counted twice.")
    if not any(active.values()):
        raise RuntimeError("No active animated samples. Check foreground focus and reduced motion.")


class Loopback(BaseHTTPRequestHandler):
    # Static, non-sensitive fixture. No external requests or disk reads.
    length = 32 * 1024 ** 2
    payload = bytes(range(256)) * 256
    started = threading.Event()

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path != "/test.bin":
            return self.send_error(404)
        match = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        lo, hi = (int(match[1]), int(match[2] or self.length - 1)) if match else (0, self.length - 1)
        if not 0 <= lo <= hi < self.length:
            return self.send_error(416)
        self.send_response(206 if match else 200)
        if match:
            self.send_header("Content-Range", f"bytes {lo}-{hi}/{self.length}")
        self.send_header("Content-Length", str(hi - lo + 1))
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("ETag", '"frame-qa-v1"')
        self.end_headers()
        if self.command == "HEAD":
            return
        self.started.set()
        try:
            while lo <= hi:
                chunk = self.payload[lo % len(self.payload):][:hi - lo + 1]
                self.wfile.write(chunk)
                lo += len(chunk)
        except (ConnectionError, OSError):
            pass

    do_HEAD = do_GET


def seed(profile, percent):
    dest = profile / "downloads"
    dest.mkdir()
    settings = dict(directory=str(dest), concurrent=1, connections=4, download_limit=2048*1024,
                    upload_limit=0, close_to_tray=False, close_choice_made=True)
    with contextlib.closing(sqlite3.connect(profile / "history.db")) as db:
        db.executescript((ROOT / "src/storage/schema.sql").read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings(id,data) VALUES(1,?)", (json.dumps(settings),))
        db.execute("CREATE TABLE gpui_appearance(id INTEGER PRIMARY KEY, transparency INTEGER, sound_enabled INTEGER)")
        db.execute("INSERT INTO gpui_appearance VALUES (1,?,0)", (percent,))
        db.commit()


def check_transfer(profile, expected):
    end = perf_counter() + 5
    with contextlib.closing(sqlite3.connect((profile/"history.db").as_uri() + "?mode=ro", uri=True)) as db:
        while perf_counter() < end:
            row = db.execute("SELECT status FROM download_history").fetchone()
            if row == (expected,):
                return
            sleep(.06)
    raise AssertionError(f"Isolated transfer state {row} instead of {expected}")


def checked(result):
    if not result:
        raise c.WinError(c.get_last_error())
    return result


def drive(exe, trace, profile, origin):
    # Load user32 only on the test path. --analyze can run outside Windows.
    U = c.WinDLL("user32", use_last_error=True)
    callback = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)

    def bind(name, result, *args):
        fn = getattr(U, name)
        fn.restype, fn.argtypes = result, args
        return fn

    bind("SetThreadDpiAwarenessContext", c.c_void_p, c.c_void_p)(-4)
    bind("EnumWindows", w.BOOL, callback, w.LPARAM)
    bind("GetWindowThreadProcessId", w.DWORD, w.HWND, c.POINTER(w.DWORD))
    bind("IsWindowVisible", w.BOOL, w.HWND)
    bind("GetWindowTextW", c.c_int, w.HWND, w.LPWSTR, c.c_int)
    bind("GetClientRect", w.BOOL, w.HWND, c.POINTER(w.RECT))
    bind("GetDpiForWindow", w.UINT, w.HWND)
    bind("PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)

    def owns(handle):
        pid = w.DWORD()
        U.GetWindowThreadProcessId(handle, c.byref(pid))
        return pid.value == proc.pid and proc.poll() is None

    def find_window():
        found = []

        @callback
        def inspect(handle, _):
            if owns(handle) and U.IsWindowVisible(handle):
                title = c.create_unicode_buffer(256)
                U.GetWindowTextW(handle, title, len(title))
                if title.value == "Peregrine Falcon":
                    found.append(handle)
                    return False
            return True

        end = perf_counter() + 18
        while proc.poll() is None and perf_counter() < end:
            U.EnumWindows(inspect, 0)
            if found:
                return found[0]
            sleep(.05)
        raise RuntimeError("The isolated application did not open its main window")

    env = dict(os.environ, PEREGRINE_HOME=str(profile), FRAME_TRACE=str(trace), RUST_BACKTRACE="1",
               PEREGRINE_SOUND_TRACE="1", PEREGRINE_NO_CLIPBOARD="1")
    proc = subprocess.Popen([str(exe)], env=env, stdin=subprocess.DEVNULL)
    hwnd = find_window()

    def post(msg, a=0, b=0):
        if not owns(hwnd) or not U.IsWindowVisible(hwnd):
            raise RuntimeError("The isolated window is unavailable")
        checked(U.PostMessageW(hwnd, msg, a, b))

    def move(x, y):
        point = round(x * scale) | (round(y * scale) << 16)
        post(0x200, 0, point)
        return point

    def click(x, y, pause=.32):
        point = move(x, y)
        sleep(.035)
        post(0x201, 1, point)
        sleep(.035)
        post(0x202, 0, point)
        sleep(pause)

    def escape():
        post(0x100, 0x1B, 1)
        post(0x101, 0x1B, 0xC0000001)
        sleep(.26)

    def type_text(value):
        for ch in value:
            post(0x102, ord(ch), 1)
        sleep(.33)

    try:
        sleep(.9)
        rect = w.RECT()
        checked(U.GetClientRect(hwnd, c.byref(rect)))
        scale = checked(U.GetDpiForWindow(hwnd)) / 96
        width, height = rect.right / scale, rect.bottom / scale
        if not (850 <= width <= 1095 and 550 <= height <= 720):
            raise RuntimeError(f"Unexpected client size {width:g} x {height:g}")
        print(f"Test PID {proc.pid}, {width:g} x {height:g} client at {scale:.0%}", flush=True)
        move(340, 260)
        sleep(1.45)
        for pause in (.39, .063):
            for y in (210, 259, 305, 164):
                click(88, y, pause)
            sleep(.66)
        click(width - 303, 29)
        type_text("frame-qa")
        escape()
        click(90, 100)
        escape()
        click(width - 173, 29)
        escape()
        move(340, 260)
        sleep(1.45)
        if origin:
            click(90, 100)
            type_text(origin + "/test.bin")
            click(width / 2 + 181, height / 2 + 188)
            if not Loopback.started.wait(5):
                raise AssertionError("The test server received no data requests")
            check_transfer(profile, "active")
            sleep(4.25)
            click(width - 113, 92)
            escape()
            click(width - 190, 189)
            check_transfer(profile, "paused")
            print("Verified real loopback transfer and pause", flush=True)
            move(340, 260)
            sleep(1.25)
    finally:
        if owns(hwnd):
            checked(U.PostMessageW(hwnd, 0x10, 0, 0))
        if proc.wait(timeout=20) != 0:
            raise RuntimeError(f"Test client exit status {proc.returncode}")


def run(exe, output, with_rows, percent):
    if output.exists():
        raise FileExistsError(f"Refusing to replace existing trace: {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with contextlib.ExitStack() as cleanup:
        profile = Path(cleanup.enter_context(tempfile.TemporaryDirectory(prefix="frame-qa-"))).resolve()
        # Trace::drop uses create_new, so this path must not exist at startup.
        trace = profile / "frames.csv"
        seed(profile, percent)
        origin = None
        if with_rows:
            Loopback.started.clear()
            srv = cleanup.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Loopback))
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            cleanup.callback(srv.shutdown)
            origin = f"http://127.0.0.1:{srv.server_port}"
        try:
            drive(exe, trace, profile, origin)
        finally:
            if trace.exists() and trace.stat().st_size:
                with output.open("xb") as stream:
                    stream.write(trace.read_bytes())
                print(f"Saved {output}", flush=True)
        if not trace.exists() or not trace.stat().st_size:
            raise RuntimeError("Missing trace. Build the executable with --features frame-trace.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path, help="EXE to run or CSV to analyze")
    parser.add_argument("output", nargs="?", type=Path)
    parser.add_argument("--ui-only", action="store_true", help="Skip loopback download")
    parser.add_argument("--transparency", type=int, default=50, help="Window material, 0 through 100")
    parser.add_argument("--analyze", action="store_true", help="Only read an existing trace")
    args = parser.parse_args()
    source = args.input.resolve(strict=True)
    if args.analyze:
        if args.output or source.suffix.lower() != ".csv":
            parser.error("Use --analyze trace.csv")
        analyze(source)
        return
    if source.suffix.lower() != ".exe" or not args.output or args.output.suffix.lower() != ".csv":
        parser.error("Expected app.exe and trace.csv")
    output = args.output.resolve()
    if not 0 <= args.transparency <= 100:
        parser.error("Transparency must be 0 through 100")
    run(source, output, not args.ui_only, args.transparency)
    analyze(output)


if __name__ == "__main__":
    main()
