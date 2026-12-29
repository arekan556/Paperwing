import { test } from "node:test";
import assert from "node:assert/strict";
import { runInNewContext } from "node:vm";
import { visibleMedia, inspectLink } from "../extension/common.js";
import { signal } from "../extension/observer.js";

const cdn = "https://files.example.org/";
const base = "https://site.example.org/books/";
const element = (tagName, attrs, children = []) => ({
  tagName, getClientRects: () => [{}], hasAttribute: () => false,
  querySelectorAll: () => children, ...attrs
});
const anchor = href => element("A", { href });
const response = (url, mime, bytes = 512) => ({ url, mime, status: 200, bytes });

// The same serialized function runs in the page's isolated world. There is no
// network, cookie store, clipboard, DOM text dump or extension API here.
function scan(nodes, view = {}, hints = [], resources = []) {
  const document = { baseURI: base, querySelectorAll: () => nodes };
  Object.defineProperty(document, "cookie", { get() { throw Error("cookie access"); } });
  const result = runInNewContext("(" + visibleMedia + ")(view, null, hints)", {
    view, hints, URL, TextEncoder, TextDecoder, atob, document,
    getComputedStyle: () => ({ visibility: "visible" }),
    performance: { getEntriesByType: () => resources }
  });
  return structuredClone(result);
}

test("a filter runs across all 150 links before paging and keeps selected rows from different pages", () => {
  const nodes = Array.from({ length: 150 }, (_, i) => anchor(cdn + (i === 120 ? "镜像.iso" : i + ".zip")));
  const iso = cdn + "%E9%95%9C%E5%83%8F.iso";
  const selected = [cdn + "2.zip", iso, cdn + "missing.zip"];
  const first = scan(nodes);
  assert.equal(first.total, 150);
  assert.equal(first.rows.length, 20);
  assert.equal(first.pages, 8);
  assert.equal(first.limited, false);
  assert.equal(scan(nodes, { page: 6 }).rows[0].url, iso);
  const filtered = scan(nodes, { query: "镜像 iSO", kind: "file", page: 6, selected });
  assert.equal(filtered.found, 1);
  assert.equal(filtered.page, 0);
  assert.deepEqual(filtered.rows.map(r => r.url), [iso]);
  assert.deepEqual(filtered.kept, [0, 1]);
  nodes[120].hidden = true;
  assert.deepEqual(scan(nodes, { selected }).kept, [0]);
});

test("size filtering uses only verified complete sizes and supports unknown sizes", () => {
  const links = ["a.mp4", "b.mp4", "c.mp4", "d.m3u8"].map(name => cdn + name);
  const hints = [response(links[0], "video/mp4", 1024 ** 2), response(links[1], "video/mp4", 30),
    response(links[3], "application/vnd.apple.mpegurl", 5_000_000)];
  const files = view => scan(links.map(anchor), view, hints).rows.map(row => row.url);
  assert.deepEqual(files({ size: "1" }), [links[0]]);
  assert.deepEqual(files({ size: "known" }), links.slice(0, 2));
  assert.deepEqual(files({ size: "unknown" }), links.slice(2));
  assert.deepEqual(files({ size: "known", kind: "file" }), []);
});

test("playing source wins its group, explicit alternatives and quality variants remain selectable", () => {
  const current = cdn + "film-1080p.mp4";
  const other = cdn + "film-720p.mp4";
  const manifest = cdn + "stream/master.mpd";
  const captions = cdn + "film.vtt";
  const nodes = [anchor(cdn + "intro.mp4"), anchor(other), anchor(current + "#t=3"),
    element("VIDEO", { currentSrc: current, videoWidth: 1920, videoHeight: 1080, paused: false }, [
      element("SOURCE", { src: manifest }), element("SOURCE", { src: current }),
      element("TRACK", { src: captions, kind: "captions", srclang: "zh" })
    ]), anchor(manifest)];
  const result = scan(nodes);
  assert.equal(result.total, 3);
  assert.equal(result.rows[0].url, current);
  assert.equal(result.rows[0].playing, true);
  assert.deepEqual(new Set(result.rows[0].alternates.map(r => r.url)), new Set([other, manifest]));
  assert.equal(scan(nodes, { query: "720p" }).rows[0].url, other);
  assert.equal(scan(nodes, { query: "DASH" }).rows[0].url, manifest);
  assert.deepEqual(scan(nodes, { kind: "subtitle" }).rows.map(r => r.url), [captions]);
  assert.deepEqual(scan(nodes, { selected: [current, other, manifest, captions] }).kept, [0, 1, 2, 3]);
});

