import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash, createPublicKey } from "node:crypto";
import { readFile } from "node:fs/promises";
import { runInNewContext } from "node:vm";
import { HOST, LinkError, candidate, prepare, sendLinks, visibleMedia } from "../extension/common.js";
import {
  DEFAULT_RULES, captureUrl, parseRules, ping, preferences, setAutomatic, watchDownloads
} from "../extension/capture.js";

const fixture = (name, encoding = "utf8") => readFile(new URL("../" + name, import.meta.url), encoding);
const one = "https://example.org/test.zip";
const two = "https://cdn.example.org/demo.mp4";
const hash = "bc".repeat(20);

test("stable Chrome & Edge origin, restricted permissions and functional package", async () => {
  const manifest = JSON.parse(await fixture("extension/manifest.json"));
  const key = Buffer.from(manifest.key, "base64");
  assert.equal(createPublicKey({ key, format: "der", type: "spki" }).asymmetricKeyType, "rsa");
  const id = [...createHash("sha256").update(key).digest("hex").slice(0, 32)]
    .map(ch => String.fromCharCode(97 + parseInt(ch, 16))).join("");
  assert.equal(id, "ibmcjdmkoiibgppmlaojiffhajnemknk");
  const registration = await fixture("register.ps1");
  assert.equal(HOST, "app.peregrine_falcon.bridge");
  assert(registration.includes(id) && registration.includes(HOST));
  assert(registration.includes("'PeregrineFalcon\\NativeMessaging'"));
  assert(registration.includes("'Paperwing.exe'"));
  assert(registration.includes("'Paperwing desktop link bridge'"));
  assert(registration.includes("Software\\Google\\Chrome\\NativeMessagingHosts\\"));
  assert(registration.includes("Software\\Microsoft\\Edge\\NativeMessagingHosts\\"));
  assert(!registration.includes("LocalMachine"));
  assert.equal(manifest.name, "Paperwing");
  assert.equal(manifest.action.default_title, manifest.name);
  assert.match(manifest.description, /Paperwing/);
  assert.equal(manifest.manifest_version, 3);
  assert.equal(manifest.incognito, "not_allowed");
  assert.equal(manifest.version, "1.0.0");
  assert.equal(manifest.version_name, "1.0");
  assert.deepEqual(manifest.permissions.sort(), ["activeTab", "alarms", "contextMenus", "nativeMessaging", "scripting", "storage"]);
  assert.deepEqual(manifest.optional_permissions, ["downloads", "webRequest"]);
  assert.deepEqual(manifest.optional_host_permissions.sort(), ["http://*/*", "https://*/*"]);
  assert(!manifest.host_permissions && !manifest.content_scripts);
  for (const [size, file] of Object.entries(manifest.icons)) {
    const bytes = await fixture("extension/" + file, null);
    assert.equal(bytes.readUInt32BE(16), Number(size));
    assert.equal(bytes.readUInt32BE(20), Number(size));
  }
  for (const file of [manifest.action.default_popup, manifest.background.service_worker, "popup.css", "capture.js", "overlay.js", "observer.js"]) {
    assert((await fixture("extension/" + file)).length > 0);
  }
});

test("deduplicates and normalizes complete URLs without changing query escaping", () => {
  const link = "https://example.org/%E4%B8%AD.zip?key=a%2Fb+z&id=2&id=3";
  assert.deepEqual(prepare(" " + one + "#fragment\n" + one + " \r\n" + link), { links: [one, link] });
  assert.equal(candidate("https://EXAMPLE.ORG/中.zip?key=a%2Fb+z&id=2&id=3"), link);
  const magnet = "magnet:?xt=urn:btih:" + hash + "&so=1,2";
  assert.equal(candidate(magnet), magnet);
  const tagged = magnet + "&tr=" + encodeURIComponent("udp://tracker.example.net:6969/announce");
  assert.equal(candidate(tagged), tagged);
});

test("rejects sensitive, malformed and non-public URLs without partial delivery", async () => {
  let calls = 0;
  const runtime = { sendNativeMessage: async () => { calls++; } };
  for (const value of [
    "https://user:secret@example.org/a", "http://test.localhost/page",
    "http://127.1/file", "http://[::1]/doc", "https://intranet.local/",
    "http://10.10.10.2/", "http://192.168.0.1/", "http://172.16.2.3/",
    "https://example.org/a?access_token=private", "http:///example.org",
    "https://example.org/a?%74oken=test", "https://example.org/a?X-Amz-Signature=test",
    "https://@example.org/file", "https://printer.home.arpa/file", "https://x.intranet/file",
    "https://192.0.2.1/file", "https://203.0.113.23/file", "http://198.51.100.1/file",
    "file:///C:/a.torrent", "javascript:alert(1)", "blob:https://example.org/abc",
    "https://host\\test", "magnet:?xt=test", "data:text/plain,ABC",
    "https://.example.org/file",
    ...["https://user:secret@tracker.example.org", "udp://127.1:80/announce",
      "file://tracker.example.org/path", "https://tracker.example.org/announce?token=hidden"
    ].map(tracker => "magnet:?xt=urn:btih:" + hash + "&tr=" + encodeURIComponent(tracker))
  ]) {
    assert.equal(candidate(value), null, value);
    await assert.rejects(sendLinks(one + "\n" + value, runtime), LinkError);
  }
  assert.equal(calls, 0);
});

test("limits messages by both distinct count and UTF-8 payload size", () => {
  const links = Array.from({ length: 100 }, (_, i) => one + "?i=" + i).join("\n");
  assert.equal(prepare(links).links.length, 100);
  assert.throws(() => prepare(links + "\n" + two), LinkError);
  assert.throws(() => prepare(one + "中".repeat(16000)), LinkError);
  assert.throws(() => prepare(" "), LinkError);
});

test("single native message contains only links and requires a positive reply", async () => {
  const messages = [];
  const runtime = { sendNativeMessage: async (...args) => { messages.push(args); return { ok: true }; } };
  assert.equal(await sendLinks(one + "\n" + two, runtime), 2);
  assert.deepEqual(messages, [[HOST, { links: [one, two] }]]);
  for (const reply of [null, { ok: "true" }, { ok: false, error: "secret" }]) {
    await assert.rejects(sendLinks(one, { sendNativeMessage: async () => reply }),
      error => error instanceof LinkError && !error.message.includes("secret"));
  }
  await assert.rejects(sendLinks(one, { sendNativeMessage: async () => { throw new Error("secret"); } }),
    error => error instanceof LinkError && !error.message.includes("secret"));
});

const receipt = "a2".repeat(16);
const connected = { ok: true, version: "1.0.0", features: ["draft", "capture"] };
const pingPayload = { op: "ping", version: "1.0.0", browser: "chrome", automatic: false };
const item = {
  id: 42, url: one, finalUrl: one, danger: "safe", incognito: false,
  referrer: "https://www.example.net/secret?auth=hidden", startTime: "2026-12-27T10:15:00Z",
  state: "in_progress", paused: false, totalBytes: 100 * 1024 * 1024,
  filename: "C:\\do-not-send\\test.zip"
};
const flush = () => new Promise(resolve => setImmediate(resolve));
function mockExtension(enabled = false) {
  const calls = [];
  const menus = [];
  const badges = [];
  const tabs = { query: async () => [{ id: 9, url: one }] };
  const listeners = {};
  const listener = name => ({ addListener: cb => { listeners[name] = cb; } });
  const runtime = {
    onInstalled: listener("install"),
    onStartup: listener("startup"),
    getManifest: () => ({ version: "1.0.0", version_name: "1.0" }),
    sendNativeMessage: async (host, payload) => {
      calls.push({ host, payload });
      if (payload.op === "ping") return connected;
      if (payload.op === "capture") return { ok: true, receipt };
      if (payload.op === "poll") return { ok: true, status: state.status };
      if (payload.op === "cancel") return { ok: true, status: "cancelled" };
      return { ok: true };
    }
  };
  const action = {
    setBadgeText: async ({ text }) => { badges.push(text); },
    setTitle: async () => {},
    setBadgeBackgroundColor: async () => {}
  };
  const contextMenus = {
    onClicked: listener("menu"),
    removeAll: cb => { menus.length = 0; cb(); },
    create: menu => menus.push(menu)
  };
  const state = { allowed: enabled, grant: true, requests: 0, removes: 0, status: "pending", item: { ...item } };
  const store = enabled ? { automatic: true } : {};
  const cancelled = [];
  const permissions = {
    contains: async () => state.allowed,
    request: async arg => {
      assert.deepEqual(arg, { permissions: ["downloads"] });
      state.requests++;
      if (state.grant) { state.allowed = true; await listeners.added?.(arg); }
      return state.grant;
    },
    remove: async arg => {
      assert.deepEqual(arg, { permissions: ["downloads"] });
      state.removes++;
      state.allowed = false;
      await listeners.removed?.(arg);
      return true;
    },
    onAdded: listener("added"), onRemoved: listener("removed")
  };
  const downloads = {
    onCreated: listener("created"), onChanged: listener("changed"), onErased: listener("erased"),
    search: async query => {
      assert.deepEqual(query, { id: state.item.id });
      return [{ ...state.item }];
    },
    cancel: async id => { cancelled.push(id); }
  };
  const storage = {
    onChanged: listener("storage"),
    local: {
      get: async () => structuredClone(store),
      set: async values => {
        const changes = {};
        for (const [key, value] of Object.entries(values)) {
          if (JSON.stringify(value) !== JSON.stringify(store[key])) changes[key] = { newValue: value };
        }
        Object.assign(store, structuredClone(values));
        if (Object.keys(changes).length) await listeners.storage?.(changes, "local");
      },
      remove: async key => { delete store[key]; }
    }
  };
  const alarmsSet = new Set();
  const alarms = {
    onAlarm: listener("alarm"),
    create: async name => { alarmsSet.add(name); },
    clear: async name => alarmsSet.delete(name)
  };
  const timers = new Set();
  let now = Date.now();
  const clock = {
    now: () => now,
    setTimeout: cb => { timers.add(cb); return cb; },
    clearTimeout: cb => timers.delete(cb)
  };
  async function tick(delta = 2500) {
    now += delta;
    const pending = [...timers];
    timers.clear();
    await Promise.all(pending.map(cb => cb()));
    await flush();
  }
  return {
    calls, menus, listeners, badges, state, store, alarmsSet, timers, tick, clock, cancelled,
    chrome: { runtime, action, contextMenus, tabs, storage, downloads, permissions, alarms }
  };
}

