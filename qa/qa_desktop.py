"""Run a local Paperwing QA command on a fresh, non-displayed Win32 desktop.

    python qa/qa_desktop.py python -B -X utf8 -u qa/desktop_edges.py app.exe

The desktop has no shell. Tests of Explorer's notification area or physical
foreground frame cadence still require an ordinary interactive session.
"""
import contextlib
import ctypes as c
from ctypes import wintypes as w
import msvcrt
import os
import shutil
import subprocess
import sys
import uuid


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


u = c.WinDLL("user32", use_last_error=True)
k = c.WinDLL("kernel32", use_last_error=True)
create_desktop = api(u, "CreateDesktopW", w.HDESK, w.LPCWSTR, w.LPCWSTR,
                     w.LPVOID, w.DWORD, w.DWORD, w.LPVOID)
close_desktop = api(u, "CloseDesktop", w.BOOL, w.HDESK)
get_thread_id = api(k, "GetCurrentThreadId", w.DWORD)
get_desktop = api(u, "GetThreadDesktop", w.HDESK, w.DWORD)
user_info = api(u, "GetUserObjectInformationW", w.BOOL, w.HANDLE, c.c_int,
                w.LPVOID, w.DWORD, c.POINTER(w.DWORD))
create_process = api(k, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR,
                     w.LPVOID, w.LPVOID, w.BOOL, w.DWORD, w.LPVOID, w.LPCWSTR,
                     c.POINTER(Startup), c.POINTER(Process))
wait = api(k, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
exit_code = api(k, "GetExitCodeProcess", w.BOOL, w.HANDLE, c.POINTER(w.DWORD))
close_handle = api(k, "CloseHandle", w.BOOL, w.HANDLE)


def checked(value):
    if not value:
        raise c.WinError(c.get_last_error())
    return value


def desktop_name(handle):
    buf = c.create_unicode_buffer(256)
    used = w.DWORD()
    checked(user_info(handle, 2, buf, c.sizeof(buf), c.byref(used)))  # UOI_NAME
    return buf.value


def launch(desktop, args):
    exe = shutil.which(args[0])
    if not exe:
        raise FileNotFoundError(args[0])
    si = Startup(cb=c.sizeof(Startup), lpDesktop=desktop, wShowWindow=0,
                 dwFlags=subprocess.STARTF_USESTDHANDLES | subprocess.STARTF_USESHOWWINDOW)
    pi = Process()
    line = c.create_unicode_buffer(subprocess.list2cmdline([exe, *args[1:]]))
    with contextlib.ExitStack() as stack:
        null = stack.enter_context(open(os.devnull, "rb"))
        for field, stream in zip(("hStdInput", "hStdOutput", "hStdError"),
                                 (null, sys.stdout, sys.stderr)):
            fd = os.dup(stream.fileno())
            stack.callback(os.close, fd)
            os.set_inheritable(fd, True)
            setattr(si, field, msvcrt.get_osfhandle(fd))
        checked(create_process(exe, line, None, None, True, subprocess.CREATE_NO_WINDOW,
                               None, None, c.byref(si), c.byref(pi)))
    try:
        if wait(pi.process, 0xffffffff) != 0:
            raise c.WinError(c.get_last_error())
        status = w.DWORD()
        checked(exit_code(pi.process, c.byref(status)))
        return status.value
    finally:
        close_handle(pi.thread)
        close_handle(pi.process)


def main(args):
    if not args:
        raise SystemExit(__doc__)
    if args[0] in ("--verify", "--verify-child"):
        actual = desktop_name(checked(get_desktop(get_thread_id())))
        if actual != args[1]:
            raise RuntimeError("Desktop isolation failed, QA was not started")
        if args[0] == "--verify":
            # Also require ordinary subprocess descendants to inherit it.
            subprocess.run([sys.executable, "-B", __file__, "--verify-child", actual],
                           creationflags=subprocess.CREATE_NO_WINDOW, check=True)
        return 0
    # A desktop alone does not isolate the WinSta0 clipboard.
    os.environ["PEREGRINE_NO_CLIPBOARD"] = "1"
    name = "PeregrineQA-" + uuid.uuid4().hex
    # READOBJECTS | CREATEWINDOW | CREATEMENU | ENUMERATE | WRITEOBJECTS.
    # No desktop switch, hooks, shell, elevation or global input.
    handle = checked(create_desktop(name, None, None, 0, 0xC7, None))
    try:
        if desktop_name(handle) != name:
            raise RuntimeError("Unexpected desktop, QA was not started")
        status = launch(name, [sys.executable, "-B", __file__, "--verify", name])
        if status:
            raise RuntimeError(f"Desktop verification failed ({status}), QA was not started")
        return launch(name, args)
    finally:
        checked(close_desktop(handle))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
