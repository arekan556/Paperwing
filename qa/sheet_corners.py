"""Check all four corners of centered sheets in settled, full-window captures.

    python -B qa/sheet_corners.py desktop-add.png desktop-settings.png

Read-only. Tolerance is two physical pixels for rasterization and antialiasing.
"""
import argparse
import math
from pathlib import Path

from PIL import Image


def check_sheet(image):
    pixels = image.load()
    width, height = image.size

    def white(x, y):
        return min(pixels[x, y][:3]) >= 220

    # Probe across the center of the sheet. A majority vote ignores text,
    # straggling tooltips and outer window chrome outside the modal backdrop.
    def edges(length, probe):
        hits = [i for i in range(3, length - 3) if probe(i)]
        if not hits or abs(hits[0] + hits[-1] + 1 - length) > 4:
            raise ValueError("missing or off-center sheet")
        return hits[0], hits[-1]

    ys = [height // 2 + i * height // 60 for i in range(-4, 5)]
    left, right = edges(width, lambda x: sum(white(x, y) for y in ys) >= 7)
    xs = [left + (right - left) * i // 10 for i in range(1, 10)]
    top, bottom = edges(height, lambda y: sum(white(x, y) for x in xs) >= 7)
    limit = min((right - left) // 6, (bottom - top) // 3)

    def corner(x, y, dx, dy):
        gaps = []
        for row in range(limit):
            gap = next((i for i in range(limit) if white(x + i * dx, y + row * dy)), limit)
            if gap == 0:
                break
            gaps.append(gap)
        # A rounded corner removes a square minus a quarter circle. Also
        # check the contour so a diagonal bevel cannot pass as a roundover.
        radius = math.sqrt(sum(gaps) / (1 - math.pi / 4))
        error = max((abs(math.hypot(radius - x, radius - y - .5) - radius)
                     for y, x in enumerate(gaps)), default=0)
        return radius, error

    corners = [corner(x, y, dx, dy) for y, dy in ((top, 1), (bottom, -1))
               for x, dx in ((left, 1), (right, -1))]
    radii, errors = zip(*corners)
    report = "TL TR BL BR radii (px) " + " ".join(f"{r:.1f}" for r in radii)
    if min(radii) < 6 or max(radii) - min(radii) > 2 or max(errors) > 2:
        raise ValueError(f"{report}, max contour error {max(errors):.1f} px")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("screenshots", nargs="+", type=Path)
    failed = False
    for path in parser.parse_args().screenshots:
        try:
            with Image.open(path) as picture:
                print("PASS", path.name, check_sheet(picture))
        except (OSError, ValueError) as error:
            print("FAIL", path.name, error)
            failed = True
    raise SystemExit(int(failed))
