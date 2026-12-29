"""Exercise the actual Windows application against a private HTTP origin.

Every mouse/keyboard message goes only to the exact process started by this test.
No system-wide input, clipboard, network shares or existing profile are involved.
"""
from __future__ import annotations
import argparse
import contextlib
import ctypes as c
import ctypes.wintypes as w
import hashlib
import json
import os
import pathlib
import re
import sqlite3
import subprocess as sp
import tempfile
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = pathlib.Path(__file__).resolve().parent
ARTIFACTS=pathlib.Path(tempfile.mkdtemp(prefix="paperwing-ui-"))
U = c.WinDLL("user32", use_last_error=True)
U.SetThreadDpiAwarenessContext(c.c_void_p(-4))
U.PostMessageW.argtypes = w.HWND, w.UINT, w.WPARAM, w.LPARAM
enum_func = c.WINFUNCTYPE(w.BOOL,w.HWND,w.LPARAM)
SEG = bytes((i * 139 + i // 297) & 255 for i in range(65536))
SIZE = 20 * 1024 ** 2 + 233
TINY = 4099
READS = []
# Only armed during the pause/restart scenario. A fast loopback transfer
# can otherwise finish between the progress snapshot and the Pause event.
_finish_body = threading.Event()
_finish_body.set()
NAME = "断点续传测试.bin"
TAB_Y = {"all": 164, "downloading": 210, "finished": 259, "trash": 305}
ROW_OFFSETS = {"primary": 190, "folder": 154, "copy": 118, "details": 82, "delete": 46,
               "restore": 118}

class Server(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_GET(self):
        extent=SIZE if self.path.startswith("/test") else TINY
        span = re.fullmatch(r"bytes=(\d+)-(\d*)",self.headers.get("Range",""))
        a,b = (int(span[1]),int(span[2] or extent-1)) if span else (0,extent-1)
        READS.append((self.path,a,b))
        self.send_response(206 if span else 200)
        if span:
            self.send_header("Content-Range",f"bytes {a}-{b}/{extent}")
        self.send_header("ETag",'"sample-v1"')
        self.send_header("Content-Length",str(b-a+1))
        disp=urllib.parse.quote(NAME if extent==SIZE else "本地校验.txt")
        self.send_header("Content-Disposition","attachment; filename*=UTF-8''"+disp)
        self.end_headers()
        try:
            while a<=b:
                data=SEG[a%len(SEG):][:b-a+1]
                if extent==SIZE and a+len(data)==SIZE and not _finish_body.wait(20):
                    raise TimeoutError("test did not release the end of the response")
                self.wfile.write(data)
                a+=len(data)
        except (ConnectionError, BrokenPipeError, OSError):
            pass

def wait_for(func, label, timeout=12):
    start=time.time()
    while time.time()-start < timeout:
        if result:=func():return result
        time.sleep(.065)
    raise AssertionError("Timeout: "+label)

def app_window(pid):
    result=[]
    @enum_func
    def on_window(h,_):
        proc=w.DWORD()
        U.GetWindowThreadProcessId(h,c.byref(proc))
        if proc.value==pid and U.IsWindowVisible(h):
            name=c.create_unicode_buffer(260)
            U.GetWindowTextW(h,name,260)
            if name.value=="Paperwing":
                result.append(h)
        return True
    U.EnumWindows(on_window,0)
    return result[0] if result else 0

class Client:
    def __init__(self, binary):
        self.exe=pathlib.Path(binary).resolve()
        self.root=pathlib.Path(tempfile.mkdtemp(dir=ARTIFACTS,prefix="desktop-"))
        self.dest=self.root/"本地下载"
        self.dest.mkdir()
        self.data=self.root/"profile"
        self.db=self.data/"history.db"
        self.proc=None
        print(self.root,flush=True)
    def profile_settings(self, **options):
        # The normal QA shutdown path sends WM_CLOSE and waits for process exit.
        return {"directory": str(self.dest), "close_to_tray": False, "close_choice_made": True, **options}
    def child_env(self):
        return dict(os.environ, PEREGRINE_HOME=str(self.data), RUST_BACKTRACE="1", PEREGRINE_NO_CLIPBOARD="1")
    def _seed_profile(self, settings, *, muted=False):
        self.data.mkdir(exist_ok=True)
        schema = HERE.parent / "src/storage/schema.sql"
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            db.executescript(schema.read_text(encoding="utf-8"))
            db.execute("PRAGMA application_id=0x50464750")
            db.execute("PRAGMA user_version=1")
            db.execute("INSERT INTO gpui_settings(id,data) VALUES(1,?)", (json.dumps(settings),))
            if muted:
                db.execute("CREATE TABLE gpui_appearance(id INTEGER PRIMARY KEY, transparency INTEGER, sound_enabled INTEGER)")
                db.execute("INSERT INTO gpui_appearance VALUES(1,50,0)")
            db.commit()
    def seed_loopback(self):
        settings = self.profile_settings(concurrent=3, connections=1,
                                         extra={"network": {"proxy": "direct", "retries": 0}})
        self._seed_profile(settings, muted=True)
    def start(self, *args, seed_close=True):
        # Keep prebuilt and restarted profiles intact. First-close tests opt out.
        if seed_close and not self.db.exists():
            self._seed_profile(self.profile_settings())
        self.proc=sp.Popen([str(self.exe),*args],env=self.child_env(),stdin=sp.DEVNULL,
            stderr=open(self.root/"ui.err","ab"),stdout=open(self.root/"ui.out","ab"))
        self.h=wait_for(lambda:app_window(self.proc.pid),"main window")
        time.sleep(1)
        rect=w.RECT()
        U.GetClientRect(self.h,c.byref(rect))
        self.dpi=U.GetDpiForWindow(self.h)/96
        self.w=round(rect.right/self.dpi)
        self.hgt=round(rect.bottom/self.dpi)
        print("Started", self.proc.pid,self.w,self.hgt, self.dpi,flush=True)
    def post(self,msg,a=0,b=0):
        if self.proc.poll() is not None:raise RuntimeError("client exited")
        if not U.PostMessageW(self.h,msg,a,b):raise OSError(c.get_last_error())
    def click(self,x,y):
        point=round(x*self.dpi)+(round(y*self.dpi)<<16)
        self.post(0x200,0,point)
        time.sleep(.04)
        self.post(0x201,1,point)
        time.sleep(.05)
        self.post(0x202,0,point)
        time.sleep(.19)
    def tab(self, name):
        self.click(88, TAB_Y[name])
    def row_point(self, action, index=0, *, compact=False):
        first, height = (170, 60) if compact else (189, 88)
        return self.w - ROW_OFFSETS[action], first + index * height
    def row_click(self, action, index=0, *, compact=False):
        # Never launch Explorer or write to the system clipboard from these tests.
        if action in ("folder", "copy"):
            raise ValueError("Visual checks only for " + action)
        self.click(*self.row_point(action, index, compact=compact))
    def missing_row_icons(self, picture, index=0, *, compact=False, trash=False):
        controls = ("restore",) if trash else ("primary", "folder", "copy")
        missing = []
        for action in (*controls, "details", "delete"):
            x, y = self.row_point(action, index, compact=compact)
            box = tuple(round(n * self.dpi) for n in (x - 13, y - 13, x + 13, y + 13))
            icon = picture.crop(box).convert("RGB")
            colors = icon.getcolors(icon.width * icon.height)
            if action == "delete":
                ink = sum(n for n, (r, g, b) in colors if r > 155 and r > g + 58 and r > b + 41)
            else:
                ink = sum(n for n, (r, g, b) in colors if b >= r and r + 2*g + b < 4*185)
            if ink < 12:
                missing.append(action)
        return missing
    def type(self,text):
        for ch in text:self.post(0x102,ord(ch),1)
        time.sleep(.20)
    def key(self,v):
        self.post(0x100,v,1); self.post(0x101,v,0xc0000001)
        time.sleep(.18)
    def snap(self,label):
        self.post(0x200,0,(135<<16)+485)
        sp.run(["pwsh","-NoProfile","-File",str(HERE/"gui-test.ps1"),"-Picture",label,
                "-OutputFolder",str(ARTIFACTS),"-AppID",str(self.proc.pid),"-WindowHandle",str(self.h),"-Delay","180"],check=True)
    def close(self):
        if self.proc is None:return
        if self.proc.poll() is None:
            self.post(0x10)
            assert self.proc.wait(timeout=20)==0
        self.proc=None
    def read(self):
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            return dict(db.execute("SELECT name,status FROM download_history"))
    def wait(self,name,status):
        wait_for(lambda:self.read().get(name)==status,f"{name} {status}")
        print("Verified",name,status,flush=True)
        time.sleep(.22)
    def run(self,origin):
        self.start()
        self.snap("desktop-empty")
        self.close()
        settings=self.profile_settings(concurrent=3,connections=4,download_limit=2048*1024,upload_limit=0)
        with contextlib.closing(sqlite3.connect(self.db)) as db:
            db.execute("INSERT OR REPLACE INTO gpui_settings(id,data) VALUES(1,?)",(json.dumps(settings),))
            db.commit()
        self.start(origin+"/test.bin",origin+"/tiny.txt")
        mid=self.w/2; cy=self.hgt/2
        self.snap("desktop-add")
        _finish_body.clear()
        try:
            self.click(mid+181,cy+188)
            self.wait(NAME,'active')
            self.wait("本地校验.txt","complete")
            # Pause with a real checkpoint, before the server sends the last bytes.
            self.tab("downloading")
            time.sleep(2.95)
            self.snap("desktop-active")
            self.row_click("primary")
            self.wait(NAME,"paused")
        finally:
            _finish_body.set()
        self.snap("desktop-paused")
        self.close()
        before=len(READS)
        self.start()
        assert self.read()[NAME]=="paused"
        assert len(READS)==before
        self.tab("downloading")
        self.row_click("primary")
        self.wait(NAME,"active")
        self.wait(NAME,"complete")
        got=(self.dest/NAME).read_bytes()
        assert len(got)==SIZE and got==(SEG*(1+SIZE//len(SEG)))[:SIZE]
        assert (self.dest/"本地校验.txt").read_bytes()==SEG[:TINY]
        assert any(a and a%(SIZE//4) for path,a,_ in READS[before:] if path.startswith('/test'))
        print("Verified resume and byte integrity",hashlib.sha256(got).hexdigest(),flush=True)
        self.tab("finished")
        self.snap("desktop-complete")
        self.click(self.w-300,30)
        self.type("续传")
        self.snap("desktop-search")
        self.row_click("details")
        self.snap("desktop-details")
        self.key(0x1b)
        self.click(224,170)
        self.snap("desktop-selected")
        self.key(0x2e)
        self.snap("desktop-confirm")
        self.click(mid+130,cy+84)
        self.wait(NAME,"removed")
        self.tab("trash")
        self.snap("desktop-trash")
        self.row_click("restore")
        self.wait(NAME,"complete")
        self.click(self.w-173,29)
        self.snap("desktop-settings")
        self.key(0x1b)
        self.close()
        self.start()
        assert self.read().get(NAME)=="complete"
        assert (self.dest/NAME).read_bytes()==got
        self.close()
        print("PASS native UI, persistence, transfers and file preservation",flush=True)

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("binary")
    args=parser.parse_args()
    app=Client(args.binary)
    with ThreadingHTTPServer(("127.0.0.1",0),Server) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            app.run("http://127.0.0.1:"+str(server.server_port))
        except Exception:
            print(app.read() if app.db.is_file() else "no db", READS[-12:],flush=True)
            if app.proc is not None and app.proc.poll() is None:app.snap("desktop-failure")
            raise
        finally:
            app.close()
            server.shutdown()

