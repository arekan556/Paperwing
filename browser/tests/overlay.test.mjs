import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createContext, runInContext, runInNewContext } from "node:vm";
import { visibleMedia } from "../extension/common.js";

const source = await readFile(new URL("../extension/overlay.js", import.meta.url), "utf8");
const video = { url: "https://cdn.example.org/%E6%97%A5%E8%90%BD.mp4?quality=720p&id=27",
  kind: "video", playing: true, bytes: 2097152, width: 1920, height: 1080 };
const audio = { url: "https://example.org/track.flac", kind: "audio", bytes: 16384 };
const subtitle = { url: "https://example.org/track.vtt", kind: "subtitle", language: "zh-Hans" };
const pair = { url: "magnet:?xt=urn:btih:" + "ab".repeat(20) + "&dn=archive.iso&xl=1073741824",
  kind: "file", name: "archive.iso", bytes: 1073741824,
  pairedEd2k: "ed2k://|file|archive.iso|1073741824|" + "cd".repeat(16) + "|/" };
const rows = [video, audio, subtitle, pair];
const flush = () => new Promise(resolve => setImmediate(resolve));

class Events {
  listeners = new Map();
  addEventListener(type, fn) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(fn);
  }
  removeEventListener(type, fn) { this.listeners.get(type)?.delete(fn); }
  fire(type, props = {}) {
    const event = { type, target: this, isTrusted: true, button: 0, isPrimary: true,
      preventDefault() {}, stopPropagation() {}, ...props };
    for (const fn of this.listeners.get(type) || []) fn(event);
  }
}

class Element extends Events {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
  }
  children = [];
  attrs = {};
  className = "";
  style = {};
  text = "";
  get isConnected() { return this.tagName === "HTML" || !!this.parentNode?.isConnected; }
  get textContent() { return this.text + this.children.map(n => n.textContent).join(""); }
  set textContent(text) { this.text = String(text); this.replaceChildren(); }
  setAttribute(key, value) { this.attrs[key] = String(value); }
  getAttribute(key) { return this.attrs[key]; }
  append(...nodes) {
    for (const node of nodes) {
      node.remove();
      node.parentNode = this;
      this.children.push(node);
    }
  }
  replaceChildren(...nodes) {
    for (const node of this.children) node.parentNode = null;
    this.children = [];
    this.append(...nodes);
  }
  remove() {
    if (this.parentNode) this.parentNode.children = this.parentNode.children.filter(node => node !== this);
    this.parentNode = null;
  }
  focus() {
    let root = this;
    while (root.parentNode && root.tagName !== "SHADOW") root = root.parentNode;
    root.activeElement = this;
  }
  setPointerCapture(id) { this.captured = id; }
  animate(frames, options) {
    this.animation = { frames, options, currentTime: 0, cancel() { this.cancelled = true; } };
    return this.animation;
  }
  get offsetWidth() { return Math.min(parseFloat(this.style.maxWidth) || Infinity, this.className === "panel" ? 388 : 104); }
  get offsetHeight() { return this.className === "panel" ? 430 : 38; }
  getBoundingClientRect() {
    return { left: parseInt(this.style.left), top: parseInt(this.style.top),
      width: this.offsetWidth, height: this.offsetHeight };
  }
  all(cls) {
    return [...(this.className.split(" ").includes(cls) ? [this] : []),
      ...this.children.flatMap(child => child.all(cls))];
  }
}