test("context actions send the explicit target, never the tab or hidden browser state", async () => {
  const mock = mockExtension();
  globalThis.chrome = mock.chrome;
  await import("../extension/background.js");
  mock.listeners.install();
  assert.equal(mock.menus.length, 3);
  assert(mock.menus.every(menu => menu.title.includes("Paperwing")));
  assert.equal(mock.calls.length, 0);
  const tab = { id: 10, url: "https://unrelated.example.org/" };
  const item = { linkUrl: one, srcUrl: two, selectionText: one + "\n" + two };
  for (const { id } of mock.menus) await mock.listeners.menu({ ...item, menuItemId: id }, tab);
  assert.deepEqual(mock.calls.map(call => call.payload), [
    { links: [one] }, { links: [two] }, { links: [one, two] }
  ]);
  await mock.listeners.menu({ menuItemId: "pf-media", srcUrl: "blob:local" }, tab);
  assert.equal(mock.badges.at(-1), "!");
  await mock.listeners.menu({ menuItemId: "pf-link", linkUrl: one }, { ...tab, incognito: true });
  await mock.listeners.menu({ menuItemId: "unknown" }, tab);
  assert.equal(mock.calls.length, 3);
  delete globalThis.chrome;
});

test("top-frame media discovery skips hidden players, blobs and non-media pages", () => {
  const base = { tagName: "A", getClientRects: () => [{}], hasAttribute: () => false };
  const anchors = [
    { ...base, href: one },
    { ...base, href: one, hasAttribute: () => true },
    { ...base, tagName: "VIDEO", currentSrc: two },
    { ...base, tagName: "VIDEO", currentSrc: "blob:player" },
    { ...base, href: "https://example.org/hidden.mp4", getClientRects: () => [] },
    { ...base, href: "https://example.org/another.mp4", hidden: true },
    { ...base, href: two }
  ];
  globalThis.document = { querySelectorAll: () => anchors };
  globalThis.getComputedStyle = el => ({ visibility: el.hidden ? "hidden" : "visible" });
  assert.deepEqual(visibleMedia(), [one, two]);
  delete globalThis.document;
  delete globalThis.getComputedStyle;
});

class Element {
  value = "";
  disabled = false;
  listeners = {};
  children = [];
  addEventListener(name, f) { this.listeners[name] = f; }
  setAttribute(key, value) { this[key] = value; }
  click() { if (!this.disabled) return this.listeners.click(); }
  append(el) { this.children.push(el); }
  replaceChildren() { this.children = []; }
  focus() {}
}

