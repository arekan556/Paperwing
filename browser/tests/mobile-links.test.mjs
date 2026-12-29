import { test } from "node:test";
import assert from "node:assert/strict";
import { runInNewContext } from "node:vm";
import {
  deepLink, findFiles, inspectLinks, LinkError, parseBatch, parsePaste, saveDraft, selectedUrls,
} from "../mobile/shared/links.js";

const base = "https://files.example.org/";
const guide = base + "guide.pdf";
const batch = (size, fill = "") => Array.from({ length: size }, (_, i) => base + i + fill + ".zip");

test("normalization strips fragments, preserves UTF-8 and de-duplicates in selection order", () => {
  const parsed = parsePaste("  HTTPS://FILES.EXAMPLE.ORG:443/guide.pdf#x \r\n" + guide +
    "#secret\n\n" + base + "资料.zip?download=1&v=1.2.3");
  assert.deepEqual(parsed, [
    { url: guide, name: "guide.pdf", host: "files.example.org" },
    { url: base + "%E8%B5%84%E6%96%99.zip?download=1&v=1.2.3", name: "资料.zip", host: "files.example.org" },
  ]);
  assert.equal(inspectLinks(base + "dl?file=Manual+2.pdf").name, "Manual 2.pdf");
  assert.equal(inspectLinks(guide + "?filename=different.zip").name, "guide.pdf");
  assert.equal(inspectLinks(base + "raw?dl=1").name, "raw");
  assert.equal(inspectLinks("https://例子.中国/读我.txt").host, "xn--fsqu00a.xn--fiqs8s");
});

test("reject credentials, local names, IP literals, malformed escapes and deceptive characters", () => {
  for (const bad of [
    "", "javascript:alert(1)", "file:///private", "//files.example.org/f.pdf", "ftp://files.example.org/f",
    "http://files.example.org/a", "https:files.example.org", "https:///files.example.org",
    "https://@files.example.org/x", "https://u:p@files.example.org/x", "https://user@files.example.org",
    "https://127.1/a", "https://0x7f000001/x", "https://2130706433/", "https://[::1]/x",
    "https://192.168.0.1/zip", "https://10.1.2.3/a", "https://localhost/", "https://test.localhost/",
    "https://router.local/", "https://printer.lan/", "https://mail.internal/", "https://home.arpa/",
    "https://workstation/", "https://host..org/", "https://-abc.com/", "https://abc-.com/",
    "https://abc.org:/foo", "https://abc.org:0/", "https://abc.org:65536/", "https://%65xample.org/",
    base + "a%0ab", base + "a\rb", base + "x y", base + "x\u202ey", base + "%E2%80%AEevil",
    base + "x\\y", base + "x%5cy", base + "x%zz", base + "%ff", base + "%E6%96", base + "\udc00",
  ]) {
    assert.equal(inspectLinks(bad), null, JSON.stringify(bad));
    assert.throws(() => deepLink([bad]), LinkError);
  }
});

test("query allowlist blocks credentials, signed URLs, nested redirects and duplicate keys", () => {
  for (const query of [
    "password=hunter", "access_token=s", "sId=x", "X-Amz-Signature=s", "x-goog-credential=secret",
    "Key-Pair-Id=k", "download=1&%74oken=secret", "sig=x", "t=a", "v=1&v=2", "v=1&V=2",
    "filename=abc.pdf&file=abc.pdf", "file=https%3A%2F%2Fexample.org%2Fa.pdf",
    "file=../a.pdf", "file=foo%2526sig%253Dsecret.pdf", "download=1%26token%3Da",
    "dl=1;sid=x", "lang=zh-TW&", "api_key=s", "auth=s", "download=1&signature=x",
  ]) {
    assert.equal(inspectLinks(guide + "?" + query), null, query);
  }
});

test("no partial paste and no silent truncation at the 20-link, 4096-byte or 64 KiB limits", () => {
  assert.deepEqual(selectedUrls(batch(20)), batch(20));
  assert.throws(() => parsePaste(batch(21).join("\n")), /20/);
  assert.throws(() => parsePaste(Array(21).fill(guide).join("\n")), /20/);
  assert.throws(() => parsePaste(guide + "\nhttp://example.org/unsafe.zip"), /第 2 条/);
  assert.throws(() => parsePaste(" \n\t"), LinkError);
  assert.throws(() => parseBatch([]), LinkError);
  assert.throws(() => parseBatch([guide, undefined]), LinkError);
  const exact = base + "a".repeat(4096 - base.length);
  assert.equal(inspectLinks(exact).url, exact);
  assert.equal(inspectLinks(exact + "b"), null);
  assert.equal(inspectLinks(base + "纸".repeat(460)), null);
  assert.equal(inspectLinks(guide + "#" + "纸".repeat(1400)), null);
  assert.throws(() => parsePaste("字".repeat(22000)), /64 KiB/);
  assert.throws(() => parseBatch(batch(20, "a".repeat(3500))), /64 KiB/);
  const large = batch(20, "%20".repeat(990));
  assert.equal(selectedUrls(large).length, 20);
  assert.throws(() => deepLink(large), /编码后/);
});

test("one url parameter per unique link, preserving literal plus and inner percent escapes", () => {
  const other = base + "A+B%20C.pdf?download=1&v=3";
  const encoded = deepLink([guide, other, guide + "#fragment"]);
  assert.equal(encoded, "paperwing://add?url=" + encodeURIComponent(guide) + "&url=" + encodeURIComponent(other));
  assert.deepEqual([...new URL(encoded).searchParams], [["url", guide], ["url", other]]);
});

