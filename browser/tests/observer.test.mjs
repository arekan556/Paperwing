import assert from "node:assert/strict";
import { test } from "node:test";
import { runInNewContext } from "node:vm";
import { readFile } from "node:fs/promises";
import { HOST, visibleMedia } from "../extension/common.js";
import { parseRules } from "../extension/capture.js";
import { hasOverlay, observePages, signal, toggleOverlay } from "../extension/observer.js";

const pages = ["https://*/*", "http://*/*"];
const access = { permissions: ["webRequest"], origins: pages };
const scriptId = "peregrine-resources";
const site = "https://www.example.org/list";
const cdn = "https://cdn.example.org/";
const file = cdn + "archive.zip";
const magnet = "magnet:?xt=urn:btih:" + "ab".repeat(20) + "&dn=archive.iso&xl=12345";
const ed2k = "ed2k://|file|archive.iso|12345|" + "cd".repeat(16) + "|/";
const tab = { id: 7, url: site, incognito: false, active: true };
const sender = { id: "extension", tab, url: site, frameId: 0, documentId: "doc-a" };
const popup = { id: sender.id, url: "chrome-extension://extension/popup.html" };
const scan = { op: "pf-overlay-scan" };
const popupRows = { op: "pf-popup-rows", tabId: tab.id };
const send = (links, intercepted) => ({ op: "pf-overlay-send", links, intercepted });
const inactive = { ok: false };
const anchor = href => ({ tagName: "A", href, getClientRects: () => [{}], hasAttribute: () => false });

function response(url = file, fields = {}, headers = {}) {
  return {
    tabId: tab.id, frameId: 0, documentId: sender.documentId, documentLifecycle: "active",
    initiator: new URL(site).origin, method: "GET", type: "xmlhttprequest", url, statusCode: 200,
    responseHeaders: Object.entries(headers).map(([name, value]) => ({ name, value })), ...fields
  };
}

function event() {
  const listeners = new Map();
  return {
    listeners,
    addListener(fn, ...args) { listeners.set(fn, args); },
    removeListener(fn) { listeners.delete(fn); },
    hasListener: fn => listeners.has(fn),
    emit: (...args) => Promise.all([...listeners.keys()].map(fn => fn(...args)))
  };
}

// The browser keeps permissions and registered scripts across worker restarts.
// Listeners and response hints belong to a single worker. No real timers run.
function browser(t, enabled = true) {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: 100000 });
  const granted = new Set(enabled ? ["webRequest", ...pages] : []);
  const keys = permission => [...(permission.permissions || []), ...(permission.origins || [])];
  const scripts = new Map();
  const b = {
    tabs: [{ ...tab }], documentId: sender.documentId, nodes: [], local: {}, grant: true,
    granted, scripts, requests: [], removals: [], registered: [], injected: [], scans: [],
    messages: [], badges: [], native: [], writes: [], queries: [], inaccessible: new Set(),
    tick: ms => t.mock.timers.tick(ms)
  };

  // Serialize the injected function into an isolated world with a small DOM.
  // An injection targeting a document that has navigated away fails in Chromium.
  async function executeScript({ target, files, func, args = [] }) {
    if (files) b.injected.push({ target, files });
    else b.scans.push({ target, func, args });
    const page = b.tabs.find(item => item.id === target.tabId);
    if (!page || b.inaccessible.has(target.tabId) ||
        (target.documentIds && !target.documentIds.includes(b.documentId))) {
      throw new Error("Document no longer available");
    }
    const frame = { frameId: 0, documentId: b.documentId };
    if (files) return [frame];
    const document = { baseURI: page.url, querySelectorAll: () => b.nodes };
    const result = runInNewContext("(" + func + ")(...args)", {
      args: structuredClone(args), URL, atob, TextDecoder, TextEncoder, document,
      location: new URL(page.url), getComputedStyle: () => ({ visibility: "visible" })
    });
    return [{ ...frame, result: structuredClone(result) }];
  }

  function start(webRequest = { onCompleted: event() }) {
    const api = b.api = {
      runtime: {
        id: sender.id, getURL: path => "chrome-extension://extension/" + path,
        onInstalled: event(), onStartup: event(), onMessage: event(),
        sendMessage: message => b.request(message, popup),
        async sendNativeMessage(host, message) {
          b.native.push({ host, message });
          return { ok: true };
        }
      },
      permissions: {
        onAdded: event(), onRemoved: event(),
        contains: async permission => keys(permission).every(key => granted.has(key)),
        async request(permission) {
          b.requests.push(permission);
          if (!b.grant) return false;
          for (const key of keys(permission)) granted.add(key);
          await this.onAdded.emit(permission);
          return true;
        },
        async remove(permission) {
          b.removals.push(permission);
          for (const key of keys(permission)) granted.delete(key);
          await this.onRemoved.emit(permission);
          return true;
        }
      },
      scripting: {
        getRegisteredContentScripts: async ({ ids }) => ids.map(id => scripts.get(id)).filter(Boolean),
        async registerContentScripts(entries) {
          b.registered.push(...entries);
          for (const entry of entries) {
            if (scripts.has(entry.id)) throw new Error("Duplicate registration");
            scripts.set(entry.id, entry);
          }
        },
        async unregisterContentScripts({ ids }) { for (const id of ids) scripts.delete(id); },
        executeScript
      },
      tabs: {
        onUpdated: event(), onRemoved: event(),
        async query(query) {
          b.queries.push(query);
          return structuredClone(b.tabs.filter(item => !query.active || item.active));
        },
        async sendMessage(tabId, message, options) { b.messages.push({ tabId, message, options }); }
      },
      action: {
        async setBadgeText(data) { b.badges.push(data); },
        async setBadgeBackgroundColor() {}
      },
      webRequest,
      storage: {
        onChanged: event(),
        local: { get: async () => structuredClone(b.local), set: async item => b.writes.push(item) },
        session: { set: async item => b.writes.push(item) }
      }
    };
    b.request = (message = scan, source = sender) => new Promise((resolve, reject) => {
      const [receive] = api.runtime.onMessage.listeners.keys();
      if (receive(message, source, resolve) !== true) reject(new Error("Message was not handled"));
    });
    b.completed = (...args) => api.webRequest.onCompleted.emit(response(...args));
    return observePages(api);
  }
  return Object.assign(b, { start });
}