test("popup scan only runs on demand, adds chosen media and leaves sending explicit", async () => {
  const mock = mockExtension();
  const html = await fixture("extension/popup.html");
  const nodes = Object.fromEntries([...html.matchAll(/ id="([^"]+)"/g)].map(([,key]) => [key, new Element()]));
  let scans = 0;
  mock.chrome.scripting = { executeScript: async ({ target }) => {
    scans++;
    assert.deepEqual(target, scans > 1 ? { tabId: 9, documentIds: ["doc-a"] } : { tabId: 9 });
    return [{ frameId: 0, documentId: "doc-a", result: [two, "file:///secret", two] }];
  } };
  globalThis.chrome = mock.chrome;
  globalThis.document = { getElementById: id => nodes[id], createElement: () => new Element() };
  await import("../extension/popup.js");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(nodes.links.value, one);
  assert.equal(scans, 0);
  await nodes.scan.click();
  assert.equal(scans, 1);
  assert.equal(nodes.results.children.length, 1);
  await nodes.results.children[0].children[0].click();
  assert.equal(nodes.links.value, two);
  assert.deepEqual(mock.calls, [{ host: HOST, payload: pingPayload }]);
  assert.equal(nodes.connection.textContent, "已连接 · 桌面端 v1.0");
  assert.match(nodes.version.textContent, /^扩展 v1\.0 · /);
  await nodes.send.click();
  assert.deepEqual(mock.calls[1], { host: HOST, payload: { links: [two] } });
  assert.equal(nodes.status.className, "success");
  await nodes.clear.click();
  assert.equal(nodes.links.value, "");
  nodes.preferences.hidden = true;
  await nodes.settings.click();
  assert.equal(nodes.manual.hidden, true);
  assert.equal(nodes.settings["aria-expanded"], "true");
  assert.equal(nodes.automatic.checked, false);
  assert.equal(mock.state.requests, 0);
  nodes.extensions.value = "tar.gz, ZIP";
  nodes.excluded.value = "www.example.org";
  nodes.minimum.value = "12";
  nodes.minimum.listeners.input();
  assert.equal(nodes.automatic.disabled, true);
  await nodes.rules.listeners.submit({ preventDefault() {} });
  assert.deepEqual(mock.store.rules, { extensions: ["tar.gz", "zip"], excluded: ["www.example.org"], minimumMiB: 12 });
  assert.equal(nodes.automatic.disabled, false);
  assert.equal(mock.state.requests, 0);
  nodes.automatic.checked = true;
  await nodes.automatic.listeners.change();
  assert.equal(mock.state.requests, 1);
  assert.equal(nodes.automatic.checked, true);
  assert.deepEqual(mock.calls.at(-1).payload, { ...pingPayload, automatic: true });
  for (const version of ["1.0.1", "1.0.0-beta.1"]) {
    mock.chrome.runtime.sendNativeMessage = async () => ({ ...connected, version });
    await nodes.recheck.click();
    assert.equal(nodes.connection.textContent, "已连接 · 桌面端 v" + version);
  }
  mock.chrome.runtime.sendNativeMessage = async () => { throw new Error("do-not-reveal"); };
  await nodes.recheck.click();
  assert.equal(nodes.help.hidden, false);
  assert.doesNotMatch(nodes.help.textContent, /do-not-reveal/);
  assert.equal(nodes.automatic.disabled, false);
  nodes.automatic.checked = false;
  await nodes.automatic.listeners.change();
  assert.equal(mock.state.removes, 1);
  assert.equal(nodes.automatic.checked, false);
  assert.equal(nodes.automatic.disabled, true);
  delete globalThis.document;
  delete globalThis.chrome;
});

test("desktop platforms share one platform lookup and never send OS, architecture or user agent", async () => {
  for (const os of ["win", "mac", "linux"]) {
    const m = mockExtension();
    let lookups = 0;
    m.chrome.runtime.getPlatformInfo = async () => { lookups++; return { os, arch: "x86-64" }; };
    const requests = [
      ping(m.chrome, false, "Chrome/131.0.0 private-info"),
      ping(m.chrome, true, "Chrome/131.0.0 Edg/131.0.0 private-info"),
      sendLinks(one, m.chrome.runtime)
    ];
    assert.deepEqual(await Promise.all(requests), [connected, connected, 1]);
    assert.equal(lookups, 1);
    assert.deepEqual(m.calls, [
      { host: HOST, payload: pingPayload },
      { host: HOST, payload: { ...pingPayload, browser: "edge", automatic: true } },
      { host: HOST, payload: { links: [one] } }
    ]);
  }
});

test("unsupported platforms leave downloads alone even with saved access and a restored receipt", async () => {
  const m = mockExtension(true);
  let ports = 0, searches = 0;
  m.chrome.runtime.getPlatformInfo = async () => ({ os: "android" });
  m.chrome.runtime.connectNative = () => { ports++; throw Error("unexpected port"); };
  m.chrome.downloads.search = async () => { searches++; return [item]; };
  m.store["draft:42"] = { receipt, startTime: item.startTime, created: m.clock.now(), target: "a".repeat(64) };
  m.alarmsSet.add("draft:42");
  await watchDownloads(m.chrome, m.clock);
  let reads = 0;
  const get = m.chrome.storage.local.get;
  m.chrome.storage.local.get = (...args) => { reads++; return get(...args); };
  await m.listeners.created({ ...item, id: 43 });
  await m.tick();
  assert.deepEqual({ ports, searches, reads }, { ports: 0, searches: 0, reads: 0 });
  assert.equal(m.alarmsSet.size + m.timers.size, 0);
  assert.equal((await preferences(m.chrome)).automatic, false);
  await assert.rejects(ping(m.chrome, true), LinkError);
  await assert.rejects(sendLinks(one, m.chrome.runtime), LinkError);
  await assert.rejects(setAutomatic(m.chrome, true), LinkError);
  assert.equal(m.state.requests, 0);
  await setAutomatic(m.chrome, false);
  assert.equal(m.state.removes, 1);
  assert.deepEqual(m.calls, []);
  assert.deepEqual(m.cancelled, []);
});

test("ping sends browser metadata only, validates capabilities and never renders host errors", async () => {
  const mock = mockExtension();
  assert.deepEqual(await ping(mock.chrome, false, "Edg/131.0.0"), connected);
  assert.deepEqual(mock.calls[0], { host: HOST, payload: { ...pingPayload, browser: "edge" } });
  for (const reply of [null, {}, { ok: true }, { ...connected, features: "capture" }, { ...connected, version: "<x>" }]) {
    mock.chrome.runtime.sendNativeMessage = async () => reply;
    await assert.rejects(ping(mock.chrome, false), LinkError);
  }
  mock.chrome.runtime.sendNativeMessage = async () => { throw new Error("C:/secret"); };
  await assert.rejects(ping(mock.chrome, false), error => error instanceof LinkError && !error.message.includes("secret"));
});

test("download access starts off, requires a gesture and can be revoked independently of manual sending", async () => {
  const m = mockExtension();
  assert.deepEqual(await preferences(m.chrome), { automatic: false, granted: false, rules: DEFAULT_RULES });
  await watchDownloads(m.chrome, m.clock);
  await m.listeners.created?.(item);
  assert.equal(m.state.requests, 0);
  assert.deepEqual(m.calls, []);
  m.state.grant = false;
  await assert.rejects(setAutomatic(m.chrome, true), LinkError);
  assert.equal((await preferences(m.chrome)).automatic, false);
  m.state.grant = true;
  const activating = setAutomatic(m.chrome, true);
  assert.equal(m.state.requests, 2, "request before first await preserves the popup's user gesture");
  await activating;
  assert.equal((await preferences(m.chrome)).automatic, true);
  await setAutomatic(m.chrome, false);
  assert.equal(m.state.removes, 1);
  assert.equal((await preferences(m.chrome)).automatic, false);
  assert.equal(await sendLinks(one, m.chrome.runtime), 1);
});

test("strict automatic rules support compound suffixes, subdomain exceptions, thresholds and unknown sizes", () => {
  const rules = parseRules(" .ZIP，tar.gz;zip  ", "*.Example.net, example.com", "10");
  assert.deepEqual(rules, { extensions: ["zip", "tar.gz"], excluded: ["example.net", "example.com"], minimumMiB: 10 });
  assert.equal(captureUrl(item, rules), null, "referrer exclusion");
  const plain = { ...item, referrer: "", totalBytes: 10 * 1024 * 1024 };
  assert.equal(captureUrl(plain, rules), one);
  assert.equal(captureUrl({ ...plain, totalBytes: plain.totalBytes - 1 }, rules), null);
  assert.equal(captureUrl({ ...plain, totalBytes: -1 }, rules), null);
  assert.equal(captureUrl({ ...plain, totalBytes: -1 }, { ...rules, minimumMiB: 0 }), one);
  const tar = "https://download.example.org/Foo.TAR.GZ";
  assert.equal(captureUrl({ ...plain, url: tar, finalUrl: tar, filename: "" }, rules), tar);
  for (const [suffix, excluded, mib] of [
    ["", "", 1], ["*", "", 1], ["zip/7z", "", 1], ["zip", "https://example.com", 1],
    ["zip", "not/a/host", 1], ["zip", "x@y.net", 1], ["zip", "", -1],
    ["zip", "", "abc"], ["zip", "", ""], ["zip", "", 3.14], ["zip", "", Infinity]
  ]) assert.throws(() => parseRules(suffix, excluded, mib), LinkError);
  for (const host of ["example.com", "cdn.example.com", "EXAMPLE.NET."]) {
    const url = "https://" + host + "/file.zip";
    assert.equal(captureUrl({ ...plain, url, finalUrl: url }, rules), null);
  }
});

test("automatic filtering never forwards unrelated pages, unsafe links or non-user downloads", async () => {
  const m = mockExtension(true);
  await watchDownloads(m.chrome, m.clock);
  for (const patch of [
    { paused: true }, { state: "complete" }, { state: "interrupted" }, { incognito: true },
    { byExtensionId: "another" }, { danger: "dangerous" }, { danger: "accepted" },
    { finalUrl: "https://other.org/file.zip" }, { finalUrl: "http://example.org/test.zip" },
    { referrer: "file:///local.html" }, { danger: "blockedScanFailed" },
    ...["http://example.org/test.zip", "file:///report.zip", "blob:https://example.org/test.zip",
      "https://user@example.org/test.zip", "https://127.0.0.1/test.zip", "https://x.local/test.zip",
      "https://example.org/test.zip?foo=bar", one + "#hidden", "https://example.org/readme.txt",
      "https://example.org/test.zip.exe", "https://example.org/a%0atest.zip",
      "https://example.org/" + "中".repeat(1000) + ".zip"
    ].map(url => ({ url, finalUrl: url }))
  ]) {
    const current = { ...item, ...patch };
    assert.equal(captureUrl(current, DEFAULT_RULES), null, JSON.stringify(patch));
    m.state.item = current;
    await m.listeners.created(current);
  }
  assert.deepEqual(m.calls, []);
  assert.deepEqual(m.cancelled, []);
});

async function waiting() {
  const m = mockExtension(true);
  await watchDownloads(m.chrome, m.clock);
  await m.listeners.created({ ...item });
  assert.equal(m.calls[0].payload.op, "capture");
  assert.equal(m.alarmsSet.size, 1);
  assert.equal(m.cancelled.length, 0);
  return m;
}

test("successful handoff sends a minimal URL message exactly once and only cancels on a confirmed queue entry", async () => {
  const m = await waiting();
  await m.listeners.created(item);
  assert.deepEqual(m.calls[0], { host: HOST, payload: { op: "capture", url: one, browser: "chrome", version: "1.0.0" } });
  assert.equal(m.calls.filter(call => call.payload.op === "capture").length, 1);
  assert.doesNotMatch(JSON.stringify(m.store), /https|secret|test.zip|do-not-send/);
  await m.tick();
  assert.deepEqual(m.calls.at(-1), { host: HOST, payload: { op: "poll", receipt } });
  assert.deepEqual(m.cancelled, []);
  m.state.status = "accepted";
  await m.tick();
  assert.deepEqual(m.cancelled, [42]);
  assert.deepEqual(m.store, { automatic: true });
  assert.equal(m.alarmsSet.size + m.timers.size, 0);
});

test("cancelled, malformed, lost, timed out or rejected handoffs keep the original download", async () => {
  for (const result of ["cancelled", "unknown", "bad", "error", "timeout"]) {
    const m = await waiting();
    if (result === "bad") m.chrome.runtime.sendNativeMessage = async () => ({ ok: false, status: "accepted" });
    if (result === "error") m.chrome.runtime.sendNativeMessage = async () => { throw new Error(); };
    m.state.status = result;
    await m.tick(result === "timeout" ? 180001 : 2500);
    if (result === "timeout") assert.deepEqual(m.calls.at(-1).payload, { op: "cancel", receipt });
    assert.deepEqual(m.cancelled, [], result);
    assert.equal(m.alarmsSet.size + m.timers.size, 0, result);
    assert.deepEqual(m.store, { automatic: true });
  }
  for (const reply of [{ ok: false, receipt }, { ok: true, receipt: "../path" }, null]) {
    const m = mockExtension(true);
    m.chrome.runtime.sendNativeMessage = async () => reply;
    await watchDownloads(m.chrome, m.clock);
    await m.listeners.created(item);
    assert.deepEqual(m.cancelled, []);
    assert.deepEqual(m.store, { automatic: true });
  }
});

test("a queue claim already in progress may finish at the deadline, but cannot hold a browser download indefinitely", async () => {
  for (const accepted of [true, false]) {
    const m = await waiting();
    m.chrome.runtime.sendNativeMessage = async () => ({ ok: true, status: m.state.status });
    await m.tick(180100);
    assert.equal(m.cancelled.length, 0);
    if (accepted) m.state.status = "accepted";
    await m.tick(accepted ? 2000 : 180100);
    assert.deepEqual(m.cancelled, accepted ? [42] : []);
    assert.equal(m.alarmsSet.size + m.timers.size, 0);
  }
});

test("worker restart restores outstanding receipts without replaying captures or scanning download history", async () => {
  const m = await waiting();
  m.timers.clear();
  m.alarmsSet.clear();
  await watchDownloads(m.chrome, m.clock);
  await m.listeners.startup();
  assert.equal(m.calls.filter(c => c.payload.op === "capture").length, 1);
  assert.equal(m.alarmsSet.size, 1);
  m.state.status = "accepted";
  await m.listeners.alarm({ name: [...m.alarmsSet][0] });
  assert.deepEqual(m.cancelled, [42]);
  assert.deepEqual(m.store, { automatic: true });
  assert.equal(m.alarmsSet.size, 0);
});

test("manual pause, erasure, completion, permission loss or rule changes withdraw pending drafts", async () => {
  for (const change of ["pause", "erase", "complete", "remove", "disable", "rules"]) {
    const m = await waiting();
    if (change === "pause") await m.listeners.changed({ id: 42, paused: { current: true } });
    if (change === "erase") await m.listeners.erased(42);
    if (change === "complete") await m.listeners.changed({ id: 42, state: { current: "complete" } });
    if (change === "remove") await m.chrome.permissions.remove({ permissions: ["downloads"] });
    if (change === "disable") await setAutomatic(m.chrome, false);
    if (change === "rules") await m.chrome.storage.local.set({ rules: parseRules("mp4", "", 0) });
    m.state.status = "accepted";
    await m.tick();
    assert.deepEqual(m.calls.at(-1).payload, { op: "cancel", receipt }, change);
    assert.deepEqual(m.cancelled, [], change);
    assert.equal(m.alarmsSet.size + m.timers.size, 0);
    if (["remove", "disable"].includes(change)) assert.equal(m.store.automatic, false);
  }
});

test("a terminal response cannot cancel a task that has changed since capture", async () => {
  for (const patch of [{ paused: true }, { state: "complete" }, { danger: "uncommon" }, { startTime: "other" }]) {
    const m = await waiting();
    m.state.status = "accepted";
    Object.assign(m.state.item, patch);
    await m.tick();
    assert.deepEqual(m.cancelled, []);
    assert.equal(m.alarmsSet.size + m.timers.size, 0);
  }
});


test("one native port serializes multiple receipt checks and closes as soon as the last draft is resolved", async () => {
  const m = mockExtension(true);
  const items = new Map([[42, item], [43, { ...item, id: 43, url: two, finalUrl: two }]]);
  m.chrome.downloads.search = async ({ id }) => [items.get(id)];
  const receipts = new Map([[one, receipt], [two, "b1".repeat(16)]]);
  m.chrome.runtime.sendNativeMessage = async (host, payload) => {
    assert.equal(payload.op, "capture");
    return { ok: true, receipt: receipts.get(payload.url) };
  };
  const calls = [];
  let opens = 0, closes = 0, overlap = false, busy = false;
  m.chrome.runtime.connectNative = host => {
    assert.equal(host, HOST);
    opens++;
    let reply;
    return {
      onDisconnect: { addListener() {} },
      onMessage: { addListener(cb) { reply = cb; } },
      postMessage(payload) {
        if (busy) overlap = true;
        busy = true;
        calls.push(payload);
        setImmediate(() => {
          busy = false;
          const status = payload.receipt === receipt ? m.state.status : "pending";
          reply({ ok: true, status: payload.op === "cancel" ? "cancelled" : status });
        });
      },
      disconnect() { closes++; }
    };
  };
  await watchDownloads(m.chrome, m.clock);
  await Promise.all([...items.values()].map(m.listeners.created));
  assert.equal(opens, 1);
  assert.equal(closes, 0);
  m.state.status = "accepted";
  await m.tick();
  assert.deepEqual(m.cancelled, [42]);
  assert.equal(closes, 0);
  await m.listeners.erased(43);
  assert.equal(closes, 1);
  assert.equal(overlap, false);
  assert.deepEqual(calls.at(-1), { op: "cancel", receipt: receipts.get(two) });
  assert.equal(m.alarmsSet.size + m.timers.size, 0);
});

test("a port disconnect aborts the handoff without interrupting the browser", async () => {
  const m = mockExtension(true);
  m.chrome.runtime.connectNative = () => {
    let disconnect;
    return {
      onDisconnect: { addListener(cb) { disconnect = cb; } },
      onMessage: { addListener() {} },
      postMessage() { queueMicrotask(disconnect); },
      disconnect() {}
    };
  };
  await watchDownloads(m.chrome, m.clock);
  await m.listeners.created(item);
  assert.deepEqual(m.cancelled, []);
  assert.deepEqual(m.store, { automatic: true });
  assert.equal(m.alarmsSet.size + m.timers.size, 0);
});

test("pausing while capture or poll is in flight defeats a late reply", async () => {
  for (const delayed of ["capture", "poll"]) {
    const m = mockExtension(true);
    let resolve;
    const wait = new Promise(done => { resolve = done; });
    let signal;
    const started = new Promise(done => { signal = done; });
    const send = m.chrome.runtime.sendNativeMessage;
    m.chrome.runtime.sendNativeMessage = (host, payload) => {
      if (payload.op !== delayed) return send(host, payload);
      signal();
      return wait;
    };
    await watchDownloads(m.chrome, m.clock);
    const pending = m.listeners.created(item);
    await started;
    await m.listeners.changed({ id: item.id, paused: { current: true } });
    resolve({ ok: true, receipt, status: "accepted" });
    await pending;
    assert.deepEqual(m.cancelled, []);
    assert.deepEqual(m.store, { automatic: true });
    if (delayed === "capture") assert.deepEqual(m.calls.at(-1).payload, { op: "cancel", receipt });
  }
});

test("optional downloads API can appear after worker startup and stored rules fail closed", async () => {
  const m = mockExtension();
  const downloads = m.chrome.downloads;
  delete m.chrome.downloads;
  await watchDownloads(m.chrome, m.clock);
  assert.equal(m.listeners.created, undefined);
  m.chrome.downloads = downloads;
  await setAutomatic(m.chrome, true);
  assert.equal(typeof m.listeners.created, "function");
  m.store.rules = { extensions: ["*"] };
  await m.listeners.created(item);
  assert.deepEqual(m.calls, []);
  assert.equal((await preferences(m.chrome)).automatic, false);
  assert.equal(m.cancelled.length, 0);
});

test("revoked access between worker restarts withdraws stale receipts without browser access", async () => {
  const m = await waiting();
  m.timers.clear();
  m.state.allowed = false;
  delete m.chrome.downloads;
  await watchDownloads(m.chrome, m.clock);
  assert.deepEqual(m.calls.at(-1).payload, { op: "cancel", receipt });
  assert.deepEqual(m.store, { automatic: false });
  assert.deepEqual(m.cancelled, []);
  assert.equal(m.alarmsSet.size, 0);
});

test("a positive custom threshold waits briefly for size metadata, without watching old or paused downloads", async () => {
  const m = mockExtension(true);
  m.store.rules = parseRules("zip", "", 10);
  m.state.item.totalBytes = -1;
  await watchDownloads(m.chrome, m.clock);
  await m.listeners.created(m.state.item);
  assert.deepEqual(m.calls, []);
  m.state.item.totalBytes = item.totalBytes;
  await m.listeners.changed({ id: item.id, totalBytes: { current: item.totalBytes } });
  assert.equal(m.calls[0].payload.op, "capture");
  await m.listeners.erased(item.id);
  m.calls.length = 0;
  m.state.item.totalBytes = -1;
  await m.listeners.created(m.state.item);
  await m.tick(9000);
  m.state.item.totalBytes = item.totalBytes;
  await m.listeners.changed({ id: item.id, totalBytes: { current: item.totalBytes } });
  assert.deepEqual(m.calls, []);
  assert.equal(m.timers.size + m.alarmsSet.size, 0);
  m.state.item.totalBytes = -1;
  await m.listeners.created(m.state.item);
  await m.listeners.changed({ id: item.id, paused: { current: true } });
  m.state.item.totalBytes = item.totalBytes;
  await m.tick();
  assert.deepEqual(m.calls, []);
});

test("a browser URL changed across worker restarts cannot be cancelled under an old receipt", async () => {
  const m = await waiting();
  m.timers.clear();
  m.state.item.finalUrl = "https://example.org/other.zip";
  m.state.status = "accepted";
  await watchDownloads(m.chrome, m.clock);
  assert.deepEqual(m.cancelled, []);
  assert.deepEqual(m.calls.at(-1).payload, { op: "cancel", receipt });
  assert.deepEqual(m.store, { automatic: true });
});

test("a failed preferences write cannot trap optional permission on or leave a half-enabled capture", async () => {
  for (const initiallyEnabled of [false, true]) {
    const m = mockExtension(initiallyEnabled);
    m.chrome.storage.local.set = async () => { throw new Error("storage unavailable"); };
    await assert.rejects(setAutomatic(m.chrome, !initiallyEnabled));
    assert.equal(m.state.allowed, false);
    assert.equal((await preferences(m.chrome)).automatic, false);
    assert.equal(m.state.removes, 1);
  }
});

test("the popup package includes only local resources with keyboard accessible controls", async () => {
  const html = await fixture("extension/popup.html");
  assert.match(html, /<title>Paperwing<\/title>/);
  assert.match(html, /<svg\b[^>]+role="img"[^>]+aria-label="Paperwing"/);
  assert.doesNotMatch(html, /<script(?![^>]+\bsrc=)|\bon(?:click|load|error)=/i);
  const helpLinks = [...html.matchAll(/<a\b[^>]*\bhref="([^"]+)"[^>]*>/g)];
  assert.deepEqual(new Set(helpLinks.map(([, href]) => href)), new Set([
    "https://arekan556.github.io/Paperwing/#start",
    "https://arekan556.github.io/Paperwing/#extension",
    "https://arekan556.github.io/Paperwing/privacy.html"
  ]));
  for (const [tag] of helpLinks) {
    assert.match(tag, /target="_blank" rel="noopener noreferrer"/);
    assert.doesNotMatch(tag, /\b(?:src|ping|download)=/);
  }
  // Only user-activated links can leave the package. Stylesheets, images
  // and executable code are still required to be local.
  const resources = html.replace(/<a\b[^>]*>/g, "");
  for (const [, file] of resources.matchAll(/(?:src|href)="([^"]+)"/g)) {
    assert.match(file, /^(?:icons\/)?[a-z0-9]+\.(?:css|js|png)$/i);
    assert((await fixture("extension/" + file, null)).length > 0);
  }
  assert.match(html, /aria-keyshortcuts="Control\+Enter"/);
  for (const [, id] of html.matchAll(/<(?:input|textarea)\b[^>]*\bid="([^"]+)"/g)) {
    assert(html.includes('for="' + id + '"'), id);
  }
});

