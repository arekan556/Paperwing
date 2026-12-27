"""Exercise the real desktop application on Windows with two signed releases.

PEREGRINE_QA_FEED must name a local release directory with manifest.json,
a delta, a complete package and a matching Windows ZIP. The only argument
is the older portable executable. The executable is copied to a fresh test
directory first. No system trust store or real profile is modified.
"""
from __future__ import annotations

import base64
import contextlib
import ctypes as c
from ctypes import wintypes as w
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import ipaddress
import json
import os
from pathlib import Path
import shutil
import sqlite3
import ssl
import sys
import tempfile
import threading
import time
from unittest.mock import patch
import zipfile

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID, ExtendedKeyUsageOID
from PIL import Image

from desktop_smoke import ARTIFACTS, Client, U, enum_func, wait_for
from native_pickers import MANIFEST_TITLE, belongs_to, picker, picker_handle
from settings_pages import switch

APP = "Peregrine Falcon.exe"
K = c.WinDLL("kernel32", use_last_error=True)
K.OpenProcess.argtypes = (w.DWORD, w.BOOL, w.DWORD)
K.OpenProcess.restype = w.HANDLE
K.QueryFullProcessImageNameW.argtypes = (w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD))
K.WaitForSingleObject.argtypes = (w.HANDLE, w.DWORD)
K.CloseHandle.argtypes = (w.HANDLE,)
U.GetDlgItem.argtypes = (w.HWND, c.c_int)
U.GetDlgItem.restype = w.HWND
U.EnumChildWindows.argtypes = (w.HWND, enum_func, w.LPARAM)
U.SendMessageTimeoutW.argtypes = (w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT, c.POINTER(c.c_size_t))


def select_manifest(app, file):
    """Use the native picker belonging only to this QA child, without a clipboard."""
    with picker(app, MANIFEST_TITLE, -16, -50) as dlg:
        def filename_field():
            if picker_handle(app, MANIFEST_TITLE) != dlg:
                raise AssertionError("Expected the manifest picker to remain open")
            edits = []

            @enum_func
            def find_edit(hwnd, _):
                klass = c.create_unicode_buffer(96)
                if (belongs_to(app, hwnd) and U.IsWindowVisible(hwnd)
                        and U.GetClassNameW(hwnd, klass, len(klass)) and klass.value == "Edit"):
                    edits.append(hwnd)
                return True

            U.EnumChildWindows(U.GetDlgItem(dlg, 1148) or dlg, find_edit, 0)
            return edits[0] if len(edits) == 1 else None

        edit = wait_for(filename_field, "native file-name field")
        text = c.create_unicode_buffer(str(file.resolve(strict=True)))
        result = c.c_size_t()
        assert belongs_to(app, edit)
        if not U.SendMessageTimeoutW(edit, 0x000C, 0, c.addressof(text), 2, 2000, c.byref(result)):
            raise c.WinError(c.get_last_error())
        assert result.value and picker_handle(app, MANIFEST_TITLE) == dlg
        if not U.PostMessageW(dlg, 0x111, 1, U.GetDlgItem(dlg, 1) or 0):
            raise c.WinError(c.get_last_error())
        wait_for(lambda: picker_handle(app, MANIFEST_TITLE) is None, "picker accepted manifest", timeout=5)


def wait_for_update_actions(app, label):
    """The first button means Cancel while working, then Retrieve or Restart.

    The helper file is written *before* the final digest check, so its
    existence alone cannot indicate that the native panel is ready.
    Only an offer or a staged release has the blue navigation badge and
    a second action. Inspect the test process's own settled client capture.
    """
    def ready():
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as frame:
            def blue_text(left, top, right, bottom):
                count = 0
                for y in range(round(frame.height/2 + top*app.dpi), round(frame.height/2 + bottom*app.dpi)):
                    for x in range(round(frame.width/2 + left*app.dpi), round(frame.width/2 + right*app.dpi)):
                        r, g, b = frame.getpixel((x, y))[:3]
                        if r < 120 and b > 125 and b - r > 58 and b - g > 18:
                            count += 1
                            if count >= 10:
                                return True
                return False

            return blue_text(-45, -60, 42, -40) and blue_text(-234, -173, -217, 183)

    wait_for(ready, "update actions visible in " + label, timeout=12)


def find_child(exe: Path):
    # A launched helper owns its child. Match the exact temporary executable
    # before sending WM_CLOSE to that child's top-level GPUI window.
    found = []

    @enum_func
    def visit(hwnd, _):
        name = c.create_unicode_buffer(256)
        if U.IsWindowVisible(hwnd) and U.GetWindowTextW(hwnd, name, len(name)) and name.value == "Peregrine Falcon":
            pid = w.DWORD()
            U.GetWindowThreadProcessId(hwnd, c.byref(pid))
            handle = K.OpenProcess(0x1000 | 0x100000, False, pid.value)
            if handle:
                size = w.DWORD(32768)
                path = c.create_unicode_buffer(size.value)
                if K.QueryFullProcessImageNameW(handle, 0, path, c.byref(size)) and Path(path.value) == exe:
                    found.append((hwnd, handle, pid.value))
                    return False
                K.CloseHandle(handle)
        return True

    U.EnumWindows(visit, 0)
    return found[0] if found else None


