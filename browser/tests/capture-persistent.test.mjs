import { test } from "node:test";
import assert from "node:assert/strict";
import { DEFAULT_RULES, captureUrl, parseRules, preferences, watchDownloads } from "../extension/capture.js";

const installer = "https://sw.pcmgr.qq.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/663aaabb/spcmgr/download/WeChatWin_4.2.2.13.exe";
const mirror = installer.replace("sw.pcmgr", "cdn.pcmgr");
const receipt = "43".repeat(16);
function download(url = installer, fields = {}) {
  return {
    id: 77, startTime: "2026-12-27T11:29:17Z", state: "in_progress", paused: false,
    danger: "safe", incognito: false, totalBytes: -1, url, finalUrl: url,
    referrer: "https://pc.qq.com/detail/1/detail.html", filename: "", ...fields
  };
}

test("the defaults round-trip through settings and cover small and unknown-size complete files", () => {
  assert.equal(DEFAULT_RULES.minimumMiB, 0);
  assert.deepEqual(parseRules(DEFAULT_RULES.extensions.join(", "), "", "0"), DEFAULT_RULES);
  for (const ext of ["exe", "msi", "MSIX", "msixbundle", "dmg", "pkg", "apk", "iso", "torrent", "pdf",
    "7z", "zip", "tar.gz", "tar.xz", "rar", "mp3", "flac", "wav", "mp4", "mkv", "webm",
    "srt", "vtt", "ass", "ssa", "m3u8", "png", "jpg", "jpeg", "webp", "gif", "avif", "heic", "bmp"]) {
    const url = "https://downloads.example.org/App.1.3.10." + ext;
    for (const totalBytes of [-1, 0, 1, 100]) {
      assert.equal(captureUrl(download(url, { totalBytes }), DEFAULT_RULES), url);
    }
  }
  assert.equal(captureUrl(download(), DEFAULT_RULES), installer);
  const volume = "https://downloads.example.org/archive.part01.rar";
  assert.equal(captureUrl(download(volume), DEFAULT_RULES), volume);
  const playlist = "https://media.example.org/hls/1080.m3u8";
  assert.equal(captureUrl(download(playlist), DEFAULT_RULES), playlist);
  assert.equal(captureUrl(download(), parseRules("zip", "", 0)), null);
  assert.equal(captureUrl(download(), parseRules("exe", "", 1)), null);
});

test("DASH and numbered archive volumes follow only their own public direct-link rules", () => {
  const base = "https://downloads.example.org/";
  for (const [name, ext] of [["show.MPD", "mpd"], ["archive.7z.001", "7z"], ["multi.ZIP.002", "zip"]]) {
    const url = base + name;
    for (const rules of [DEFAULT_RULES, parseRules(ext, "", 0)]) {
      assert.equal(captureUrl(download(url), rules), url);
      assert.equal(captureUrl(download(url + "?signature=private"), rules), null);
      assert.equal(captureUrl(download(url.replace("https:", "http:")), rules), null);
    }
    assert.equal(captureUrl(download(url), parseRules("mp4,rar", "", 0)), null);
    assert.equal(captureUrl(download(url), parseRules(ext, "example.org", 0)), null);
  }
  for (const name of ["clip%2Empd", "license/clip.mpd", "drm/clip.mpd", "segment1.mpd", "film.m4s",
    "doc.mpd.exe", "archive.7z.000", ".7z.001", "volume.zip.0021", "archive.rar.001", "movie.001"]) {
    assert.equal(captureUrl(download(base + name), DEFAULT_RULES), null, name);
  }
});

test("only an equivalent public HTTPS installation file on the scoped software mirror can cross origins", () => {
  const redirected = download(installer, { finalUrl: mirror });
  assert.equal(captureUrl(redirected, DEFAULT_RULES), mirror);
  for (const domain of ["pc.qq.com", "sw.pcmgr.qq.com", "cdn.pcmgr.qq.com", "qq.com"]) {
    assert.equal(captureUrl(redirected, parseRules("exe", domain, 0)), null);
  }
  for (const finalUrl of [
    mirror.replace("https:", "http:"), mirror.replace("qq.com", "qq.com.test"),
    mirror.replace("cdn.pcmgr.qq.com", "cdn.qq.com"), mirror.replace("cdn.pcmgr.qq.com", "fakepcmgr.qq.com"),
    mirror.replace("qq.com", "qq.com:8443"), mirror.replace("WeChatWin", "Another"),
    mirror + "?signature=secret", mirror + "#fragment", mirror.replace("cdn.", "user@cdn.")
  ]) assert.equal(captureUrl({ ...redirected, finalUrl }, DEFAULT_RULES), null, finalUrl);
  assert.equal(captureUrl({ ...redirected, url: installer.replace("sw.pcmgr", "foo.pcmgr") }, DEFAULT_RULES), null);
  assert.equal(captureUrl(download(installer + ".zip", { finalUrl: mirror + ".zip" }), DEFAULT_RULES), null);
});