test("revoking and granting again restores download listeners even when the API object is reused", async () => {
  const m = mockExtension(true);
  await watchDownloads(m.chrome, m.clock);
  await setAutomatic(m.chrome, false);
  for (const event of ["created", "changed", "erased"]) delete m.listeners[event];
  await setAutomatic(m.chrome, true);
  assert.equal(typeof m.listeners.created, "function");
  await m.listeners.created(item);
  await m.listeners.erased(item.id);
  assert.deepEqual(m.calls.at(-1).payload, { op: "cancel", receipt });
  assert.deepEqual(m.cancelled, []);
});

test("a matching onCreated event during worker bootstrap does not duplicate an outstanding capture", async () => {
  const m = await waiting();
  m.timers.clear();
  const restored = watchDownloads(m.chrome, m.clock);
  await Promise.all([restored, m.listeners.created(item)]);
  assert.equal(m.calls.filter(({ payload }) => payload.op === "capture").length, 1);
  m.state.status = "accepted";
  await m.tick();
  assert.deepEqual(m.cancelled, [42]);
});

test("a capture receipt arriving after timeout is withdrawn exactly once without touching the browser download", async () => {
  for (const result of ["cancelled", "accepted", "disconnect"]) {
    const m = mockExtension(true);
    let deliver;
    const delayed = new Promise(resolve => { deliver = resolve; });
    const sent = [];
    m.chrome.runtime.sendNativeMessage = async (host, payload) => {
      sent.push({ host, payload });
      if (payload.op === "capture") return delayed;
      if (result === "disconnect") throw new Error("bridge disconnected");
      return { ok: true, status: result };
    };
    await watchDownloads(m.chrome, m.clock);
    const pending = m.listeners.created(item);
    await flush();
    await m.tick(6001);
    await pending;
    assert.equal(sent.length, 1);
    assert.deepEqual(m.cancelled, []);
    await setAutomatic(m.chrome, false);
    deliver({ ok: true, receipt });
    await flush();
    assert.deepEqual(sent.slice(1), [{ host: HOST, payload: { op: "cancel", receipt } }]);
    assert.deepEqual(m.cancelled, []);
    assert.deepEqual(m.store, { automatic: false });
    assert.equal(m.alarmsSet.size + m.timers.size, 0);
  }
});

test("invalid or lost late replies cannot authorize a cancellation or replay a capture", async () => {
  for (const reply of [null, { ok: false, receipt }, { ok: true, receipt: [receipt] },
    { ok: true, receipt: "../draft" }, new Error("service worker disconnected")]) {
    const m = mockExtension(true);
    let deliver;
    const delayed = new Promise((resolve, reject) => { deliver = reply instanceof Error ? reject : resolve; });
    const sent = [];
    m.chrome.runtime.sendNativeMessage = async (_, payload) => {
      sent.push(payload.op);
      return payload.op === "capture" ? delayed : { ok: true, status: "accepted" };
    };
    await watchDownloads(m.chrome, m.clock);
    const pending = m.listeners.created(item);
    await flush();
    await m.tick(6001);
    await pending;
    deliver(reply);
    await flush();
    assert.deepEqual(sent, ["capture"]);
    assert.deepEqual(m.cancelled, []);
    assert.deepEqual(m.store, { automatic: true });
    assert.equal(m.alarmsSet.size + m.timers.size, 0);
  }
});

test("late responses from a disconnected native port cannot settle a request on its replacement", async () => {
  const m = mockExtension(true);
  const ports = [];
  let posted;
  const started = new Promise(resolve => { posted = resolve; });
  m.chrome.runtime.connectNative = () => {
    const entry = { sent: [] };
    ports.push(entry);
    return {
      onMessage: { addListener(cb) { entry.receive = cb; } },
      onDisconnect: { addListener(cb) { entry.lost = cb; } },
      postMessage(payload) { entry.sent.push(payload); posted(); },
      disconnect() { entry.closed = true; }
    };
  };
  await watchDownloads(m.chrome, m.clock);
  const pending = m.listeners.created(item);
  await started;
  assert.deepEqual(ports[0].sent, [{ op: "poll", receipt }]);
  ports[0].lost();
  await flush();
  assert.deepEqual(ports[1].sent, [{ op: "cancel", receipt }]);
  ports[0].receive({ ok: true, status: "accepted" });
  await flush();
  assert.equal(ports[1].closed, undefined);
  ports[1].receive({ ok: true, status: "cancelled" });
  await pending;
  assert.equal(ports[1].closed, true);
  assert.deepEqual(m.cancelled, []);
  assert.deepEqual(m.store, { automatic: true });
  assert.equal(m.alarmsSet.size + m.timers.size, 0);
});

// Chrome serializes executeScript.func. Running in an independent realm catches
// imports, closures or page state accidentally assumed by the injected function.
const mediaNode = (tagName, attrs = {}, children = []) => ({
  tagName, getClientRects: () => [{}], hasAttribute: () => false,
  querySelectorAll: () => children, ...attrs
});

function pageResources(nodes, resources = [], texts = []) {
  const document = {
    baseURI: "https://example.org/watch/",
    querySelectorAll: () => nodes,
    body: {},
    createTreeWalker(root, mask, filter) {
      assert.equal(root, document.body);
      const tree = texts.map(({ parent, value }) => ({
        nodeType: 3, parentElement: parent,
        get nodeValue() { return typeof value === "function" ? value() : value; }
      }));
      return { nextNode() {
        while (tree.length) {
          const node = tree.shift();
          if (!filter || filter.acceptNode(node) === 1) return node;
        }
        return null;
      } };
    }
  };
  Object.defineProperty(document, "cookie", { get() { throw new Error("cookie access"); } });
  const result = runInNewContext("(" + visibleMedia.toString() + ")(true)", {
    document, URL, TextEncoder, TextDecoder, atob, btoa,
    NodeFilter: { SHOW_TEXT: 4, FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3 },
    performance: { getEntriesByType: type => {
      assert.equal(type, "resource");
      return resources;
    } },
    getComputedStyle: element => ({ visibility: element.hidden ? "hidden" : "visible" })
  });
  return JSON.parse(JSON.stringify(result));
}

