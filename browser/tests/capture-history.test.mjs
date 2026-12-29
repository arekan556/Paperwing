import { test } from "node:test";
import assert from "node:assert/strict";
import * as capture from "../extension/capture.js";
import { LinkError } from "../extension/common.js";

const link = "https://example.org/secret/notes.pdf?quality=high";
const first = "00112233445546778899aabbccddeeff";
const second = "00112233445546778899aabbccddee11";
const third = "00112233445546778899aabbccddee33";

function manualBrowser() {
  const session = {}, messages = [];
  const api = {
    storage: { session: {
      get: async key => ({ [key]: structuredClone(session[key]) }),
      set: async fields => Object.assign(session, structuredClone(fields))
    } },
    runtime: {
      async sendNativeMessage(_, message) {
        messages.push(message);
        return { ok: true };
      }
    }
  };
  return { api, messages, session };
}

test("manual duplicate clicks share just the in-flight draft, keeping only an anonymous count", async () => {
  const { api, messages, session } = manualBrowser();
  const send = () => capture.sendTrackedLinks(link + "\n" + link, api);
  assert.deepEqual(await Promise.all([send(), send()]), [1, 1]);
  assert.deepEqual(messages, [{ links: [link] }]);
  assert.equal(session.captureHistory.length, 1);
  assert.equal(session.captureHistory[0].state, "sent");
  assert.equal(session.captureHistory[0].count, 1);
  assert.doesNotMatch(JSON.stringify(session), /https|example|quality|notes|secret|receipt/);
  await send();
  assert.equal(messages.length, 2);
  assert.equal(session.captureHistory.length, 2);
});

test("manual send failures do not leak host data or override the original validation error", async () => {
  const { api, session } = manualBrowser();
  api.runtime.sendNativeMessage = async () => { throw new Error("C:/secret"); };
  await assert.rejects(capture.sendTrackedLinks(link, api), LinkError);
  assert.equal(session.captureHistory[0].state, "send-failed");
  await assert.rejects(capture.sendTrackedLinks("file:///private", api), /移除登录信息/);
  assert.doesNotMatch(JSON.stringify(session), /private|secret|https|notes|file:/);
  api.storage.session.get = async () => { throw new Error("session full"); };
  api.runtime.sendNativeMessage = async () => ({ ok: true });
  assert.equal(await capture.sendTrackedLinks(link, api), 1);
});

test("concurrent sends retain separate events and the session log drops expired and excess records", async () => {
  const { api, session } = manualBrowser();
  session.captureHistory = [{ at: Date.now() - 900001, state: "sent", count: 9 }];
  await Promise.all([link, link + "2", link + "3"].map(input => capture.sendTrackedLinks(input, api)));
  assert.deepEqual(session.captureHistory.map(item => item.count), [1, 1, 1]);
  await Promise.all(Array.from({ length: 14 }, (_, index) => capture.sendTrackedLinks(link + "-" + index, api)));
  assert.equal(session.captureHistory.length, 12);
});

test("a malformed session cannot supply arbitrary diagnostic text, paths or extra fields to the popup", async () => {
  const { api, session } = manualBrowser();
  const at = Date.now();
  session.captureHistory = [
    { at, state: "skipped", reason: link, filename: "C:/private" },
    { at, state: "withdrawn", reason: "浏览器下载已暂停。", path: "private" },
    { at, state: "accepted", receipt: first, reason: "secret", url: link },
    { at, state: "sent", count: 1, receipt: first, note: "secret" }
  ];
  const rows = await capture.readHistory(api);
  assert.equal(rows.find(x => x.state === "withdrawn").reason, "浏览器下载已暂停。");
  assert.equal(rows.find(x => x.state === "sent").receipt, undefined);
  assert.doesNotMatch(JSON.stringify(rows), /https|secret|private|notes/);
  await capture.sendTrackedLinks(link, api);
  assert.doesNotMatch(JSON.stringify(session), /https|secret|private|notes/);
});

test("read-only progress batches only accepted recent receipts, never reusing the admission port", async () => {
  const { api, messages, session } = manualBrowser();
  const at = Date.now();
  session.captureHistory = [
    { at, state: "accepted", receipt: first },
    { at, state: "retained", reason: "浏览器下载已暂停。", receipt: second },
    { at, state: "pending", receipt: third },
    { at, state: "sent", count: 2 },
    { at, state: "accepted", receipt: "c".repeat(32) },
    { at, state: "accepted", receipt: link },
    { at: at - 900001, state: "accepted", receipt: third },
    { at: at + 60000, state: "accepted", receipt: third }
  ];
  api.runtime.sendNativeMessage = async (_, payload) => {
    messages.push(payload);
    return { ok: true, items: [
      { receipt: second, state: "paused", done: 2048, total: null },
      { receipt: first, state: "running", done: 3, total: 8, url: "secret" },
      { receipt: third, state: "completed", done: 12, total: 12 }
    ] };
  };
  const history = await capture.readHistory(api);
  assert.equal(history.length, 4);
  const rows = await capture.downloadProgress(api, history);
  assert.deepEqual(messages, [{ op: "progress", receipts: [first, second] }]);
  assert.deepEqual(rows.get(first), { state: "running", done: 3, total: 8 });
  assert.deepEqual(rows.get(second), { state: "paused", done: 2048, total: null });
  assert.equal(rows.size, 2);
  const noProgress = await capture.downloadProgress(api, history.slice(2));
  assert.equal(noProgress.size, 0);
  assert.equal(messages.length, 1);
});

test("malformed, duplicate or failed progress responses cannot manufacture byte counts or status", async () => {
  const { api, session } = manualBrowser();
  const history = [{ state: "accepted", receipt: first, at: Date.now() }];
  const valid = { receipt: first, state: "running", done: 3, total: 8 };
  for (const items of [
    null, [valid, valid], [{ ...valid, state: "accepted" }], [{ ...valid, done: 12 }],
    [{ ...valid, total: -5 }], [{ ...valid, total: 0 }], [{ ...valid, total: "8" }],
    [{ ...valid, done: -1 }], [{ ...valid, done: "3" }], [{ ...valid, done: 0.3 }],
    [{ ...valid, total: 2 ** 54 }]
  ]) {
    api.runtime.sendNativeMessage = async () => ({ ok: true, items });
    assert.equal((await capture.downloadProgress(api, history)).size, 0);
  }
  api.runtime.sendNativeMessage = async () => ({ ok: false, items: [valid] });
  assert.equal((await capture.downloadProgress(api, history)).size, 0);
  api.runtime.sendNativeMessage = async () => { throw new Error("C:/secret"); };
  assert.equal((await capture.downloadProgress(api, history)).size, 0);
  assert.deepEqual(session, {});
});