test("launchers, disguised executables, private paths and partial streams never qualify", () => {
  for (const name of [
    "qmsoft/loader/hello.exe", "QQPCDownload.exe", "qqpcdownload_softid_123.exe", "QQPC%44ownload.EXE",
    "guide.pdf.exe", "guide.PDF%2EEXE", "test%2ezip.exe", "doc.pdf%20.exe", "photo.jpg.msi",
    "movie.mp4.exe", "doc.rar.EXE", "report%252epdf.exe", "guide%E2%80%AEfdp.exe",
    "token/hidden/test.zip", "abc;jsessionid=secret/file.zip", "file%3Ftoken%3Dsecret.zip",
    "sid=private/report.zip", "secret%EF%BC%8Epdf.exe", "report.pdf%20(1).exe",
    "private/movie.mp4", "%75sers/me/song.mp3", "account/a/example.pdf", "profile/invoice.pdf",
    "download/https://cdn.example.org/another.exe", "access-token=hidden/update.msi",
    "sample.m4s", "sample.ts", "part0001.mp4", "dash/001.mp4", "widevine/chapter.mp4",
    "drm/video.m3u8", "widevine/main.m3u8", "keys/video.m3u8", "segment001.vtt",
    "sample%2Em3u8", "movie.m3u8?token=private", "fragment-1.m3u8"
  ]) {
    const url = "https://downloads.example.org/" + name;
    assert.equal(captureUrl(download(url), DEFAULT_RULES), null, name);
  }
  for (const filename of ["C:\\tmp\\QQPCDownload_22.exe", "C:\\tmp\\app.pdf.exe"]) {
    assert.equal(captureUrl(download(installer, { filename }), DEFAULT_RULES), null, filename);
  }
  for (const host of ["downloads.private", "server.corp", "files.localnet"]) {
    assert.equal(captureUrl(download("https://" + host + "/app.exe"), DEFAULT_RULES), null);
    assert.equal(captureUrl(download(installer, { referrer: "https://" + host + "/" }), DEFAULT_RULES), null);
  }
  for (const danger of [undefined, "", "file", "accepted", "asyncScanning", "blockedScanFailed", "uncommon"]) {
    assert.equal(captureUrl(download(installer, { danger }), DEFAULT_RULES), null);
  }
});

// A single simulated browser session. Timers only run when a test advances the clock.
function browser(item = download()) {
  const events = {}, local = { automatic: true }, session = {}, timers = new Map();
  const state = { item, allowed: true, status: "pending", messages: [], cancelled: [], paused: [], lookups: [] };
  const listener = name => ({ addListener(fn) { events[name] = fn; } });
  let now = 123456;
  const clock = {
    now: () => now,
    setTimeout(fn, delay) { timers.set(fn, now + delay); return fn; },
    clearTimeout(fn) { timers.delete(fn); }
  };
  const chrome = {
    runtime: {
      onStartup: listener("startup"), getManifest: () => ({ version: "1.0.0" }),
      async sendNativeMessage(_, message) {
        state.messages.push(message);
        if (message.op === "capture") return { ok: true, receipt };
        return { ok: true, status: message.op === "cancel" ? "cancelled" : state.status };
      }
    },
    permissions: {
      contains: async () => state.allowed, onRemoved: listener("removed"), onAdded: listener("added")
    },
    storage: {
      onChanged: listener("storage"),
      local: {
        get: async () => structuredClone(local),
        set: async fields => Object.assign(local, fields), remove: async key => { delete local[key]; }
      },
      session: {
        get: async key => ({ [key]: structuredClone(session[key]) }),
        set: async fields => Object.assign(session, structuredClone(fields))
      }
    },
    alarms: { onAlarm: listener("alarm"), create: async () => {}, clear: async () => {} },
    downloads: {
      onCreated: listener("created"), onChanged: listener("changed"), onErased: listener("erased"),
      onDeterminingFilename: listener("determine"),
      async search(query) { state.lookups.push(query); return state.item ? [{ ...state.item }] : []; },
      async pause(id) { state.paused.push(id); }, async cancel(id) { state.cancelled.push(id); }
    }
  };
  async function tick(ms = 2000) {
    now += ms;
    const work = [...timers].filter(([, due]) => due <= now);
    for (const [fn] of work) timers.delete(fn);
    await Promise.all(work.map(([fn]) => fn()));
  }
  return { chrome, events, state, local, session, timers, clock, tick };
}