test("optional access is requested during the gesture and a refusal keeps observation off", async t => {
  const b = browser(t, false);
  const ready = b.start();
  const { api } = b;
  assert.equal(api.runtime.onMessage.listeners.size, 1);
  assert.equal(api.webRequest.onCompleted.listeners.size, 1);
  await ready;
  assert.equal(await hasOverlay(api), false);
  assert.equal(api.webRequest.onCompleted.listeners.size, 0);
  b.grant = false;
  const result = toggleOverlay(api, true);
  assert.deepEqual(b.requests, [access]);
  assert.equal(await result, false);
  assert.deepEqual(await b.request(), inactive);
  assert.deepEqual(await b.request(popupRows, popup), inactive);
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.equal(b.scans.length + b.injected.length + b.registered.length + b.native.length, 0);
  assert.deepEqual(b.writes, []);
});

test("a restarted worker cleans up stale registrations even without the optional webRequest API", async t => {
  const b = browser(t, false);
  b.scripts.set(scriptId, { id: scriptId });
  b.scripts.set("unrelated", { id: "unrelated" });
  await b.start(null);
  assert.deepEqual([...b.scripts.keys()], ["unrelated"]);
  assert.deepEqual(b.messages.map(call => call.message.op), ["pf-overlay-stop"]);
  assert.deepEqual(await b.request(), inactive);
  b.api.webRequest = { onCompleted: event() };
  assert.equal(await toggleOverlay(b.api, true), true);
  assert.equal(b.api.webRequest.onCompleted.listeners.size, 1);
  await b.completed(file);
  assert.deepEqual((await b.request()).rows, [{ url: file, kind: "file" }]);
});

test("granting access registers one persistent top-frame script and updates existing eligible tabs", async t => {
  const b = browser(t, false);
  await b.start();
  b.tabs.push(
    { id: 8, url: "http://www.example.org/page" }, { id: 9, url: site, discarded: true },
    { id: 10, url: site, incognito: true }, { id: 11, url: "chrome://settings/" },
    { id: 12, url: "http://127.0.0.1/page" }, { id: 13, url: site }, { url: site }
  );
  b.inaccessible.add(13);
  assert.equal(await toggleOverlay(b.api, true), true);
  assert.deepEqual(b.registered, [{
    id: scriptId, matches: pages, js: ["overlay.js"], allFrames: false, persistAcrossSessions: true,
    runAt: "document_idle", world: "ISOLATED"
  }]);
  assert.deepEqual(new Set(b.injected.map(call => call.target.tabId)), new Set([7, 8, 13]));
  for (const { target, files } of b.injected) {
    assert.deepEqual(target, { tabId: target.tabId });
    assert.deepEqual(files, ["overlay.js"]);
  }
  assert.deepEqual([...b.api.webRequest.onCompleted.listeners.values()], [
    [{ urls: pages, types: ["xmlhttprequest", "media", "other"] }, ["responseHeaders"]]
  ]);
  assert.equal((await b.request()).ok, true);
  assert.equal(b.granted.has("downloads"), false);
});

test("a cold worker reuses registration, handles early messages and forgets previous URLs", async t => {
  const b = browser(t);
  await b.start();
  await b.completed();
  assert.equal((await b.request()).rows[0].url, file);
  b.tick(500);
  b.injected.length = 0;
  const ready = b.start();
  const early = b.request();
  await ready;
  assert.deepEqual(await early, { ok: true, rows: [], intercept: false });
  assert.equal(b.registered.length, 1);
  assert.equal(b.injected.length, 0);
  await b.api.runtime.onStartup.emit();
  assert.deepEqual(b.injected, [{ target: { tabId: tab.id }, files: ["overlay.js"] }]);
  assert.equal(b.registered.length, 1);
  assert.deepEqual(b.writes, []);
});