def close_child(child):
    hwnd, handle, pid = child
    try:
        current = w.DWORD()
        U.GetWindowThreadProcessId(hwnd, c.byref(current))
        if current.value == pid and K.WaitForSingleObject(handle, 0) != 0:
            assert U.PostMessageW(hwnd, 0x10, 0, 0)
            assert K.WaitForSingleObject(handle, 20000) == 0, "upgraded process did not close"
    finally:
        K.CloseHandle(handle)


def tls_fixture(server, folder):
    """Use an ephemeral loopback-only CA only for this application's child."""
    now = datetime.now(timezone.utc)
    def make(name, issuer, ca_key, ca):
        key = ec.generate_private_key(ec.SECP256R1())
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
        builder = (x509.CertificateBuilder().subject_name(subject)
                   .issuer_name(issuer.subject if issuer else subject)
                   .public_key(key.public_key()).serial_number(x509.random_serial_number())
                   .not_valid_before(now - timedelta(minutes=2)).not_valid_after(now + timedelta(hours=2))
                   .add_extension(x509.BasicConstraints(ca=ca, path_length=None), critical=True))
        if not ca:
            builder = builder.add_extension(x509.SubjectAlternativeName(
                [x509.IPAddress(ipaddress.IPv4Address("127.0.0.1"))]), critical=False)
            builder = builder.add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
        return builder.sign(ca_key or key, hashes.SHA256()), key
    ca, ca_key = make("PF Local QA", None, None, True)
    cert, key = make("127.0.0.1", ca, ca_key, False)
    pem = serialization.Encoding.PEM
    bundle = folder / "fixture.pem"
    bundle.write_bytes(ca.public_bytes(pem))
    identity = folder / "server.pem"
    identity.write_bytes(cert.public_bytes(pem) + key.private_bytes(
        pem, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(identity)
    identity.unlink()
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    return str(bundle)


def profile(app, url, automatic):
    app.data.mkdir()
    schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
    settings = app.profile_settings(
        concurrent=3, connections=5,
        extra={"updates": {"source": url if automatic else "", "automatic": automatic}})
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
        db.execute("CREATE TABLE gpui_appearance(id INTEGER PRIMARY KEY,transparency INTEGER,sound_enabled INTEGER)")
        db.execute("INSERT INTO gpui_appearance VALUES(1,50,0)")
        db.commit()
    return settings


def exercise(app, feed, meta, case, bundle):
    files = {"manifest.json": (feed / "manifest.json").read_bytes()}
    patch_name, full = meta["delta"]["artifact"]["name"], meta["full"]["name"]
    files[patch_name] = (feed / patch_name).read_bytes()
    files[full] = (feed / full).read_bytes()
    requested = []
    release = threading.Event()
    if case in ("fallback", "both-fail"):
        files[patch_name] = b"\0" * len(files[patch_name])
    if case == "both-fail":
        files[full] = b"\0" * len(files[full])
    if case == "bad-signature":
        packet = json.loads(files["manifest.json"])
        packet["signature"] = base64.b64encode(bytes(64)).decode()
        files["manifest.json"] = json.dumps(packet).encode()
    if case == "different-base":
        (app.exe.parent / "PORTABLE.md").write_text("Different base", encoding="utf-8")

    class Feed(BaseHTTPRequestHandler):
        def do_GET(self):
            name = self.path.removeprefix("/")
            if name == "hold.bin":
                release.wait(timeout=25)
                return
            requested.append(name)
            if name not in files:
                self.send_error(404)
                return
            body = files[name]
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Feed) as server, tempfile.TemporaryDirectory() as certs:
        trust = tls_fixture(server, Path(certs))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base_url = f"https://127.0.0.1:{server.server_port}/manifest.json"
        settings = profile(app, base_url, case != "local")
        old_hash = sha256(app.exe.read_bytes()).hexdigest()
        (app.exe.parent / "user-kept.txt").write_bytes(b"leave this alone")
        before = (app.exe.parent / "PORTABLE.md").read_bytes()
        child = None
        try:
            with patch.dict(os.environ, SSL_CERT_FILE=trust, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1"):
                if case in ("incremental","active-block"):
                    app.start(base_url.replace("manifest.json","hold.bin"))
                    if case == "incremental":
                        app.click(app.w/2 - 223, app.hgt/2 + 122)
                    app.click(app.w/2 + 181, app.hgt/2 + 188)
                    app.wait("hold.bin", "paused" if case == "incremental" else "active")
                else:
                    app.start()
            app.click(app.w - 173, 29)
            switch(app, "update")
            if case == "local":
                select_manifest(app, feed / "manifest.json")
            wait_for(lambda: requested == ([] if case == "local" else ["manifest.json"]), "only check metadata on startup", timeout=4)
            if case == "bad-signature":
                time.sleep(.75)
                app.snap("update-" + case + "-offer")
            else:
                wait_for_update_actions(app, "update-" + case + "-offer")
            if case != "bad-signature":
                app.click(app.w/2 - 110, app.hgt/2 - 50)
                if case == "both-fail":
                    wait_for(lambda: full in requested, "attempted both packages")
                    time.sleep(.75)
                    app.snap("update-" + case + "-fetched")
                else:
                    wait_for(lambda: any(app.exe.parent.glob(".pf-update-*/pf-commit.exe")),
                             "verified staging", timeout=15)
                    wait_for_update_actions(app, "update-" + case + "-fetched")
                expected = [full] if case == "different-base" else [patch_name]
                if case in ("fallback", "both-fail"):
                    expected.append(full)
                if case == "local":
                    assert not requested
                else:
                    assert requested[1:] == expected, requested
            assert sha256(app.exe.read_bytes()).hexdigest() == old_hash
            assert (app.exe.parent / "PORTABLE.md").read_bytes() == before
            if case in ("bad-signature", "both-fail"):
                assert not any(app.exe.parent.glob(".pf-update-*")), "failed check left an installable update"
                print("PASS", case, "old app untouched", requested, flush=True)
                return
            if case == "active-block":
                app.click(app.w/2 - 110, app.hgt/2 - 50)
                time.sleep(.6)
                app.snap("update-active-protected")
                assert app.proc.poll() is None and app.read().get("hold.bin") == "active"
                print("PASS installer cannot interrupt an active download", flush=True)
            if case in ("cancel", "active-block"):
                app.click(app.w/2 - 9, app.hgt/2 - 50)
                wait_for(lambda: not any(app.exe.parent.glob(".pf-update-*")), "discard staged release")
                assert sha256(app.exe.read_bytes()).hexdigest() == old_hash
                print("PASS cancelling a verified update keeps the installed copy", flush=True)
                return
            app.click(app.w/2 - 110, app.hgt/2 - 50)
            assert app.proc.wait(timeout=15) == 0
            child = wait_for(lambda: find_child(app.exe), "updated GUI", timeout=18)
            wait_for(lambda: not any(app.exe.parent.glob(".pf-update-*")), "health acknowledgment and cleanup", timeout=20)
            with zipfile.ZipFile(bundle) as expected:
                for entry in expected.namelist():
                    if entry.endswith("/"):
                        continue
                    rel = entry.removeprefix("PeregrineFalcon/")
                    assert (app.exe.parent / rel).read_bytes() == expected.read(entry), rel
            assert (app.exe.parent / "user-kept.txt").read_bytes() == b"leave this alone"
            assert sha256(app.exe.read_bytes()).hexdigest() != old_hash
            with contextlib.closing(sqlite3.connect(app.db)) as db:
                assert json.loads(db.execute("SELECT data FROM gpui_settings").fetchone()[0]) == settings
                if case == "incremental":
                    assert db.execute("SELECT name,status FROM download_history").fetchall()==[("hold.bin","paused")]
                if case=="local":
                    assert not requested
            print("PASS", case, "full byte match, restart, settings retained, cleanup", requested, flush=True)
        except BaseException:
            if app.proc and app.proc.poll() is None:
                app.snap("update-" + case + "-failure")
            print("HTTP", requested, flush=True)
            print("folders", [p.name for p in app.exe.parent.glob(".pf-update-*")], flush=True)
            raise
        finally:
            app.close()
            release.set()
            if child:
                close_child(child)
            server.shutdown()


def run(seed, feed):
    assert seed.name == APP and (seed.parent / "PORTABLE.md").exists()
    assert (seed.parent / "browser" / "extension" / "manifest.json").exists()
    packet = json.loads((feed / "manifest.json").read_bytes())
    meta = json.loads(base64.b64decode(packet["payload"]))
    bundle, = feed.glob("*-windows-x64.zip")
    cases = os.getenv("PEREGRINE_QA_CASES", "incremental,fallback,different-base,cancel,bad-signature,both-fail,active-block,local")
    for case in cases.split(","):
        with tempfile.TemporaryDirectory(prefix="pf-release-") as folder:
            run_dir = Path(folder) / "便携版"
            shutil.copytree(seed.parent, run_dir)
            exercise(Client(run_dir / APP), feed, meta, case, bundle)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve(strict=True), Path(os.environ["PEREGRINE_QA_FEED"]).resolve(strict=True))