test("a delayed safe verdict and final URL start one capture, with no pause or early cancellation", async () => {
  const b = browser(download(installer, { danger: "asyncScanning", finalUrl: "" }));
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  assert.deepEqual(b.state.messages, []);
  b.state.item.finalUrl = mirror;
  await b.events.changed({ id: 77, finalUrl: { current: mirror } });
  assert.deepEqual(b.state.messages, []);
  b.state.item.danger = "safe";
  await b.events.changed({ id: 77, danger: { current: "safe" } });
  await b.events.changed({ id: 77, finalUrl: { current: mirror }, filename: { current: "app.exe" } });
  assert.equal(b.state.messages[0].url, mirror);
  assert.deepEqual(b.state.messages.map(m => m.op), ["capture", "poll"]);
  assert.deepEqual(b.state.cancelled, []);
  b.state.status = "accepted";
  await b.tick();
  assert.deepEqual(b.state.cancelled, [77]);
  assert.deepEqual(b.state.paused, []);
  assert.equal(b.timers.size, 0);
  assert.deepEqual(b.local, { automatic: true });
  assert(b.state.lookups.every(query => JSON.stringify(query) === '{"id":77}'));
});

test("an early lookup can be empty and a change during an in-flight lookup supersedes the stale snapshot", { timeout: 3000 }, async () => {
  const b = browser(null);
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(download(installer, { finalUrl: "" }));
  assert.deepEqual(b.state.messages, []);
  let resolve, started;
  const signal = new Promise(done => { started = done; });
  const saved = b.chrome.downloads.search;
  b.chrome.downloads.search = async () => {
    b.chrome.downloads.search = saved;
    started();
    return new Promise(done => { resolve = done; });
  };
  const lookup = b.events.changed({ id: 77, danger: { current: "safe" } });
  await signal;
  b.state.item = download(installer, { finalUrl: mirror });
  await b.events.changed({ id: 77, finalUrl: { current: mirror } });
  resolve([download()]);
  await lookup;
  assert.deepEqual(b.state.messages.filter(m => m.op === "capture").map(m => m.url), [mirror]);
  await b.events.erased(77);
  assert.equal(b.state.messages.at(-1).op, "cancel");
});

test("metadata waits expire and terminal events cannot be reversed by a subsequent safe change", async () => {
  for (const mode of ["timeout", "danger", "pause", "interrupt", "erase", "disable", "revocation"]) {
    const b = browser(download(installer, { danger: undefined }));
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    assert.equal(b.timers.size, 1, mode);
    if (mode === "timeout") await b.tick(8001);
    if (mode === "danger") await b.events.changed({ id: 77, danger: { current: "file" } });
    if (mode === "pause") await b.events.changed({ id: 77, paused: { current: true } });
    if (mode === "interrupt") await b.events.changed({ id: 77, state: { current: "interrupted" } });
    if (mode === "erase") await b.events.erased(77);
    if (mode === "disable") await b.events.storage({ automatic: { newValue: false } }, "local");
    if (mode === "revocation") await b.events.removed({ permissions: ["downloads"] });
    b.state.item = download();
    await b.events.changed({ id: 77, danger: { current: "safe" } });
    await b.tick();
    assert.deepEqual(b.state.messages, [], mode);
    assert.equal(b.timers.size, 0, mode);
  }
});

test("a short retry recovers missed metadata events without reopening an expired download", async () => {
  for (const delay of [500, 9000]) {
    const b = browser(download(installer, { finalUrl: "" }));
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    assert.deepEqual(b.state.messages, []);
    b.state.item.finalUrl = mirror;
    await b.tick(delay);
    assert.deepEqual(b.state.messages.map(m => m.op), delay === 500 ? ["capture", "poll"] : []);
    await b.events.erased(77);
    assert.equal(b.timers.size, 0);
  }
});

test("a terminal change during cold startup or an in-flight request vetoes an otherwise eligible capture", { timeout: 3000 }, async () => {
  const b = browser();
  const ready = watchDownloads(b.chrome, b.clock);
  const pending = b.events.created(b.state.item);
  await b.events.changed({ id: 77, danger: { current: "unwanted" } });
  await Promise.all([pending, ready]);
  assert.deepEqual(b.state.messages, []);
  let resolve, started;
  const signal = new Promise(done => { started = done; });
  const send = b.chrome.runtime.sendNativeMessage;
  b.chrome.runtime.sendNativeMessage = async (host, message) => {
    if (message.op !== "capture") return send(host, message);
    started();
    return new Promise(done => { resolve = done; });
  };
  const capturing = b.events.created(b.state.item);
  await signal;
  await b.events.changed({ id: 77, finalUrl: { current: mirror } });
  resolve({ ok: true, receipt });
  await capturing;
  assert.deepEqual(b.state.messages, [{ op: "cancel", receipt }]);
  assert.deepEqual(b.state.cancelled, []);
});