test("identity selectors, directories, tracks, unrelated numbered clips and origins do not coalesce", () => {
  const paths = ["play.mp4?id=1&quality=720", "play.mp4?quality=1080&id=1", "play.mp4?id=2&quality=720",
    "x/play.mp4?id=1&quality=720", "trailer-01.mp4", "trailer-02.mp4", "play.mp3", "play.vtt"];
  const nodes = [...paths.map(path => anchor(cdn + path)), anchor(base + paths[0])];
  assert.equal(scan(nodes).total, 8);
  assert.equal(scan(nodes, { excluded: ["files.example.org"] }).total, 1);
  assert.equal(scan(nodes, { query: "1080p" }).rows[0].url, cdn + paths[1]);
});

test("only literal public manifest URLs reach the picker and manifest bytes never claim the movie size", () => {
  const dash = cdn + "flow.MPD";
  const hls = cdn + "intro.m3u8";
  const blocked = ["drm/a.mpd", "keys/a.mpd", "init.m4s", "play?filename=a.mpd", "play?type=mpd",
    "x%2Empd", "x.mpd?sig=secret", "x.mpd?token=x", "widevine/x.mpd", "x.mpd?unknown=x",
    "stream-001.m4s", "dash/1080p/00001.mp4", "stream.ts", "stream.key"].map(path => cdn + path);
  const nodes = [dash, hls, ...blocked].map(anchor);
  const result = scan(nodes, {}, [response(dash, "Application/Dash+XML; charset=utf-8"),
    response(hls, "application/vnd.apple.mpegurl")]);
  assert.deepEqual(result.rows, [{ url: dash, kind: "video" }, { url: hls, kind: "video" }]);
  assert.equal(inspectLink(dash)?.kind, "video");
  for (const mime of ["text/html", "video/mp4", "application/json", "audio/mp4"]) {
    assert.deepEqual(scan([anchor(dash)], {}, [response(dash, mime)]).rows, []);
  }
  assert.deepEqual(scan([], {}, [response(cdn + "stream", "application/dash+xml")]).rows, []);
  for (const restricted of [{ mediaKeys: {} }, { webkitKeys: {} }, { srcObject: {} }, { currentSrc: "blob:blob" }]) {
    const player = element("VIDEO", { src: dash, ...restricted });
    assert.deepEqual(scan([anchor(dash), player], {}, [response(dash, "application/dash+xml")]).rows, []);
  }
});

test("observer retains only public DASH metadata for a literal manifest", () => {
  const url = cdn + "film.mpd";
  const event = { tabId: 1, documentId: "page", frameId: 0, method: "GET", initiator: base, url,
    statusCode: 200, responseHeaders: [{ name: "Content-Type", value: "application/dash+xml" },
      { name: "Set-Cookie", value: "secret" }] };
  assert.deepEqual(signal(event), { url, mime: "application/dash+xml", status: 200 });
  for (const suffix of ["?access_token=x", "?redirect=foo", "?key=abc", "?password=abc"]) {
    assert.equal(signal({ ...event, url: url + suffix }), undefined);
  }
});

test("split archives pair only real volumes, point out the first gap and never propose an invented URL", () => {
  const names = ["set.part03.rar", "set.part01.rar", "kit.7z.001", "kit.7z.003", "kit.zip.002", "kit.zip.001",
    "x/kit.7z.002", "movie.part01.mp4", "kit.7z.000", "kit.7z.001#duplicate"];
  const result = scan(names.map(name => anchor(cdn + name)));
  assert.equal(result.total, 4);
  const [rar, seven, zip] = result.rows;
  assert.deepEqual([rar.url, ...rar.volumes], [cdn + names[1], cdn + names[0]]);
  assert.equal(rar.missing, "02");
  assert.deepEqual([seven.url, ...seven.volumes], [cdn + names[2], cdn + names[3]]);
  assert.equal(seven.missing, "002");
  assert.deepEqual([zip.url, ...zip.volumes], [cdn + names[5], cdn + names[4]]);
  assert.equal(zip.missing, undefined);
  assert.doesNotMatch(JSON.stringify(result.rows.slice(0, 3)), /kit\.7z\.002/);
  assert.deepEqual(scan(names.map(name => anchor(cdn + name)), { selected: [cdn + "kit.7z.002", seven.url] }).kept, [1]);
});

test("page budgets never hide late search hits and the DOM limit is reported", () => {
  const large = Array.from({ length: 140 }, (_, i) => anchor(cdn + "x".repeat(7800) + "-" + i + ".zip"));
  large.push(anchor(cdn + "late.iso"));
  const first = scan(large);
  assert.equal(first.total, 141);
  assert(Buffer.byteLength(JSON.stringify(first)) <= 128 * 1024);
  assert.deepEqual(scan(large, { query: "late.iso" }).rows, [{ url: cdn + "late.iso", kind: "file" }]);
  const crowded = Array.from({ length: 3001 }, (_, i) => anchor(cdn + i + ".zip"));
  assert.equal(scan(crowded).limited, true);
  assert.equal(scan(crowded, { query: "3000.zip" }).found, 0);
});

