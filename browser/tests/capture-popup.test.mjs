import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const receipt = "00112233445546778899aabbccddeeff";
const settle = () => new Promise(resolve => setImmediate(resolve));

class Element {
  children = [];
  listeners = {};
  value = "";
  textContent = "";
  style = { setProperty(key, value) { this[key] = value; } };
  addEventListener(name, fn) { this.listeners[name] = fn; }
  setAttribute(name, value) { this[name] = value; }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = nodes; }
  click() { if (!this.disabled) return this.listeners.click(); }
  get all() { return [this, ...this.children.flatMap(node => node.all)]; }
  get text() { return this.all.map(node => node.textContent).join(" "); }
  get rings() { return this.all.filter(node => node.role === "progressbar"); }
}

async function popup(t, entries, progress, support = true, runtime = {}) {
  const html = await readFile(new URL("../extension/popup.html", import.meta.url), "utf8");
  const nodes = Object.fromEntries([...html.matchAll(/ id="([^"]+)"([^>]*)/g)].map(([, id, attrs]) =>
    [id, Object.assign(new Element(), { hidden: attrs.includes("hidden") })]));
  let changes;
  const messages = [];
  const document = Object.assign(new Element(), {
    hidden: false, getElementById: id => nodes[id], createElement: () => new Element()
  });
  globalThis.document = document;
  globalThis.chrome = {
    runtime: {
      getManifest: () => ({ version: "1.0.0" }),
      async sendNativeMessage(_, msg) {
        messages.push(msg);
        if (msg.op === "ping") return { ok: true, version: "1.0.0",
          features: support ? ["draft", "capture", "progress"] : ["draft", "capture"] };
        return progress(msg);
      },
      ...runtime
    },
    tabs: { query: async () => [] },
    permissions: { contains: async () => false, onRemoved: { addListener() {} } },
    storage: {
      session: { get: async () => ({ captureHistory: entries }) },
      local: { get: async () => ({ automatic: false }) },
      onChanged: { addListener(fn) { changes = fn; } }
    }
  };
  t.after(() => {
    document.hidden = true;
    document.listeners.visibilitychange?.();
    delete globalThis.document;
    delete globalThis.chrome;
  });
  await import("../extension/popup.js?history=" + encodeURIComponent(t.name));
  await settle();
  return {
    nodes, messages, document,
    async update(next) {
      entries = next;
      changes({ captureHistory: { newValue: next } }, "session");
      await settle();
    }
  };
}

test("unsupported hosts see the desktop requirement before a native message is sent", async t => {
  const { nodes, messages } = await popup(t, [], () => {}, true, { getPlatformInfo: async () => ({os: "mac"}) });
  assert.match(nodes.help.textContent, /Windows x64/);
  assert.equal(nodes["setup-links"].hidden, false);
  assert.equal(nodes.automatic.disabled, true);
  assert.deepEqual(messages, []);
});

test("connection help discloses Windows x64 and disappears on a successful retry", async t => {
  let online = false;
  const {nodes} = await popup(t, [], () => {}, true, {
    getPlatformInfo: async () => ({os: "win", arch: "x86-64"}),
    sendNativeMessage: async () => {
      if (!online) throw new Error("untrusted host response");
      return {ok: true, version: "1.0.0", features: ["draft", "capture"]};
    }
  });
  assert.equal(nodes["setup-links"].hidden, false);
  assert.match(nodes.help.textContent, /Windows x64/);
  assert.doesNotMatch(nodes.help.textContent, /untrusted/);
  online = true;
  await nodes.recheck.click();
  await settle();
  assert.equal(nodes["setup-links"].hidden, true);
  assert.equal(nodes.help.hidden, true);
  assert.equal(nodes.connection.className, "success");
});