test("recent non-private skips survive later events without a URL, filename or browser identifier", async () => {
  const b = browser(download(installer + "?token=hidden"));
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  const [skipped] = b.session.captureHistory;
  assert.deepEqual(Object.keys(skipped).sort(), ["at", "reason", "state"]);
  assert.match(skipped.reason, /参数/);
  assert.equal(skipped.at, b.clock.now());
  assert.equal(skipped.state, "skipped");
  assert.doesNotMatch(JSON.stringify(b.session), /https:|qq\.com|WeChatWin|hidden|token|77/);
  const first = structuredClone(b.session);
  await b.events.created(download("blob:https://private.example.org/secret", { incognito: true }));
  assert.deepEqual(b.session, first);
  b.state.item = download("blob:https://example.org/in-memory");
  await b.events.created(b.state.item);
  assert.deepEqual(b.session.captureHistory[1], skipped);
  assert.match(b.session.captureHistory[0].reason, /HTTPS/);
  assert.deepEqual(Object.keys(b.session), ["captureHistory"]);
  assert.deepEqual(b.local, { automatic: true });
  b.state.item = download();
  await b.events.created(b.state.item);
  assert.deepEqual(b.session.captureHistory.map(entry => entry.state), ["pending", "skipped", "skipped"]);
  await b.events.erased(77);
  assert.deepEqual(b.session.captureHistory.map(entry => entry.state), ["withdrawn", "skipped", "skipped"]);
  assert.doesNotMatch(JSON.stringify(b.session), /https:|qq\.com|WeChatWin|hidden|token|receipt|77/);
});

test("saved allowlists, optional permissions and disabled capture remain authoritative across startup", async () => {
  for (const mode of ["custom", "disabled", "revoked"]) {
    const b = browser();
    if (mode === "custom") b.local.rules = parseRules("zip, tar.xz", "ignored.example.org", 10);
    if (mode === "disabled") b.local.automatic = false;
    if (mode === "revoked") b.state.allowed = false;
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    assert.deepEqual(b.state.messages, []);
    assert.deepEqual(b.state.cancelled, []);
    if (mode === "custom") assert.deepEqual((await preferences(b.chrome)).rules, b.local.rules);
    else assert.deepEqual(b.session, {});
  }
});

test("a redirected receipt after restart still binds the original URL, final URL and download identity", async () => {
  for (const fields of [{}, { url: mirror }, { finalUrl: installer }, { startTime: "other" }]) {
    const b = browser(download(installer, { finalUrl: mirror }));
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    assert.equal(b.state.messages[0].url, mirror);
    assert.doesNotMatch(JSON.stringify(b.local), /https|pcmgr|WeChat/);
    b.timers.clear();
    Object.assign(b.state.item, fields);
    b.state.status = "accepted";
    await watchDownloads(b.chrome, b.clock);
    const changed = !!Object.keys(fields).length;
    assert.equal(b.state.messages.at(-1).op, changed ? "cancel" : "poll");
    assert.equal(b.state.messages.filter(m => m.op === "capture").length, 1);
    assert.deepEqual(b.state.cancelled, changed ? [] : [77]);
    assert.deepEqual(b.local, { automatic: true });
  }
});

test("a pause delivered while a restarted worker loads its receipts vetoes a stale safe snapshot", async () => {
  const b = browser();
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  b.timers.clear();
  b.state.status = "accepted";
  const ready = watchDownloads(b.chrome, b.clock);
  await b.events.changed({ id: 77, paused: { current: true } });
  await ready;
  assert.deepEqual(b.state.cancelled, []);
  assert.deepEqual(b.state.messages.at(-1), { op: "cancel", receipt });
  assert.deepEqual(b.local, { automatic: true });
});

test("session storage errors cannot interfere with queue confirmation, and late metadata cannot mask a newer skip", async () => {
  const b = browser(download(installer, { danger: "asyncScanning" }));
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  const late = b.state.item;
  await b.tick(1);
  b.state.item = download("qmsoft://qqpcdownload_softid=123", { id: 78 });
  await b.events.created(b.state.item);
  assert.match(b.session.captureHistory[0].reason, /普通下载/);
  const latest = structuredClone(b.session);
  b.state.item = { ...late, danger: "safe" };
  await b.events.changed({ id: 77, danger: { current: "safe" } });
  assert.deepEqual(b.session.captureHistory[0], latest.captureHistory[0]);
  assert.equal(b.session.captureHistory[1].state, "pending");
  await b.events.erased(77);
  b.chrome.storage.session.set = async () => { throw new Error("session unavailable"); };
  b.state.status = "accepted";
  await b.events.created(b.state.item);
  assert.deepEqual(b.state.cancelled, [77]);
});

