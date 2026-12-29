import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { startPopup } from "../mobile/shared/popup.js";

const html = await readFile(new URL("../mobile/shared/popup.html", import.meta.url), "utf8");
const guide = "https://files.example.org/guide.pdf";
const zip = "https://cdn.example.org/source.zip";

class Element {
  constructor(attrs = "") {
    this.children = [];
    this.events = {};
    this.parts = {};
    this.attributes = new Map();
    this.dataset = {};
    this.disabled = /\sdisabled\b/.test(attrs);
    this.hidden = /\shidden\b/.test(attrs);
    this.classList = { toggle: (key, value) => { this[key] = value; } };
    this.textContent = "";
    this.value = "";
  }
  addEventListener(name, fn) { this.events[name] = fn; }
  setAttribute(key, value) { this.attributes.set(key, value); }
  getAttribute(key) { return this.attributes.get(key); }
  removeAttribute(key) { this.attributes.delete(key); }
  hasAttribute(key) { return this.attributes.has(key); }
  click(trusted = true) {
    this.prevented = false;
    if (!this.disabled) return this.events.click({ isTrusted: trusted, preventDefault: () => { this.prevented = true; } });
  }
  check(value) { this.checked = value; this.events.change(); }
  type(value) { this.value = value; this.events.input(); }
  replaceChildren(...rows) { this.children = rows; }
  focus() { this.focused = true; }
  select() { this.selected = true; }
  querySelector(selector) {
    assert.ok(Object.hasOwn(this.parts, selector), "Unknown row selector " + selector);
    return this.parts[selector];
  }
}

function row() {
  const li = new Element();
  const template = html.split("<template")[1].split("</template>")[0];
  for (const [, tag, attrs] of template.matchAll(/<(input|bdi|span|button|p)\b([^>]*)>/g)) {
    const cls = attrs.match(/class="([^"]+)"/)?.[1];
    li.parts[cls ? "." + cls : tag] = new Element(attrs);
  }
  return li;
}

async function mount({ safari = false, urls = [guide, zip], device = {}, send, denied = false } = {}) {
  const nodes = Object.fromEntries([...html.matchAll(/ id="([^"]+)"([^>]*)/g)].map(([, id, attrs]) =>
    [id, new Element(attrs)]));
  nodes.row.content = { firstElementChild: { cloneNode: row } };
  const doc = { getElementById: id => nodes[id] };
  const calls = [];
  const api = {
    runtime: {
      getManifest: () => ({ permissions: safari ? ["nativeMessaging"] : [] }),
      sendNativeMessage: (...args) => { calls.push(args); return send?.(...args); },
    },
    tabs: { query: async () => [{ id: 4 }] },
    scripting: { executeScript: async () => {
      if (denied) throw new Error("secret browser error");
      return [{ result: { urls } }];
    } },
  };
  await startPopup(doc, api, device, safari ? "safari-web-extension:" : "moz-extension:");
  return { nodes, calls, api };
}

test("manual picker, source details, subset selection, hidden-selection warning, no automatic dispatch", async () => {
  const { nodes: ui, calls } = await mount();
  assert.equal(ui.save.hidden, true);
  assert.equal(ui.open.hidden, false);
  assert.equal(ui.open.hasAttribute("href"), false);
  assert.equal(ui.copy.disabled, true);
  assert.match(ui.privacy.textContent, /其他应用/);
  assert.equal(ui.files.children.length, 2);
  const first = ui.files.children[0];
  assert.equal(first.querySelector(".name").textContent, "guide.pdf");
  assert.equal(first.querySelector(".host").textContent, "files.example.org");
  assert.equal(first.querySelector(".address").hidden, true);
  first.querySelector(".detail").click();
  assert.equal(first.querySelector(".address").hidden, false);
  assert.equal(first.querySelector(".address").textContent, guide);
  ui.filter.type("GUIDE");
  assert.equal(ui.files.children.length, 1);
  ui.all.check(true);
  assert.match(ui.count.textContent, /1 \/ 20/);
  ui.filter.type("cdn.example");
  assert.match(ui.privacy.textContent, /筛选外 1 条/);
  ui.files.children[0].querySelector("input").check(true);
  ui.chosen.click();
  assert.equal(ui.files.children.length, 2);
  assert.deepEqual(new URL(ui.open.getAttribute("href")).searchParams.getAll("url"), [guide, zip]);
  assert.equal(ui.notice.textContent, "");
  ui.open.click(false);
  assert.equal(ui.open.prevented, true);
  ui.open.click();
  assert.equal(ui.open.prevented, false);
  assert.match(ui.notice.textContent, /若未打开/);
  assert.doesNotMatch(ui.notice.textContent, /已发送|已接收|已安装/);
  ui.clear.click();
  assert.equal(ui.open.hasAttribute("href"), false);
  assert.equal(ui.copy.disabled, true);
  assert.equal(ui.share.disabled, true);
  assert.deepEqual(calls, []);
});

test("paste stays usable without tab access, rejects the whole bad batch, and keeps manual choices on refresh", async () => {
  const { nodes: ui } = await mount({ denied: true });
  assert.match(ui.scan.textContent, /无法读取/);
  assert.doesNotMatch(ui.scan.textContent, /secret/);
  assert.equal(ui.empty.hidden, false);
  ui.emptyPaste.click();
  assert.equal(ui.entry.hidden, false);
  ui.input.value = guide + "\n" + zip + "?token=private";
  ui.add.click();
  assert.match(ui.inputError.textContent, /第 2 条/);
  assert.doesNotMatch(ui.inputError.textContent, /private/);
  assert.equal(ui.files.children.length, 0);
  ui.input.value = guide + "\n" + guide + "#deduplicate";
  ui.add.click();
  assert.equal(ui.entry.hidden, true);
  assert.equal(ui.input.value, "");
  assert.equal(ui.files.children.length, 1);
  await ui.refresh.click();
  assert.equal(ui.files.children.length, 1);
  assert.equal(ui.open.getAttribute("href"), "paperwing://add?url=" + encodeURIComponent(guide));
});