function page(initial = rows, { frame = false, url = "https://example.org/list" } = {}) {
  const document = Object.assign(new Events(), { documentElement: new Element("html"), hidden: false });
  const shadows = new WeakMap();
  const messages = new Set();
  const timers = new Map();
  let time = 10000, timer = 0;
  const state = { document, rows: initial, scans: 0, sent: [], roots: [], restored: [],
    message: op => { for (const fn of messages) fn({ op }); },
    async advance(ms = 5000) {
      const until = time + ms;
      await flush();
      while (timers.size) {
        const [id, next] = [...timers.entries()].sort((a, b) => a[1].at - b[1].at)[0];
        if (next.at > until) break;
        timers.delete(id);
        time = next.at;
        next.fn();
        await flush();
      }
      time = until;
    },
    inject: () => runInContext(source, world),
    get host() { return document.documentElement.children[0]; },
    get root() { return this.roots.at(-1); },
    get mounted() { return document.documentElement.children.length; },
    all(cls) { return this.root.all(cls); },
    one(cls) {
      const found = this.all(cls)[0];
      assert(found, "missing " + cls);
      return found;
    },
    click(cls, props) { this.one(cls).fire("click", props); }
  };
  document.createElement = tag => {
    const node = new Element(tag);
    node.attachShadow = opts => {
      assert.equal(opts.mode, "closed");
      const root = new Element("shadow");
      root.parentNode = node;
      shadows.set(node, root);
      state.roots.push(root);
      return root;
    };
    return node;
  };
  document.createElementNS = (_, tag) => new Element(tag);
  function observer(key) {
    return class {
      constructor(fn) { this.notify = fn; state[key] = this; }
      observe() { this.live = true; }
      disconnect() { this.live = false; }
    };
  }
  const window = Object.assign(new Events(), {
    innerWidth: 1200, innerHeight: 800, navigation: new Events(), location: new URL(url)
  });
  window.top = frame ? {} : window;
  window.location.assign = url => state.restored.push(url);
  const runtime = {
    id: "test-extension",
    onMessage: { addListener: fn => messages.add(fn), removeListener: fn => messages.delete(fn) },
    async sendMessage(message) {
      if (message.op === "pf-overlay-scan") {
        state.scans++;
        assert(Object.keys(message).every(key => key === "op" || key === "view"));
        return state.scanReply ? state.scanReply(structuredClone(message.view || {})) :
          { ok: true, rows: structuredClone(state.rows), intercept: state.intercept };
      }
      state.sent.push(structuredClone(message));
      return state.sendReply ? state.sendReply() : { ok: true, count: message.links.length };
    }
  };
  const dom = { openOrClosedShadowRoot: node => shadows.get(node) };
  const createWorld = runtime => createContext({
    window, location: window.location, document, chrome: { runtime, dom }, URL, TextDecoder, TextEncoder, atob,
    MutationObserver: observer("mutations"), PerformanceObserver: observer("resources"),
    CSSStyleSheet: class { replaceSync(css) { this.css = css; } },
    Date: { now: () => time },
    setTimeout: (fn, delay = 0) => { timers.set(++timer, { at: time + delay, fn }); return timer; },
    clearTimeout: id => timers.delete(id)
  });
  let world = createWorld(runtime);
  state.reload = () => {
    const fresh = { ...state.runtime };
    delete state.runtime.id;
    world = createWorld(fresh);
    state.runtime = fresh;
    state.inject();
  };
  Object.assign(state, { runtime, messages, window });
  state.inject();
  return state;
}

test("overlay is isolated, top-frame only and inert on an empty page", async () => {
  assert.doesNotMatch(source, /innerHTML|outerHTML|\beval\s*\(|postMessage|document\.querySelector/);
  for (const options of [{ frame: true }, { url: "file:///demo.html" }]) {
    const app = page(rows, options);
    await app.advance();
    assert.equal(app.messages.size, 0);
    assert.equal(app.scans, 0);
  }
  const app = page([]);
  app.inject();
  await app.advance();
  assert.equal(app.scans, 1);
  assert.equal(app.mounted, 0);
  assert.equal(app.messages.size, 1);
  app.rows = [...rows, video, { url: "javascript:alert(0)" }];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.mounted, 1);
  assert.equal(app.host.textContent, "");
  assert.deepEqual(app.host.attrs, { "data-pf-resource-layer": "1" });
  assert.equal(app.one("trigger").textContent, "资源 · 4");
  assert.equal(app.one("panel").getAttribute("aria-label"), "Paperwing 页面资源");
  assert(app.one("panel").hidden);
  app.click("trigger");
  assert.equal(app.all("item").length, 4);
  for (const text of ["日落.mp4", "播放中", "1920 × 1080", "2 MiB", "cdn.example.org",
    "16 KiB", "zh-Hans", "archive.iso", "1 GiB", "BT 磁力", "eD2k"]) {
    assert(app.one("panel").textContent.includes(text), text);
  }
  assert.doesNotMatch(app.one("panel").textContent, /https?:|magnet:|ed2k:|id=27/);
  assert.deepEqual(app.sent, []);
  app.rows = [];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.mounted, 0);
});