test("a browser block, including one delivered during the final status check, wins over an accepted receipt", async () => {
  for (const mode of ["before", "after", "during"]) {
    const b = browser();
    await watchDownloads(b.chrome, b.clock);
    if (mode === "before") {
      await b.events.created({ ...b.state.item, danger: "file" });
      assert.deepEqual(b.state.messages, []);
    } else {
      await b.events.created(b.state.item);
      if (mode === "after") await b.events.changed({ id: 77, error: { current: "FILE_BLOCKED" } });
      if (mode === "during") {
        const search = b.chrome.downloads.search;
        let checks = 0;
        b.chrome.downloads.search = async query => {
          const snapshot = await search(query);
          if (++checks === 2) await b.events.changed({ id: 77, danger: { current: "uncommon" } });
          return snapshot;
        };
      }
      b.state.status = "accepted";
      await b.tick();
    }
    assert.deepEqual(b.state.cancelled, [], mode);
    assert.equal(b.timers.size, 0);
    assert.match(b.session.captureHistory[0].reason, /安全|阻止/);
  }
});

test("a late filename veto reports the actual issue without retaining the filename", async () => {
  for (const [name, why] of [["QQPCDownload_22.exe", /普通下载/], ["private.pdf.exe", /伪装/]]) {
    const b = browser();
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    await b.events.changed({ id: 77, filename: { current: "C:\\secret\\" + name } });
    assert.deepEqual(b.state.cancelled, []);
    assert.equal(b.session.captureHistory[0].state, "withdrawn");
    assert.match(b.session.captureHistory[0].reason, why);
    assert.doesNotMatch(JSON.stringify(b.session), /secret|QQPC|private|\.exe/);
  }
});

test("a single expiry alarm prunes session data without polling or looking up any download", async () => {
  const b = browser(download(installer + "?v=2"));
  const alarms = new Map();
  b.chrome.alarms.create = async (key, value) => alarms.set(key, value);
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  await b.tick(10000);
  await b.events.created(b.state.item);
  assert.equal(alarms.size, 1);
  const [[name, { when }]] = alarms;
  assert.equal(when, 123456 + 900000);
  await b.tick(890000);
  await b.events.alarm({ name });
  assert.equal(b.session.captureHistory.length, 1);
  await b.tick(10000);
  await b.events.alarm({ name });
  assert.deepEqual(b.session.captureHistory, []);
  assert.equal(b.state.lookups.length, 2);
  assert.deepEqual(b.state.messages, []);
});

test("a restarted worker advances only its pending receipt to accepted after browser cancellation", async () => {
  const b = browser();
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  await b.tick();
  assert.deepEqual(b.session.captureHistory, [{ at: 123456, state: "pending", receipt }]);
  b.timers.clear();
  b.state.status = "accepted";
  await watchDownloads(b.chrome, b.clock);
  assert.deepEqual(b.state.cancelled, [77]);
  assert.deepEqual(b.session.captureHistory, [{ at: 123456, state: "accepted", receipt }]);
  assert.deepEqual(b.local, { automatic: true });
  assert.doesNotMatch(JSON.stringify(b.session), /https:|qq\.com|WeChatWin|hidden|token|77/);
});

test("withdrawal, timeout, decline, lost host and a failed cancellation have distinct anonymous outcomes", async () => {
  for (const [mode, state, why] of [
    ["pause", "withdrawn", /暂停/], ["completed", "withdrawn", /完成/], ["revoke", "withdrawn", /权限/],
    ["rules", "withdrawn", /规则/], ["decline", "withdrawn", /确认/], ["expire", "withdrawn", /超时/],
    ["lost", "failed", /连接/], ["browser-error", "retained", /两端|浏览器/]
  ]) {
    const b = browser();
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    if (mode === "pause") await b.events.changed({ id: 77, paused: { current: true } });
    if (mode === "completed") await b.events.changed({ id: 77, state: { current: "complete" } });
    if (mode === "revoke") await b.events.removed({ permissions: ["downloads"] });
    if (mode === "rules") await b.events.storage({ rules: { newValue: DEFAULT_RULES } }, "local");
    if (mode === "decline") b.state.status = "cancelled";
    if (mode === "lost") b.chrome.runtime.sendNativeMessage = async () => { throw new Error("secret"); };
    if (mode === "browser-error") {
      b.state.status = "accepted";
      b.chrome.downloads.cancel = async () => { throw new Error("secret"); };
    }
    await b.tick(mode === "expire" ? 180001 : 2000);
    assert.deepEqual(b.state.cancelled, [], mode);
    assert.equal(b.session.captureHistory.length, 1, mode);
    const [event] = b.session.captureHistory;
    assert.equal(event.state, state, mode);
    assert.match(event.reason, why, mode);
    assert.doesNotMatch(JSON.stringify(event), /https:|qq\.com|WeChatWin|secret|token|77/, mode);
    assert.equal(event.receipt, mode === "browser-error" ? receipt : undefined, mode);
  }
});

