"""Check empty navigation panes in an actual GPUI window on a private desktop."""
import sys
import time
from PIL import Image, ImageChops
from desktop_smoke import ARTIFACTS, Client


def exercise(app):
    app.seed_loopback()
    app.start()
    cards = []
    failures = []

    def crop(im, left, top, right, bottom):
        return im.crop(tuple(round(n * app.dpi) for n in (left, top, right, bottom)))

    def blue(im):
        return sum(count for count, (r, g, b) in im.getcolors(im.width * im.height)
                   if b > 135 and b - r > 80 and b - g > 20)

    for section in ("all", "downloading", "finished", "trash"):
        app.tab(section)
        time.sleep(.36)
        name = "empty-" + section
        app.snap(name)
        with Image.open(ARTIFACTS / (name + ".png")) as frame:
            im = frame.convert("RGB")
        header = crop(im, 207, 72, 446, 110)
        dark = sum(n for n, (r, g, b) in header.getcolors(header.width * header.height)
                   if max(r, g, b) < 145)
        if dark > 5:
            failures.append(f"{section}: redundant title or toolbar ({dark} dark pixels)")
        if blue(crop(im, 5, 6, 63, 51)) < 55:
            failures.append(f"{section}: missing bird at the left of the brand name")
        center = (app.w + 181) / 2
        card = crop(im, center - 98, app.hgt / 2 - 152, center + 98, app.hgt / 2 - 12)
        # The activity glyph should be a distinct colored silhouette. Text and
        # buttons outside this field cannot pass for a graphic.
        if section != "all" and blue(card) < 400:
            failures.append(f"{section}: missing graphic")
        for earlier, prev in cards:
            changed = ImageChops.difference(prev, card)
            ink = sum(n for n, color in changed.getcolors(card.width * card.height)
                      if max(color) > 70)
            if ink < 240:
                failures.append(f"{section}: repeated {earlier} illustration")
        cards.append((section, card))
    assert not failures, failures
    assert not app.read()
    print("PASS 4 distinct empty sections, single title-bar emblem and no repeated title")


if __name__ == "__main__":
    client = Client(sys.argv[1])
    try:
        exercise(client)
    finally:
        client.close()