test("only trusted single and batch actions send, including explicit source choices", async () => {
  const app = page();
  await app.advance();
  app.click("trigger");
  app.click("playing");
  assert.equal(app.one("check").checked, true);
  app.click("filter-file");
  app.click("select");
  assert.equal(app.all("item").length, 1);
  const protocol = app.one("protocol");
  protocol.value = "ed2k";
  protocol.fire("change");
  assert.match(app.one("summary").textContent, /已选 2.*1 项/);
  app.click("send", { isTrusted: false });
  app.click("download", { isTrusted: false });
  app.message("pf-overlay-send");
  assert.deepEqual(app.sent, []);
  app.click("send");
  app.click("send");
  await flush();
  assert.deepEqual(app.sent, [{ op: "pf-overlay-send", links: [video.url, pair.pairedEd2k] }]);
  assert.match(app.one("result").textContent, /已发送 2 项/);
  assert(app.one("send").disabled);
  app.click("filter-all");
  app.click("invert");
  app.click("filter-video");
  app.click("invert");
  assert.match(app.one("summary").textContent, /已选 3/);
  app.sendReply = () => { throw new Error("private reply"); };
  app.click("download");
  await flush();
  assert.deepEqual(app.sent[1], { op: "pf-overlay-send", links: [video.url] });
  assert.match(app.one("result").textContent, /失败/);
  assert.doesNotMatch(app.one("result").textContent, /private/);
  assert.equal(app.one("send").disabled, false);
});

test("refresh preserves valid selection, prevents silent source changes and stale submissions", async () => {
  const app = page([pair, audio]);
  await app.advance();
  app.click("trigger");
  app.click("select");
  const protocol = app.one("protocol");
  protocol.value = "ed2k";
  protocol.fire("change");
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.one("protocol"), protocol);
  const stale = app.one("download");
  app.rows = [{ ...pair, pairedEd2k: pair.pairedEd2k.replace("archive", "other") }, audio];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.all("protocol").length, 0);
  assert.equal(app.all("check")[0].checked, false);
  assert.equal(app.all("check")[1].checked, true);
  stale.fire("click");
  assert.deepEqual(app.sent, []);
  app.click("send");
  await flush();
  assert.deepEqual(app.sent[0].links, [audio.url]);
  app.window.location.pathname = "/another";
  app.click("download");
  assert.equal(app.sent.length, 1);
});

test("mutations and resource events coalesce, ignore self, pause in background and clean up", async () => {
  const app = page([]);
  await app.advance();
  app.rows = [audio];
  for (let i = 0; i < 300; i++) {
    app.mutations.notify([{ type: "childList", addedNodes: [new Element("a")], removedNodes: [] }]);
    app.resources.notify({ getEntries: () => [{ initiatorType: "fetch" }] });
  }
  await app.advance();
  assert.equal(app.scans, 2);
  app.mutations.notify([{ type: "childList", addedNodes: [app.host], removedNodes: [] }]);
  await app.advance();
  assert.equal(app.scans, 2);
  app.document.hidden = true;
  app.document.fire("loadedmetadata");
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.scans, 2);
  app.document.hidden = false;
  app.document.fire("visibilitychange");
  await app.advance();
  assert.equal(app.scans, 3);
  app.document.fire("play");
  await app.advance();
  app.window.fire("pageshow");
  await app.advance();
  assert.equal(app.scans, 5);
  app.message("pf-overlay-refresh");
  app.message("pf-overlay-stop");
  await app.advance();
  assert.equal(app.mounted, 0);
  assert.equal(app.scans, 5);
  assert.equal(app.messages.size, 0);
  assert(!app.resources.live && !app.mutations.live);
  app.inject();
  await app.advance();
  assert.equal(app.mounted, 1);
});

test("dragging, keyboard collapse, page dismissal and SPA navigation", async () => {
  const app = page();
  await app.advance();
  const trigger = app.one("trigger");
  trigger.fire("pointerdown", { clientX: 1140, clientY: 300, pointerId: 1 });
  trigger.fire("pointermove", { clientX: -80, clientY: -40, pointerId: 1 });
  trigger.fire("pointerup", { pointerId: 1 });
  trigger.fire("click", { detail: 1 });
  assert(app.one("panel").hidden);
  assert(parseInt(trigger.style.left) >= 0 && parseInt(trigger.style.top) >= 0);
  app.click("trigger", { detail: 0 });
  assert(!app.one("panel").hidden);
  app.root.fire("keydown", { key: "Escape" });
  assert(app.one("panel").hidden);
  assert.equal(app.root.activeElement, trigger);
  app.click("trigger");
  app.click("dismiss");
  app.message("pf-overlay-refresh");
  app.inject();
  await app.advance();
  assert.equal(app.mounted, 0);
  app.window.location.pathname = "/next";
  app.window.navigation.fire("currententrychange");
  await app.advance();
  assert.equal(app.mounted, 1);
  assert.deepEqual(app.sent, []);
});