test("a withdrawal racing an admission or missing its reply never claims that the browser was stopped", async () => {
  for (const reply of ["accepted", "pending", "unknown", "disconnect"]) {
    const b = browser();
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    b.chrome.runtime.sendNativeMessage = async (_, payload) => {
      assert.deepEqual(payload, { op: "cancel", receipt });
      if (reply === "disconnect") throw new Error("lost");
      return { ok: true, status: reply };
    };
    await b.events.changed({ id: 77, paused: { current: true } });
    assert.deepEqual(b.state.cancelled, []);
    assert.equal(b.session.captureHistory.length, 1);
    assert.equal(b.session.captureHistory[0].state, reply === "accepted" ? "retained" : "failed", reply);
    assert.deepEqual(b.local, { automatic: true });
  }
});

test("two requests for the same file may be accepted and declined independently", async () => {
  const b = browser();
  const second = "68".repeat(16);
  let captures = 0;
  b.chrome.downloads.search = async ({ id }) => [download(installer, { id })];
  b.chrome.runtime.sendNativeMessage = async (_, msg) => {
    if (msg.op === "capture") return { ok: true, receipt: captures++ ? second : receipt };
    return { ok: true, status: b.state.status === "pending" ? "pending" :
      msg.receipt === receipt ? "accepted" : "cancelled" };
  };
  await watchDownloads(b.chrome, b.clock);
  await Promise.all([77, 77, 78].map(id => b.events.created(download(installer, { id }))));
  assert.equal(captures, 2);
  assert.deepEqual(b.session.captureHistory.map(x => x.state), ["pending", "pending"]);
  b.state.status = "accepted";
  await b.tick();
  assert.deepEqual(b.state.cancelled, [77]);
  assert.deepEqual(b.session.captureHistory.map(x => x.state).sort(), ["accepted", "withdrawn"]);
  assert.equal(b.session.captureHistory.find(x => x.state === "accepted").receipt, receipt);
});

test("the ninth concurrent candidate gets a skip reason, with no extra receipt or history lookup", async () => {
  const b = browser();
  b.chrome.downloads.search = async ({ id }) => [download(installer, { id })];
  let captures = 0;
  b.chrome.runtime.sendNativeMessage = async (_, msg) => msg.op === "capture" ?
    { ok: true, receipt: String(++captures).repeat(32) } : { ok: true, status: "pending" };
  await watchDownloads(b.chrome, b.clock);
  for (let id = 1; id <= 9; id++) await b.events.created(download(installer, { id }));
  assert.equal(captures, 8);
  assert.equal(b.session.captureHistory[0].state, "skipped");
  assert.match(b.session.captureHistory[0].reason, /8/);
  assert.deepEqual(b.state.cancelled, []);
});

function determine(b, item = b.state.item) {
  const calls = [];
  const result = b.events.determine(item, (...args) => calls.push(args));
  return { result, calls };
}

test("an eligible new download can wait for admission before finalizing its original filename", async () => {
  for (const when of ["created", "capturing", "polling"]) {
    const b = browser(download("https://downloads.example.org/subtitles.srt", { totalBytes: 86 }));
    await watchDownloads(b.chrome, b.clock);
    let held;
    const send = b.chrome.runtime.sendNativeMessage;
    b.chrome.runtime.sendNativeMessage = async (host, payload) => {
      if (when === "capturing" && payload.op === "capture") held = determine(b);
      return send(host, payload);
    };
    const pending = b.events.created(b.state.item);
    if (when === "created") held = determine(b);
    await pending;
    if (when === "polling") held = determine(b);
    assert.equal(held.result, true, when);
    assert.deepEqual(held.calls, []);
    b.chrome.downloads.cancel = async id => {
      b.state.cancelled.push(id);
      assert.deepEqual(held.calls, [], "cancel first, then release the browser filename");
    };
    b.state.status = "accepted";
    await b.tick();
    assert.deepEqual(b.state.cancelled, [77]);
    assert.deepEqual(held.calls, [[]], when);
    await b.tick(13000);
    assert.equal(held.calls.length, 1);
    assert.deepEqual(b.state.paused, []);
    assert.equal(b.timers.size, 0);
  }
});