test("revocation clears badges, listeners, pending refreshes and cached links without touching downloads", async t => {
  const b = browser(t);
  b.granted.add("downloads");
  await b.start();
  await b.completed();
  assert.equal((await b.request()).rows.length, 1);
  assert.deepEqual(b.badges.at(-1), { tabId: tab.id, text: "1" });
  assert.equal(await toggleOverlay(b.api, false), true);
  assert.deepEqual(b.removals, [access]);
  assert.deepEqual([...b.granted], ["downloads"]);
  assert.equal(b.api.webRequest.onCompleted.listeners.size, 0);
  assert.equal(b.scripts.size, 0);
  assert.deepEqual(b.badges.at(-1), { tabId: tab.id, text: "" });
  b.tick(1000);
  assert.deepEqual(b.messages.map(m => m.message.op), ["pf-overlay-stop"]);
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.equal(await toggleOverlay(b.api, true), true);
  assert.deepEqual((await b.request()).rows, []);
  await b.api.permissions.remove({ origins: [pages[0]] });
  assert.equal(await hasOverlay(b.api), false);
  assert.equal(b.scripts.size, 0);
  assert.deepEqual(await b.request(), inactive);
  assert.deepEqual(b.native, []);
  assert.deepEqual(b.writes, []);
});

test("response hints keep only public metadata and a reliable full length, never partial bytes", () => {
  const url = cdn + "download?id=123&quality=hd";
  const headers = { "Content-TYPE": " Video/MP4; codecs=avc1 ", "Content-Length": "1234",
    "Set-Cookie": "sid=hidden", "Content-Disposition": "attachment; filename=personal.mp4" };
  const info = response(url, { requestId: "private", ip: "10.0.0.1" }, headers);
  assert.deepEqual(signal(info), { url, status: 200, mime: "video/mp4", bytes: 1234 });
  const partial = range => signal(response(file, { statusCode: 206 },
    { "content-length": "30", "Content-Range": range }));
  assert.deepEqual(partial("bytes 30-59/6000000000"), { url: file, status: 206, mime: "", bytes: 6_000_000_000 });
  for (const range of ["", "bytes 0-29/*", "bytes 20-10/50", "bytes 10-20/20", "bytes 0-29/9007199254740992"]) {
    assert.equal(partial(range).bytes, undefined, range);
  }
  for (const [statusCode, length, encoding] of [
    [200, "1234", "gzip"], [200, "0"], [200, "12px"], [200, "-10"], [200, "9007199254740992"],
    [304, "100"], [403, "100"]
  ]) {
    const hint = signal(response(file, { statusCode }, { "content-length": length, "content-encoding": encoding }));
    assert.equal(hint.bytes, undefined);
  }
});

test("non-public requests, private paths, nested selectors and media fragments never become hints", () => {
  for (const fields of [
    { tabId: -1 }, { frameId: 2 }, { documentId: undefined }, { documentLifecycle: "prerender" },
    { incognito: true }, { method: "HEAD" }, { method: "POST" }, { initiator: "null" },
    { initiator: "chrome-extension://extension" }, { initiator: "http://192.168.1.1" }
  ]) assert.equal(signal(response(file, fields)), undefined, JSON.stringify(fields));
  for (const url of [
    "file:///C:/private.zip", "http://127.1/file.mp4", "http://user:password@cdn.example.org/file.mp4",
    cdn + "a".repeat(4096) + ".zip",
    ...["private/one.zip", "%74oken/abc/app.zip", "sessionid/secret/movie.mp4", "license/movie.mp4",
      "keys/abc.key", "license/master.mpd", "part.ts", "stream.m4s", "song.mp3?token=hidden",
      "song.mp3?X-Amz-Signature=hidden", "song.mp3?id=abc%40example.org", "song.mp3?redirect=hidden",
      "song.mp3?id=https%3A%2F%2Fexample.org", "song.mp3?id=1%3Bsig%3Dx"].map(path => cdn + path)
  ]) assert.equal(signal(response(url, {}, { "Content-Type": "video/mp4" })), undefined, url);
  assert.doesNotMatch(JSON.stringify(signal(response(file + "#hidden")) || {}), /hidden/);
});

