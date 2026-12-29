import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";

const source = new URL("../mobile/", import.meta.url);
const safari = new URL("../../mobile/apple/WebExtension/", import.meta.url);
const readText = async url => (await readFile(url, "utf8")).replaceAll("\r\n", "\n");
const manifest = async name => JSON.parse(await readText(new URL("manifests/" + name + ".json", source)));
const shared = ["popup.html", "popup.css", "popup.js", "links.js"];
const icons = [16, 32, 48, 128];

test("mobile manifests have only the permissions needed for a one-shot active-tab scan and Safari's app channel", async () => {
  const versions = new Set();
  for (const platform of ["safari-ios", "firefox-android", "edge-mobile"]) {
    const data = await manifest(platform);
    assert.equal(data.manifest_version, 3);
    assert.equal(data.action.default_popup, "popup.html");
    assert.deepEqual(data.permissions, platform === "safari-ios"
      ? ["activeTab", "scripting", "nativeMessaging"] : ["activeTab", "scripting"]);
    for (const key of ["host_permissions", "optional_permissions", "optional_host_permissions", "background",
      "content_scripts", "externally_connectable", "web_accessible_resources", "key", "update_url"]) {
      assert.equal(data[key], undefined, platform + " " + key);
    }
    assert.match(data.content_security_policy.extension_pages, /default-src 'none'/);
    assert.doesNotMatch(data.content_security_policy.extension_pages, /unsafe-|https?:|data:|\*/);
    for (const size of icons) assert.equal(data.icons[size], "icon" + size + ".png");
    versions.add(data.version);
  }
  assert.equal(versions.size, 1);
  const firefox = (await manifest("firefox-android")).browser_specific_settings;
  assert.equal(firefox.gecko.id, "mobile@paperwing.app");
  assert.equal(firefox.gecko.strict_min_version, "140.0");
  assert.equal(firefox.gecko_android.strict_min_version, "142.0");
  assert.deepEqual(firefox.gecko.data_collection_permissions, { required: ["websiteContent"] });
  assert.equal((await manifest("safari-ios")).browser_specific_settings.safari.strict_min_version, "16.0");
  assert.equal((await manifest("edge-mobile")).browser_specific_settings, undefined);
});

test("the checked-in Apple resources are a flat, exact copy with the existing brand icons", async () => {
  const expected = ["manifest.json", ...shared, ...icons.map(size => "icon" + size + ".png")].sort();
  assert.deepEqual((await readdir(safari)).sort(), expected);
  assert.deepEqual(JSON.parse(await readText(new URL("manifest.json", safari))), await manifest("safari-ios"));
  for (const name of shared) {
    assert.equal(await readText(new URL(name, safari)), await readText(new URL("shared/" + name, source)));
  }
  for (const size of icons) {
    const icon = await readFile(new URL("icon" + size + ".png", safari));
    assert.deepEqual(icon, await readFile(new URL("../extension/icons/" + size + ".png", import.meta.url)));
    assert.equal(icon.readUInt32BE(16), size);
    assert.equal(icon.readUInt32BE(20), size);
  }
});

test("the popup uses bundled code and local icons without network clients, persistent state, or raw HTML insertion", async () => {
  const [html, css, ...scripts] = await Promise.all(shared.map(name => readText(new URL("shared/" + name, source))));
  const js = scripts.join("\n");
  assert.doesNotMatch(js, /\b(fetch|XMLHttpRequest|WebSocket|EventSource|sendBeacon|localStorage|sessionStorage|indexedDB|eval|innerHTML|insertAdjacentHTML|document\.cookie|readText)\b/);
  assert.doesNotMatch(html, /<[^>]+\s(?:src|href)=["'](?:https?:|\/\/|data:)|\son\w+=|<iframe|<form/i);
  assert.doesNotMatch(css, /@import|\burl\s*\(/i);
  assert.match(html, /name="viewport"/);
  assert.match(html, /role="status"/);
  assert.match(css, /:focus-visible/);
  assert.match(css, /prefers-color-scheme: dark/);
  const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map(match => match[1]);
  assert.equal(ids.length, new Set(ids).size);
  for (const [, id] of html.matchAll(/(?:for|aria-describedby|aria-controls)="([^"]+)"/g)) {
    assert.ok(ids.includes(id), "Missing control " + id);
  }
});
