"""Confirm each real settings page is reachable without changing the backdrop."""
import sys
from PIL import Image, ImageChops, ImageStat
from desktop_smoke import ARTIFACTS, Client

PAGES = ("download", "files", "network", "sites", "schedule", "browser", "system", "appearance", "update")


def switch(app, page):
    app.click(app.w / 2 - 280, app.hgt / 2 - 156 + 38 * PAGES.index(page))


def run(app):
    app.start()
    app.click(app.w - 173, 29)
    ref, previous = None, None
    for name in PAGES:
        switch(app, name)
        label = "settings-" + name
        app.snap(label)
        with Image.open(ARTIFACTS / (label + ".png")) as im:
            def crop(box):
                return im.convert("RGB").crop(tuple(round(v * app.dpi) for v in box))
            area = crop((5, 38, app.w / 2 - 389, app.hgt - 24))
            body = crop((app.w / 2 - 152, app.hgt / 2 - 156, app.w / 2 + 330, app.hgt / 2 + 142))
            if ref is None:
                ref = area
            else:
                diff = sum(ImageStat.Stat(ImageChops.difference(ref, area)).mean) / 3
                assert diff < 0.5, (label, "backdrop changed during navigation", diff)
                assert ImageChops.difference(previous, body).getbbox() is not None, label
            previous = body
    app.key(0x1B)
    print("PASS all nine pages use the same stationary background")


if __name__ == "__main__":
    client = Client(sys.argv[1])
    try:
        run(client)
    finally:
        client.close()