test("isolated resource scan merges selected sources, relative alternatives, captions and file timing", () => {
  const video = mediaNode("VIDEO", {
    src: "../go/video.mp4", currentSrc: two + "#t=1", videoWidth: 1920, videoHeight: 1080, paused: false
  }, [
    mediaNode("SOURCE", { src: two }),
    mediaNode("SOURCE", { src: "./clips/demo-720.webm" }),
    mediaNode("TRACK", { src: "../captions/introduction.vtt", kind: "subtitles", srclang: "zh-CN" }),
    mediaNode("TRACK", { src: "../private/internals.vtt", kind: "metadata" })
  ]);
  const rows = pageResources([
    video, mediaNode("AUDIO", { src: "/songs/title.flac" }),
    mediaNode("A", { href: "/downloads/app.zip", hasAttribute: name => name === "download" }),
    mediaNode("A", { href: two + "#another" }),
    mediaNode("A", { href: "../downloads/app.zip" })
  ], [
    { name: "https://example.org/go/video.mp4", initiatorType: "video", redirectEnd: 4, responseStatus: 200, encodedBodySize: 2 ** 22 },
    { name: two, initiatorType: "video", responseStatus: 206, encodedBodySize: 1024 },
    { name: "https://example.org/downloads/app.zip", initiatorType: "fetch", responseStatus: 200, encodedBodySize: 2 ** 24 },
    { name: "https://cdn.example.org/intro.mp3", initiatorType: "xmlhttprequest", responseStatus: 206, encodedBodySize: 32 },
    { name: "https://cdn.example.org/notes.pdf", initiatorType: "fetch", responseStatus: 0, encodedBodySize: 0 }
  ]);
  assert.equal(rows.length, 7);
  assert.equal(rows[0].url, two);
  assert.equal(rows[0].playing, true);
  assert.equal(rows[0].width, 1920);
  assert.equal(rows[0].height, 1080);
  assert.equal(rows[0].bytes, 2 ** 22);
  assert.equal(rows.find(r => r.url.endsWith("720.webm")).url, "https://example.org/watch/clips/demo-720.webm");
  assert.equal(rows.find(r => r.kind === "subtitle").language, "zh-CN");
  assert.equal(rows.find(r => r.url.endsWith("app.zip")).bytes, 2 ** 24);
  assert.equal(rows.find(r => r.url.endsWith("intro.mp3")).bytes, undefined);
  assert.equal(rows.find(r => r.url.endsWith("notes.pdf")).kind, "file");
  assert.equal(rows.filter(r => r.kind === "audio").length, 2);
});

test("resource scan drops credentials, ad beacons, private URLs, redirects without targets and segment traffic", () => {
  const base = "https://cdn.example.org/";
  const blocked = [
    "blob:https://example.org/123", "data:video/mp4,abc", "file:///D:/a.mp4", "https://user:pw@example.org/a.mp4",
    "http://127.1/s.mp4", "https://home.internal/file.mp4", "https://192.168.1.1/a.mp4", "https://[::1]/song.mp3",
    base + "demo.mp4?access_token=abc", base + "demo.mp4?X-Amz-Signature=ab", base + "demo.mp4?%74oken=secret",
    base + "demo.mp4?auth_key=private", base + "demo.mp4?redirect=https%3A%2F%2Fsecret.example.org",
    "https://ads.example.org/1234.mp4", "https://ad.doubleclick.net/hello.mp4", base + "preroll/ad.mp4",
    base + "analytics/track.mp3", base + "drm/playlist.mpd", base + "chunk-000012.mp4", base + "seg_8.m4a",
    base + "init.mp4", base + "123.m4s", base + "part_024.ts", base + "file.mp4?range=1-123",
    base + "license/file.mp4", base + "keys/license.key"
  ];
  const rows = pageResources([
    ...blocked.map(href => mediaNode("A", { href, hasAttribute: () => true })),
    mediaNode("VIDEO", { src: base + "hidden.mp4", hidden: true }),
    mediaNode("A", { href: base + "good.m3u8" })
  ], [
    ...blocked.map(name => ({ name, initiatorType: "fetch" })),
    { name: base + "hidden.mp4", initiatorType: "video" },
    { name: base + "missing.mp4", initiatorType: "fetch", responseStatus: 403 },
    { name: base + "redirect.mp4", redirectEnd: 52, initiatorType: "video" },
    { name: base + "script.mp4", initiatorType: "script" },
    { name: base + "x.m3u8", initiatorType: "beacon" }
  ]);
  assert.deepEqual(rows.map(row => row.url), [base + "good.m3u8"]);
});

test("MSE, media keys and srcObject playback do not expose tracks or indirect stream requests", () => {
  for (const restricted of [{ currentSrc: "blob:player" }, { mediaKeys: {} }, { srcObject: {} }]) {
    const rows = pageResources([
      mediaNode("VIDEO", { ...restricted, src: two }, [
        mediaNode("SOURCE", { src: "https://example.org/protected.mp4" }),
        mediaNode("TRACK", { src: "https://example.org/caption.vtt", kind: "subtitles" })
      ]),
      mediaNode("A", { href: one, hasAttribute: () => true })
    ], [
      { name: two, initiatorType: "video" },
      { name: "https://example.org/protected.m3u8", initiatorType: "fetch" }
    ]);
    assert.deepEqual(rows.map(row => row.url), [one]);
  }
});

test("resource scan keeps safe query values, caps results and excludes fragments from deduplication", () => {
  const links = Array.from({ length: 180 }, (_, i) =>
    mediaNode("A", { href: "https://example.org/example.mp4?quality=" + i }));
  const rows = pageResources([mediaNode("A", { href: "https://example.org/example.mp4?quality=0#t=5" }), ...links]);
  assert.equal(rows.length, 100);
  assert.equal(new Set(rows.map(row => row.url)).size, 100);
  assert.equal(rows[0].url, "https://example.org/example.mp4?quality=0");
  assert.equal(prepare(rows.map(row => row.url).join("\n")).links.length, 100);
});