test("the real isolated scan receives only same-document hints and coalesces targeted refreshes", async t => {
  const b = browser(t);
  await b.start();
  await b.completed(cdn + "previous.mp4", { documentId: "previous" });
  await b.completed(file, {}, { "Content-Length": "20" });
  await b.completed(file, {}, { "Content-Length": "42", "Set-Cookie": "secret" });
  await b.completed(cdn + "iframe.mp4", { frameId: 1 });
  await b.completed(cdn + "private.mp4", { incognito: true });
  await b.completed(cdn + "secret.mp4?sig=hidden");
  b.tick(499);
  assert.deepEqual(b.messages, []);
  b.tick(1);
  const refresh = { tabId: tab.id, message: { op: "pf-overlay-refresh" }, options: { documentId: sender.documentId } };
  assert.deepEqual(b.messages, [refresh]);
  assert.deepEqual(await b.request(), { ok: true, rows: [{ url: file, kind: "file", bytes: 42 }], intercept: false });
  assert.deepEqual(b.scans.at(-1), {
    target: { tabId: tab.id, documentIds: [sender.documentId] }, func: visibleMedia,
    args: [true, null, [{ url: file, status: 200, mime: "", bytes: 42 }]]
  });
  await b.api.storage.onChanged.emit({ automatic: {} }, "session");
  await b.api.storage.onChanged.emit({ other: {} }, "local");
  assert.deepEqual(b.messages, [refresh]);
  await b.api.storage.onChanged.emit({ rules: {} }, "local");
  assert.deepEqual(b.messages, [refresh, refresh]);
  assert.deepEqual(b.writes, []);
  assert.deepEqual(b.native, []);
});

test("hints and invalidations stay local to the tab even when both tabs show the same URL", async t => {
  const b = browser(t);
  const second = { ...tab, id: 8, active: false };
  b.tabs.push(second);
  await b.start();
  await b.completed(file);
  await b.completed(cdn + "second.zip", { tabId: second.id, documentId: "doc-b" });
  await b.api.tabs.onUpdated.emit(tab.id, { url: site + "?page=2" });
  b.tick(500);
  assert.deepEqual(b.messages, [
    { tabId: second.id, message: { op: "pf-overlay-refresh" }, options: { documentId: "doc-b" } }
  ]);
  assert.deepEqual((await b.request()).rows, []);
  b.documentId = "doc-b";
  const source = { ...sender, tab: second, documentId: b.documentId };
  assert.deepEqual((await b.request(scan, source)).rows, [{ url: cdn + "second.zip", kind: "file" }]);
  assert.deepEqual(await b.request(send([file]), source), inactive);
  assert.deepEqual(b.native, []);
});

test("a failed retry vetoes even an extensionless file until a successful response replaces it", async t => {
  const b = browser(t);
  await b.start();
  const url = cdn + "download?id=87";
  const installer = { "Content-Type": "application/x-msi" };
  await b.completed(url, {}, installer);
  assert.deepEqual((await b.request()).rows, [{ url, kind: "file" }]);
  await b.completed(url, { statusCode: 403 }, { "Content-Type": "text/html" });
  assert.deepEqual((await b.request()).rows, []);
  await b.completed(url, {}, installer);
  assert.deepEqual((await b.request()).rows, [{ url, kind: "file" }]);
  assert.deepEqual(b.badges.map(call => call.text), ["1", "", "1"]);
});

test("the response cache evicts old entries, inactive tabs and expired documents", async t => {
  const b = browser(t);
  await b.start();
  for (let i = 0; i <= 100; i++) await b.completed(cdn + i + ".zip");
  const { rows } = await b.request();
  assert.equal(rows.length, 100);
  assert.equal(rows[0].url, cdn + "1.zip");
  assert.equal(rows.at(-1).url, cdn + "100.zip");
  for (let i = 0; i < 32; i++) await b.completed(file, { tabId: i + 100, documentId: "other-" + i });
  assert.deepEqual((await b.request()).rows, []);
  await b.completed(file);
  b.tick(180001);
  assert.deepEqual((await b.request()).rows, []);
});

test("foreign senders, subframes, incognito tabs and page attempts to call popup operations fail closed", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const [receive] = b.api.runtime.onMessage.listeners.keys();
  assert.equal(receive({ op: "other" }, sender, assert.fail), false);
  assert.equal(receive(null, sender, assert.fail), false);
  for (const fields of [
    { id: "unrelated" }, { frameId: 1 }, { tab: undefined }, { tab: { id: -1 } }, { documentId: "" },
    { tab: { ...tab, incognito: true } }, { url: "chrome://settings/" }, { url: "http://localhost/" },
    { url: site + "?access_token=hidden" }
  ]) {
    assert.deepEqual(await b.request(scan, { ...sender, ...fields }), inactive);
    assert.deepEqual(await b.request(send([file]), { ...sender, ...fields }), inactive);
  }
  assert.deepEqual(await b.request({ op: "pf-overlay-sync" }), inactive);
  assert.deepEqual(await b.request(popupRows), inactive);
  assert.deepEqual(await b.request(send([file]), popup), inactive);
  assert.deepEqual(await b.request({ ...popupRows, tabId: 8 }, popup), inactive);
  b.tabs[0].incognito = true;
  assert.deepEqual(await b.request(popupRows, popup), inactive);
  assert.deepEqual(b.scans, []);
  assert.deepEqual(b.native, []);
});