test("pending scans cannot resurrect a previous page or a stopped script", async () => {
  const app = page();
  let resolve;
  app.scanReply = () => new Promise(done => { resolve = done; });
  await app.advance();
  app.window.location.hash = "#other";
  app.window.fire("hashchange");
  resolve({ ok: true, rows });
  await flush();
  assert.equal(app.mounted, 0);
  await app.advance();
  assert.equal(app.scans, 2);
  app.message("pf-overlay-stop");
  resolve({ ok: true, rows });
  await app.advance();
  assert.equal(app.mounted, 0);
});

function follow(app, href, event = {}, blocked = "") {
  const anchor = new Element("a");
  anchor.parentNode = app.document.documentElement;
  anchor.setAttribute("href", href);
  anchor.closest = selector => selector === "a[href]" || (blocked && selector.includes(blocked)) ? anchor : null;
  let prevented = false;
  app.document.fire("click", { target: anchor, detail: 1, cancelable: true,
    preventDefault() { prevented = true; }, ...event });
  return prevented;
}
const wrap = link => "thunder://" + Buffer.from("AA" + link + "ZZ").toString("base64");

// The real page scanner is serialized by Chromium in an isolated world.
function scanLinks(hrefs) {
  const anchors = hrefs.map(href => ({ tagName: "A", href, getClientRects: () => [{}], hasAttribute: () => false }));
  return runInNewContext("(" + visibleMedia + ")(true)", {
    URL, TextEncoder, TextDecoder, atob,
    document: { baseURI: "https://example.org/", querySelectorAll: () => anchors },
    getComputedStyle: () => ({ visibility: "visible" })
  });
}

function pagedOverlay(links, hints = []) {
  const app = page([]);
  app.links = links;
  app.views = [];
  app.scanReply = view => {
    app.views.push(view);
    const anchors = app.links.map(href => ({
      tagName: "A", href, getClientRects: () => [{}], hasAttribute: () => false
    }));
    const result = runInNewContext("(" + visibleMedia + ")(view, null, hints)", {
      URL, TextEncoder, TextDecoder, atob, view: { ...view, automatic: app.intercept }, hints,
      document: { baseURI: "https://example.org/", querySelectorAll: () => anchors },
      getComputedStyle: () => ({ visibility: "visible" })
    });
    return { ok: true, ...structuredClone(result), intercept: app.intercept };
  };
  return app;
}

test("overlay filters before pagination, resets empty matches and sends only retained cross-page choices", async () => {
  const links = Array.from({ length: 150 }, (_, i) =>
    "https://files.example.org/" + (i === 120 ? "archive.iso" : i + ".zip"));
  const app = pagedOverlay(links, [{ url: links[120], status: 200, mime: "", bytes: 1024 ** 2 }]);
  await app.advance();
  assert.equal(app.one("trigger").textContent, "资源 · 150");
  app.click("trigger");
  assert.equal(app.all("item").length, 20);
  app.one("check").checked = true;
  app.one("check").fire("change");
  app.click("next");
  await app.advance();
  assert.equal(app.one("name").textContent, "20.zip");
  app.one("search").value = "ISo";
  app.one("search").fire("input");
  await app.advance();
  assert.equal(app.all("item").length, 1);
  assert.equal(app.one("name").textContent, "archive.iso");
  app.click("select");
  app.one("size").value = "10";
  app.one("size").fire("change");
  await app.advance();
  assert.equal(app.all("item").length, 0);
  assert.equal(app.one("empty").hidden, false);
  assert.match(app.one("summary").textContent, /已选 2/);
  app.click("reset");
  await app.advance();
  assert.equal(app.one("search").value, "");
  assert.equal(app.one("size").value, "all");
  assert.equal(app.one("check").checked, true);
  app.click("send");
  await flush();
  assert.deepEqual(app.sent, [{ op: "pf-overlay-send", links: [links[0], links[120]] }]);
  assert.equal(app.one("send").disabled, true);
  assert.equal(app.host.textContent, "");
});

