"""Pick two HLS variants in the existing download window on a private desktop.

    python -B qa/qa_desktop.py python -B -X utf8 -u qa/media_picker.py app.exe

Use the real extension protocol and an isolated profile. Native messages carry
reserved HTTP .invalid links. A non-forwarding proxy serves only manifests.
"""
import argparse
import hashlib
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit

from browser_bridge_v2 import exchange, history, saved_tasks
from desktop_smoke import wait_for
from multiple_incoming import CONFIRM, ESC, START_SWITCH, IncomingClient
from qa_desktop import checked, desktop_name, get_desktop, get_thread_id


SITE = "http://media-picker.invalid"
FIRST = "/show-a/" + "long-title-" * 10 + "a.m3u8"
SECOND = "/show-b/b.m3u8"
MASTER = b"""#EXTM3U
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="cc",NAME="English",LANGUAGE="en",URI="cc.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=3200000,RESOLUTION=1920x1080,CODECS="avc1.4d401f,mp4a.40.2",SUBTITLES="cc"
1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1400000,RESOLUTION=1280x720,CODECS="avc1.4d401f,mp4a.40.2"
720.m3u8
"""
CLIP = b"""#EXTM3U
#EXT-X-TARGETDURATION:4
#EXTINF:4,
part.ts
#EXT-X-ENDLIST
"""
PAIRED = b"""#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="voice",NAME="Mandarin",LANGUAGE="zh",DEFAULT=YES,URI="voice-zh.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="voice",NAME="English",LANGUAGE="en",DEFAULT=NO,URI="voice-en.m3u8"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="cc",NAME="English",LANGUAGE="en",URI="cc.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="voice",SUBTITLES="cc"
1080.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1400000,RESOLUTION=1280x720,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="voice"
720.m3u8
"""
TRACK = b"""#EXTM3U
#EXT-X-TARGETDURATION:4
#EXT-X-MAP:URI="init.mp4"
#EXTINF:4,
part.m4s
#EXT-X-ENDLIST
"""


class ManifestProxy(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        target = urlsplit(self.path)
        path = target.path
        self.server.calls.append(path)
        if (target.hostname != "media-picker.invalid" or target.query or target.fragment
                or any(self.headers.get(h) for h in ("Authorization", "Cookie", "Referer", "Range"))):
            self.send_error(400)
            return
        if path == FIRST:
            data = MASTER
        elif path == SECOND:
            data = PAIRED
        elif re.fullmatch(r"/show-a/(720|1080)\.m3u8", path):
            data = CLIP
        elif path == "/show-b/1080.m3u8":
            data = TRACK
        elif path == "/show-b/voice-zh.m3u8":
            data = TRACK.replace(b"init.mp4", b"audio.mp4").replace(b"part.m4s", b"audio.m4s")
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/vnd.apple.mpegurl")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def exercise(app, server):
    app._seed_profile(app.profile_settings(), muted=True)
    app.start()

    def send(*paths):
        reply, = exchange(app, {"links": [SITE + path for path in paths]})
        assert reply["ok"] is True, reply
        wait_for(lambda: not any((app.data / "inbox").glob("draft-*.json")), "draft dequeued")
        time.sleep(.65)

    def pick(index, height, *, cancel=False):
        master = (FIRST, SECOND)[index]
        old = len(server.calls)
        app.hit((208, -105 + 54 * index))
        wait_for(lambda: len(server.calls) > old, "load the clicked manifest")
        time.sleep(.35)
        assert server.calls[old:] == [master], server.calls
        if index == 0 and not cancel:
            app.snap("media-picker-streams")
        app.hit((184, -80 if height == 1080 else -27))
        child = master.rsplit("/", 1)[0] + f"/{height}.m3u8"
        expected = [master, master, child]
        if index == 1:
            expected.append("/show-b/voice-zh.m3u8")
        wait_for(lambda: expected[-1] in server.calls[old:], "inspect only the chosen tracks")
        time.sleep(.3)
        assert server.calls[old:] == expected, server.calls
        if index == 1:
            app.snap("media-picker-audio")
        if cancel:
            # These keys must not change the checkboxes underneath this editor.
            app.key(0x20)
            app.key(ESC)
        else:
            app.hit((192, 181))
        time.sleep(.3)
        assert not history(app) and not saved_tasks(app), "a preview admitted a task"

    send(FIRST, SECOND)
    app.snap("media-picker-offers")
    assert not server.calls, "opening the checklist must not contact the server"
    pick(0, 720)
    pick(1, 1080)
    send(FIRST)  # Adding a repeat must preserve the original choice.
    pick(0, 1080, cancel=True)
    app.hit(START_SWITCH)
    app.snap("media-picker-selected")
    assert len(server.calls) == 10, server.calls
    app.hit(CONFIRM)
    wait_for(lambda: len(history(app)) == 2, "admit both paused choices exactly once")
    wait_for(lambda: len(saved_tasks(app)) == 2, "durable paused media queue")
    app.close()

    tasks = sorted(saved_tasks(app), key=lambda task: task["source"])
    assert len(tasks) == 2
    for task, master, body, variant in zip(tasks, (FIRST, SECOND), (MASTER, PAIRED), (1, 0)):
        source, fragment = task["source"].split("#")
        assert source == SITE + master and task["status"].lower() == "paused", task
        digest = hashlib.sha256(source.encode() + b"\0" + body).hexdigest()
        assert fragment == f"pf-v1={variant}-{digest}", task
    assert len(server.calls) == 10, server.calls
    print("PASS 720p and 1080p with Mandarin audio, duplicate merge, cancel and no media requests",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    args = parser.parse_args()
    desktop = desktop_name(checked(get_desktop(get_thread_id())))
    if not re.fullmatch(r"PeregrineQA-[0-9a-f]{32}", desktop):
        parser.error("Run through qa/qa_desktop.py on a private desktop")
    with ThreadingHTTPServer(("127.0.0.1", 0), ManifestProxy) as server:
        server.calls = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        app = IncomingClient(args.binary, server.server_port)
        try:
            exercise(app, server)
        except Exception:
            print("Manifest requests", server.calls, flush=True)
            if app.proc and app.proc.poll() is None and hasattr(app, "h"):
                app.snap("media-picker-failure")
            raise
        finally:
            app.close()
            server.shutdown()


if __name__ == "__main__":
    main()