test("oversized all-selection and invalid pasted additions leave earlier selections intact", async () => {
  const urls = Array.from({ length: 21 }, (_, i) => "https://cdn.example.org/" + i + ".zip");
  const { nodes: ui } = await mount({ urls });
  ui.files.children[0].querySelector("input").check(true);
  const before = ui.open.getAttribute("href");
  ui.all.check(true);
  assert.match(ui.notice.textContent, /20/);
  assert.equal(ui.open.getAttribute("href"), before);
  assert.equal(ui.all.indeterminate, true);
  ui.paste.click();
  ui.input.value = urls.slice(1).join("\n");
  ui.add.click();
  assert.equal(ui.inputError.hidden, false);
  assert.equal(ui.open.getAttribute("href"), before);
  ui.cancel.click();
  assert.equal(ui.input.value, "");
});

test("copy and system share export only the chosen URLs through explicit gestures", async () => {
  const copied = [], shares = [];
  const device = {
    clipboard: { writeText: async text => copied.push(text) },
    share: async payload => shares.push(payload),
  };
  const { nodes: ui } = await mount({ device });
  ui.all.check(true);
  await ui.copy.click(false);
  await ui.share.click(false);
  assert.deepEqual(copied, []);
  assert.deepEqual(shares, []);
  await ui.copy.click();
  assert.deepEqual(copied, [guide + "\n" + zip]);
  await ui.share.click();
  assert.deepEqual(shares, [{ text: guide + "\n" + zip }]);
  assert.doesNotMatch(ui.notice.textContent, /已发送|已接收/);
  device.share = async () => { throw new DOMException("canceled", "AbortError"); };
  await ui.share.click();
  assert.equal(ui.notice.textContent, "");
  assert.equal(ui.fallback.hidden, true);
});

test("unsupported clipboard or system share exposes selectable local text and clears it on selection changes", async () => {
  const { nodes: ui } = await mount();
  ui.all.check(true);
  for (const action of [ui.share, ui.copy]) {
    await action.click();
    assert.equal(ui.fallback.hidden, false);
    assert.equal(ui.plain.value, guide + "\n" + zip);
    assert.equal(ui.plain.selected, true);
  }
  ui.clear.click();
  assert.equal(ui.fallback.hidden, true);
  assert.equal(ui.plain.value, "");
});

test("Safari never offers a custom URI, does not double-submit, and names the confirmation step", async () => {
  let resolve;
  const pending = new Promise(done => { resolve = done; });
  const { nodes: ui, calls } = await mount({ safari: true, send: () => pending });
  ui.all.check(true);
  assert.equal(ui.open.hidden, true);
  assert.equal(ui.open.hasAttribute("href"), false);
  assert.equal(ui.save.disabled, false);
  ui.save.click(false);
  assert.deepEqual(calls, []);
  const saving = ui.save.click();
  ui.save.click();
  assert.equal(ui.picker.inert, true);
  assert.deepEqual(calls, [["app.paperwing.mobile", { op: "draft", urls: [guide, zip] }]]);
  assert.doesNotMatch(ui.notice.textContent, /已保存/);
  resolve({ ok: true, count: 2 });
  await saving;
  assert.equal(ui.picker.inert, false);
  assert.equal(ui.save.disabled, true);
  assert.match(ui.notice.textContent, /已保存 2 条.*本机 Paperwing 确认/);
  ui.files.children[0].querySelector("input").check(false);
  assert.equal(ui.save.disabled, false);
});

test("a negative Safari receipt never exposes a native error or automatically switches transport", async () => {
  const { nodes: ui, calls } = await mount({ safari: true, send: () => ({ ok: false, error: "secret" }) });
  ui.all.check(true);
  await ui.save.click();
  assert.match(ui.notice.textContent, /未保存/);
  assert.doesNotMatch(ui.notice.textContent, /secret/);
  assert.equal(ui.save.disabled, false);
  assert.equal(ui.open.hasAttribute("href"), false);
  assert.equal(calls.length, 1);
});

test("a delayed OS denial cannot expose a previously selected link after clearing", async () => {
  let deny;
  const pending = new Promise((_, reject) => { deny = reject; });
  const { nodes: ui } = await mount({ device: { clipboard: { writeText: () => pending } } });
  ui.all.check(true);
  const copying = ui.copy.click();
  ui.clear.click();
  deny(new Error("denied"));
  await copying;
  assert.equal(ui.fallback.hidden, true);
  assert.equal(ui.plain.value, "");
  assert.equal(ui.notice.textContent, "");
});

test("refresh reconciles selection before Safari can save a different set of links", async () => {
  const { nodes: ui, api, calls } = await mount({ safari: true });
  ui.all.check(true);
  let scanned;
  api.scripting.executeScript = () => new Promise(resolve => { scanned = resolve; });
  const refreshing = ui.refresh.click();
  await new Promise(resolve => setImmediate(resolve));
  await ui.save.click();
  assert.equal(calls.length, 0);
  scanned([{ result: { urls: [zip] } }]);
  await refreshing;
  assert.match(ui.count.textContent, /1 \/ 20/);
  assert.equal(ui.save.disabled, false);
});
