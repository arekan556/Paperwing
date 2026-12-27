"""Real external copy -> clipboard listener -> new-task confirmation on Windows.

    python -B qa/clipboard_isolated.py --check-isolation
    python -B qa/clipboard_isolated.py path/to/frame-trace-build.exe

Run only with a local Peregrine Falcon build compiled with --features frame-trace.
The test process owns a fresh, noninteractive window station and desktop. A
desktop alone does NOT isolate the clipboard. Never retry on WinSta0. Exit 2
means the private station or GPUI window was unavailable (e.g. no usable GPU
on a noninteractive station). Retry on a compatible isolated Windows VM with
the same safeguards, or run the Rust clipboard tests as partial coverage only.
Missing listener/confirmation evidence, unexpected drafts or tasks fail with 1.
The optional preflight checks the private station, desktop and hidden owner HWND
only. It never touches a clipboard, runs Peregrine or creates a profile.
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes as c
from ctypes import wintypes as w
import json
import mmap
import os
from pathlib import Path
import sqlite3
import subprocess as sp
import sys
import tempfile
import time
import uuid


class Unavailable(RuntimeError):
    pass


class Startup(c.Structure):
    _fields_ = [
        ("cb", w.DWORD), ("lpReserved", w.LPWSTR), ("lpDesktop", w.LPWSTR),
        ("lpTitle", w.LPWSTR), ("position_size_fill", w.DWORD * 7),
        ("dwFlags", w.DWORD), ("wShowWindow", w.WORD), ("cbReserved2", w.WORD),
        ("lpReserved2", w.LPBYTE), ("hStdInput", w.HANDLE),
        ("hStdOutput", w.HANDLE), ("hStdError", w.HANDLE),
    ]


class Process(c.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE),
                ("pid", w.DWORD), ("tid", w.DWORD)]


def api(lib, name, result, *args):
    f = getattr(lib, name)
    f.argtypes, f.restype = args, result
    return f


def checked(value):
    if not value:
        raise c.WinError(c.get_last_error())
    return value


u = c.WinDLL("user32", use_last_error=True)
k = c.WinDLL("kernel32", use_last_error=True)
create_station = api(u, "CreateWindowStationW", w.HWINSTA, w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID)
set_station = api(u, "SetProcessWindowStation", w.BOOL, w.HWINSTA)
get_station = api(u, "GetProcessWindowStation", w.HWINSTA)
create_desktop = api(u, "CreateDesktopW", w.HDESK, w.LPCWSTR, w.LPCWSTR,
                     w.LPVOID, w.DWORD, w.DWORD, w.LPVOID)
set_desktop = api(u, "SetThreadDesktop", w.BOOL, w.HDESK)
get_desktop = api(u, "GetThreadDesktop", w.HDESK, w.DWORD)
thread_id = api(k, "GetCurrentThreadId", w.DWORD)
user_info = api(u, "GetUserObjectInformationW", w.BOOL, w.HANDLE, c.c_int,
                w.LPVOID, w.DWORD, c.POINTER(w.DWORD))
create_window = api(u, "CreateWindowExW", w.HWND, w.DWORD, w.LPCWSTR, w.LPCWSTR,
                    w.DWORD, c.c_int, c.c_int, c.c_int, c.c_int, w.HWND, w.HMENU,
                    w.HINSTANCE, w.LPVOID)
destroy_window = api(u, "DestroyWindow", w.BOOL, w.HWND)
window_pid = api(u, "GetWindowThreadProcessId", w.DWORD, w.HWND, c.POINTER(w.DWORD))
enum_proc = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
enum_windows = api(u, "EnumDesktopWindows", w.BOOL, w.HDESK, enum_proc, w.LPARAM)
window_title = api(u, "GetWindowTextW", c.c_int, w.HWND, w.LPWSTR, c.c_int)
window_prop = api(u, "GetPropW", w.HANDLE, w.HWND, w.LPCWSTR)
is_visible = api(u, "IsWindowVisible", w.BOOL, w.HWND)
post = api(u, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
open_clip = api(u, "OpenClipboard", w.BOOL, w.HWND)
empty_clip = api(u, "EmptyClipboard", w.BOOL)
set_data = api(u, "SetClipboardData", w.HANDLE, w.UINT, w.HANDLE)
close_clip = api(u, "CloseClipboard", w.BOOL)
get_owner = api(u, "GetClipboardOwner", w.HWND)
sequence = api(u, "GetClipboardSequenceNumber", w.DWORD)
register_format = api(u, "RegisterClipboardFormatW", w.UINT, w.LPCWSTR)
alloc = api(k, "GlobalAlloc", w.HGLOBAL, w.UINT, c.c_size_t)
lock = api(k, "GlobalLock", w.LPVOID, w.HGLOBAL)
unlock = api(k, "GlobalUnlock", w.BOOL, w.HGLOBAL)
free = api(k, "GlobalFree", w.HGLOBAL, w.HGLOBAL)
create_process = api(k, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, w.LPVOID,
                     w.LPVOID, w.BOOL, w.DWORD, w.LPVOID, w.LPCWSTR,
                     c.POINTER(Startup), c.POINTER(Process))
wait = api(k, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
exit_code = api(k, "GetExitCodeProcess", w.BOOL, w.HANDLE, c.POINTER(w.DWORD))
terminate = api(k, "TerminateProcess", w.BOOL, w.HANDLE, w.UINT)
close_handle = api(k, "CloseHandle", w.BOOL, w.HANDLE)
drive_type = api(k, "GetDriveTypeW", w.UINT, w.LPCWSTR)


def local_build(path):
    def check_drive(candidate):
        if len(candidate.drive) != 2 or drive_type(candidate.anchor) not in (2, 3, 6):
            raise ValueError("Use a local drive for the QA executable")

    check_drive(path.absolute())
    binary = path.resolve(strict=True)
    check_drive(binary)
    if not binary.is_file() or binary.suffix.lower() != ".exe":
        raise ValueError("Expected a local Peregrine Falcon executable")
    with binary.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if data.find(b"PEREGRINE_CLIPBOARD_TRACE") < 0 and data.find(b"clipboard-confirmed.txt") < 0:
            raise ValueError("Expected Peregrine Falcon compiled with --features frame-trace")
    return binary


def isolation_call(function, *args):
    result = function(*args)
    if not result:
        error = c.WinError(c.get_last_error())
        operation = function.__name__
        if function is create_station:
            operation += f"(CWF_CREATE_ONLY, access={args[2]:#06x})"
        elif function is user_info:
            operation += f"(UOI_{'NAME' if args[1] == 2 else 'FLAGS'})"
        raise Unavailable(f"{operation} failed: {error}") from error
    return result


def info(handle, field, buffer):
    used = w.DWORD()
    isolation_call(user_info, handle, field, buffer, c.sizeof(buffer), c.byref(used))
    return buffer


def name(handle):
    return info(handle, 2, c.create_unicode_buffer(256)).value  # UOI_NAME


class PrivateDesktop:
    def __init__(self):
        self.station = "PeregrineStation-" + uuid.uuid4().hex
        self.desktop = "PeregrineDesktop-" + uuid.uuid4().hex
        # CWF_CREATE_ONLY. Never open an existing station, even on name collision.
        station = isolation_call(create_station, self.station, 1, 0x013F, None)
        isolation_call(set_station, station)
        self.verify_station()
        self.handle = isolation_call(create_desktop, self.desktop, None, None, 0, 0xC7, None)
        isolation_call(set_desktop, self.handle)
        self.verify()
        # Own a real hidden top-level HWND in a process separate from the app.
        self.owner = isolation_call(create_window, 0, "STATIC", "Peregrine QA owner", 0,
                                    0, 0, 1, 1, None, None, None, None)
        self.verify_owner()

    def verify_station(self):
        station = isolation_call(get_station)
        actual = name(station)
        flags = info(station, 1, (w.DWORD * 3)())  # UOI_FLAGS / USEROBJECTFLAGS
        if actual.casefold() == "winsta0" or actual != self.station or flags[2] & 1:
            raise Unavailable("Private window station verification failed")

    def verify(self):
        self.verify_station()
        current = isolation_call(get_desktop, thread_id())
        if name(current) != self.desktop or name(self.handle) != self.desktop:
            raise Unavailable("Private desktop verification failed")

    def verify_owner(self):
        pid = w.DWORD()
        tid = isolation_call(window_pid, self.owner, c.byref(pid))
        if tid != thread_id() or pid.value != os.getpid():
            raise Unavailable("Unexpected clipboard owner window")

    def copy(self, text, *, private=False):
        # This is the only entry point to clipboard operations. Check both
        # bindings immediately before every copy, even for the startup sample.
        self.verify()
        self.verify_owner()
        before = sequence()
        checked(open_clip(self.owner))
        try:
            checked(empty_clip())
            if private:
                fmt = checked(register_format("CanIncludeInClipboardHistory"))
                self._publish(fmt, bytes(4))  # privacy opt-out DWORD
            self._publish(13, (text + "\0").encode("utf-16-le"))  # CF_UNICODETEXT
        finally:
            checked(close_clip())
        after = sequence()
        if get_owner() != self.owner or not after or before == after:
            raise RuntimeError("Expected a new external-owner clipboard event")

    @staticmethod
    def _publish(fmt, payload):
        block = checked(alloc(0x42, len(payload)))  # GMEM_MOVEABLE | GMEM_ZEROINIT
        try:
            address = checked(lock(block))
            try:
                c.memmove(address, payload, len(payload))
            finally:
                c.set_last_error(0)
                if not unlock(block) and c.get_last_error():
                    raise c.WinError(c.get_last_error())
            checked(set_data(fmt, block))
            block = None  # ownership transferred to Windows
        finally:
            if block:
                free(block)

    def app_window(self, pid):
        self.verify()
        found = []

        @enum_proc
        def visit(hwnd, _):
            owner = w.DWORD()
            window_pid(hwnd, c.byref(owner))
            if owner.value == pid and is_visible(hwnd):
                title = c.create_unicode_buffer(128)
                window_title(hwnd, title, len(title))
                if title.value == "Peregrine Falcon" and window_prop(hwnd, "PeregrineFalcon.Profile"):
                    found.append(hwnd)
            return True

        checked(enum_windows(self.handle, visit, 0))
        return found[0] if found else None


def running(pi):
    status = wait(pi.process, 0)
    if status == 258:  # WAIT_TIMEOUT
        return True
    if status != 0:
        raise c.WinError(c.get_last_error())
    return False


def code(pi):
    result = w.DWORD()
    checked(exit_code(pi.process, c.byref(result)))
    return f"0x{result.value:08x}"


@contextlib.contextmanager
def application(private, binary):
    private.verify()
    startup = Startup(cb=c.sizeof(Startup), lpDesktop=private.station + "\\" + private.desktop)
    pi = Process()
    line = c.create_unicode_buffer(sp.list2cmdline([str(binary)]))
    # Fully qualify the private desktop. Do not inherit any handles or pass a URL.
    checked(create_process(str(binary), line, None, None, False, sp.CREATE_NO_WINDOW,
                           None, None, c.byref(startup), c.byref(pi)))
    try:
        deadline = time.monotonic() + 20
        while not (hwnd := private.app_window(pi.pid)):
            if not running(pi):
                raise Unavailable(f"GPUI exited before creating its window ({code(pi)})")
            if time.monotonic() >= deadline:
                raise Unavailable("No GPUI main window on the private desktop within 20s")
            time.sleep(.08)
        yield pi
        if not running(pi) or private.app_window(pi.pid) != hwnd:
            raise RuntimeError("The test window disappeared before shutdown")
        checked(post(hwnd, 0x10, 0, 0))  # WM_CLOSE only, never submit the draft
        if wait(pi.process, 15000) != 0 or code(pi) != "0x00000000":
            raise RuntimeError(f"Application did not exit cleanly ({code(pi)})")
    finally:
        try:
            if running(pi):
                checked(terminate(pi.process, 1))
                if wait(pi.process, 5000) != 0:
                    raise RuntimeError("Failed to stop private QA process")
        finally:
            close_handle(pi.thread)
            close_handle(pi.process)


def seed(profile, dest):
    profile.mkdir()
    dest.mkdir()
    schema = Path(__file__).resolve().parents[1] / "src/storage/schema.sql"
    # Intentionally omit the clipboard setting to exercise the shipped default.
    settings = dict(directory=str(dest), concurrent=1, connections=1,
                    close_to_tray=False, close_choice_made=True,
                    extra={"network": {"proxy": "direct", "retries": 0},
                           "updates": {"automatic": False}})
    with contextlib.closing(sqlite3.connect(profile / "history.db")) as db:
        db.executescript(schema.read_text(encoding="utf-8"))
        db.execute("PRAGMA application_id=0x50464750")
        db.execute("PRAGMA user_version=1")
        db.execute("INSERT INTO gpui_settings VALUES(1,?)", (json.dumps(settings),))
        db.commit()


def exercise(private, binary, root):
    profile, dest = root / "profile", root / "downloads"
    seed(profile, dest)
    for key in list(os.environ):
        if key.startswith("PEREGRINE_") or key == "FRAME_TRACE":
            del os.environ[key]  # includes PEREGRINE_NO_CLIPBOARD
    os.environ.update(PEREGRINE_HOME=str(profile), PEREGRINE_CLIPBOARD_TRACE="1")
    trace = profile / "clipboard-confirmed.txt"
    # No server, routable host, DNS, proxy, browser or download action.
    origin = "http://127.0.0.1:0/"
    private.copy(origin + "already-present.zip")
    with application(private, binary) as pi:
        def observe(label, duration, *, ready=None):
            deadline = time.monotonic() + duration
            while True:
                if not running(pi):
                    raise RuntimeError(f"Application exited during {label} ({code(pi)})")
                if ready is not None and ready():
                    return
                if time.monotonic() >= deadline:
                    if ready is not None:
                        raise AssertionError(f"Timed out waiting for {label}")
                    return
                time.sleep(.05)

        observe("listener registration (--features frame-trace required)", 8, ready=trace.is_file)
        for label, sample, private_flag in [
            ("pre-existing clipboard", None, False),
            ("ordinary text", "下载链接 " + origin + "article.zip", False),
            ("ordinary webpage", origin + "article.html", False),
            ("sensitive query", origin + "protected.zip?token=qa", False),
            ("privacy opt-out", origin + "excluded.zip", True),
        ]:
            if sample is not None:
                private.copy(sample, private=private_flag)
            observe(label, 1.2)
            if trace.read_bytes():
                raise AssertionError(f"Unexpected confirmation for {label}")
        private.copy(origin + "外部复制.zip")
        observe("one clipboard-triggered new-task form", 8, ready=lambda: bool(trace.read_bytes()))
        observe("duplicate notifications", 1.2)
    if trace.read_text(encoding="utf-8").splitlines() != ["draft"]:
        raise AssertionError("Expected exactly one confirmation")
    with contextlib.closing(sqlite3.connect((profile / "history.db").as_uri() + "?mode=ro",
                                           uri=True)) as db:
        if db.execute("SELECT COUNT(*) FROM download_history").fetchone()[0] or any(dest.iterdir()):
            raise AssertionError("A download was admitted or created without confirmation")


def worker(binary):
    try:
        private = PrivateDesktop()
    except Unavailable as exc:
        raise Unavailable(f"{exc}\nNo clipboard access or application launch attempted") from exc
    try:
        print("Verified noninteractive station and desktop", private.station, private.desktop, flush=True)
        if binary is None:
            print("Isolation preflight passed. No clipboard access or application launch attempted.")
            return
        root = Path(tempfile.mkdtemp(prefix="peregrine-clipboard-")).resolve()
        print("Private QA artifacts", root, flush=True)
        exercise(private, binary, root)
    finally:
        checked(destroy_window(private.owner))
    # Windows releases the worker's assigned station and desktop at exit.
    # Never switch back to an interactive station to perform cleanup.
    print("PASS external Win32 copy opened one confirmation and created no tasks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path)
    parser.add_argument("--check-isolation", action="store_true",
                        help="verify station, desktop and HWND without accessing any clipboard")
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.check_isolation == bool(args.binary):
        parser.error("Specify either --check-isolation or a local frame-trace executable")
    if not args.worker:
        # Change the bindings of a disposable, console-free process only.
        target = "--check-isolation" if args.check_isolation else str(args.binary)
        result = sp.run([sys.executable, "-I", "-S", "-B", "-X", "utf8", __file__,
                         "--worker", target], creationflags=sp.CREATE_NO_WINDOW,
                        stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.STDOUT, encoding="utf-8")
        print(result.stdout, end="")
        raise SystemExit(result.returncode)
    try:
        worker(None if args.check_isolation else local_build(args.binary))
    except Unavailable as exc:
        print(f"UNAVAILABLE: {exc}. Retry in a compatible isolated Windows VM. Never use WinSta0.")
        raise SystemExit(2)