async function resourcePopup(t, records, page = one, os) {
  const mock = mockExtension();
  if (os) mock.chrome.runtime.getPlatformInfo = async () => ({ os });
  mock.chrome.tabs.onUpdated = { addListener(fn) { mock.listeners.tabUpdate = fn; } };
  mock.chrome.tabs.query = async () => [{ id: 9, url: page }];
  const html = await fixture("extension/popup.html");
  const nodes = Object.fromEntries([...html.matchAll(/ id="([^"]+)"/g)].map(([,key]) => [key, new Element()]));
  nodes.preferences.hidden = nodes.picker.hidden = true;
  let scans = 0;
  mock.chrome.scripting = { executeScript: async ({ target, func, args }) => {
    scans++;
    assert.equal(target.tabId, 9);
    if (target.documentIds) assert.deepEqual(target.documentIds, ["doc-a"]);
    assert.equal(func, visibleMedia);
    if (typeof records === "function") return records({ target, func, args });
    return [{ frameId: 0, documentId: "doc-a", result: records }];
  } };
  globalThis.chrome = mock.chrome;
  globalThis.document = { getElementById: id => nodes[id], createElement: () => new Element() };
  t.after(() => { delete globalThis.document; delete globalThis.chrome; });
  await import("../extension/popup.js?resources=" + encodeURIComponent(t.name));
  await flush();
  assert.equal(scans, 0);
  return { nodes, mock, scans: () => scans };
}

const examples = [
  { url: two, kind: "video", width: 1920, height: 1080, playing: true, bytes: 4194304 },
  { url: "https://example.org/sample.mp3", kind: "audio", bytes: 1048576 },
  { url: "https://cdn.example.org/%E5%AD%97%E5%B9%95.vtt?lang=zh", kind: "subtitle", language: "zh-CN" },
  { url: "https://cdn.example.org/sample.zip", kind: "file" },
  { url: "https://cdn.example.org/other.mp4", kind: "video" }
];

test("resource picker filters, inverts only visible rows and sends only the chosen URLs in one message", async t => {
  const { nodes, mock, scans } = await resourcePopup(t, [...examples, examples[0], { url: "file:///secret" }]);
  nodes.links.value = one;
  nodes.links.listeners.input();
  await nodes.scan.click();
  assert.equal(nodes.results.children.length, 5);
  assert.equal(nodes.send.disabled, true);
  assert.equal(nodes.picker.hidden, false);
  await nodes.playing.click();
  assert.equal(nodes.results.children[0].children[0].checked, true);
  await nodes["kind-video"].click();
  assert.equal(nodes.results.children.length, 2);
  await nodes.invert.click();
  assert.equal(nodes.results.children[0].children[0].checked, false);
  assert.equal(nodes.results.children[1].children[0].checked, true);
  await nodes["kind-all"].click();
  nodes["resource-search"].value = "SaMple";
  nodes["resource-search"].listeners.input();
  assert.equal(nodes.results.children.length, 2);
  await nodes["select-visible"].click();
  assert.equal(nodes.results.children.every(row => row.children[0].checked), true);
  assert.match(nodes.status.textContent, /3/);
  assert.equal(scans(), 1);
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
  await nodes.send.click();
  assert.deepEqual(mock.calls[1], { host: HOST, payload: { links: [examples[1].url, examples[3].url, examples[4].url] } });
  assert.equal(nodes.links.value, one);
  assert.equal(nodes.picker.hidden, true);
});

test("resource selection can be reviewed with pasted links, refreshed or discarded without sending", async t => {
  const rows = [...examples];
  const { nodes, mock, scans } = await resourcePopup(t, rows);
  nodes.links.value = one;
  nodes.links.listeners.input();
  await nodes.scan.click();
  nodes["resource-search"].value = "1080";
  nodes["resource-search"].listeners.input();
  assert.equal(nodes.results.children.length, 1);
  await nodes["select-visible"].click();
  nodes["resource-search"].value = "字幕";
  nodes["resource-search"].listeners.input();
  assert.equal(nodes.results.children.length, 1);
  await nodes["select-visible"].click();
  await nodes.review.click();
  assert.equal(nodes.links.value, [one, two, examples[2].url].join("\n"));
  await nodes.scan.click();
  await nodes["select-visible"].click();
  rows.splice(1);
  await nodes.rescan.click();
  assert.equal(nodes.results.children.length, 1);
  assert.equal(nodes.results.children[0].children[0].checked, true);
  await nodes.back.click();
  assert.equal(nodes.links.value, [one, two, examples[2].url].join("\n"));
  assert.equal(scans(), 3);
  assert.deepEqual(mock.calls, [{ host: HOST, payload: pingPayload }]);
});

test("navigating or switching to a private tab invalidates the picker before bulk send", async t => {
  const { nodes, mock } = await resourcePopup(t, examples);
  await nodes.scan.click();
  await nodes["select-visible"].click();
  mock.chrome.tabs.query = async () => [{ id: 9, url: one, incognito: true }];
  await nodes.send.click();
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
  assert.equal(nodes.status.className, "error");
  assert.equal(nodes.picker.hidden, true);
});

test("observed direct MIME types identify public extensionless media without offering partial streams or failed requests", () => {
  const records = [
    { name: "https://media.example.org/clip?id=1", contentType: "video/mp4", responseStatus: 200, encodedBodySize: 65536 },
    { name: "https://media.example.org/audio?id=2", contentType: "audio/mpeg", responseStatus: 200, encodedBodySize: 400 },
    { name: "https://media.example.org/subtitle?id=3", contentType: "text/vtt", responseStatus: 200 },
    { name: "https://media.example.org/download?id=4", contentType: "application/pdf", responseStatus: 200 },
    { name: "https://media.example.org/stream?id=5", contentType: "video/mp4", responseStatus: 206 },
    { name: "https://media.example.org/dash/000001.mp4", contentType: "video/mp4", responseStatus: 200 },
    { name: "https://media.example.org/login.mp4", contentType: "text/html", responseStatus: 200 },
    { name: "https://media.example.org/no.mp4", contentType: "application/json", responseStatus: 200 },
    { name: "https://media.example.org/stream.mse", contentType: "video/mp4", responseStatus: 200 }
  ].map(row => ({ ...row, initiatorType: "fetch" }));
  assert.deepEqual(pageResources([], records).map(row => row.kind), ["video", "audio", "subtitle", "file"]);
});

test("a later protected player suppresses the same resource even when a public element appeared first", () => {
  const rows = pageResources([
    mediaNode("VIDEO", { currentSrc: two }),
    mediaNode("VIDEO", { currentSrc: two, mediaKeys: {} }),
    mediaNode("AUDIO", { src: "https://media.example.org/song.webm" }),
    mediaNode("A", { href: one, checkVisibility: () => false })
  ]);
  assert.deepEqual(rows.map(row => row.kind), ["audio"]);
});

test("a successful rescan with no direct resources keeps user input and sends no media", async t => {
  const rows = [...examples];
  const { nodes, mock } = await resourcePopup(t, rows);
  await nodes.scan.click();
  await nodes["select-visible"].click();
  rows.length = 0;
  await nodes.rescan.click();
  assert.equal(nodes.picker.hidden, true);
  assert.equal(nodes.links.value, one);
  assert.match(nodes.status.textContent, /未找到/);
  assert.deepEqual(mock.calls.map(call => call.payload), [pingPayload]);
});

const website = "https://www.imsdn.cn/windows-11/win11-24h2";
const plain = (value, attrs = {}) => ({ parent: mediaNode("DIV", attrs), value });
const ed2k = "ed2k://|file|example.iso|5829044224|EF68EB4F1F5DC60EC76354786BC05C01|/";
const bt = "magnet:?xt=urn:btih:" + hash + "&dn=example.iso&xl=5829044224";
const thunder = value => "thunder://" + Buffer.from("AA" + value + "ZZ").toString("base64");

test("eD2k page results honor the native name and size limits before sending a mixed batch", () => {
  const file = (name, size = 1234) => ed2k.replace("example.iso", name).replace("5829044224", String(size));
  const invalid = [
    file("too-big.iso", 2 ** 38 + 1), file("C#sharp.iso"), file("COM1.exe"), file("con"),
    file("COM%C2%B9.iso"), file("Lpt5%20.7z"), file("CONIN$.iso"), file("CONOUT$.iso"),
    file("Nul.txt"), file("prn.txt"), file("aux.iso"), file("a%C2%85b.iso"),
    file("a%C2%9Fb.iso"), file("a%D8%9Cb.iso"), file("a%E2%80%A8b.iso"), file("a%E2%80%A9b.iso")
  ];
  for (const link of invalid) {
    assert.equal(candidate(link), null, link);
    assert.equal(candidate(thunder(link)), null, link);
  }
  const allowed = [one, bt, file("C%23sharp.iso", 2 ** 38), file("COM10.tar.gz"), file("LPT0")];
  const inputs = [...invalid, ...allowed, ...invalid.map(thunder)];
  const rows = pageResources(inputs.map(href => mediaNode("A", { href })));
  assert.deepEqual(rows.map(r => r.url), allowed);
  assert.deepEqual(prepare(rows.map(r => r.url).join("\n")).links, allowed);
});

async function downloadFields() {
  const html = await fixture("tests/imsdn-24h2.html");
  return Array.from(html.matchAll(/<div class="dl-link">([^<]+)<\/div>/g), ([, value]) =>
    value.replaceAll("&amp;", "&"));
}

test("the synthetic download fields resolve to four ISO rows with their original BT and eD2k URLs", async () => {
  const fields = await downloadFields();
  const rows = pageResources([], [], fields.map(value => plain(value)));
  assert.equal(fields.length, 8);
  assert.equal(rows.length, 4);
  assert.deepEqual(rows.map(row => row.bytes), [6449397760, 6557558784, 5749889024, 5829044224]);
  for (const [index, row] of rows.entries()) {
    assert.equal(row.kind, "file");
    assert.equal(row.url, fields[2 * index + 1]);
    assert.equal(row.pairedEd2k, fields[2 * index]);
    assert.equal(row.name, fields[2 * index].split("|")[2]);
  }
});

test("public anchors, attributes, copy buttons and inline text expose complete files without extra requests", () => {
  const button = (key, value) => mediaNode("BUTTON", { getAttribute: name => name === key ? value : null });
  const rows = pageResources([
    mediaNode("A", { href: thunder(one) }),
    button("data-clipboard-text", bt),
    button("data-url", "https://example.org/setup.msix"),
    button("data-copy", ed2k),
    mediaNode("A", { href: bt }),
    mediaNode("A", { href: "https://example.org/download?filename=app.zip" })
  ], [], [
    plain("下载：" + two + "，镜像： " + thunder(one) + "\n" + bt),
    plain("https://example.org/release.img"), plain("https://example.org/index.html")
  ]);
  assert.deepEqual(rows.map(row => row.url).sort(), [
    one, two, bt, "https://example.org/setup.msix", "https://example.org/download?filename=app.zip",
    "https://example.org/release.img"
  ].sort());
  assert.equal(rows.find(r => r.url === bt).pairedEd2k, ed2k);
});

test("pairing needs a complete unambiguous name and byte count, never a fabricated BT identifier", () => {
  for (const magnet of [
    bt.replace("example.iso", "other.iso"), bt.replace("5829044224", "5829044225"),
    bt.split("&xl")[0], bt.split("&dn")[0]
  ]) {
    const rows = pageResources([mediaNode("A", { href: ed2k }), mediaNode("A", { href: magnet })]);
    assert.deepEqual(rows.map(row => row.url), [ed2k, magnet]);
    assert(rows.every(row => !row.pairedEd2k));
  }
  const ambiguous = pageResources([], [], [plain(bt), plain(ed2k), plain(bt.replace(hash, "a".repeat(40)))]);
  assert.equal(ambiguous.length, 3);
  assert(ambiguous.every(row => !row.pairedEd2k));
  const standalone = pageResources([], [], [plain(ed2k), plain(thunder(ed2k))]);
  assert.deepEqual(standalone.map(row => row.url), [ed2k]);
  assert.equal(standalone[0].bytes, 5829044224);
});

test("the scanner skips private controls, non-rendered or editable text, scripts and credentials", () => {
  const forbidden = () => { throw new Error("private content was read"); };
  const privateContainer = selector => selector.includes("form") ? {} : null;
  const blocked = [{ hidden: true }, { isContentEditable: true }, { closest: privateContainer },
    ...["SCRIPT", "STYLE", "FORM", "INPUT", "TEXTAREA", "SELECT", "NOSCRIPT"].map(tagName => ({ tagName }))];
  const rows = pageResources([
    mediaNode("BUTTON", { closest: privateContainer, getAttribute: forbidden }),
    mediaNode("INPUT", { getAttribute: forbidden }),
    mediaNode("A", { href: "https://example.org/protected.mp4", closest: privateContainer })
  ], [], [
    ...blocked.map(attrs => plain(forbidden, attrs)),
    plain("https://example.org/demo.mp4?token=hidden"), plain("https://user:pwd@example.org/a.iso"),
    plain("https://example.org/page?redirect=https://example.org/nested.zip"),
    plain("https://example.org/license/data.iso"), plain("http://localhost/private.zip"),
    plain("https://example.org/keys/private.key"), plain("file:///private.zip"),
    plain("文本 " + bt + "&tr=" + encodeURIComponent("udp://127.1:80/announce")),
    plain(bt + "&ws=" + encodeURIComponent("http://localhost/hidden")), plain(one)
  ]);
  assert.deepEqual(rows.map(row => row.url), [one]);
});

test("manual eD2k and Thunder links send validated native targets, while automatic handoff stays HTTPS-only", async () => {
  const links = [ed2k, bt, one];
  const payloads = [];
  const runtime = { sendNativeMessage: async (_, payload) => { payloads.push(payload); return { ok: true }; } };
  const input = [ed2k, thunder(bt), thunder(one), thunder(ed2k)].join("\n");
  assert.equal(await sendLinks(input, runtime), 3);
  assert.deepEqual(payloads, [{ links }]);
  assert.equal(candidate(ed2k), ed2k);
  assert.equal(prepare(thunder("https://example.org/文件.iso")).links[0], "https://example.org/%E6%96%87%E4%BB%B6.iso");
  for (const value of [ed2k, bt, thunder(one)]) {
    assert.equal(captureUrl({ ...item, url: value, finalUrl: value, referrer: "" }, DEFAULT_RULES), null);
  }
});

test("invalid eD2k, nested Thunder, credential and non-public tracker URLs fail as a whole batch", async () => {
  const invalid = [
    ed2k.replace("example.iso", "../unsafe.iso"), ed2k.replace("example.iso", "%2e%2e%5cunsafe.iso"),
    ed2k.replace("example.iso", "file%0a.iso"), ed2k.replace("example.iso", "file%7c.iso"),
    ed2k.replace("5829044224", "0"), ed2k.replace("5829044224", "9007199254740992"),
    ed2k.replace("EF68", "XY"), ed2k + "|sources,127.0.0.1:4662|/", ed2k.replace("|file|", "|server|"),
    "thunder://not-valid", thunder(thunder(one)), thunder("javascript:alert(1)"),
    thunder("https://user:pw@example.org/private.zip"), thunder("http://127.1/private.iso"),
    thunder("https://example.org/app.zip?access_token=sensitive"), bt + "&TR=udp%3A%2F%2F127.1%3A123",
    bt + "&tr=" + encodeURIComponent("https://private.example.org/announce?passkey=secret"),
    bt.replace(hash, "abc"), bt + "&xt=urn:btih:wrong"
  ];
  for (const value of invalid) {
    assert.throws(() => prepare(one + "\n" + value), LinkError, value);
  }
  assert.deepEqual(pageResources([], [], invalid.map(value => plain(value))), []);
});

test("right-click and selected eD2k links preserve the exact file hash and never send the containing page", async t => {
  const mock = mockExtension();
  globalThis.chrome = mock.chrome;
  t.after(() => { delete globalThis.chrome; });
  await import("../extension/background.js?protocols");
  const tab = { id: 9, url: website };
  await mock.listeners.menu({ menuItemId: "pf-link", linkUrl: ed2k }, tab);
  await mock.listeners.menu({ menuItemId: "pf-selection", selectionText: thunder(bt) + "\n" + ed2k }, tab);
  await mock.listeners.menu({ menuItemId: "pf-selection", selectionText: ed2k + "|sources,private|/" }, tab);
  assert.deepEqual(mock.calls.map(call => call.payload), [{ links: [ed2k] }, { links: [bt, ed2k] }]);
  assert.equal(mock.badges.at(-1), "!");
});

test("latest HTTP failure or HTML/JSON response invalidates matching anchors and stale timing successes", () => {
  const good = { name: two, responseStatus: 200, contentType: "video/mp4", initiatorType: "video", encodedBodySize: 4096 };
  const nodes = [mediaNode("A", { href: two + "#film" })];
  for (const latest of [
    { responseStatus: 403 }, { contentType: "text/html; charset=UTF-8" },
    { contentType: "application/json" }, { contentType: "application/problem+json" }
  ]) {
    const bad = { ...good, ...latest, initiatorType: "fetch" };
    assert.deepEqual(pageResources(nodes, [good, bad], [plain(two)]), []);
    assert.deepEqual(pageResources(nodes, [bad, good]).map(row => row.url), [two]);
  }
});

test("a hidden duplicate cannot veto visible media, but a protected duplicate still wins", () => {
  const hidden = mediaNode("VIDEO", { src: two, hidden: true });
  for (const visible of [mediaNode("VIDEO", { src: two }), mediaNode("A", { href: two })]) {
    for (const nodes of [[visible, hidden], [hidden, visible]]) {
      assert.deepEqual(pageResources(nodes).map(row => row.url), [two]);
      assert.deepEqual(pageResources([...nodes, mediaNode("VIDEO", { src: two, mediaKeys: {} })]), []);
    }
  }
});

test("sort by active playback before limiting a crowded page to 100 rows", () => {
  const files = Array.from({ length: 100 }, (_, i) => mediaNode("SOURCE", { src: "/clip-" + i + ".mp4" }));
  const rows = pageResources([
    mediaNode("VIDEO", { src: "/trailer.mp4", paused: true }, files),
    mediaNode("VIDEO", { currentSrc: two, paused: false })
  ]);
  assert.equal(rows.length, 100);
  assert.equal(rows[0].url, two);
  assert.equal(rows[0].playing, true);
});

test("the unedited page URL opens the four-row picker with exact size and selectable protocols", async t => {
  const fields = await downloadFields();
  const records = pageResources([], [], fields.map(value => plain(value)));
  const { nodes, mock, scans } = await resourcePopup(t, records, website);
  await nodes.send.click();
  assert.equal(scans(), 1);
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
  assert.equal(nodes.results.children.length, 4);
  const text = el => [el.textContent, ...el.children.map(text)].join(" ");
  const first = nodes.results.children[0];
  assert.match(text(first), /zh-cn_falcon_demo_archive_set_1_x64\.iso/);
  assert.match(text(first), /6\.01 GiB/);
  assert.match(text(first), /BT/);
  assert.match(text(first), /eD2k/);
  assert.equal(nodes.send.disabled, true);
  await first.children[0].click();
  const last = nodes.results.children[3];
  await last.children[0].click();
  const protocol = last.children.find(child => child.listeners.change);
  assert(protocol, "each paired ISO needs its own protocol choice");
  protocol.value = "ed2k";
  protocol.listeners.change();
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload, { links: [fields[1], fields[6]] });
});

