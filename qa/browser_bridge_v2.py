"""End-to-end browser receipts against the Windows executable.

Use this alongside desktop_smoke.py. No real browser, registration, clipboard or
global input is required. A private, non-forwarding loopback proxy guards even
against an accidental transfer if a click fails to toggle "start immediately".
"""
from __future__ import annotations

import argparse
import contextlib
import json
import select
import socket
import sqlite3
import struct
import subprocess
import time
import uuid

from close_race import accept_and_exit
from desktop_smoke import Client, wait_for


ORIGIN = "chrome-extension://ibmcjdmkoiibgppmlaojiffhajnemknk/"
EXTENSION = {"browser": "chrome", "version": "1.0.0"}
BASE = "https://downloads.invalid/"


def packet(message):
    body = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode()
    return struct.pack("<I", len(body)) + body


def exchange(app, *messages, origin=ORIGIN):
    """Serial polls and cancellations reuse the same host until stdin EOF."""
    completed = subprocess.run(
        [str(app.exe), origin, "--parent-window=0"],
        input=b"".join(map(packet, messages)),
        env=app.child_env(),
        capture_output=True, timeout=12, check=True,
    )
    data = completed.stdout
    replies = []
    for _ in messages:
        assert len(data) >= 4, ("missing native reply", completed.stderr[:200])
        size, = struct.unpack("<I", data[:4])
        assert 0 < size <= 128 * 1024 and len(data) >= size + 4
        replies.append(json.loads(data[4:4 + size]))
        data = data[4 + size:]
    assert not data, "invalid trailing stdout on Native Messaging channel"
    return replies


def ping_and_refusals(app):
    ping = dict(op="ping", automatic=True, **EXTENSION)
    denied, = exchange(app, ping, origin="chrome-extension://" + "a" * 32 + "/")
    assert denied["ok"] is False and not app.data.exists()
    for browser in ("chrome", "edge"):
        reply, = exchange(app, dict(ping, browser=browser))
        assert reply["ok"] is True and reply["version"]
        assert {"draft", "capture"} <= set(reply["features"])
        record = json.loads((app.data / "bridge" / (browser + ".json")).read_bytes())
        assert record["automatic"] is True and record["version"] == EXTENSION["version"]

    for url in ("http://127.0.0.1/a", BASE + "a?private=value", BASE + "a#part"):
        reply, = exchange(app, dict(op="capture", url=url, **EXTENSION))
        assert reply["ok"] is False and "receipt" not in reply
        assert url not in json.dumps(reply) and "value" not in json.dumps(reply)
    assert not app.db.exists() and not (app.data / "profile.lock").exists()
    assert not (app.data / "inbox").exists()
    print("PASS Chrome and Edge handshake, invalid origins and private URLs, no GUI", flush=True)


def status(app, receipt, *actions):
    replies = exchange(app, *(dict(op=op, receipt=receipt) for op in actions))
    assert all(r["ok"] is True for r in replies), replies
    return [r["status"] for r in replies]


def expect(app, receipt, expected):
    def check():
        current, = status(app, receipt, "poll")
        assert current in ("pending", expected), (current, expected)
        return current == expected
    wait_for(check, "receipt " + expected)


def capture(app, leaf, browser="chrome", *, existing=False):
    assert app.proc.poll() is None
    reply, = exchange(app, dict(EXTENSION, op="capture", url=BASE + leaf, browser=browser))
    assert reply["ok"] is True
    receipt = reply["receipt"]
    assert uuid.UUID(receipt).version == 4 and receipt == uuid.UUID(receipt).hex
    polls = status(app, receipt, "poll", "poll")
    if existing:
        # The desktop may recognize the existing task before either poll.
        assert polls in (["pending", "pending"], ["pending", "cancelled"],
                         ["cancelled", "cancelled"]), polls
    else:
        assert polls == ["pending", "pending"], polls
    path = app.data / "inbox" / ("capture-" + receipt + ".json")
    wait_for(lambda: not path.exists(), "desktop dequeued " + leaf)
    time.sleep(.55)  # session -> GPUI timer and sheet opening animation
    if existing:
        expect(app, receipt, "cancelled")
    else:
        assert status(app, receipt, "poll") == ["pending"]
    return receipt


def history(app):
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        return db.execute("SELECT uri,status FROM download_history ORDER BY uri").fetchall()


def saved_tasks(app):
    path = app.data / "http" / "queue.json"
    if not path.is_file():
        return []
    return [entry["task"] for entry in json.loads(path.read_bytes())["entries"]]


def saved_paused(app, leaf):
    return any(t["source"] == BASE + leaf and t["status"] == "Paused"
               for t in saved_tasks(app))


