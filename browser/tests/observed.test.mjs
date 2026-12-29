import assert from "node:assert/strict";
import { test } from "node:test";
import { runInNewContext } from "node:vm";
import { visibleMedia } from "../extension/common.js";
import { signal } from "../extension/observer.js";

const cdn = "https://cdn.example.org/";
const node = (tagName, fields = {}) => ({
  tagName, getClientRects: () => [{}], hasAttribute: () => false, ...fields
});
const anchor = href => node("A", { href });
const response = (url, mime = "application/octet-stream", status = 200, bytes) =>
  ({ url, mime, status, bytes });
const timing = (name, contentType, responseStatus = 200, encodedBodySize) =>
  ({ name, contentType, responseStatus, encodedBodySize, initiatorType: "fetch" });

// Re-create Chrome's isolated-world invocation, with no extension imports or
// network API available to the injected function.
function scan(responses, nodes = [], resources = [], details = true) {
  const document = { baseURI: "https://example.org/page/", querySelectorAll: () => nodes };
  Object.defineProperty(document, "cookie", { get() { assert.fail("cookie access"); } });
  const result = runInNewContext("(" + visibleMedia + ")(details, null, responses)", {
    URL, TextEncoder, TextDecoder, atob, document, responses, details,
    getComputedStyle: () => ({ visibility: "visible" }),
    performance: { getEntriesByType: () => resources }
  });
  return JSON.parse(JSON.stringify(result));
}

test("public installer responses are picked up without listing the QQ download assistant", () => {
  const setup = "https://sw.pcmgr.qq.com/files/spcmgr/download/WeChatWin_4.2.2.13.exe";
  const helpers = [
    "https://pm.myapp.com/tools/QQPCDownload320006.exe",
    "https://pm.myapp.com/tools/qqpcdownload_softid_11488_@.exe",
    "https://pm.myapp.com/tools/qqpcdownload_softid_11488_%40.exe"
  ];
  const rows = scan([
    ...helpers.map(url => response(url)),
    response(setup, "application/octet-stream", 200, 201234567),
    response(cdn + "setup.MSI", "application/x-msi"),
    response(cdn + "download?filename=app.exe"),
    response(cdn + "pkg?id=1", "application/vnd.microsoft.portable-executable"),
    response(cdn + "pkg?id=2", "application/x-msdownload"),
    response(cdn + "pkg?id=3", "application/x-msi"),
    response(cdn + "mystery")
  ], helpers.map(anchor), helpers.map(url => timing(url, "application/x-msdownload")));
  assert.deepEqual(rows.map(row => row.url), [
    setup, cdn + "setup.MSI", cdn + "download?filename=app.exe",
    cdn + "pkg?id=1", cdn + "pkg?id=2", cdn + "pkg?id=3"
  ]);
  assert(rows.every(row => row.kind === "file"));
  assert.equal(rows[0].bytes, 201234567);
});

test("observed responses merge with playback and expose only whole-resource byte counts", () => {
  const movie = cdn + "film.mp4";
  const captions = cdn + "film.vtt";
  const video = node("VIDEO", {
    currentSrc: movie + "#t=10", paused: false, videoWidth: 1280, videoHeight: 720,
    querySelectorAll: () => [node("TRACK", { src: captions, kind: "captions", srclang: "zh-CN" })]
  });
  const rows = scan([
    response(cdn + "archive.zip", "application/zip", 200, 6789),
    response(movie, " Video/MP4; codecs=avc1 ", 206, 6_000_000_000),
    response(captions, "text/vtt", 200, 433),
    response(cdn + "song.mp3", "audio/mpeg", 206),
    response(cdn + "clip", "video/webm", 206),
    response(cdn + "huge.pdf", "application/pdf", 200, 2 ** 53),
    response(cdn + "indexed.epub", "application/epub+zip", 304, 45)
  ], [anchor(movie), video], [
    timing(movie, "video/mp4", 206, 1024), timing(captions, "text/vtt", 200, 430),
    timing(cdn + "archive.zip", "", 0, 0)
  ]);
  assert.deepEqual(rows[0], {
    url: movie, kind: "video", playing: true, width: 1280, height: 720, bytes: 6_000_000_000
  });
  assert.deepEqual(rows[1], { url: captions, kind: "subtitle", language: "zh-CN", bytes: 433 });
  assert.deepEqual(rows.slice(2), [
    { url: cdn + "archive.zip", kind: "file", bytes: 6789 },
    { url: cdn + "song.mp3", kind: "audio" },
    { url: cdn + "huge.pdf", kind: "file" },
    { url: cdn + "indexed.epub", kind: "file" }
  ]);
});