test("unsupported platforms can inspect and review a page locally without sending or requesting access", async t => {
  const { nodes, mock, scans } = await resourcePopup(t, examples, website, "android");
  await nodes.send.click();
  assert.equal(scans(), 1);
  await nodes.results.children[0].children[0].click();
  assert.equal(nodes.send.disabled, true);
  await nodes.review.click();
  assert.equal(nodes.links.value, two);
  assert.equal(nodes.send.disabled, true);
  assert.equal(mock.state.requests, 0);
  assert.deepEqual(mock.calls, []);
});

test("an ordinary web page with no matches is never the fallback download", async t => {
  const { nodes, mock, scans } = await resourcePopup(t, [], website);
  await nodes.scan.click();
  await nodes.send.click();
  assert(scans() >= 1);
  assert.match(nodes.status.textContent, /未找到/);
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
  nodes.links.value = ed2k;
  nodes.links.listeners.input();
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload, { links: [ed2k] });
});

test("a hash-only navigation invalidates selected rows before they reach the native host", async t => {
  const { nodes, mock } = await resourcePopup(t, examples, website + "#first");
  await nodes.scan.click();
  await nodes["select-visible"].click();
  mock.chrome.tabs.query = async () => [{ id: 9, url: website + "#second" }];
  await nodes.send.click();
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
  assert.match(nodes.status.textContent, /页面已变化/);
});

test("an eD2k choice survives filtering and rescanning only while the exact alternate is still present", async t => {
  const records = [{ url: bt, kind: "file", pairedEd2k: ed2k }];
  const { nodes, mock } = await resourcePopup(t, records, website);
  await nodes.scan.click();
  const protocol = () => nodes.results.children[0].children.find(child => child.listeners.change);
  await nodes["select-visible"].click();
  protocol().value = "ed2k";
  protocol().listeners.change();
  nodes["resource-search"].value = "ED2K iso";
  nodes["resource-search"].listeners.input();
  assert.equal(protocol().value, "ed2k");
  await nodes.rescan.click();
  assert.equal(protocol().value, "ed2k");
  assert.equal(nodes.links.value, ed2k);
  records[0].pairedEd2k = ed2k.replace("EF68", "0123");
  await nodes.rescan.click();
  assert.equal(nodes.send.disabled, true);
  assert.equal(protocol().value, "bt");
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
});

test("scan-and-review never adds a retyped current page to the selected download", async t => {
  const { nodes, mock } = await resourcePopup(t, [{ url: ed2k }], website);
  nodes.links.value = website;
  nodes.links.listeners.input();
  await nodes.send.click();
  await nodes["select-visible"].click();
  await nodes.review.click();
  assert.equal(nodes.links.value, ed2k);
  mock.chrome.tabs.query = async () => [{ id: 9, url: website + "#changed" }];
  await nodes.send.click();
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
});

test("private element exclusions cannot hide evidence of a protected duplicate on the page", () => {
  const protectedPlayer = mediaNode("VIDEO", {
    currentSrc: two, hidden: true, mediaKeys: {}, closest: selector => selector.includes("[hidden]") ? {} : null
  });
  assert.deepEqual(pageResources([mediaNode("A", { href: two }), protectedPlayer]), []);
});

test("relative file attributes and escaped or literal spaces in anchor filenames resolve consistently", () => {
  const rows = pageResources([
    mediaNode("BUTTON", { getAttribute: key => key === "data-download-url" ? "files/disk.iso" : null }),
    mediaNode("A", { href: "./release notes.pdf" }),
    mediaNode("A", { href: "./other%20notes.pdf" })
  ]);
  assert.deepEqual(rows.map(row => row.url), [
    "https://example.org/watch/files/disk.iso", "https://example.org/watch/release%20notes.pdf",
    "https://example.org/watch/other%20notes.pdf"
  ]);
});

test("failed, non-media timing records veto a matching URL regardless of its initiator type", () => {
  for (const initiatorType of ["img", "script", "iframe", undefined]) {
    assert.deepEqual(pageResources([mediaNode("A", { href: two })], [
      { name: two, initiatorType, responseStatus: 403, contentType: "text/html" }
    ]), []);
  }
});

test("context actions never inspect editable selection text, even if it looks like a download", async t => {
  const mock = mockExtension();
  globalThis.chrome = mock.chrome;
  t.after(() => { delete globalThis.chrome; });
  await import("../extension/background.js?editable");
  await mock.listeners.menu({
    menuItemId: "pf-selection", editable: true,
    get selectionText() { throw new Error("editable text was inspected"); }
  }, { id: 9, url: website });
  assert.deepEqual(mock.calls, []);
});

test("a tracked magnet cannot smuggle credentials under alternate key spellings", () => {
  const trackers = [
    "https://tracker.example.org/announce?authKey=private",
    "https://tracker.example.org/announce?sid=private",
    "https://tracker.example.org/announce?pass_key=private",
    "https://tracker.example.org/announce?X-API-Key=private"
  ];
  for (const tracker of trackers) {
    const link = bt + "&tr=" + encodeURIComponent(tracker);
    assert.equal(candidate(link), null);
    assert.deepEqual(pageResources([mediaNode("A", { href: link })]), []);
  }
});

test("display names and sizes in the picker come from the validated URI instead of untrusted scan metadata", async t => {
  const { nodes, mock } = await resourcePopup(t, [
    { url: bt, pairedEd2k: ed2k.replace("5829044224", "1"), name: "forged.iso", bytes: 1 },
    { url: ed2k, name: "fake.exe", bytes: 1 }
  ], website);
  await nodes.scan.click();
  assert.equal(nodes.results.children.length, 2);
  assert(nodes.results.children.every(row => !row.children.some(child => child.listeners.change)));
  nodes["resource-search"].value = "example.iso";
  nodes["resource-search"].listeners.input();
  assert.equal(nodes.results.children.length, 2);
  await nodes.results.children[1].children[0].click();
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload.links, [ed2k]);
});

test("resource search uses only a unique public filename on an unnamed endpoint", async t => {
  const paths = [
    "get?FILENAME=report.pdf&id=834712", "get?file=video.mp4", "get?download=lecture.epub",
    "setup.exe?filename=release-notes.pdf", "get?file=first.zip&filename=second.pdf",
    "export?file=report%2Fother.pdf", "get?download=unsafe%40example.org.zip"
  ];
  const records = paths.map(path => ({ url: "https://example.org/" + path, kind: "file", name: "forged.exe" }));
  const { nodes, mock } = await resourcePopup(t, records, website);
  await nodes.scan.click();
  const text = el => [el.textContent, ...el.children.map(text)].join(" ");
  const labels = nodes.results.children.map(text);
  for (const [index, name] of ["report.pdf", "video.mp4", "lecture.epub", "setup.exe"].entries()) {
    assert(labels[index].includes(name), name);
  }
  assert.doesNotMatch(labels.join(" "), /forged|release-notes|first\.zip|second\.pdf|other\.pdf|unsafe|834712/);
  assert(!nodes.results.children.some(row => /[?&]|834712/.test(row.children[1].title)));
  nodes["resource-search"].value = "report";
  nodes["resource-search"].listeners.input();
  assert.equal(nodes.results.children.length, 1);
  await nodes.results.children[0].children[0].click();
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload.links, [records[0].url]);
});