test("overlay lists a movie once and uses the explicit DASH alternative after a fresh scan", async () => {
  const links = ["movie-1080p.mp4", "movie.m3u8", "movie.mpd"].map(file => "https://cdn.example.org/" + file);
  const app = pagedOverlay([...links, links[0] + "#t=4"]);
  await app.advance();
  app.click("trigger");
  assert.equal(app.all("item").length, 1);
  const menu = app.one("source");
  const dash = menu.children.find(node => node.textContent.includes("DASH"));
  assert(dash);
  menu.value = dash.value;
  menu.fire("change");
  app.click("select");
  app.message("pf-overlay-refresh");
  await app.advance();
  app.click("send");
  await flush();
  assert.deepEqual(app.sent[0].links, [links[2]]);
  assert.match(app.one("result").textContent, /画质/);
  app.click("select");
  app.links = [links[0]];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.one("check").checked, false);
  assert.equal(app.one("send").disabled, true);
});

test("overlay shows a missing volume without offering it, and verifies current selection on filter changes", async () => {
  const links = ["kit.part01.rar", "kit.part03.rar", "readme.pdf"].map(file => "https://cdn.example.org/" + file);
  const app = pagedOverlay(links);
  await app.advance();
  app.click("trigger");
  assert.equal(app.all("item").length, 2);
  assert.match(app.one("item").textContent, /缺.*02/);
  app.click("download");
  await flush();
  assert.deepEqual(app.sent[0].links, links.slice(0, 2));
  app.click("select");
  app.links = [links[2]];
  app.click("filter-file");
  await app.advance();
  assert.match(app.one("summary").textContent, /已选 1/);
  app.click("send");
  await flush();
  assert.deepEqual(app.sent[1].links, [links[2]]);
});

test("overlay blocks oversized batches, reports scan clipping and clears all selections on navigation", async () => {
  const app = pagedOverlay(Array.from({ length: 3001 }, (_, i) => "https://files.example.org/" + i + ".zip"));
  await app.advance();
  app.click("trigger");
  assert.equal(app.one("limit").hidden, false);
  for (let i = 0; i < 5; i++) {
    app.click("select");
    app.click("next");
    await app.advance();
  }
  app.click("select");
  assert.equal(app.one("check").checked, false);
  assert.match(app.one("result").textContent, /100/);
  app.window.location.pathname = "/new";
  app.window.navigation.fire("currententrychange");
  await app.advance();
  app.click("trigger");
  assert.equal(app.one("send").disabled, true);
  assert.equal(app.one("name").textContent, "0.zip");
  assert.deepEqual(app.sent, []);
});

test("filtering never grants or loses interception authority for previously validated protocol clicks", async () => {
  const files = Array.from({ length: 24 }, (_, i) => "https://files.example.org/" + i + ".zip");
  const app = pagedOverlay([...files, pair.url, pair.pairedEd2k]);
  app.intercept = true;
  await app.advance();
  app.click("trigger");
  app.one("search").value = "0.zip";
  app.one("search").fire("input");
  await app.advance();
  assert.equal(follow(app, pair.pairedEd2k), true);
  await flush();
  assert.deepEqual(app.sent[0].links, [pair.pairedEd2k]);
  app.links = files;
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(follow(app, pair.pairedEd2k), false);
  assert.equal(follow(app, files[0]), false);
});

test("an automatic refresh preserves an unsubmitted video option and warns about a vanished selection", async () => {
  const links = ["film.mp4", "film.mpd"].map(name => "https://media.example.org/" + name);
  const app = pagedOverlay(links);
  await app.advance();
  app.click("trigger");
  const source = app.one("source");
  source.value = source.children.find(c => /DASH/.test(c.textContent)).value;
  source.fire("change");
  const picked = app.one("source");
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.one("source") === picked, true);
  app.click("select");
  app.links = [links[0]];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.one("send").disabled, true);
  assert.match(app.one("result").textContent, /已移除.*1/);
  assert.deepEqual(app.sent, []);
});

test("disappearing categories reset automatically and no stale click can reuse the old filter", async () => {
  const links = ["film.mp4", "book.pdf"].map(name => "https://media.example.org/" + name);
  const app = pagedOverlay(links);
  await app.advance();
  app.click("trigger");
  app.click("filter-video");
  await app.advance();
  const stale = app.one("download");
  app.links = [links[1]];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.one("filter-all").getAttribute("aria-pressed"), "true");
  assert.equal(app.one("name").textContent, "book.pdf");
  stale.fire("click");
  assert.deepEqual(app.sent, []);
});