test("the popup targets the active tab and an unseen navigation cannot transfer hints to its successor", async t => {
  const b = browser(t);
  await b.start();
  await b.completed(file);
  assert.deepEqual((await b.request(popupRows, popup)).rows, [{ url: file, kind: "file" }]);
  assert.deepEqual(b.queries.at(-1), { active: true, currentWindow: true });
  b.documentId = "doc-b";
  b.nodes = [anchor(cdn + "new.zip")];
  const reply = await b.request(popupRows, popup);
  assert.deepEqual(reply.rows, [{ url: cdn + "new.zip", kind: "file" }]);
  for (const call of b.scans.filter(call => call.func === visibleMedia && call.args[2]?.length)) {
    assert.deepEqual(call.target, { tabId: tab.id, documentIds: [sender.documentId] });
  }
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.deepEqual(await b.request(send([cdn + "new.zip"])), inactive);
  assert.deepEqual(b.native, []);
});

test("a successor cannot use another document's resources even before the navigation event arrives", async t => {
  const b = browser(t);
  await b.start();
  await b.completed(file);
  b.documentId = "doc-b";
  const next = { ...sender, documentId: b.documentId };
  assert.deepEqual((await b.request(scan, next)).rows, []);
  assert.deepEqual(b.scans.at(-1).target, { tabId: tab.id, documentIds: ["doc-b"] });
  assert.deepEqual(b.scans.at(-1).args[2], []);
  assert.deepEqual(await b.request(send([file]), next), inactive);
  b.tick(1000);
  assert.deepEqual(b.messages, []);
  assert.deepEqual(b.native, []);
});

test("a response from an unexpected frame or document cannot update a badge or send a link", async t => {
  const b = browser(t);
  await b.start();
  const good = { frameId: 0, documentId: sender.documentId, result: [{ url: file, kind: "file" }] };
  for (const frames of [
    [], [{ ...good, frameId: 1 }], [{ ...good, documentId: undefined }],
    [{ ...good, documentId: "other" }], [{ ...good, result: "malformed" }]
  ]) {
    b.api.scripting.executeScript = async () => frames;
    assert.deepEqual(await b.request(), inactive);
    assert.deepEqual(await b.request(send([file])), inactive);
  }
  assert.deepEqual(b.badges, []);
  assert.deepEqual(b.native, []);
});

test("manual send rescans the exact document and rejects stale or fabricated selections as a unit", async t => {
  const b = browser(t);
  await b.start();
  const other = cdn + "manual.pdf";
  b.nodes = [anchor(file), anchor(other)];
  assert.equal((await b.request()).rows.length, 2);
  b.nodes[1].hidden = true;
  assert.deepEqual(await b.request(send([file, other])), inactive);
  assert.equal(b.scans.length, 2);
  for (const links of [null, file, [], [null], [file, cdn + "forged.zip"], Array(101).fill(file)]) {
    assert.deepEqual(await b.request(send(links)), inactive);
  }
  assert.deepEqual(b.native, []);
  b.nodes[1].hidden = false;
  assert.deepEqual(await b.request(send([other, file])), { ok: true, count: 2 });
  assert.deepEqual(b.native, [{ host: HOST, message: { links: [other, file] } }]);
  assert.deepEqual(b.writes, []);
});

test("magnet and eD2k alternatives share one row but only the selected, still-present link is sent", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(ed2k), anchor(magnet)];
  assert.deepEqual((await b.request()).rows, [
    { url: magnet, pairedEd2k: ed2k, name: "archive.iso", bytes: 12345, kind: "file" }
  ]);
  assert.deepEqual(await b.request(send([ed2k])), { ok: true, count: 1 });
  assert.deepEqual(await b.request(send([magnet])), { ok: true, count: 1 });
  b.nodes[0] = anchor(ed2k.replace("cd".repeat(16), "fe".repeat(16)));
  assert.deepEqual(await b.request(send([ed2k])), inactive);
  assert.deepEqual(b.native.map(call => call.message), [{ links: [ed2k] }, { links: [magnet] }]);
});

test("a paired wrapped click forwards just its original eD2k target and expires on source replacement", async t => {
  const b = browser(t);
  b.local.automatic = true;
  b.granted.add("downloads");
  const wrap = link => "thunder://" + Buffer.from("AA" + link + "ZZ").toString("base64");
  b.nodes = [anchor(magnet + "#item"), anchor(wrap(ed2k))];
  await b.start();
  const { rows } = await b.request();
  assert.deepEqual(rows, [
    { url: magnet, kind: "file", name: "archive.iso", bytes: 12345, pairedEd2k: ed2k, pairedThunder: true }
  ]);
  assert.deepEqual(await b.request(send([ed2k], true)), { ok: true, count: 1 });
  b.nodes[1] = anchor(wrap(ed2k.replace("cd".repeat(16), "ab".repeat(16))));
  assert.deepEqual(await b.request(send([ed2k], true)), inactive);
  assert.deepEqual(b.native, [{ host: HOST, message: { links: [ed2k] } }]);
});