function interactivePage(items) {
  const state = { documentId: "doc-a", items, queries: [], hints: [] };
  state.inject = ({ target, func, args }) => {
    state.queries.push({ target, args });
    const result = runInNewContext("(" + func + ")(args[0], null, hints)", {
      args, URL, atob, TextEncoder, TextDecoder, hints: state.hints,
      location: new URL(website), document: { baseURI: website, querySelectorAll: () => state.items },
      getComputedStyle: () => ({ visibility: "visible" })
    });
    return [{ frameId: 0, documentId: state.documentId, result: structuredClone(result) }];
  };
  return state;
}
const rowText = node => [node.textContent, ...node.children.map(rowText)].join(" ");
const publicList = count => Array.from({ length: count }, (_, i) =>
  mediaNode("A", { href: "https://files.example.org/" + (i === 120 ? "archive.iso" : i + ".zip") }));

test("popup pages, resets search and size filters, and preserves selections across unseen pages", async t => {
  const page = interactivePage(publicList(150));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  page.hints = [{ url: page.items[120].href, status: 200, mime: "application/octet-stream", bytes: 15 * 1024 ** 2 }];
  await nodes.scan.click();
  assert.equal(nodes.results.children.length, 20);
  assert.match(nodes["resource-title"].textContent, /150/);
  await nodes.results.children[2].children[0].click();
  await nodes["resource-next"].click();
  assert.match(rowText(nodes.results.children[0]), /20\.zip/);
  await nodes["resource-prev"].click();
  assert(nodes.results.children[2].children[0].checked);
  nodes["resource-search"].value = "iSo";
  await nodes["resource-search"].listeners.input();
  assert.equal(nodes.results.children.length, 1);
  await nodes.results.children[0].children[0].click();
  nodes["resource-size"].value = "100";
  await nodes["resource-size"].listeners.change();
  assert.equal(nodes.results.children.length, 0);
  assert.equal(nodes.picker.hidden, false);
  assert.equal(nodes.send.disabled, false);
  await nodes["resource-reset"].click();
  assert.equal(nodes["resource-size"].value, "all");
  assert.equal(nodes["resource-search"].value, "");
  assert.equal(nodes.results.children.length, 20);
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload, { links: [page.items[2].href, page.items[120].href] });
  assert.equal(page.queries.at(-1).args[0].verify, true);
  assert.deepEqual(page.queries.at(-1).target.documentIds, ["doc-a"]);
});

test("popup rejects an expired selection after an in-document removal or same-URL navigation", async t => {
  const page = interactivePage(publicList(4));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  await nodes["select-visible"].click();
  page.items.pop();
  await nodes.send.click();
  assert.equal(nodes.status.className, "error");
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
  await nodes.rescan.click();
  await nodes["select-visible"].click();
  if (nodes.send.disabled) await nodes["select-visible"].click();
  await nodes.review.click();
  page.documentId = "doc-b";
  await nodes.send.click();
  assert.equal(nodes.status.className, "error");
  assert.deepEqual(mock.calls.map(c => c.payload), [pingPayload]);
});

test("popup switches grouped sources, keeps the selected URL after refresh and submits just that manifest", async t => {
  const cdn = "https://media.example.org/";
  const page = interactivePage([mediaNode("VIDEO", { currentSrc: cdn + "film.mp4", paused: false },
    ["film.mpd", "film.m3u8"].map(name => mediaNode("SOURCE", { src: cdn + name })))]);
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  assert.equal(nodes.results.children.length, 1);
  assert.match(rowText(nodes.results), /DASH/);
  assert.match(rowText(nodes.results), /HLS/);
  await nodes.playing.click();
  const select = nodes.results.children[0].children.find(c => c.listeners.change);
  select.value = select.children.find(c => /DASH/.test(c.textContent)).value;
  select.listeners.change();
  await nodes.rescan.click();
  assert.equal(nodes.links.value, cdn + "film.mpd");
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload, { links: [cdn + "film.mpd"] });
  assert.match(nodes.status.textContent, /画质/);
});

test("popup shows missing volume numbers and submits only the listed volumes as a group", async t => {
  const urls = ["001", "003"].map(n => "https://files.example.org/package.7z." + n);
  const page = interactivePage(urls.map(href => mediaNode("A", { href })));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  assert.equal(nodes.results.children.length, 1);
  assert.match(rowText(nodes.results), /缺.*002/);
  await nodes["select-visible"].click();
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload, { links: urls });
});

test("popup refuses an oversized cross-page selection as a unit, with scan-limit feedback", async t => {
  const page = interactivePage(publicList(3001));
  const { nodes } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  assert.equal(nodes["resource-limit"].hidden, false);
  for (let i = 0; i < 5; i++) {
    await nodes["select-visible"].click();
    await nodes["resource-next"].click();
  }
  await nodes["select-visible"].click();
  assert.equal(nodes.links.value.split("\n").length, 100);
  assert.match(nodes.status.textContent, /100/);
  assert.equal(nodes.status.className, "error");
  await nodes["clear-selection"].click();
  assert.equal(nodes.send.disabled, true);
});

test("a late page scan after leaving the picker cannot unlock an unrelated in-flight manual send", async t => {
  const page = interactivePage(publicList(30));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  const gate = Promise.withResolvers();
  const previous = mock.chrome.scripting.executeScript;
  mock.chrome.scripting.executeScript = async call => { await gate.promise; return previous(call); };
  const request = nodes["resource-next"].click();
  await flush();
  await nodes.back.click();
  nodes.links.value = two;
  nodes.links.listeners.input();
  const sent = Promise.withResolvers();
  mock.chrome.runtime.sendNativeMessage = async () => sent.promise;
  const sending = nodes.send.click();
  gate.resolve();
  await request;
  const locked = nodes.send.disabled;
  sent.resolve({ ok: true });
  await sending;
  assert.equal(locked, true);
  assert.equal(nodes.status.className, "success");
  assert.equal(nodes.picker.hidden, true);
});

test("rapid typing coalesces scans, and an old query cannot replace a newer filter", async t => {
  const page = interactivePage(publicList(150));
  const { nodes } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  const input = nodes["resource-search"];
  const pending = [];
  for (const term of ["a", "ar", "arc", "archive.iso"]) {
    input.value = term;
    pending.push(input.listeners.input());
    await flush();
  }
  await Promise.all(pending);
  assert.equal(page.queries.length, 2);
  assert.equal(nodes.results.children.length, 1);
  assert.match(rowText(nodes.results), /archive\.iso/);
  await nodes.rescan.click();
  assert.equal(input.value, "");
  assert.equal(nodes.results.children.length, 20);
});

test("two review passes recheck both the previous and the latest page choice before sending", async t => {
  const page = interactivePage(publicList(3));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  for (const index of [0, 2]) {
    await nodes.scan.click();
    await nodes.results.children[index].children[0].click();
    await nodes.review.click();
  }
  page.items[0].hidden = true;
  await nodes.send.click();
  assert.equal(nodes.status.className, "error");
  assert.deepEqual(mock.calls.map(call => call.payload), [pingPayload]);
});

test("the popup preserves the first selection when a second page exceeds the encoded 128 KiB batch", async t => {
  const urls = Array.from({ length: 22 }, (_, i) => "https://files.example.org/" + "z".repeat(7300) + i + ".zip");
  const page = interactivePage(urls.map(href => mediaNode("A", { href })));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  await nodes["select-visible"].click();
  const previous = nodes.links.value.split("\n");
  assert(previous.length > 0 && previous.length < urls.length);
  await nodes["resource-next"].click();
  await nodes["select-visible"].click();
  assert.equal(nodes.status.className, "error");
  assert.match(nodes.status.textContent, /128/);
  assert.deepEqual(nodes.links.value.split("\n"), previous);
  assert.deepEqual(mock.calls.map(call => call.payload), [pingPayload]);
});

test("a same-address reload between verification and delivery invalidates the popup document", async t => {
  const page = interactivePage(publicList(2));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  await nodes["select-visible"].click();
  const inject = mock.chrome.scripting.executeScript;
  mock.chrome.scripting.executeScript = async call => {
    const packet = await inject(call);
    mock.listeners.tabUpdate?.(9, { status: "loading" });
    return packet;
  };
  await nodes.send.click();
  assert.equal(nodes.status.className, "error");
  assert.deepEqual(mock.calls.map(call => call.payload), [pingPayload]);
});

test("the popup restores a still-present source before selection and the play control selects the actual stream", async t => {
  const cdn = "https://media.example.org/";
  const page = interactivePage([mediaNode("VIDEO", { currentSrc: cdn + "film.mp4", paused: false },
    [mediaNode("SOURCE", { src: cdn + "film.mpd" })])]);
  const { nodes } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  const getMenu = () => nodes.results.children[0].children.find(c => c.listeners.change);
  const menu = getMenu();
  nodes.results.scrollTop = 77;
  menu.value = menu.children.find(c => /DASH/.test(c.textContent)).value;
  menu.listeners.change();
  assert.equal(nodes.results.scrollTop, 77);
  await nodes.rescan.click();
  await nodes["select-visible"].click();
  assert.equal(nodes.links.value, cdn + "film.mpd");
  await nodes.playing.click();
  assert.equal(nodes.links.value, cdn + "film.mp4");
  assert.equal(getMenu().value, "0");
});

test("same-named HLS options expose distinct resolutions before the filename and select the exact playlist", async t => {
  const cdn = "https://media.example.org/concert/";
  const links = ["master.m3u8", "720p/index.m3u8", "1080p/index.m3u8", "manifest.mpd"].map(path => cdn + path);
  const page = interactivePage(links.map(href => mediaNode("A", { href })));
  const { nodes, mock } = await resourcePopup(t, page.inject, website);
  await nodes.scan.click();
  assert.equal(nodes.results.children.length, 1);
  const source = () => nodes.results.children[0].children.find(el => el.listeners.change);
  await nodes["select-visible"].click();
  for (const [quality, target] of [["720p", links[1]], ["1080p", links[2]]]) {
    const select = source();
    const match = select.children.filter(option => option.textContent.startsWith(quality) && /HLS/.test(option.textContent));
    assert.equal(match.length, 1);
    select.value = match[0].value;
    select.listeners.change();
    assert.equal(nodes.links.value, target);
    assert.match(rowText(nodes.results.children[0].children[1]), new RegExp(quality));
  }
  await nodes.send.click();
  assert.deepEqual(mock.calls.at(-1).payload, { links: [links[2]] });
});