test("the overlay preserves the first page when the second would exceed 128 KiB", async () => {
  const urls = Array.from({ length: 22 }, (_, i) => "https://files.example.org/" + "z".repeat(7300) + i + ".zip");
  const app = pagedOverlay(urls);
  await app.advance();
  app.click("trigger");
  app.click("select");
  const count = app.all("item").length;
  app.click("next");
  await app.advance();
  app.click("select");
  assert.match(app.one("result").textContent, /128/);
  assert.equal(app.one("check").checked, false);
  app.click("send");
  await flush();
  assert.deepEqual(app.sent[0].links, urls.slice(0, count));
});

test("overlay stays inside the scrollable viewport at narrow sizes and after dragging", async () => {
  const app = page();
  await app.advance();
  app.click("trigger");
  const panel = app.one("panel");
  for (const width of [1280, 360, 320, 290, 960]) {
    app.window.innerWidth = width;
    app.document.documentElement.clientWidth = width - 15;
    app.window.fire("resize");
    const fits = () => parseInt(panel.style.left) >= 8 &&
      parseInt(panel.style.left) + panel.offsetWidth <= app.document.documentElement.clientWidth - 8;
    assert(fits(), "panel clipped by scrollbar at " + width);
    const handle = app.one("handle");
    handle.fire("pointerdown", { clientX: 30, clientY: 60, pointerId: 7 });
    handle.fire("pointermove", { clientX: 2000, clientY: 70, pointerId: 7 });
    handle.fire("pointerup", { pointerId: 7 });
    assert(fits(), "panel clipped after drag at " + width);
  }
});

test("overlay shows the HLS resolution first, even if every child is called index.m3u8", async () => {
  const url = "https://files.example.org/show/";
  const links = ["master.m3u8", "720p/index.m3u8", "1080p/index.m3u8"].map(name => url + name);
  const app = pagedOverlay(links);
  await app.advance();
  app.click("trigger");
  const select = app.one("source");
  assert.match(select.children[1].textContent, /^720p.*HLS/);
  assert.match(select.children[2].textContent, /^1080p.*HLS/);
  select.value = select.children[2].value;
  select.fire("change");
  assert.match(app.one("details").textContent, /1080p/);
  app.click("download");
  await flush();
  assert.deepEqual(app.sent[0].links, [links[2]]);
});

test("searching another category dismisses the previous media confirmation instead of covering file results", async () => {
  const app = pagedOverlay(["concert/master.m3u8", "kit.7z.001", "kit.7z.003"].map(name => "https://files.example.org/" + name));
  await app.advance();
  app.click("trigger");
  app.click("download");
  await flush();
  assert.equal(app.one("feedback").hidden, false);
  app.click("filter-file");
  await app.advance();
  assert.equal(app.one("feedback").hidden, true);
  assert.match(app.one("details").textContent, /缺 002/);
});

test("overlay names prioritize the file path before any public filename selector", async () => {
  const paths = ["get?FILENAME=report.pdf&id=834712", "get?file=video.mp4", "get?download=lecture.epub",
    "setup.exe?filename=release-notes.pdf", "get?file=first.zip&filename=second.pdf"];
  const app = page(scanLinks(paths.map(path => "https://example.org/" + path)));
  await app.advance();
  app.click("trigger");
  const names = app.all("name").map(node => node.textContent);
  assert.deepEqual(names.slice(0, 4), ["report.pdf", "video.mp4", "lecture.epub", "setup.exe"]);
  assert.doesNotMatch(app.one("panel").textContent, /release-notes|first\.zip|second\.pdf|834712|FILENAME/);
  assert.equal(app.host.textContent, "");
});

test("paired Thunder anchors retain the exact wrapped target without authorizing the other transport", async () => {
  for (const [primary, secondary] of [[false, true], [true, false], [true, true], [false, false]]) {
    const links = [primary ? wrap(pair.url) : pair.url, secondary ? wrap(pair.pairedEd2k) : pair.pairedEd2k];
    const entries = scanLinks(links);
    assert.equal(entries.length, 1);
    const app = page(entries);
    app.intercept = true;
    await app.advance();
    for (const [index, target] of [pair.url, pair.pairedEd2k].entries()) {
      if (!links[index].startsWith("thunder:")) assert.equal(follow(app, wrap(target)), false);
      assert.equal(follow(app, links[index]), true, links[index]);
      await flush();
      assert.deepEqual(app.sent.at(-1), { op: "pf-overlay-send", links: [target], intercepted: true });
    }
    assert.equal(app.sent.length, 2);
    assert.equal(follow(app, wrap(pair.pairedEd2k.replace("archive.iso", "changed.iso"))), false);
  }
});