test("the popup shows distinct decisions and an accessible ring only for an actual measured transfer", async t => {
  const at = Date.now();
  const { nodes, messages } = await popup(t, [
    { at, state: "accepted", receipt },
    { at: at - 1000, state: "skipped", reason: "文件后缀不在接管规则中。" },
    { at: at - 2000, state: "sent", count: 3 },
    { at: at - 3000, state: "withdrawn", reason: "浏览器下载已暂停。" }
  ], () => ({ ok: true, items: [{ receipt, state: "running", done: 3, total: 8, url: "secret" }] }));
  assert.deepEqual(messages.map(message => message.op), ["ping", "progress"]);
  assert.equal(nodes["capture-history"].hidden, false);
  const latest = nodes["capture-latest"];
  assert.match(latest.text, /已接管/);
  assert.match(latest.text, /下载中/);
  assert.match(latest.text, /3 B.*8 B/);
  assert.equal(latest.rings.length, 1);
  assert.equal(latest.rings[0]["aria-valuenow"], "37");
  assert.doesNotMatch(latest.text, /secret|00112233/);
  assert.equal(nodes["capture-more"].hidden, true);
  await nodes["capture-toggle"].click();
  assert.equal(nodes["capture-more"].hidden, false);
  assert.equal(nodes["capture-toggle"]["aria-expanded"], "true");
  const list = nodes["capture-list"];
  assert.equal(list.children.length, 3);
  assert.match(list.text, /跳过.*后缀.*已发送.*3.*确认.*暂停/);
  assert.equal(list.rings.length, 0);
});

test("byte counts on percentage boundaries and zero-byte starts render without rounding drift", async t => {
  const entry = { state: "accepted", receipt, at: Date.now() };
  let done = 29;
  const { nodes, update } = await popup(t, [entry], () => ({ ok: true,
    items: [{ receipt, state: "running", done, total: 100 }] }));
  const latest = nodes["capture-latest"];
  assert.equal(latest.rings[0]["aria-valuenow"], "29");
  done = 0;
  await update([entry]);
  assert.equal(latest.rings[0]["aria-valuenow"], "0");
  assert.match(latest.text, /0 B.*100 B/);
  done = 100;
  await update([entry]);
  assert.equal(latest.rings[0]["aria-valuenow"], "100");
});

test("unknown size and absent progress never show a ring, and disabling visibility stops new requests", async t => {
  const entry = { state: "accepted", receipt, at: Date.now() };
  let items = [{ receipt, state: "paused", done: 2048, total: null }];
  const { nodes, document, messages, update } = await popup(t, [entry], () => ({ ok: true, items }));
  const latest = nodes["capture-latest"];
  assert.equal(latest.rings.length, 0);
  assert.match(latest.text, /已暂停.*2 KiB/);
  items = [];
  await nodes.recheck.click();
  await settle();
  assert.equal(latest.rings.length, 0);
  assert.doesNotMatch(latest.text, /%|KiB/);
  document.hidden = true;
  document.listeners.visibilitychange();
  const count = messages.length;
  await update([entry, { state: "send-failed", at: Date.now() }]);
  assert.equal(messages.length, count);
});

test("older desktops and non-admitted tasks only display local history", async t => {
  const at = Date.now();
  const { nodes, messages, update } = await popup(t, [{ at, state: "accepted", receipt }], () => ({}), false);
  assert.equal(nodes["capture-latest"].rings.length, 0);
  await update([{ at, state: "pending", receipt }]);
  assert.match(nodes["capture-latest"].text, /待确认|等待确认/);
  assert.deepEqual(messages.map(message => message.op), ["ping"]);
  await update([]);
  assert.equal(nodes["capture-history"].hidden, true);
});

test("a delayed snapshot cannot reintroduce a previous task after the list changes", async t => {
  const at = Date.now();
  let deliver;
  const waiting = new Promise(resolve => { deliver = resolve; });
  const { nodes, messages, update } = await popup(t, [{ at, state: "accepted", receipt }], () => waiting);
  assert.deepEqual(messages.map(msg => msg.op), ["ping", "progress"]);
  await update([{ at, state: "skipped", reason: "下载地址或来源页面在例外域名中。" }]);
  deliver({ ok: true, items: [{ receipt, state: "running", done: 4, total: 5 }] });
  await settle();
  assert.match(nodes["capture-latest"].text, /例外域名/);
  assert.equal(nodes["capture-latest"].rings.length, 0);
  assert.deepEqual(messages.map(msg => msg.op), ["ping", "progress"]);
});
