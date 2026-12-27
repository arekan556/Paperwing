"""Verify the release binary and the actual native messaging framing without installing an extension."""
import sys,time,subprocess,sqlite3,json,struct,threading,hashlib
import desktop_smoke as ds
from pathlib import Path
from desktop_smoke import Client,READS,Server,ThreadingHTTPServer

app=Client(sys.argv[1])
ds.SIZE=36*1024**2+133
def send(links):
    data=json.dumps({"links":links}).encode()
    received=subprocess.run([str(app.exe),"chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/","--parent-window=0"],
        input=struct.pack("<I",len(data))+data,env=app.child_env(),capture_output=True,timeout=12,check=True)
    assert struct.unpack("<I",received.stdout[:4])[0]==len(received.stdout)-4
    return json.loads(received.stdout[4:])['ok']
with ThreadingHTTPServer(("127.0.0.1",0),Server) as srv:
    threading.Thread(target=srv.serve_forever,daemon=True).start()
    try:
        app.start()
        assert not send(["file:///never-open"])
        assert send(["https://example.org/sample.zip"])
        time.sleep(1)
        app.snap("native-bridge")
        assert not app.read() and len(list((app.data/"inbox").glob("draft-*.json")))==0
        print("PASS actual Native Messaging host, confirmation before submission")
        app.close()
        settings=app.profile_settings(concurrent=3,connections=4,download_limit=1536*1024,upload_limit=0)
        with sqlite3.connect(app.db) as db:
            db.execute("INSERT OR REPLACE INTO gpui_settings(id,data) VALUES(1,?)",(json.dumps(settings),))
        db.close()
        origin="http://127.0.0.1:"+str(srv.server_port)
        app.start(origin+"/test.bin")
        app.click(app.w/2+181,app.hgt/2+188)
        app.wait(ds.NAME,"active")
        time.sleep(3.05)
        app.row_click("details")
        app.snap("range-details")
        app.key(0x1b)
        app.row_click("primary")
        app.wait(ds.NAME,"paused")
        app.row_click("details")
        app.snap("paused-options")
        app.key(0x1b)
        app.close()
        print("PASS release adaptive range progress, speed chart and pause")
        torrent=app.root/"sample.torrent"
        torrent.write_bytes(b"d4:infod5:filesld6:lengthi3e4:pathl5:a.txteed6:lengthi4e4:pathl5:b.txteee4:name4:demo12:piece lengthi16384e6:pieces20:"+hashlib.sha1(b"abcdefg").digest()+b"ee")
        app.start(str(torrent))
        app.snap("torrent-files")
        print("PASS multi-file torrent selection window opens")
        app.close()
    finally:
        app.close()
        srv.shutdown()