test("intercepted clicks require both switches at send time, while manual selection remains available", async t => {
  const b = browser(t);
  b.nodes = [anchor(magnet)];
  b.local.automatic = true;
  b.granted.add("downloads");
  await b.start();
  assert.equal((await b.request()).intercept, true);
  assert.deepEqual(await b.request(send([magnet], true)), { ok: true, count: 1 });
  b.local.automatic = false;
  assert.deepEqual(await b.request(send([magnet], true)), inactive);
  b.local.automatic = true;
  b.granted.delete("downloads");
  assert.deepEqual(await b.request(send([magnet], true)), inactive);
  assert.equal((await b.request()).intercept, false);
  assert.deepEqual(await b.request(send([magnet])), { ok: true, count: 1 });
  assert.equal(b.native.length, 2);
});

test("excluded hosts apply to pages and resources and malformed saved rules suspend scanning", async t => {
  const b = browser(t);
  await b.start();
  const other = "https://downloads.example.com/app.msi";
  b.nodes = [anchor(file), anchor(other)];
  b.local.rules = parseRules("zip", "cdn.example.org", 0);
  assert.deepEqual((await b.request()).rows, [{ url: other, kind: "file" }]);
  assert.deepEqual(await b.request(send([file])), inactive);
  const before = b.scans.length;
  b.local.rules = parseRules("zip", "example.org", 0);
  assert.deepEqual(await b.request(), inactive);
  assert.deepEqual(await b.request(send([other])), inactive);
  b.local.rules = { excluded: "invalid" };
  assert.deepEqual(await b.request(), inactive);
  assert.equal(b.scans.length, before);
  assert.deepEqual(b.native, []);
});

test("a navigation or closed tab cannot revive a selection from an in-flight scan", async t => {
  const b = browser(t);
  await b.start();
  const { tabs, scripting } = b.api;
  const execute = scripting.executeScript;
  for (const invalidate of [
    () => tabs.onUpdated.emit(tab.id, { status: "loading" }),
    () => tabs.onUpdated.emit(tab.id, { url: site + "?page=2" }),
    () => tabs.onRemoved.emit(tab.id)
  ]) {
    await b.completed(file);
    scripting.executeScript = async call => {
      const result = await execute(call);
      await invalidate();
      return result;
    };
    assert.deepEqual(await b.request(send([file])), inactive);
    b.tick(500);
    assert.deepEqual(b.messages, []);
    assert.deepEqual(b.native, []);
    assert(!b.badges.some(call => call.text));
  }
});

test("an in-flight scan cannot outlive revocation, even if access is immediately restored", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const { permissions, scripting } = b.api;
  const execute = scripting.executeScript;
  scripting.executeScript = async call => {
    const result = await execute(call);
    if (call.func === visibleMedia) {
      scripting.executeScript = execute;
      await permissions.remove(access);
      await permissions.request(access);
    }
    return result;
  };
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.deepEqual(b.native, []);
  assert.equal(await hasOverlay(b.api), true);
  assert.deepEqual(await b.request(send([file])), { ok: true, count: 1 });
});

test("changing automatic capture or exclusions during an injection invalidates the pending selection", async t => {
  const b = browser(t);
  b.nodes = [anchor(magnet), anchor(file)];
  b.granted.add("downloads");
  b.local.automatic = true;
  await b.start();
  const { storage, scripting } = b.api;
  const execute = scripting.executeScript;
  for (const [key, value, message] of [
    ["automatic", false, send([magnet], true)],
    ["rules", parseRules("zip", "cdn.example.org", 0), send([file])]
  ]) {
    scripting.executeScript = async call => {
      const result = await execute(call);
      b.local[key] = value;
      await storage.onChanged.emit({ [key]: { newValue: value } }, "local");
      return result;
    };
    assert.deepEqual(await b.request(message), inactive);
  }
  assert.deepEqual(b.native, []);
  scripting.executeScript = execute;
  assert.deepEqual(await b.request(send([magnet])), { ok: true, count: 1 });
});

test("a navigation during the final permission check vetoes an otherwise valid send", async t => {
  const b = browser(t);
  b.nodes = [anchor(file)];
  await b.start();
  const { permissions, tabs } = b.api;
  const contains = permissions.contains;
  permissions.contains = async permission => {
    const granted = await contains(permission);
    if (b.scans.length && permission.permissions.includes("webRequest")) {
      await tabs.onUpdated.emit(tab.id, { status: "loading" });
    }
    return granted;
  };
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.deepEqual(b.badges.at(-1), { tabId: tab.id, text: "" });
  assert.deepEqual(b.native, []);
});

test("lost access at the final permission check vetoes a send before native messaging", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const { scripting } = b.api;
  const execute = scripting.executeScript;
  scripting.executeScript = async call => {
    const result = await execute(call);
    b.granted.delete("webRequest");
    return result;
  };
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.deepEqual(b.native, []);
});

