"""Check task row controls and Trash on a private profile."""
import sys
import threading
from http.server import ThreadingHTTPServer

from PIL import Image

from desktop_edges import EdgeCases, NamedFiles
from desktop_smoke import READS, SEG, TINY


class RowChecks(EdgeCases):
    def profile_settings(self, **options):
        # Keep the large loopback fixture active through the confirmation dialog.
        return super().profile_settings(download_limit=128 * 1024, **options)


def exercise(app, origin):
    app.seed_loopback()
    done, held, other = "a-finished.bin", "b-paused.bin", "c-other.bin"
    app.start(origin + "/" + done, origin + "/" + held, origin + "/test/" + other)
    app.click(app.w / 2 - 223, app.hgt / 2 + 122)
    app.click(app.w / 2 + 181, app.hgt / 2 + 188)
    paused = dict.fromkeys((done, held, other), "paused")
    app.expect_state(paused, "all fixtures admitted paused")

    def delete_row(index, label, *, cancel=False, compact=False):
        app.row_click("delete", index, compact=compact)
        app.confirm("all-" + label, cancel=cancel)

    missing = {}

    def check_icons(label, *, compact=False, trash=False):
        # The pointer is away from the buttons. The trash can must be red at rest.
        with Image.open(app.photo("delete-" + label)) as picture:
            absent = app.missing_row_icons(picture, compact=compact, trash=trash)
            if absent:
                missing[label] = absent

    # No tab click before this point. The initial view must be All.
    check_icons("all")
    delete_row(0, "cancel", cancel=True)
    app.expect_state(paused, "cancellation leaves all tasks paused")
    assert not READS

    app.click(app.w - 303, 29)
    app.type(done)
    app.row_click("primary")
    complete = {**paused, done: "complete"}
    app.expect_state(complete, "the filtered task finishes on All")
    target = app.dest / done
    assert target.read_bytes() == SEG[:TINY]
    requests = list(READS)
    assert {path for path, _, _ in requests} == {"/" + done}
    delete_row(0, "finished")
    app.expect_state({**paused, done: "removed"}, "archive only the completed task")
    assert target.read_bytes() == SEG[:TINY]
    app.tab("trash")
    check_icons("trash", trash=True)
    app.row_click("restore")
    app.expect_state(complete, "restore from Trash without restarting a download")
    assert READS == requests
    app.close()
    app.start()
    # The initial view must contain both statuses again. Sort by filename
    # so the second row is deterministic even for identical creation times.
    app.click(app.w - 113, 92)
    app.click(app.w - 131, 202)
    app.click(224, 170)
    app.click(224, 346)
    app.snap("all-mixed")
    delete_row(1, "paused")
    mixed = {**complete, held: "removed"}
    app.expect_state(mixed, "row deletion leaves both other selected tasks untouched")

    for tab in ("downloading", "finished"):
        app.tab(tab)
        check_icons(tab)

    delete_row(0, "finished-cancel", cancel=True)
    app.expect_state(mixed, "cancel on Finished keeps the completed task")
    app.click(app.w - 39, 92)  # Compact rows
    check_icons("finished-compact", compact=True)
    delete_row(0, "finished-compact", compact=True)
    app.expect_state({**mixed, done: "removed"}, "compact Finished archives the record")
    assert target.read_bytes() == SEG[:TINY]
    app.tab("trash")
    check_icons("trash-compact", compact=True, trash=True)
    delete_row(0, "trash-cancel", compact=True, cancel=True)
    app.expect_state({**mixed, done: "removed"}, "cancel permanent deletion keeps both records")
    app.row_click("restore", compact=True)  # Sorted by name, a-finished.bin is first.
    app.expect_state(mixed, "compact Trash restores the completed record")

    app.tab("downloading")
    check_icons("downloading-compact", compact=True)
    assert not missing, f"missing row icons (delete must be red): {missing}"
    delete_row(0, "downloading-cancel", compact=True, cancel=True)
    app.expect_state(mixed, "cancel on Downloading keeps the paused task")
    app.click(app.w - 39, 92)
    app.click(app.w - 303, 29)
    app.type(other)
    assert READS == requests
    app.row_click("primary")
    app.expect_state({**mixed, other: "active"}, "filtered Downloading resumes its row")
    delete_row(0, "downloading")
    app.expect_state({**mixed, other: "removed"}, "filtered Downloading archives an active row")
    assert target.read_bytes() == SEG[:TINY]
    assert {path for path, _, _ in READS[len(requests):]} == {"/test/" + other}
    app.tab("trash")
    # A tab change preserves the search. c-other.bin is the only visible row,
    # even though b-paused.bin sorts ahead of it in the unfiltered Trash.
    delete_row(0, "permanent")
    app.expect_state({done: "complete", held: "removed"}, "only the filtered row was purged")
    app.key(0x1B)  # Clear the query and recover the previously hidden row.
    requests_before_restore = list(READS)
    app.row_click("restore")
    # Archiving stops the engine. Unfinished records are restored ready for
    # a manual retry, without silently resuming a network transfer.
    app.expect_state({done: "complete", held: "error"}, "unfiltered unfinished record can be retried")
    assert READS == requests_before_restore
    assert target.read_bytes() == SEG[:TINY]
    print("PASS row icons, cancellation, archive, restore, permanent deletion and file retention")


if __name__ == "__main__":
    client = RowChecks(sys.argv[1])
    with ThreadingHTTPServer(("127.0.0.1", 0), NamedFiles) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(client, f"http://127.0.0.1:{server.server_port}")
        except Exception:
            if client.proc and client.proc.poll() is None:
                client.snap("all-failure")
            raise
        finally:
            client.close()
            server.shutdown()