test("manifest families prefer the master within the same title and keep unrelated folders distinct", () => {
  const urls = ["concert/720p/index.m3u8", "concert/1080p/playlist.m3u8", "concert/master.m3u8",
    "concert/manifest.mpd", "other/manifest.mpd", "concert/trailer.m3u8"].map(name => cdn + name);
  const page = scan(urls.map(anchor));
  assert.equal(page.total, 3);
  assert.equal(page.rows[0].url, urls[2]);
  assert.equal(page.rows[0].alternates.length, 3);
  assert.equal(scan(urls.map(anchor), { query: "720p" }).rows[0].url, urls[0]);
  assert.equal(scan(urls.map(anchor), { query: "DASH concert" }).rows[0].url, urls[3]);
});

test("a huge video group stays accessible across budget-aware pages and can still be searched", () => {
  const nodes = Array.from({ length: 22 }, (_, i) => anchor(cdn + "x".repeat(7400) + ".mp4?quality=" + i));
  const first = scan(nodes);
  assert.equal(first.total, 22);
  assert.equal(first.found, 22);
  assert.equal(first.pages, 2);
  const last = scan(nodes, { page: 1 });
  assert.equal(first.rows.length + last.rows.length, 22);
  assert.equal(last.rows.at(-1).url, nodes[21].href);
});

test("a public protocol click target remains bound to the latest snapshot outside the visible result page", () => {
  const files = Array.from({ length: 22 }, (_, i) => anchor(cdn + i + ".zip"));
  const bt = "magnet:?xt=urn:btih:" + "ab".repeat(20) + "&dn=archive.iso";
  const archive = cdn + "kit.7z";
  const wrapped = "thunder://" + Buffer.from("AA" + archive + "ZZ").toString("base64");
  const nodes = [...files, anchor(bt), anchor(wrapped)];
  const query = { automatic: true, kind: "video", query: "film" };
  const page = scan(nodes, query);
  assert.equal(page.rows.length, 0);
  assert.deepEqual(page.anchors, [{ url: bt }, { url: archive, thunder: true }]);
  assert.equal(scan(nodes).anchors, undefined);
  assert.deepEqual(scan(nodes.slice(0, -2), query).anchors, []);
  assert.deepEqual(scan(nodes, { ...query, excluded: ["files.example.org"] }).anchors, [{ url: bt }]);
});

test("repeated attributes do not displace a distinct late item inside the element budget", () => {
  const nodes = Array.from({ length: 1800 }, () => element("A", {
    getAttribute: key => ["href", "data-url"].includes(key) ? cdn + "duplicate.zip" : null
  }));
  nodes.push(anchor(cdn + "late.iso"));
  const result = scan(nodes);
  assert.deepEqual(result.rows.map(row => row.url), [cdn + "duplicate.zip", cdn + "late.iso"]);
  assert.equal(result.limited, false);
});

test("scan limits identify which sources were incomplete instead of reporting an unrelated DOM cap", () => {
  const manyHints = Array.from({ length: 101 }, (_, i) => response(cdn + i + ".zip", ""));
  const network = scan([], {}, manyHints);
  assert.equal(network.limited, true);
  assert.match(network.limitNote, /100.*响应/);
  const manyPlayers = Array.from({ length: 201 }, (_, i) => element("VIDEO", { currentSrc: cdn + i + ".mp4" }));
  const capped = scan(manyPlayers);
  assert.equal(capped.limited, true);
  assert.match(capped.limitNote, /200.*播放器/);
});

test("DASH selectors require a literal MPD filename, with key systems filtered before the observer cache", () => {
  const literal = cdn + "film.mpd?format=dash";
  assert.deepEqual(scan([anchor(literal), anchor(cdn + "film?format=dash")]).rows,
    [{ url: literal, kind: "video" }]);
  for (const name of ["widevine/main.mpd", "fairplay/list.m3u8", "encrypted.mpd", "cenc/master.mpd"]) {
    assert.equal(signal({ tabId: 2, frameId: 0, documentId: "doc", initiator: base, method: "GET", statusCode: 200,
      url: cdn + name, responseHeaders: [{ name: "Content-Type", value: "application/dash+xml" }] }), undefined);
  }
});

test("selecting filtered groups cannot pull in non-matching volumes or hidden video alternatives", () => {
  const names = ["kit.7z.001", "kit.7z.002", "film-720p.mp4", "film-1080p.mp4"];
  const nodes = names.map(name => anchor(cdn + name));
  const hints = [response(cdn + names[0], "", 2 * 1024 ** 2), response(cdn + names[2], "video/mp4", 3 * 1024 ** 2)];
  const filtered = scan(nodes, { size: "1" }, hints);
  assert.equal(filtered.rows[0].volumes, undefined);
  assert.equal(filtered.rows[1].alternates, undefined);
  const picked = scan(nodes, { query: "002", selected: [cdn + names[0]] });
  assert.equal(picked.rows[0].url, cdn + names[1]);
  assert.deepEqual(picked.kept, [0]);
});