test("scripting and host errors expose no URLs or diagnostic text, and badge failures are nonfatal", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  b.inaccessible.add(tab.id);
  assert.deepEqual(await b.request(), inactive);
  assert.deepEqual(await b.request(send([file])), inactive);
  assert.deepEqual(b.native, []);
  b.inaccessible.clear();
  const unavailable = async () => { throw new Error("Private details " + file); };
  b.api.action.setBadgeText = unavailable;
  b.api.action.setBadgeBackgroundColor = unavailable;
  b.api.tabs.sendMessage = unavailable;
  await b.completed(file);
  b.tick(500);
  assert.deepEqual((await b.request()).rows, [{ url: file, kind: "file" }]);
  b.api.runtime.sendNativeMessage = unavailable;
  assert.deepEqual(await b.request(send([file])), inactive);
  b.api.runtime.sendNativeMessage = async () => ({ ok: false, error: file });
  assert.deepEqual(await b.request(send([file])), inactive);
  b.api.runtime.sendNativeMessage = () => new Promise(() => {});
  const pending = b.request(send([file]));
  await new Promise(resolve => setImmediate(resolve));
  b.tick(6000);
  assert.deepEqual(await pending, inactive);
  b.api.storage.local.get = unavailable;
  assert.deepEqual(await b.request(), inactive);
  assert.deepEqual(b.writes, []);
});

test("a failed registration stays inactive until the next successful reconciliation", async t => {
  const b = browser(t, false);
  await b.start();
  const { scripting } = b.api;
  const register = scripting.registerContentScripts;
  scripting.registerContentScripts = async () => { throw new Error("Scripting unavailable"); };
  assert.equal(await toggleOverlay(b.api, true), false);
  assert.deepEqual(await b.request(), inactive);
  assert.deepEqual(b.injected, []);
  scripting.registerContentScripts = register;
  await b.api.runtime.onInstalled.emit();
  assert.equal(b.scripts.size, 1);
  assert.equal((await b.request()).ok, true);
});

test("paged scans filter before returning rows and verify off-page selections against the same document", async t => {
  const b = browser(t);
  await b.start();
  const names = Array.from({ length: 150 }, (_, i) => cdn + (i === 120 ? "archive.iso" : i + ".zip"));
  const selected = [names[2], names[120]];
  b.nodes = names.map(anchor);
  const first = await b.request({ ...scan, view: {} });
  assert.equal(first.total, 150);
  assert.equal(first.rows.length, 20);
  assert.equal(first.documentId, "doc-a");
  assert.equal(b.badges.at(-1).text, "150");
  const filtered = await b.request({ ...popupRows, documentId: first.documentId, view: {
    query: "iso", selected, kind: "file", size: "unknown"
  } }, popup);
  assert.deepEqual(filtered.rows.map(row => row.url), [names[120]]);
  assert.deepEqual(filtered.kept, [0, 1]);
  assert.equal(b.badges.at(-1).text, "150");
  assert.deepEqual(await b.request(send(selected)), { ok: true, count: 2 });
  b.nodes[120].hidden = true;
  assert.deepEqual(await b.request(send(selected)), inactive);
  b.documentId = "doc-b";
  assert.deepEqual(await b.request({ ...popupRows, documentId: first.documentId, view: {} }, popup), inactive);
  assert.deepEqual(b.native.map(call => call.message), [{ links: selected }]);
});

test("a filtered view cannot override exclusions or use automatic mode to intercept a plain HTTPS anchor", async t => {
  const b = browser(t);
  b.local.automatic = true;
  b.local.rules = parseRules("zip", "blocked.example.org", 0);
  b.granted.add("downloads");
  const blocked = "https://blocked.example.org/film.mpd";
  b.nodes = [anchor(blocked), anchor(file)];
  await b.start();
  const result = await b.request({ ...scan, view: { excluded: [], selected: [blocked], query: "DASH" } });
  assert.equal(result.total, 1);
  assert.equal(result.rows.length, 0);
  assert.deepEqual(result.kept, []);
  assert.deepEqual(await b.request(send([file], true)), inactive);
  assert.deepEqual(await b.request(send([blocked])), inactive);
  assert.deepEqual(b.native, []);
});

test("bulk dispatch validates the URL count, uniqueness and encoded payload before another injection", async t => {
  const b = browser(t);
  await b.start();
  const large = Array.from({ length: 20 }, (_, i) => cdn + "z".repeat(7100) + i + ".zip");
  b.nodes = [anchor(file), ...large.map(anchor)];
  for (const links of [large, [file, file], Array(101).fill(file), ["file:///secret"]]) {
    assert.deepEqual(await b.request(send(links)), inactive);
  }
  assert.deepEqual(b.native, []);
  assert.equal(b.scans.length, 0);
});