test("the text handoff counts every separator at the native 64 KiB boundary", () => {
  const links = Array.from({ length: 16 }, (_, i) => (base + i + "/").padEnd(i ? 4095 : 4096, "a"));
  assert.equal(selectedUrls(links).join("\n").length, 65536);
  links[1] += "x";
  assert.throws(() => selectedUrls(links), /64 KiB/);
});

function scanPage(elements, href = base + "index.html") {
  const document = {
    baseURI: href,
    getElementsByTagName: tag => (elements[tag] ?? []).map(item => ({
      getAttribute: name => item[name] ?? null,
      hasAttribute: name => Object.hasOwn(item, name),
    })),
  };
  const result = runInNewContext("(" + inspectLinks.toString() + ")()", { document, URL, TextEncoder, location: new URL(href) });
  return structuredClone(result);
}

test("injected picker works in isolation and only returns eligible links from the main HTTPS page", () => {
  const elements = {
    a: [
      { href: "guide.pdf" }, { href: "guide.pdf#x" }, { href: "//cdn.example.org/web.zip" },
      { href: "/dl?id=3", download: "" }, { href: "print", download: "" },
      { href: "#fragment" }, { href: "/account" }, { href: "doc?filename=readme.pdf" },
      { href: "http://files.example.org/a.zip" }, { href: "https://user@files.example.org/b.zip" },
      { href: "bad.zip?sig=secret" }, { href: "javascript:void(0)" }, { href: "//@files.example.org/doc.zip" },
    ],
    audio: [{ src: "tune.mp3" }],
    source: [{ src: "movie.mp4" }, { src: "blob:asset" }],
    track: [{ src: "movie.vtt" }],
    img: [{ src: "tracking.gif" }],
  };
  assert.deepEqual(scanPage(elements), {
    urls: [guide, "https://cdn.example.org/web.zip", base + "print", base + "doc?filename=readme.pdf",
      base + "tune.mp3", base + "movie.mp4", base + "movie.vtt"],
    truncated: false,
  });
  assert.equal(scanPage(elements, "http://files.example.org/"), null);
  assert.equal(scanPage(elements, "https://internal.lan/"), null);
  assert.equal(scanPage({ a: batch(130).map(href => ({ href })) }).urls.length, 100);
  assert.equal(scanPage({ a: Array(2001).fill({ href: "index.html" }) }).truncated, true);
  assert.equal(scanPage({ a: batch(90, "a".repeat(3900)).map(href => ({ href })) }).truncated, true);
});

test("active-tab calls do not query other windows, and revalidate injected results", async () => {
  const api = {
    tabs: { async query(filter) {
      assert.deepEqual(filter, { active: true, currentWindow: true });
      return [{ id: 37 }];
    } },
    scripting: { async executeScript(call) {
      assert.deepEqual(call, { target: { tabId: 37 }, func: inspectLinks });
      return [{ result: { urls: [guide, "http://example.org/f", { url: guide }] } }];
    } },
  };
  assert.deepEqual(await findFiles(api), { files: [inspectLinks(guide)], truncated: false });
  api.scripting.executeScript = async () => [{ result: { urls: batch(101) } }];
  await assert.rejects(findFiles(api), LinkError);
  api.scripting.executeScript = async () => [{ error: "denied" }];
  await assert.rejects(findFiles(api), LinkError);
  api.tabs.query = async () => [];
  await assert.rejects(findFiles(api), LinkError);
});

test("Safari sends a draft only and requires a matching explicit native receipt", async () => {
  const calls = [];
  const runtime = { async sendNativeMessage(...args) { calls.push(args); return { ok: true, count: 1 }; } };
  assert.equal(await saveDraft(runtime, [guide, guide + "#x"]), 1);
  assert.deepEqual(calls, [["app.paperwing.mobile", { op: "draft", urls: [guide] }]]);
  await assert.rejects(saveDraft(runtime, [guide, guide + "?token=private"]), LinkError);
  assert.equal(calls.length, 1);
  for (const result of [undefined, {}, { ok: true }, { ok: true, count: 0 }, { ok: true, count: "1" }]) {
    await assert.rejects(saveDraft({ sendNativeMessage: () => result }, [guide]), /无法确认/);
  }
  await assert.rejects(saveDraft({ sendNativeMessage: () => ({ ok: false, error: "sensitive report" }) }, [guide]),
    err => err instanceof LinkError && !err.message.includes("sensitive"));
  let cleared = false;
  const clock = {
    setTimeout(reject, ms) { assert.equal(ms, 8000); queueMicrotask(reject); return 71; },
    clearTimeout(id) { assert.equal(id, 71); cleared = true; },
  };
  await assert.rejects(saveDraft({ sendNativeMessage: () => new Promise(() => {}) }, [guide], clock), /无法确认/);
  assert.ok(cleared);
});

test("a stalled tab query leaves manual mode usable and its late result cannot trigger script injection", async () => {
  let finish, injected = false;
  const tab = new Promise(resolve => { finish = resolve; });
  const api = {
    tabs: { query: () => tab },
    scripting: { executeScript: () => { injected = true; } },
  };
  const clock = {
    setTimeout(fn) { queueMicrotask(fn); return 1; },
    clearTimeout(id) { assert.equal(id, 1); },
  };
  await assert.rejects(findFiles(api, clock), LinkError);
  finish([{ id: 8 }]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(injected, false);
});
