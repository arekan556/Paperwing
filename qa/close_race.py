"""Commit acknowledgment must survive immediately closing a real window."""
from desktop_edges import EdgeCases, check
import argparse, json, sqlite3, time

def accept_and_exit(app, x, y):
    point=round(x*app.dpi)+(round(y*app.dpi)<<16)
    app.post(0x200,0,point)
    time.sleep(.05)
    app.post(0x201,1,point)
    time.sleep(.05)
    app.post(0x202,0,point)
    app.close()

def exercise(app):
    app.start()
    app.close()
    settings=app.profile_settings(concurrent=1,connections=3,upload_limit=0,download_limit=0)
    with sqlite3.connect(app.db) as db:
        db.execute("INSERT OR REPLACE INTO gpui_settings(id,data) VALUES(1,?)",(json.dumps(settings),))
    db.close()
    app.start()
    x,y=app.w/2,app.hgt/2
    app.click(app.w-173,29)
    app.click(x-52,y-51)
    app.type('2')
    accept_and_exit(app,x+303,y+212)
    check(app.settings()==dict(settings,concurrent=12),"settings committed on immediate close")
    app.start('http://127.0.0.1:1/paused.bin')
    app.click(x-223,y+122)
    accept_and_exit(app,x+181,y+188)
    check(app.read()=={'paused.bin':'paused'},'paused admission committed on immediate close')
    app.start()
    app.click(224,170)
    app.key(0x2e)
    x0,y0,x1,y1=app.red_bounds("close-confirm",button=True)
    accept_and_exit(app,(x0+x1)/2,(y0+y1)/2)
    check(app.read()=={'paused.bin':'removed'},'record moved to trash even on immediate close')
    app.start()
    app.expect_state({'paused.bin':'removed'},'removed task does not return after restart')
    check(not list(app.dest.iterdir()),'no abandoned partial after removal')

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("binary")
    app=EdgeCases(parser.parse_args().binary)
    try: exercise(app)
    finally: app.close()