test("a rescan discards obsolete Thunder flags and recovers the exact paired wrapper on failure", async () => {
  const primary = wrap(pair.url);
  const secondary = wrap(pair.pairedEd2k);
  const app = page(scanLinks([primary, pair.pairedEd2k]));
  app.intercept = true;
  await app.advance();
  app.rows = scanLinks([pair.url, secondary]);
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(follow(app, primary), false);
  app.sendReply = () => ({ ok: false });
  assert.equal(follow(app, secondary), true);
  await flush();
  assert.deepEqual(app.sent, [{ op: "pf-overlay-send", links: [pair.pairedEd2k], intercepted: true }]);
  app.click("restore");
  assert.deepEqual(app.restored, [secondary]);
});

test("magnet and wrapped anchors normalize only URL fragments and preserve exact fallback links", async () => {
  for (const [raw, target] of [[pair.url + "#go", pair.url], [wrap(audio.url + "#go"), audio.url],
    [wrap(pair.url + "#section"), pair.url]]) {
    const app = page(scanLinks([raw]));
    app.intercept = true;
    app.sendReply = () => ({ ok: false });
    await app.advance();
    assert.equal(follow(app, raw), true, raw);
    await flush();
    assert.deepEqual(app.sent, [{ op: "pf-overlay-send", links: [target], intercepted: true }]);
    app.click("restore");
    assert.deepEqual(app.restored, [raw]);
  }
  const app = page(scanLinks([pair.url, wrap(audio.url), pair.pairedEd2k]));
  app.intercept = true;
  await app.advance();
  for (const raw of [pair.url + "&tr=https://test.invalid/announce#go", pair.pairedEd2k + "#go",
    wrap(audio.url + "?id=other#go"), wrap(audio.url.replace("https://", "https://name@") + "#go")]) {
    assert.equal(follow(app, raw), false, raw);
  }
  assert.deepEqual(app.sent, []);
});

test("interception requires automatic mode, a recent eligible anchor and a trusted primary click", async () => {
  const app = page();
  await app.advance();
  assert.equal(follow(app, pair.url), false);
  app.intercept = true;
  app.message("pf-overlay-refresh");
  await app.advance();
  for (const props of [{ shiftKey: true }, { metaKey: true }, { ctrlKey: true }, { altKey: true },
    { isTrusted: false }, { defaultPrevented: true }, { button: 1 }, { button: 2 }, { detail: 0 },
    { cancelable: false }, { target: new Element("button") }]) {
    assert.equal(follow(app, pair.url, props), false);
  }
  for (const blocked of ["button", "form", "data-private", "data-no-sniff"]) {
    assert.equal(follow(app, pair.url, {}, blocked), false);
  }
  for (const href of [video.url, audio.url, wrap(audio.url), "thunder://*invalid",
    pair.url + "&tr=https://example.org/other", pair.pairedEd2k.replace("archive", "different"),
    "blob:https://example.org/id", "qmsoft://download", "https://example.org/QQPCDownload123.exe",
    "data:text/html,secret", "magnet:?xt=unrecognized", "", null]) {
    assert.equal(follow(app, href), false);
  }
  assert.deepEqual(app.sent, []);
  for (const href of [pair.url, pair.pairedEd2k]) {
    assert.equal(follow(app, href), true);
    assert.equal(follow(app, href), false);
    await flush();
    assert.deepEqual(app.sent.at(-1), { op: "pf-overlay-send", links: [href], intercepted: true });
    assert(!app.one("toast").hidden);
  }
  app.rows = [audio];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(follow(app, pair.url), false);
  assert.equal(app.sent.length, 2);
});

test("verified Thunder wrappers hand off canonical links and retain the original only for a trusted fallback", async () => {
  const original = wrap(audio.url);
  const app = page([{ ...audio, thunder: true }, pair]);
  app.intercept = true;
  app.sendReply = () => ({ ok: false, error: "sensitive worker details" });
  await app.advance();
  assert.equal(follow(app, wrap(video.url)), false);
  assert.equal(follow(app, wrap("qmsoft://download")), false);
  assert.equal(follow(app, original), true);
  await flush();
  assert.deepEqual(app.sent, [{ op: "pf-overlay-send", links: [audio.url], intercepted: true }]);
  assert.equal(app.one("panel").hidden, false);
  assert.equal(app.one("restore").hidden, false);
  assert.equal(app.one("restore").textContent, "交还浏览器");
  assert.doesNotMatch(app.one("panel").textContent, /sensitive|thunder:/);
  assert.equal(follow(app, pair.url), false);
  app.click("restore", { isTrusted: false });
  assert.deepEqual(app.restored, []);
  app.message("pf-overlay-refresh");
  await app.advance();
  assert(!app.one("feedback").hidden);
  app.click("restore");
  app.click("restore");
  assert.deepEqual(app.restored, [original]);
  assert(app.one("feedback").hidden);
  assert.equal(app.sent.length, 1);
});