test("a filtered popup cannot verify a selection after the page or optional access changes", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const initial = await b.request({ ...popupRows, view: {} }, popup);
  const verify = { ...popupRows, documentId: initial.documentId, view: { selected: [file], verify: true } };
  assert.deepEqual((await b.request(verify, popup)).kept, [0]);
  b.nodes = [];
  assert.deepEqual((await b.request(verify, popup)).kept, []);
  b.granted.delete("webRequest");
  assert.deepEqual(await b.request(verify, popup), inactive);
  assert.deepEqual(b.native, []);
});

test("only an enabled overlay receives a bounded set of protocol targets across filters", async t => {
  const b = browser(t);
  b.local.automatic = true;
  b.granted.add("downloads");
  b.nodes = [anchor(file), anchor(magnet), anchor(ed2k)];
  await b.start();
  const view = { query: "zip" };
  const result = await b.request({ ...scan, view });
  assert.deepEqual(result.anchors, [{ url: magnet, pairedEd2k: ed2k }]);
  assert.equal((await b.request({ ...popupRows, view }, popup)).anchors, undefined);
  b.granted.delete("downloads");
  assert.equal((await b.request({ ...scan, view })).anchors, undefined);
});

test("a revoked grant during popup verification cannot authorize the old selection", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const inject = b.api.scripting.executeScript;
  b.api.scripting.executeScript = async call => {
    const response = await inject(call);
    b.granted.delete("webRequest");
    return response;
  };
  assert.deepEqual(await b.request({ ...popupRows, documentId: "doc-a",
    view: { selected: [file], verify: true } }, popup), inactive);
});

// Exercise the popup, worker and serialized scanner together. Only the
// browser-owned DOM, native port and permission store are substituted.
async function openPopup(t, b) {
  class Element {
    value = "";
    disabled = false;
    listeners = {};
    children = [];
    addEventListener(type, fn) { this.listeners[type] = fn; }
    setAttribute(name, value) { this[name] = value; }
    append(...children) { this.children.push(...children); }
    replaceChildren(...children) { this.children = children; }
    focus() {}
    click() { if (!this.disabled) return this.listeners.click(); }
  }
  const html = await readFile(new URL("../extension/popup.html", import.meta.url), "utf8");
  const nodes = Object.fromEntries([...html.matchAll(/ id="([^"]+)"/g)].map(([, id]) => [id, new Element()]));
  nodes.preferences.hidden = nodes.picker.hidden = true;
  const native = b.api.runtime.sendNativeMessage;
  b.api.runtime.getManifest = () => ({ version: "1.0.0" });
  b.api.runtime.sendNativeMessage = (host, msg) => msg.op === "ping" ?
    { ok: true, version: "1.0.0", features: ["draft"] } : native(host, msg);
  globalThis.chrome = b.api;
  globalThis.document = { getElementById: id => nodes[id], createElement: () => new Element(), addEventListener() {} };
  t.after(() => { delete globalThis.chrome; delete globalThis.document; });
  await import("../extension/popup.js?observed=" + encodeURIComponent(t.name));
  await new Promise(resolve => setImmediate(resolve));
  return nodes;
}

test("the observed popup carries one anchor and a later response-only manifest through the real worker", async t => {
  const b = browser(t);
  await b.start();
  const dash = cdn + "concert/master.mpd";
  b.nodes = Array.from({ length: 121 }, (_, i) => anchor(cdn + i + ".zip"));
  await b.completed(dash, {}, { "Content-Type": "application/dash+xml", "Set-Cookie": "do-not-collect" });
  const nodes = await openPopup(t, b);
  assert.equal(nodes.results.children.length, 20);
  await nodes.results.children[2].children[0].click();
  await nodes["kind-video"].click();
  assert.equal(nodes.results.children.length, 1);
  await nodes["select-visible"].click();
  await nodes.send.click();
  assert.deepEqual(b.native, [{ host: HOST, message: { links: [cdn + "2.zip", dash] } }]);
  assert.deepEqual(b.writes, []);
  assert.doesNotMatch(JSON.stringify(b.scans), /do-not-collect/);
});

test("the observed popup cannot fall through to direct scanning after permission revocation", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const nodes = await openPopup(t, b);
  await nodes["select-visible"].click();
  const count = b.scans.length;
  await b.api.permissions.remove(access);
  await nodes.send.click();
  assert.equal(b.scans.length, count);
  assert.equal(nodes.status.className, "error");
  assert.equal(b.native.length, 0);
});

test("a lost grant after the worker replied still stops native delivery by the popup", async t => {
  const b = browser(t);
  await b.start();
  b.nodes = [anchor(file)];
  const nodes = await openPopup(t, b);
  await nodes["select-visible"].click();
  const request = b.api.runtime.sendMessage;
  b.api.runtime.sendMessage = async message => {
    const reply = await request(message);
    if (message.view?.verify) b.granted.delete("webRequest");
    return reply;
  };
  await nodes.send.click();
  assert.equal(b.native.length, 0);
  assert.equal(nodes.status.className, "error");
});