test("direct audio, video, subtitle and document MIME types identify extensionless resources", () => {
  const types = ["video/mp4", "audio/mpeg", "text/vtt", "application/x-subrip", "application/pdf",
    "application/zip", "application/x-7z-compressed", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"];
  const records = types.map((mime, i) => response(cdn + "download?id=" + i, mime, 200, 99));
  const rows = scan(records);
  assert.deepEqual(rows.map(row => row.kind),
    ["video", "audio", "subtitle", "subtitle", "file", "file", "file", "file"]);
  assert.deepEqual(scan(records, [], [], false), records.map(r => r.url));
});

test("a named plain-text subtitle remains downloadable while plain-text errors are discarded", () => {
  const url = cdn + "download?filename=movie.srt";
  const error = cdn + "setup.exe";
  assert.deepEqual(scan([response(url, "text/plain; charset=utf-8"), response(error, "text/plain")],
    [anchor(error)]), [{ url, kind: "subtitle", filename: "movie.srt" }]);
});

test("matching complete Timing data fills missing headers but does not supply a stale or partial size", () => {
  const url = cdn + "report.pdf";
  const report = timing(url, "application/pdf", 200, 12345);
  assert.deepEqual(scan([response(url, "application/pdf")], [], [report]),
    [{ url, kind: "file", bytes: 12345 }]);
  assert.deepEqual(scan([response(url, "application/pdf", 206)], [], [report]), [{ url, kind: "file" }]);
  assert.deepEqual(scan([response(url, "application/pdf")], [], [timing(url, "text/html", 200, 33)]),
    [{ url, kind: "file" }]);
  assert.deepEqual(scan([response(url, "")], [anchor(url)], [timing(url, "text/html")]), []);
  assert.deepEqual(scan([response(url, "application/pdf", 200, 33), response(url, "application/pdf")]),
    [{ url, kind: "file" }]);
});

test("conflicting response types cannot disguise playback as an installer or a document as a movie", () => {
  const misleading = [
    response(cdn + "installer.exe", "video/mp4"), response(cdn + "manual.mp4", "application/pdf"),
    response(cdn + "setup.msi", "text/vtt"), response(cdn + "sound.mp3", "application/zip")
  ];
  const download = node("A", { href: cdn + "download?id=1", hasAttribute: name => name === "download" });
  const rows = scan([...misleading, response(download.href, "audio/mpeg")],
    [download, ...misleading.map(r => anchor(r.url))]);
  assert.deepEqual(rows, [{ url: download.href, kind: "audio" }]);
});

test("only literal .m3u8 paths are HLS candidates and a playlist has no movie size", () => {
  const playlist = cdn + "master.M3U8?quality=hd";
  const mime = "Application/Vnd.Apple.MpegURL; charset=UTF-8";
  const rejected = [cdn + "play", cdn + "play.mp4", cdn + "play?file=index.m3u8", cdn + "index%2Em3u8"];
  const rows = scan([
    response(playlist, mime, 200, 325), ...rejected.map(url => response(url, mime, 200, 500)),
    response(cdn + "list", "audio/x-mpegurl"), response(cdn + "list2", "application/x-mpegURL")
  ], rejected.map(src => node("VIDEO", { src })), [timing(playlist, mime, 200, 200)]);
  assert.deepEqual(rows, [{ url: playlist, kind: "video" }]);
  assert.deepEqual(scan([], [anchor(rejected[2]), anchor(rejected[3])]), []);
  assert.deepEqual(scan([], [node("VIDEO", { src: rejected[0] })], [timing(rejected[0], mime)]), []);
});

test("first cross-origin failures veto named files, including installers, documents and file selectors", () => {
  for (const name of ["title.docx", "sheet.xlsx", "image.img", "app.msixbundle", "note.dfxp",
    "app.%78apk", "get?file=manual.pdf", "get?FILENAME=files.zip", "get?download=sample.iso"]) {
    const url = cdn + name;
    const observed = (statusCode, value) => signal({
      tabId: 1, frameId: 0, documentId: "active", initiator: "https://example.org", method: "GET",
      url, statusCode, responseHeaders: [{ name: "Content-Type", value }]
    });
    const opaque = timing(url, "", 0, 0);
    const good = observed(200, "application/octet-stream");
    for (const bad of [observed(404, ""), observed(200, "text/html"), observed(200, "application/json")]) {
      assert.ok(bad, name);
      assert.deepEqual(scan([bad], [anchor(url)], [opaque]), [], name);
      assert.deepEqual(scan([bad, good], [anchor(url)], [opaque]).map(row => row.url), [url], name);
    }
  }
});

test("segment words in ordinary file names do not hide documents or archives", () => {
  const ordinary = ["project-init.zip", "init-scripts.zip", "manual_part1.pdf", "part1.rar",
    "work-part01.rar", "lecture-part1.epub", "updates/chunks/archive.zip", "docs%2Dsegment1.xlsx",
    "get?file=chapter-part01.pdf"].map(name => cdn + name);
  const blocked = ["part1.mp4", "init.webm", "music/chunks/song.mp3", "movie.part01.mp4",
    "fragment-07.m4s", "chunks/1", "private/part1.rar", "drm/manual_part1.pdf", "project-init.zip.exe",
    "qmsoft/part1.exe", "segment99", "get?filename=part1.mp4", "archive.part"].map(name => cdn + name);
  const anchors = [...ordinary, ...blocked].map(anchor);
  assert.deepEqual(scan([], anchors).map(row => row.url), ordinary);
  assert.deepEqual(scan(blocked.map(url => response(url, "video/mp4"))), []);
  assert.deepEqual(scan(ordinary.map(url => response(url, "text/html")), anchors), []);
});

test("the picker ignores launchers and deceptive names but keeps archive volumes", () => {
  const blocked = ["qmsoft/loader/install.exe", "qmsoft.exe", "qqpcdownload_softid_123.exe",
    "invoice.pdf.exe", "setup.zip%20(1).exe", "archive%E2%80%AEpdf.exe", "get?file=book.pdf.exe",
    "video/part003.mp4", "clip.part", "download.7z.000", "app.zip.01", "part007.aac"];
  const allowed = ["app.part01.rar", "docs.7z.001", "docs.ZIP.002", "setup.v2.exe", "readme.tar.gz"];
  const launchers = blocked.slice(0, 7).map(name => "thunder://" + Buffer.from("AA" + cdn + name + "ZZ").toString("base64"));
  const names = [...blocked, ...allowed].map(name => cdn + name);
  const nodes = [...names, ...launchers].map(anchor);
  assert.deepEqual(scan([], nodes).map(row => row.url), allowed.map(name => cdn + name));
  assert.deepEqual(scan(blocked.slice(0, 7).map(n => response(cdn + n, "application/x-msdownload"))), []);
});

test("failed and non-file responses veto matching DOM and Timing entries until a successful retry", () => {
  const url = cdn + "archive.zip";
  const ok = response(url, "application/zip", 200, 2345);
  const links = [anchor(url + "#download")];
  for (const bad of [
    ...[0, 204, 302, 401, 403, 404, 500].map(status => response(url, "", status)),
    ...["text/html; charset=utf-8", "application/problem+json", "text/xml", "application/json",
      "application/xhtml+xml", "application/javascript", "text/plain", "text/css", "image/png",
      "font/woff2", "video/mp2t", "application/dash+xml"].map(mime => response(url, mime))
  ]) {
    assert.deepEqual(scan([ok, bad], links, [timing(url, "application/zip")]), [], JSON.stringify(bad));
    assert.deepEqual(scan([bad, ok], links, [timing(url, "text/html", 403)]),
      [{ url, kind: "file", bytes: 2345 }]);
  }
});

test("network observations cannot expose hidden, encrypted, or blob-backed playback", () => {
  const source = cdn + "film.mp4";
  const sub = cdn + "film.vtt";
  for (const fields of [{ mediaKeys: {} }, { webkitKeys: {} }, { currentSrc: "blob:player" }, { srcObject: {} }]) {
    const player = node("VIDEO", { src: source, ...fields, querySelectorAll: () => [node("TRACK", { src: sub })] });
    const rows = scan([response(source), response(sub), response(cdn + "master.m3u8"),
      response(cdn + "clip", "video/mp4"), response(cdn + "book.pdf")], [anchor(source), player]);
    assert.deepEqual(rows, [{ url: cdn + "book.pdf", kind: "file" }]);
  }
  assert.deepEqual(scan([response(source)], [node("VIDEO", { src: source, hidden: true })]), []);
});

test("observations reject local, private, nested, signed, tracker, key and media fragment URLs", () => {
  const disallowed = [
    "/relative.mp4", "//cdn.example.org/relative.mp4", "blob:https://example.org/token",
    "file:///C:/setup.exe", "https://user:pass@cdn.example.org/file.mp4", "http://127.1/a.mp4",
    "http://[::1]/movie.mp4", "http://192.168.2.3/a.mp4", "https://router.lan/setup.exe",
    "https://private.internal/file.mp4", "https://files.private/file.mp4", "https://ads.example.org/video.mp4",
    ...["private/movie.mp4", "users/me/song.mp3", "auth/secret/a.mp4", "%74oken/abc/demo.mp4",
      "demo.mp4?sig=s", "demo.mp4?user_id=1", "demo.mp4?%74oken=s", "demo.mp4?access_token=s",
      "demo.mp4?X-Amz-Signature=s", "demo.mp4?id=a%40example.org", "demo.mp4?id=1%3Btoken%3Ds",
      "demo.mp4?id=token%253Dsecret", "demo.mp4?id=https%3A%2F%2Fexample.org",
      "demo.mp4?redirect=x", "demo.mp4?range=1-9", "analytics/demo.mp4", "keys/one.key",
      "session/abc/music.mp3", "sessionid/secret/demo.mp4", "access_token/abc/film.mp4", "license/a.mp4",
      "widevine/main.mp4", "media.mpd", "stream.m4s", "stream.cbcs", "captions.vtt.map",
      "video.ts", "frag-01.mp4", "chunk_1.mp4", "init.webm", "hls/1080p/0001.mp4",
      "download?filename=segment0001.mp4", "download?file=clip.m4s", "play?format=hls",
      "dash/1080p/0001", "play?type=mpd"].map(path => cdn + path)
  ];
  assert.deepEqual(scan(disallowed.map(url => response(url, "video/mp4"))), []);
});

test("response input stays bounded, ignores unrelated fields and leaves explicit parsing independent", () => {
  const url = cdn + "report.pdf";
  const latest = { ...response(url, "application/pdf", 200, 543), cookie: "private", name: "junk.exe" };
  const entries = [response(cdn + "old.mp4"), ...Array(99).fill(null), latest];
  assert.deepEqual(scan(entries), [{ url, kind: "file", bytes: 543 }]);
  assert.deepEqual(scan(undefined), []);
  assert.deepEqual(visibleMedia(true, url, [response(url, "", 403)]), { url, kind: "file" });
});