def exercise(app, port):
    ping_and_refusals(app)
    app.start()
    app.close()
    settings = app.profile_settings(
        concurrent=1, connections=1,
        extra={"network": {"proxy": f"http://127.0.0.1:{port}", "retries": 0},
               "files": {"reject_duplicate": True}})
    with contextlib.closing(sqlite3.connect(app.db)) as db:
        db.execute("INSERT OR REPLACE INTO gpui_settings(id,data) VALUES(1,?)",
                   (json.dumps(settings),))
        db.commit()
    app.start()
    x, y = app.w / 2, app.hgt / 2

    start_switch = x - 231, y + 116
    confirm = x + 209, y + 202

    # Both clicks share one checklist. Withdrawing the Edge row must leave
    # the Chrome row pending and a single Esc must dismiss the remainder.
    first = capture(app, "dismissed.zip")
    app.snap("browser-confirm")
    second = capture(app, "withdrawn.zip", browser="edge")
    assert first != second
    app.snap("browser-merged")
    assert status(app, second, "poll", "cancel", "poll") == [
        "pending", "cancelled", "cancelled",
    ]
    assert status(app, first, "poll") == ["pending"]
    app.key(0x1B)
    expect(app, first, "cancelled")
    assert not history(app)
    print("PASS user dismissal and independent browser cancellation", flush=True)

    accepted = capture(app, "admitted.zip", browser="edge")
    app.click(*start_switch)
    assert not history(app)
    assert status(app, accepted, "poll") == ["pending"]
    # Force a window between committing the engine queue and committing the
    # catalog. A browser must not cancel its original download during this gap.
    with contextlib.closing(sqlite3.connect(app.db)) as writer:
        writer.execute("BEGIN IMMEDIATE")
        try:
            app.click(*confirm)
            wait_for(lambda: saved_paused(app, "admitted.zip"), "engine queue", timeout=4)
            assert not history(app)
            assert status(app, accepted, "poll") == ["pending"]
        finally:
            writer.rollback()
    expect(app, accepted, "accepted")
    initial = [(BASE + "admitted.zip", "paused")]
    assert history(app) == initial
    assert status(app, accepted, "cancel", "poll") == ["accepted", "accepted"]
    print("PASS positive receipt follows both queue and SQLite commits", flush=True)

    # An existing URL opens details and releases the browser immediately.
    # No confirmation click should be necessary, and the task must survive.
    original = saved_tasks(app)
    assert len(original) == 1 and saved_paused(app, "admitted.zip")
    duplicate = capture(app, "admitted.zip", existing=True)
    assert duplicate != accepted
    app.snap("browser-existing-details")
    app.key(0x1B)
    time.sleep(.25)
    assert status(app, duplicate, "poll") == ["cancelled"]
    assert status(app, accepted, "poll") == ["accepted"]
    assert history(app) == initial and saved_tasks(app) == original
    print("PASS repeat capture released the browser and preserved the original task", flush=True)

    # A distinct URL with the same target name still exercises a failed
    # submission. The private profile rejects collisions with reserved paths.
    collision = capture(app, "other/admitted.zip")
    app.click(*start_switch)
    app.click(*confirm)
    expect(app, collision, "cancelled")
    assert history(app) == initial and saved_tasks(app) == original
    app.key(0x1B)
    time.sleep(.25)
    print("PASS failed admission never cancels the browser download", flush=True)

    edited = capture(app, "edited.zip")
    app.key(0x71)  # F2 switches the single checked link to the manual form.
    assert status(app, edited, "poll") == ["pending"]
    app.click(x + 170, y - 107)
    app.key(0x23)  # End, on the first line of the links input
    app.type(".new")
    expect(app, edited, "cancelled")
    assert history(app) == initial
    app.click(x - 223, y + 122)  # Manual form start switch.
    app.click(x + 181, y + 188)
    expected = initial + [(BASE + "edited.zip.new", "paused")]
    wait_for(lambda: history(app) == expected, "only the modified URL was queued")
    print("PASS editing the source detaches the original browser request", flush=True)

    closing = capture(app, "on-close.zip")
    app.click(*start_switch)
    accept_and_exit(app, *confirm)
    expect(app, closing, "accepted")
    expected.append((BASE + "on-close.zip", "paused"))
    assert history(app) == expected and saved_paused(app, "on-close.zip")
    app.start()
    assert history(app) == expected
    assert status(app, closing, "poll", "cancel") == ["accepted", "accepted"]
    app.snap("browser-paused")
    app.close()
    print("PASS close-after-submit drains the receipt and restart preserves exactly three tasks",
          flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    app = Client(parser.parse_args().binary)
    with socket.socket() as guard:
        guard.bind(("127.0.0.1", 0))
        guard.listen(8)
        try:
            exercise(app, guard.getsockname()[1])
        except Exception:
            if app.proc and app.proc.poll() is None:
                app.snap("browser-failure")
            if app.db.is_file():
                print(history(app), flush=True)
            raise
        finally:
            app.close()
        assert not select.select([guard], [], [], 0)[0], "paused jobs attempted an HTTP connection"
    print("PASS no transfer started by the receipt tests", flush=True)