test("the filename callback is synchronous for unrelated, filtered, unsafe, disabled or restored downloads", async () => {
  const b = browser();
  await watchDownloads(b.chrome, b.clock);
  function immediate(item) {
    const { result, calls } = determine(b, item);
    assert.notEqual(result, true);
    assert.deepEqual(calls, [[]]);
  }
  immediate(b.state.item);
  await b.events.created(b.state.item);
  for (const fields of [
    { id: 78 }, { startTime: "other" }, { url: mirror }, { finalUrl: mirror }, { incognito: true },
    { byExtensionId: "other" }, { referrer: "http://example.org" }
  ]) immediate({ ...b.state.item, ...fields });
  assert.equal(b.state.messages.length, 2);
  b.timers.clear();
  await watchDownloads(b.chrome, b.clock);
  immediate(b.state.item);
  await b.events.erased(77);
  for (const fields of [
    { danger: "asyncScanning" }, { danger: "accepted" }, { danger: "file" }, { paused: true },
    { filename: "C:\\temp\\test.pdf.exe" }, { filename: "qqpcdownload_softid_123.exe" }
  ]) {
    b.state.item = download(installer, fields);
    const pending = b.events.created(b.state.item);
    immediate(b.state.item);
    await pending;
    await b.events.erased(77);
  }
  b.state.item = download();
  b.local.rules = parseRules("zip", "", 0);
  await b.events.storage({ rules: { newValue: b.local.rules } }, "local");
  let pending = b.events.created(b.state.item);
  immediate(b.state.item);
  await pending;
  b.local.automatic = false;
  delete b.local.rules;
  await b.events.storage({ automatic: { newValue: false } }, "local");
  pending = b.events.created(b.state.item);
  immediate(b.state.item);
  await pending;
  assert.deepEqual(b.state.cancelled, []);
});

test("a filename wait expires at twelve seconds even with a pending draft and can never be extended", async () => {
  const b = browser();
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  const held = determine(b);
  assert.equal(held.result, true);
  await b.tick(11999);
  assert.deepEqual(held.calls, []);
  const duplicate = determine(b);
  assert.deepEqual(duplicate.calls, [[]]);
  await b.tick(1);
  assert.deepEqual(held.calls, [[]]);
  assert.deepEqual(b.state.cancelled, []);
  assert.deepEqual(b.state.paused, []);
  const late = determine(b);
  assert.deepEqual(late.calls, [[]]);
  await b.events.changed({ id: 77, state: { current: "complete" } });
  await b.tick(20000);
  assert.equal(held.calls.length, 1);
  assert.equal(duplicate.calls.length, 1);
  assert.equal(late.calls.length, 1);
  assert.equal(b.timers.size, 0);
});

test("every terminal or withdrawal path releases a held filename once, without overriding it", async () => {
  for (const mode of ["decline", "pause", "erase", "rules", "disable", "revoke", "unsafe", "url", "failed", "lost"]) {
    const b = browser();
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    const held = determine(b);
    assert.equal(held.result, true, mode);
    if (mode === "decline") { b.state.status = "cancelled"; await b.tick(); }
    if (mode === "pause") await b.events.changed({ id: 77, paused: { current: true } });
    if (mode === "erase") await b.events.erased(77);
    if (mode === "rules") await b.events.storage({ rules: { newValue: parseRules("pdf", "", 0) } }, "local");
    if (mode === "disable") await b.events.storage({ automatic: { newValue: false } }, "local");
    if (mode === "revoke") await b.events.removed({ permissions: ["downloads"] });
    if (mode === "unsafe") await b.events.changed({ id: 77, danger: { current: "file" } });
    if (mode === "url") await b.events.changed({ id: 77, finalUrl: { current: mirror } });
    if (mode === "failed" || mode === "lost") {
      b.chrome.runtime.sendNativeMessage = async () => {
        if (mode === "lost") throw new Error("disconnected");
        return { ok: false };
      };
      await b.tick();
    }
    assert.deepEqual(held.calls, [[]], mode);
    await b.tick(13000);
    assert.equal(held.calls.length, 1, mode);
    assert.equal(b.timers.size, 0, mode);
    assert.deepEqual(b.state.cancelled, [], mode);
    assert.deepEqual(b.state.paused, [], mode);
  }
});

test("an in-flight capture never keeps the filename after a risk signal, revocation or host timeout", async () => {
  for (const mode of ["danger", "revoke", "timeout"]) {
    const b = browser();
    let resolve;
    const result = new Promise(done => { resolve = done; });
    const send = b.chrome.runtime.sendNativeMessage;
    b.chrome.runtime.sendNativeMessage = (host, msg) => msg.op === "capture" ? result : send(host, msg);
    await watchDownloads(b.chrome, b.clock);
    const pending = b.events.created(b.state.item);
    const held = determine(b);
    assert.equal(held.result, true);
    await new Promise(done => setImmediate(done));
    if (mode === "danger") await b.events.changed({ id: 77, danger: { current: "uncommon" } });
    if (mode === "revoke") await b.events.removed({ permissions: ["downloads"] });
    if (mode === "timeout") { await b.tick(6001); await pending; }
    assert.deepEqual(held.calls, [[]], mode);
    resolve({ ok: true, receipt });
    await pending;
    await new Promise(done => setImmediate(done));
    await b.tick(13000);
    assert.deepEqual(held.calls, [[]], mode);
    assert.deepEqual(b.state.cancelled, []);
    assert.deepEqual(b.state.paused, []);
    assert.equal(b.timers.size, 0);
  }
});

