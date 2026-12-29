"""Windows-only update policy tests, run on a private non-displayed QA desktop.

PEREGRINE_QA_FEED points at a local, signed release with a matching delta,
a full artifact and no external mirror. The only argument is the older
portable Paperwing.exe. PEREGRINE_QA_IDLE=1 also exercises the
60-second automatic install and restart. No public network or profile.
"""
from __future__ import annotations

import base64
from contextlib import contextmanager, ExitStack, closing
import ctypes as c
from ctypes import wintypes as w
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import sys
import tempfile
import threading
import time
from unittest.mock import patch
import zipfile

from desktop_smoke import Client, U, wait_for
from native_pickers import check_alive
from release_update import APP, K, close_child, find_child, profile, tls_fixture


def require_private_desktop():
    """Reject a direct launch on the user's desktop, even by mistake."""
    K.GetCurrentThreadId.restype = w.DWORD
    U.GetThreadDesktop.argtypes = (w.DWORD,)
    U.GetThreadDesktop.restype = w.HDESK
    U.GetUserObjectInformationW.argtypes = (
        w.HANDLE, c.c_int, w.LPVOID, w.DWORD, c.POINTER(w.DWORD))
    desktop = U.GetThreadDesktop(K.GetCurrentThreadId())
    name, size = c.create_unicode_buffer(128), w.DWORD()
    if (not desktop or not U.GetUserObjectInformationW(desktop, 2, name, c.sizeof(name), c.byref(size))
            or not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", name.value)):
        raise SystemExit("Run this test through qa_desktop.py on a private Paperwing QA desktop.")


class Release:
    def __init__(self, folder):
        self.signed = (folder / "manifest.json").read_bytes()
        self.meta = json.loads(base64.b64decode(json.loads(self.signed)["payload"], validate=True))
        if self.meta.get("full_url") or not self.meta.get("delta"):
            raise ValueError("Use a test feed with a matching delta and no external full_url")
        self.files = {"manifest.json": self.signed}
        delta, full = self.meta["delta"]["artifact"], self.meta["full"]
        self.delta, self.full = delta["name"], full["name"]
        for item in (delta, full):
            assert re.fullmatch(r"pf-[0-9a-f]{64}\.pf[df]", item["name"])
            data = (folder / item["name"]).read_bytes()
            assert len(data) == item["size"] and sha256(data).hexdigest() == item["sha256"]
            self.files[item["name"]] = data
        self.bundle, = folder.glob("*-windows-x64.zip")


class Trial:
    def __init__(self, folder, seed, release, case):
        self.name, self.release = case, release
        self.stop = threading.Event()
        self.requests, self.holds = [], []
        self.root = folder / "便携版"
        shutil.copytree(seed.parent, self.root)
        self.app = Client(self.root / APP)
        self.old_hash = sha256(self.app.exe.read_bytes()).hexdigest()
        if case.startswith("mirror"):
            (self.root / "PORTABLE.md").write_text("Matched by full package only", encoding="utf-8")

    def handler(self):
        trial = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                name = self.path.removeprefix("/")
                try:
                    if name == "hold.bin":
                        # Keep the connection alive throughout the complete idle interval.
                        trial.holds.append(name)
                        self.send_response(200)
                        self.send_header("Content-Length", str(4 * 1024 * 1024))
                        self.end_headers()
                        while not trial.stop.wait(.25):
                            self.wfile.write(b"1" * 1024)
                        return
                    trial.requests.append(name)
                    if name == "full.pff":
                        data = trial.release.files[trial.release.full]
                        if trial.name == "mirror-corrupt":
                            data = bytes([data[0] ^ 1]) + data[1:]
                    elif name in trial.release.files:
                        data = trial.release.files[name]
                    else:
                        self.send_error(404)
                        return
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except (ConnectionError, OSError):
                    pass  # The active transfer is closed by normal client shutdown.

        return Handler

    def start(self, server, trust):
        base = f"https://127.0.0.1:{server.server_port}/"
        prefs = profile(self.app, base + "manifest.json", False)
        updates = {"source": base + "manifest.json", "full_url": base + "full.pff"}
        if self.name != "default":
            updates["automatic"] = self.name != "disabled"
        if self.name not in ("default", "legacy"):
            updates["action"] = (
                "check" if self.name == "check" else
                "download" if self.name in ("download", "mirror", "mirror-corrupt") else "install")
        prefs["extra"]["updates"] = updates
        with closing(sqlite3.connect(self.app.db)) as db:
            db.execute("UPDATE gpui_settings SET data=? WHERE id=1", (json.dumps(prefs),))
            db.commit()
        args = [base + "hold.bin"] if self.name in ("active", "modal") else []
        with patch.dict(os.environ, SSL_CERT_FILE=trust, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1"):
            self.app.start(*args)
        if self.name == "active":
            self.app.click(self.app.w/2 + 181, self.app.hgt/2 + 188)
            self.app.wait("hold.bin", "active")
            wait_for(lambda: self.holds, "live loopback transfer")
        elif self.name == "modal":
            self.app.snap("policy-draft")
            assert not self.app.read() and not self.holds

    def stage(self):
        paths = list(self.root.glob(".pf-update-*/pf-commit.exe"))
        assert len(paths) <= 1, paths
        if not paths:
            return None
        if paths[0].stat().st_size != self.app.exe.stat().st_size:
            return None
        return paths[0].parent

    def expected(self):
        if self.name in ("default", "disabled"):
            return []
        requests = ["manifest.json"]
        if self.name.startswith("mirror"):
            requests.append("full.pff")
            if self.name == "mirror-corrupt":
                requests.append(self.release.full)
        elif self.name not in ("legacy", "check"):
            requests.append(self.release.delta)
        return requests

    def assert_original(self):
        check_alive(self.app, self.name)
        assert sha256(self.app.exe.read_bytes()).hexdigest() == self.old_hash
        assert self.requests == self.expected(), (self.name, self.requests, self.expected())

    def verify(self):
        expected = self.expected()
        if expected:
            wait_for(lambda: self.requests, self.name + " initial metadata request")
        if len(expected) <= 1:
            # Stay open after the application and its worker are initialized.
            time.sleep(2.1)
            assert not list(self.root.glob(".pf-update-*"))
        else:
            stage = wait_for(self.stage, self.name + " verified staging", timeout=25)
            self.staged_at = time.monotonic()
            data = (stage / "target.pfi").read_bytes()
            assert len(data) == self.release.meta["image_size"]
            assert sha256(data).hexdigest() == self.release.meta["image_sha256"]
            assert (stage / "manifest.json").read_bytes() == self.release.signed
            assert sha256((stage / "pf-commit.exe").read_bytes()).hexdigest() == self.old_hash
            time.sleep(1.0)  # Allow the worker's final validation to reach GPUI.
            assert self.stage() == stage
        self.assert_original()

    def finish_idle(self):
        app = self.app
        assert app.proc.wait(timeout=35) == 0
        elapsed = time.monotonic() - self.staged_at
        child = wait_for(lambda: find_child(app.exe), "auto-installed GUI", timeout=18)
        try:
            wait_for(lambda: not list(self.root.glob(".pf-update-*")), "post-update cleanup", timeout=20)
            with zipfile.ZipFile(self.release.bundle) as archive:
                for entry in archive.namelist():
                    if not entry.endswith("/"):
                        name = entry.removeprefix("Paperwing/")
                        assert (self.root / name).read_bytes() == archive.read(entry), name
            assert sha256(app.exe.read_bytes()).hexdigest() != self.old_hash
            assert self.requests in (self.expected(), self.expected()+["manifest.json"]), self.requests
            print(f"PASS background idle install, restart, file match, cleanup ({elapsed:.1f} s)", flush=True)
        finally:
            close_child(child)


@contextmanager
def running(seed, release, case):
    with tempfile.TemporaryDirectory(prefix="pf-policy-") as directory:
        folder = Path(directory)
        trial = Trial(folder, seed, release, case)
        with ThreadingHTTPServer(("127.0.0.1", 0), trial.handler()) as server:
            trust = tls_fixture(server, folder)
            thread = threading.Thread(target=server.serve_forever, args=(.05,), daemon=True)
            thread.start()
            try:
                trial.start(server, trust)
                trial.verify()
                yield trial
            except BaseException:
                print("FAILED", case, trial.requests, flush=True)
                if trial.app.proc and trial.app.proc.poll() is None:
                    trial.app.snap("policy-failure-" + case)
                raise
            finally:
                trial.stop.set()
                trial.app.close()
                server.shutdown()
                thread.join(timeout=3)
            wait_for(lambda: not list(trial.root.glob(".pf-update-*")), case + " cleared staging")
            if case != "idle":
                assert trial.requests == trial.expected(), (case, trial.requests)
                assert sha256(trial.app.exe.read_bytes()).hexdigest() == trial.old_hash
                print("PASS", case, trial.requests, "unchanged on exit, no staging remains", flush=True)


def exercise(seed, release):
    assert seed.name == APP and (seed.parent / "PORTABLE.md").is_file()
    for case in ("default", "disabled", "legacy", "check", "mirror", "mirror-corrupt"):
        with running(seed, release, case):
            pass
    # On a private desktop each GUI thread may keep its active HWND. Minimize
    # each test window explicitly, without changing another app's focus.
    with ExitStack() as stack:
        active = stack.enter_context(running(seed, release, "active"))
        modal = stack.enter_context(running(seed, release, "modal"))
        idle = None
        if os.getenv("PEREGRINE_QA_IDLE") == "1":
            idle = stack.enter_context(running(seed, release, "idle"))
        downloaded = stack.enter_context(running(seed, release, "download"))
        for trial in (active, modal, downloaded, idle):
            if trial:
                trial.app.post(0x0112, 0xF020)  # WM_SYSCOMMAND / SC_MINIMIZE
                wait_for(lambda: U.IsIconic(trial.app.h), trial.name + " minimized")
        print("Watching active transfer, open draft and download-only over the full idle interval", flush=True)
        background_since = time.monotonic()
        end = background_since + 63
        while time.monotonic() < end:
            for test in (active, modal, downloaded):
                check_alive(test.app, test.name)
                assert test.stage(), test.name
            assert active.app.read().get("hold.bin") == "active"
            assert not modal.app.read() and not modal.holds
            if idle and time.monotonic() - background_since < 59.5:
                check_alive(idle.app, "60-second quiet period")
            time.sleep(.4)
        if idle:
            idle.finish_idle()
        for test in (active, modal, downloaded):
            test.assert_original()
            assert test.stage()
        print("PASS no restart during active download, open draft or download-only", flush=True)


if __name__ == "__main__":
    require_private_desktop()
    exercise(Path(sys.argv[1]).resolve(strict=True),
             Release(Path(os.environ["PEREGRINE_QA_FEED"]).resolve(strict=True)))