test("a failed protocol send stays recoverable even if the page removes its link during delivery", async () => {
  const app = page([pair]);
  app.intercept = true;
  let resolve;
  app.sendReply = () => new Promise(done => { resolve = done; });
  await app.advance();
  assert(follow(app, pair.pairedEd2k));
  app.rows = [];
  app.message("pf-overlay-refresh");
  await app.advance();
  assert.equal(app.mounted, 1);
  resolve({ ok: false });
  await flush();
  assert.equal(app.one("restore").hidden, false);
  app.click("restore");
  await app.advance();
  assert.deepEqual(app.restored, [pair.pairedEd2k]);
  assert.equal(app.mounted, 0);
});

test("an empty in-flight scan cannot consume a later discovery", async () => {
  const app = page([audio]);
  let resolve;
  app.scanReply = () => new Promise(done => { resolve = done; });
  await app.advance();
  app.document.fire("loadedmetadata");
  app.scanReply = null;
  resolve({ ok: true, rows: [] });
  await app.advance();
  assert.equal(app.scans, 2);
  assert.equal(app.mounted, 1);
});

test("declining browser handoff unlocks the picker without opening or resending anything", async () => {
  const app = page([pair]);
  app.intercept = true;
  app.sendReply = () => ({ ok: false });
  await app.advance();
  assert(follow(app, pair.url));
  await flush();
  assert(app.one("download").disabled);
  app.click("ignore");
  assert(!app.one("download").disabled);
  assert(app.one("feedback").hidden);
  assert.equal(app.sent.length, 1);
  assert.deepEqual(app.restored, []);
});

test("an extension reload removes its closed shadow in the stale world without removing site nodes", async () => {
  const app = page();
  await app.advance();
  const old = app.host;
  const site = app.document.createElement("div");
  site.setAttribute("data-pf-resource-layer", "1");
  const otherShadow = site.attachShadow({ mode: "closed" });
  otherShadow.append(new Element("span"));
  app.document.documentElement.append(site);
  app.reload();
  assert(!old.isConnected);
  assert(site.isConnected);
  await app.advance();
  assert.equal(app.mounted, 2);
  assert.equal(app.messages.size, 1);
  app.message("pf-overlay-stop");
  assert.equal(app.mounted, 1);
  assert(site.isConnected);
});

test("invalidated extension contexts remove the widget even without another page event", async () => {
  const app = page();
  await app.advance();
  const old = app.host;
  delete app.runtime.id;
  await app.advance(6000);
  assert(!old.isConnected);
  assert.equal(app.messages.size, 0);
  assert(!app.resources.live && !app.mutations.live);
  assert.deepEqual(app.sent, []);
});

test("a stale display expires even if the extension world is no longer scheduled", async () => {
  const app = page();
  await app.advance();
  const lease = app.one("widget").animation;
  assert.equal(lease.frames.at(-1).visibility, "hidden");
  assert.equal(lease.options.fill, "forwards");
  lease.currentTime = lease.options.duration;
  app.document.fire("visibilitychange");
  assert.equal(lease.currentTime, 0);
  app.message("pf-overlay-stop");
  assert(lease.cancelled);
});

test("eligible protocol anchors use the scanner's canonical URL but restore the exact user-facing URI", async () => {
  const original = pair.url.replace("archive.iso", "中文安装盘.iso");
  const canonical = new URL(original).href;
  const app = page([{ ...pair, url: canonical, name: "wrong.iso", bytes: 1 }]);
  app.intercept = true;
  app.sendReply = () => ({ ok: false });
  await app.advance();
  assert(follow(app, original));
  await flush();
  assert.deepEqual(app.sent, [{ op: "pf-overlay-send", links: [canonical], intercepted: true }]);
  assert.equal(app.one("name").textContent, "中文安装盘.iso");
  assert.equal(app.all("protocol").length, 0);
  assert.match(app.one("details").textContent, /1 GiB/);
  app.click("restore");
  assert.deepEqual(app.restored, [original]);
});