test("a new risk or disguised tentative filename vetoes an earlier safe snapshot", async () => {
  for (const fields of [
    { danger: "file" }, { danger: "asyncScanning" }, { error: "FILE_BLOCKED" },
    { filename: "report.pdf.exe" }, { filename: "qqpcdownload_softid_1_@.exe" }
  ]) {
    const b = browser();
    await watchDownloads(b.chrome, b.clock);
    await b.events.created(b.state.item);
    const held = determine(b);
    const unsafe = determine(b, { ...b.state.item, ...fields });
    assert.deepEqual(unsafe.calls, [[]]);
    assert.notEqual(unsafe.result, true);
    assert.deepEqual(held.calls, [[]]);
    b.state.status = "accepted";
    await new Promise(done => setImmediate(done));
    await b.tick(13000);
    assert.deepEqual(b.state.cancelled, []);
    assert.deepEqual(held.calls, [[]]);
    assert.deepEqual(unsafe.calls, [[]]);
    assert.deepEqual(b.state.messages.at(-1), { op: "cancel", receipt });
  }
});

test("a disconnected idle native port releases the filename immediately, even if a later poll reconnects", async () => {
  const b = browser();
  let disconnect;
  b.chrome.runtime.connectNative = () => {
    let receive;
    return {
      onDisconnect: { addListener(fn) { disconnect = fn; } },
      onMessage: { addListener(fn) { receive = fn; } },
      postMessage(msg) { queueMicrotask(() => receive({ ok: true, status: msg.op === "cancel" ? "cancelled" : "pending" })); },
      disconnect() {}
    };
  };
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  const held = determine(b);
  assert.equal(held.result, true);
  disconnect();
  assert.deepEqual(held.calls, [[]]);
  await b.tick(2000);
  await b.events.erased(77);
  await b.tick(13000);
  assert.deepEqual(held.calls, [[]]);
  assert.equal(b.timers.size, 0);
});

test("cold or stale authorization never delays filename choice and a throwing suggest is never retried", async () => {
  const b = browser();
  const ready = watchDownloads(b.chrome, b.clock);
  const pending = b.events.created(b.state.item);
  const cold = determine(b);
  assert.notEqual(cold.result, true);
  assert.deepEqual(cold.calls, [[]]);
  await Promise.all([ready, pending]);
  await b.events.erased(77);
  let count = 0;
  await b.events.created(b.state.item);
  const registered = b.events.determine(b.state.item, () => { count++; throw new Error("browser disappeared"); });
  assert.equal(registered, true);
  await b.events.erased(77);
  await b.tick(15000);
  assert.equal(count, 1);
  const saved = b.chrome.permissions.contains;
  let resolve;
  b.chrome.permissions.contains = () => new Promise(done => { resolve = done; });
  const opening = b.events.added({ permissions: ["downloads"] });
  b.state.allowed = false;
  await b.events.removed({ permissions: ["downloads"] });
  b.chrome.permissions.contains = saved;
  resolve(true);
  await opening;
  const next = b.events.created(b.state.item);
  const revoked = determine(b);
  assert.notEqual(revoked.result, true);
  assert.deepEqual(revoked.calls, [[]]);
  await next;
});

test("an unsafe filename event during metadata discovery cannot be superseded by a later safe event", async () => {
  const b = browser(download(installer, { finalUrl: "", danger: undefined }));
  await watchDownloads(b.chrome, b.clock);
  await b.events.created(b.state.item);
  const blocked = determine(b, download(installer, { danger: "file" }));
  assert.deepEqual(blocked.calls, [[]]);
  b.state.item = download();
  await b.events.changed({ id: 77, danger: { current: "safe" }, finalUrl: { current: installer } });
  await b.tick(15000);
  assert.deepEqual(b.state.messages, []);
  assert.deepEqual(b.state.cancelled, []);
  assert.deepEqual(blocked.calls, [[]]);
});

test("an early filename wait ends immediately if Chrome cannot find the new download", async () => {
  const b = browser(null);
  await watchDownloads(b.chrome, b.clock);
  const pending = b.events.created(download());
  const held = determine(b, download());
  assert.equal(held.result, true);
  await pending;
  assert.deepEqual(held.calls, [[]]);
  await b.tick(15000);
  assert.equal(held.calls.length, 1);
  assert.deepEqual(b.state.messages, []);
});
