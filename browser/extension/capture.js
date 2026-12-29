import { HOST, LinkError, candidate, desktopAvailable, nativeRequest, sendLinks } from "./common.js";

export const DEFAULT_RULES = {
  extensions: [
    "exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "dmg", "pkg", "apk", "xapk", "deb", "rpm", "appimage",
    "zip", "7z", "rar", "tar", "tar.gz", "tar.xz", "tar.bz2", "tgz", "gz", "bz2", "xz", "zst", "cab", "iso", "img", "torrent",
    "pdf", "epub", "mobi", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "rtf", "odt", "ods", "odp",
    "mp4", "m4v", "mov", "mkv", "webm", "ogv", "flv", "wmv", "avi", "mpg", "mpeg", "3gp", "rmvb",
    "mp3", "m4a", "m4b", "flac", "ogg", "oga", "wav", "opus", "wma", "aac", "aiff", "ape",
    "srt", "vtt", "ass", "ssa", "m3u8", "mpd",
    "jpg", "jpeg", "png", "gif", "webp", "avif", "bmp", "heic", "heif", "tif", "tiff", "jxl", "svg", "ico"
  ],
  excluded: [],
  minimumMiB: 0
};

const ACCESS = { permissions: ["downloads"] };
const PREFIX = "draft:";
const WINDOW_MS = 180000;
const RECEIPT = /^[0-9a-f]{32}$/;
const validReceipt = value => typeof value === "string" && RECEIPT.test(value);
const POLL_MS = 2000;
const METADATA_MS = 8000;
const FILENAME_MS = 12000;
const WAIT_METADATA = Symbol("pending metadata");
const HISTORY_MS = 15 * 60 * 1000;
const HISTORY_LIMIT = 12;
const HISTORY_ALARM = "pf-capture-history";
// Only these local explanations may enter the session log or the popup.
const notes = {
  unsafe: "浏览器尚未确认下载安全。",
  launcher: "这是软件管家引导程序，请选择普通下载。",
  inactive: "浏览器下载已暂停、结束或被阻止。",
  noFinal: "尚未取得最终下载地址。",
  query: "链接含查询参数或片段，已留在浏览器。",
  direct: "只接管不含登录信息的公开 HTTPS 直链。",
  redirect: "下载跳转到了其他来源。",
  referrer: "来源页面不属于公开 HTTPS 网站。",
  noReferrer: "无法确认来源页面。",
  internal: "下载地址或来源页面属于内部网络。",
  excluded: "下载地址或来源页面在例外域名中。",
  disguise: "文件名可能伪装了安装包后缀。",
  manifest: "媒体清单需要明确的 .m3u8 或 .mpd 地址。",
  fragment: "这是媒体分片，请选择完整文件。",
  suffix: "文件后缀不在接管规则中。",
  minimum: "文件过小或大小未知，未达到接管门槛。",
  retained: "请核对两端的下载状态。",
  changed: "下载状态或地址已变化。",
  missing: "浏览器未返回当前下载信息。",
  expired: "桌面端确认超时，请核对两端的下载状态。",
  rejected: "桌面端未接收下载，请检查浏览器接入设置。",
  timeout: "等待确认超时。",
  declined: "桌面端未确认入队。",
  noAdmission: "桌面端没有确认入队，已保留浏览器下载。",
  uncertain: "无法确认浏览器原下载已取消，请核对两端。",
  disconnected: "接管未完成，请检查桌面端连接和浏览器下载状态。",
  erased: "浏览器已移除此下载。",
  busy: "同时等待确认的下载已达 8 项。",
  paused: "浏览器下载已暂停。",
  complete: "浏览器下载已完成。",
  stopped: "浏览器下载已中断或地址已变化。",
  revoked: "下载权限已撤销。",
  disabled: "自动接管已关闭。",
  rules: "接管规则已更改。"
};
const historyReasons = new Set(Object.values(notes));
const PROGRESS_RECEIPT = /^[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}$/;
const PROGRESS_STATES = new Set(["queued", "running", "paused", "completed", "failed", "cancelled"]);
const manualSends = new WeakMap();
let historyQueue = Promise.resolve();

function historyEntry(entry, now) {
  if (!Number.isSafeInteger(entry?.at) || entry.at > now || now - entry.at >= HISTORY_MS) return;
  const { at, state, receipt, count, reason } = entry;
  const row = { at, state };
  if (state === "sent") {
    if (!Number.isInteger(count) || count < 1 || count > 100) return;
    row.count = count;
  } else if (["accepted", "retained", "pending"].includes(state)) {
    if (!validReceipt(receipt)) return;
    row.receipt = receipt;
  } else if (!["withdrawn", "skipped", "failed", "send-failed"].includes(state)) return;
  if (["retained", "withdrawn", "skipped", "failed"].includes(state) && historyReasons.has(reason)) row.reason = reason;
  return row;
}

function recent(entries, now) {
  if (!Array.isArray(entries)) return [];
  return entries.slice(0, HISTORY_LIMIT).map(entry => historyEntry(entry, now)).filter(Boolean);
}

export async function readHistory(api) {
  try {
    const stored = await api.storage.session?.get("captureHistory");
    return recent(stored?.captureHistory, Date.now()).filter(row => !row.receipt || PROGRESS_RECEIPT.test(row.receipt));
  } catch { return []; }
}

// Snapshots are display-only. A malformed, stale or missing snapshot must
// never be interpreted as a receipt poll or an instruction to cancel.
export async function downloadProgress(api, entries) {
  const receipts = [...new Set(recent(entries, Date.now())
    .filter(row => row.state === "accepted" || row.state === "retained")
    .map(row => row.receipt).filter(id => PROGRESS_RECEIPT.test(id)))];
  const result = new Map();
  if (!receipts.length) return result;
  let items;
  try {
    ({ items } = await native(api, { op: "progress", receipts }));
  } catch { return result; }
  if (!Array.isArray(items) || items.length > HISTORY_LIMIT) return result;
  const seen = new Set();
  for (const item of items) {
    if (!receipts.includes(item?.receipt)) continue;
    const { receipt, state, done, total } = item;
    if (seen.has(receipt)) {
      result.delete(receipt);
      continue;
    }
    seen.add(receipt);
    if (!PROGRESS_STATES.has(state) || !Number.isSafeInteger(done) || done < 0 ||
        total !== null && (!Number.isSafeInteger(total) || total <= 0 || done > total)) continue;
    result.set(receipt, { state, done, total });
  }
  return result;
}

// The popup and the service worker can both submit drafts. Serialize only
// diagnostics, never admission, browser validation or native messaging.
async function saveHistory(api, event, clock = Date, receipt) {
  const session = api.storage?.session;
  if (!session?.get) return;
  async function update() {
    const { captureHistory } = await session.get("captureHistory");
    const now = clock.now();
    const entries = recent(captureHistory, now);
    const row = event && historyEntry({ at: now, ...event }, now);
    if (row) {
      const index = receipt ? entries.findIndex(row => row.receipt === receipt && row.state === "pending") : -1;
      // A late receipt updates the existing row without obscuring a newer skip.
      if (index >= 0) entries[index] = { ...row, at: entries[index].at };
      else entries.unshift(row);
      entries.sort((a, b) => b.at - a.at);
      if (entries.length > HISTORY_LIMIT) {
        // At most eight active receipts. Keep their rows until resolved.
        const last = entries.findLastIndex(row => row.state !== "pending");
        entries.splice(last, 1);
      }
    }
    await session.set({ captureHistory: entries });
    const oldest = entries.at(-1);
    if (oldest) await api.alarms?.create(HISTORY_ALARM, { when: oldest.at + HISTORY_MS });
  }
  try {
    const locks = globalThis.navigator?.locks;
    if (locks) await locks.request(HISTORY_ALARM, update);
    else await (historyQueue = historyQueue.then(update, update));
  } catch { /* Diagnostics never change the result of a send. */ }
}

export async function sendTrackedLinks(input, api = chrome) {
  let sends = manualSends.get(api.runtime);
  if (!sends) manualSends.set(api.runtime, sends = new Map());
  if (sends.has(input)) return sends.get(input);
  const result = sendLinks(input, api.runtime).then(async count => {
    await saveHistory(api, { state: "sent", count });
    return count;
  }, async error => {
    await saveHistory(api, { state: "send-failed" });
    throw error;
  }).finally(() => sends.delete(input));
  sends.set(input, result);
  return result;
}

function metadata(api, agent = globalThis.navigator?.userAgent || "") {
  return { version: api.runtime.getManifest().version, browser: /\bEdg\//.test(agent) ? "edge" : "chrome" };
}

async function native(api, payload) {
  const reply = await nativeRequest(api.runtime, payload);
  if (reply?.ok !== true) throw new LinkError("桌面端未响应请求，请检查版本和浏览器接入设置。");
  return reply;
}

async function requestCapture(api, url, clock) {
  const payload = { op: "capture", url, ...metadata(api) };
  const reply = await nativeRequest(api.runtime, payload, {
    clock,
    onLateReply(late) {
      if (late?.ok !== true || !validReceipt(late.receipt)) return;
      // Use a separate one-shot channel. A stale reply can only withdraw its
      // own draft, even if the polling port has disconnected or been reused.
      return nativeRequest(api.runtime, { op: "cancel", receipt: late.receipt }, { clock });
    }
  });
  return reply?.ok === true && validReceipt(reply.receipt) ? reply.receipt : null;
}

export class DesktopVersionError extends LinkError {}

export async function ping(api, automatic, agent) {
  const reply = await native(api, { op: "ping", ...metadata(api, agent), automatic: automatic === true });
  if (typeof reply.version !== "string" || reply.version.length > 40 ||
      !/^\d+\.\d+\.\d+(?:[-+][a-z0-9.+-]{1,32})?$/i.test(reply.version) ||
      !Array.isArray(reply.features) || !reply.features.includes("draft")) {
    throw new DesktopVersionError("桌面端版本不兼容，请更新对应系统的 Paperwing 桌面端，再点「重新检测」。");
  }
  return reply;
}

function list(input) {
  if (typeof input !== "string" || input.length > 4096) throw new LinkError("规则过长，请精简。");
  const values = input.toLowerCase().split(/[\s,，;；、]+/).filter(Boolean);
  if (values.length > 100) throw new LinkError("每组规则最多 100 项。");
  return values;
}

export function parseRules(suffixes, domains, minimum) {
  const extensions = list(suffixes).map(value => value.replace(/^\./, ""));
  if (!extensions.length || extensions.some(value => !/^[a-z0-9]+(?:\.[a-z0-9]+)*$/.test(value) || value.length > 32)) {
    throw new LinkError("请填写文件后缀，如 zip、7z 或 tar.gz。");
  }
  const excluded = list(domains).map(value => {
    const name = value.replace(/^\*\./, "").replace(/\.$/, "");
    if (!/[\\/:?#@%]/.test(name)) {
      try {
        const host = new URL("https://" + name).hostname;
        if (host.length <= 253 && host.includes(".") &&
            host.split(".").every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label))) return host;
      } catch { /* Show one consistent validation error below. */ }
    }
    throw new LinkError("例外请填域名，如 example.com，无需协议或路径。");
  });
  if (!/^\d{1,7}$/.test(String(minimum)) || Number(minimum) > 1048576) {
    throw new LinkError("最小大小须为 0 到 1048576 之间的整数。");
  }
  return { extensions: [...new Set(extensions)], excluded: [...new Set(excluded)], minimumMiB: Number(minimum) };
}

export async function preferences(api) {
  const [{ automatic, rules }, granted, desktop] = await Promise.all([
    api.storage.local.get(["automatic", "rules"]), api.permissions.contains(ACCESS), desktopAvailable(api.runtime)
  ]);
  let current = DEFAULT_RULES;
  if (rules !== undefined) {
    try {
      current = parseRules(rules.extensions.join(","), rules.excluded.join(","), rules.minimumMiB);
    } catch {
      // Never broaden an invalid stored allowlist.
      return { automatic: false, granted, rules: DEFAULT_RULES, invalid: true };
    }
  }
  return { automatic: automatic === true && granted && desktop, granted, rules: current };
}

export async function setAutomatic(api, enabled) {
  if (enabled) {
    const desktop = desktopAvailable(api.runtime);
    if (desktop !== true && !await desktop) throw new LinkError("当前设备不支持接管下载。");
    // Calling request directly from the click handler preserves the user gesture.
    if (!await api.permissions.request(ACCESS)) throw new LinkError("未授权，仍由浏览器下载。");
    try {
      await api.storage.local.set({ automatic: true });
    } catch (error) {
      await api.permissions.remove(ACCESS);
      throw error;
    }
  } else {
    let saved = false;
    try {
      await api.storage.local.set({ automatic: false });
      saved = true;
    } catch { /* Revocation must still work when local storage fails. */ }
    if (await api.permissions.contains(ACCESS) && !await api.permissions.remove(ACCESS)) {
      throw new LinkError("无法撤销权限，请在浏览器扩展管理中移除权限。");
    }
    if (!saved) throw new LinkError("已撤销权限，但未能保存开关状态。");
  }
}

const PRIVATE_FIELDS = new Set([
  "private", "user", "users", "account", "accounts", "profile", "auth", "authorization", "authkey",
  "token", "accesstoken", "sig", "signature", "session", "sessionid", "jsessionid", "sid", "jwt",
  "password", "passwd", "passkey", "pwd", "cookie", "apikey", "accesskey", "credential", "secret"
]);
function direct(value) {
  if (typeof value !== "string" || !/^https:\/\//i.test(value) || value.length > 8192 ||
      /[?#]|%(?:0[0-9a-f]|1[0-9a-f]|7f)/i.test(value)) return null;
  const checked = candidate(value);
  if (!checked?.startsWith("https://") || checked.length > 8192) return null;
  const url = new URL(checked);
  try {
    if (/%2f/i.test(url.pathname)) return null;
    const path = decodeURIComponent(url.pathname);
    if (/[\\?#]|%[0-9a-f]{2}|:\/\//i.test(path) ||
        /\/(?:drm|widevine|fairplay|playready|licen[cs]e|keys?)(?:[./_-]|$)/i.test(path)) return null;
    for (const part of path.split(/[;/]/)) {
      const key = part.split("=", 1)[0].toLowerCase().replace(/[-_]/g, "");
      if (PRIVATE_FIELDS.has(key)) return null;
    }
    return { url, path, name: path.split("/").at(-1) };
  } catch { return null; }
}

const INSTALLER = /\.(?:exe|msi|msix(?:bundle)?|appx(?:bundle)?|apk|xapk|dmg|pkg|deb|rpm|appimage)$/i;
const DISGUISES = new Set([...DEFAULT_RULES.extensions, "txt", "html", "htm"]);
function disguised(name) {
  if (/[\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/.test(name)) return true;
  name = name.normalize("NFKC");
  if (!INSTALLER.test(name)) return false;
  const stem = name.slice(0, name.lastIndexOf(".")).replace(/ \(\d+\)$/, "").replace(/[.\s]+$/, "");
  return stem.includes(".") && DISGUISES.has(stem.split(".").at(-1).toLowerCase());
}

function compatibleOrigins(source, target) {
  if (source.url.origin === target.url.origin) return true;
  // An installer may be served by another Tencent PC Manager mirror. Do not
  // extend this to the rest of qq.com, alternate ports, or a renamed file.
  return source.url.origin === "https://sw.pcmgr.qq.com" &&
    target.url.hostname.endsWith(".pcmgr.qq.com") && !target.url.port &&
    source.name === target.name && /\.exe$/i.test(source.name);
}

function scanning(danger) {
  return !danger || danger === "asyncScanning" || danger === "asyncLocalPasswordScanning";
}

const launcher = value => /qmsoft|qqpcdownload/i.test(value);
const basename = path => typeof path === "string" ? path.split(/[\\/]/).at(-1) : "";
function nameRisk(path) {
  const name = basename(path);
  return launcher(name) ? notes.launcher : disguised(name) ? notes.disguise : null;
}

// Only inspect the download being created. All exclusions are evaluated locally.
// Never transfer referrers, browser filenames, form data or the active page URL.
function decision(item, rules) {
  if (!item || item.incognito !== false || item.byExtensionId) return {};
  if (item.state !== "in_progress" || item.paused !== false || item.error) {
    return { reason: notes.inactive };
  }
  if (item.danger !== "safe") {
    return { reason: notes.unsafe, retry: scanning(item.danger) };
  }
  const filename = basename(item.filename);
  if ([item.url, item.finalUrl, filename].some(launcher)) return { reason: notes.launcher };
  if (!item.url || !item.finalUrl) return { reason: notes.noFinal, retry: true };
  if (/[?#]/.test(item.url) || /[?#]/.test(item.finalUrl)) {
    return { reason: notes.query };
  }
  const source = direct(item.url);
  const target = direct(item.finalUrl);
  if (!source || !target) return { reason: notes.direct };
  if (!compatibleOrigins(source, target)) return { reason: notes.redirect };
  const hosts = [source.url.hostname, target.url.hostname];
  if (item.referrer) {
    try {
      const ref = new URL(item.referrer);
      if (ref.protocol !== "https:" || ref.username || ref.password || !candidate(ref.origin)) {
        return { reason: notes.referrer };
      }
      hosts.push(ref.hostname);
    } catch { return { reason: notes.noReferrer }; }
  }
  for (const hostname of hosts) {
    const host = hostname.replace(/\.$/, "");
    if (/\.(?:private|corp|localnet)$/.test(host)) return { reason: notes.internal };
    if (rules.excluded.some(domain => host === domain || host.endsWith("." + domain))) {
      return { reason: notes.excluded };
    }
  }
  if (launcher(source.path) || launcher(target.path)) return { reason: notes.launcher };
  if ([source.name, target.name, filename].some(disguised)) return { reason: notes.disguise };
  const path = target.path.toLowerCase();
  const manifest = /\.(?:m3u8|mpd)$/;
  if (manifest.test(path) && !manifest.test(target.url.pathname.toLowerCase())) {
    return { reason: notes.manifest };
  }
  if (/\.(?:mp4|m4a|aac|webm|m4v|mp3|ogg|opus|srt|vtt|ass|ssa|m3u8|mpd)$/.test(path) &&
      (/(?:^|[./_-])(?:init|chunks?|segments?|seg|fragments?|frag|part)(?:[./_-]|\d|$)/.test(path) ||
       !manifest.test(path) && /\/(?:dash|hls)\/(?:[^/]+\/)*\d+\.\w+$/.test(path))) {
    return { reason: notes.fragment };
  }
  const volume = /[^/]\.(7z|zip)\.(?!000$)\d{3}$/.exec(path);
  if (!rules.extensions.some(extension => path.endsWith("." + extension) || volume?.[1] === extension)) {
    return { reason: notes.suffix, retry: !item.filename && !target.name.includes(".") };
  }
  if (rules.minimumMiB > 0 && !(item.totalBytes >= rules.minimumMiB * 1048576)) {
    return { reason: notes.minimum, retry: !(item.totalBytes >= 0) };
  }
  return { url: target.url.href };
}

export function captureUrl(item, rules) {
  return decision(item, rules).url ?? null;
}

// The host answers one frame at a time. Never issue a second request on the
// port before the first one has a reply, otherwise receipts could get mixed up.
function receiptChannel(api, disconnected) {
  let port;
  let active;
  let queue = Promise.resolve();

  function close(disconnected = false) {
    const old = port;
    port = null;
    if (active) {
      clearTimeout(active.timer);
      active.reject(new Error("Native bridge disconnected"));
      active = null;
    }
    if (!disconnected) old?.disconnect();
  }

  function exchange(payload) {
    if (!api.runtime.connectNative) return native(api, payload);
    if (!port) {
      const channel = api.runtime.connectNative(HOST);
      port = channel;
      channel.onDisconnect.addListener(() => {
        void api.runtime.lastError;
        if (port === channel) {
          close(true);
          disconnected();
        }
      });
      channel.onMessage.addListener(reply => {
        if (channel !== port) return;
        if (!active || reply?.ok !== true) return close();
        clearTimeout(active.timer);
        active.resolve(reply);
        active = null;
      });
    }
    return new Promise((resolve, reject) => {
      active = { resolve, reject, timer: setTimeout(close, 6000) };
      try { port.postMessage(payload); } catch { close(); }
    });
  }

  return {
    send(payload) {
      const result = queue.then(() => exchange(payload));
      queue = result.catch(() => {});
      return result;
    },
    closeIfIdle() {
      const last = queue;
      last.then(() => { if (queue === last && !active) close(); });
    }
  };
}

async function fingerprint(source, url) {
  const identity = source === url ? url : JSON.stringify([source, url]);
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(identity));
  return Array.from(new Uint8Array(bytes), n => n.toString(16).padStart(2, "0")).join("");
}

// A URL fingerprint binds the receipt to the same target across worker restarts.
// The original runs throughout confirmation, so losing optional permission or
// unloading the extension can never strand a browser download in a paused state.
export function watchDownloads(api, clock = {
  now: Date.now, setTimeout: (cb, ms) => setTimeout(cb, ms), clearTimeout: id => clearTimeout(id)
}) {
  const jobs = new Map();
  const creating = new Map();
  // Terminal events can arrive before a cold worker sees its saved receipts.
  // Remember only IDs, and only until that first storage read completes.
  let earlyStops = new Set();
  let latest = 0;
  const channel = receiptChannel(api, () => {
    for (const job of jobs.values()) if (job.receipt) releaseFilename(job);
  });
  const initial = api.storage.local.get(null);
  const platform = desktopAvailable(api.runtime);
  let existingKeys;
  const existing = Promise.all([initial, platform]).then(([values, desktop]) => {
    if (!desktop) return null;
    existingKeys = new Set(Object.keys(values));
    return existingKeys;
  }, () => null);

  // onDeterminingFilename must answer synchronously. Until an opt-in and its
  // rules are known, let Chrome choose the name immediately. The capture and
  // cancellation paths always check live permissions and rules independently.
  let knownRules, generation = 0;
  async function loadRules() {
    knownRules = null;
    const revision = ++generation;
    try {
      const { automatic, rules } = await preferences(api);
      if (automatic && revision === generation) knownRules = rules;
    } catch { /* Keep filename handling disabled. */ }
  }

  function unchanged(suggest) {
    try { suggest(); } catch { /* The browser may have already removed this download. */ }
  }

  function releaseFilename(job) {
    if (!job.suggest) return;
    const suggest = job.suggest;
    job.suggest = null;
    clock.clearTimeout(job.filenameTimer);
    unchanged(suggest);
  }

  function determining(item, suggest) {
    const job = jobs.get(item?.id);
    const expected = job?.url || job?.initialUrl;
    try {
      if (job?.serial && !job.dropped && !job.blocked &&
          job.startTime === item.startTime && job.source === item.url && item.incognito === false) {
        // The tentative name or a later safety verdict can veto a previously
        // eligible download, even before onChanged or search reflects it.
        const unsafe = item.danger !== "safe" && (job.url || job.suggest || !scanning(item.danger));
        const nameIssue = nameRisk(item.filename);
        if (item.error || unsafe || nameIssue) {
          job.blocked = nameIssue || notes.unsafe;
          void drop(job.id);
        } else if (expected && job.rules && !job.waiting && !job.filenameSeen && captureUrl(item, job.rules) === expected) {
          job.filenameTimer = clock.setTimeout(() => releaseFilename(job), FILENAME_MS);
          job.filenameSeen = true;
          job.suggest = suggest;
          return true;
        }
      }
    } catch { /* A malformed item must still receive its callback. */ }
    unchanged(suggest);
  }

  async function report(job) {
    if (!job.reportable && !job.receipt || job.waiting && !job.dropped) return;
    const reason = job.blocked || job.stopReason || job.reason;
    const state = job.outcome || (job.dropped || job.receipt ? "withdrawn" : "skipped");
    if (job.reported === state) return;
    job.reported = state;
    const event = { at: job.started, state };
    if (["pending", "accepted", "retained"].includes(state)) event.receipt = job.receipt;
    if (state !== "accepted" && state !== "pending") {
      event.reason = reason || (state === "retained" ? notes.retained : notes.changed);
    }
    await saveHistory(api, event, clock, job.receipt);
  }

  async function current(job) {
    const { automatic, rules } = await preferences(api);
    if (!automatic || job.dropped || !api.downloads) return null;
    job.reportable = true;
    if (job.blocked) return null;
    const [item] = await api.downloads.search({ id: job.id });
    if (job.dropped) return null;
    const canWait = !job.receipt && clock.now() < job.created + METADATA_MS;
    if (!item) {
      releaseFilename(job);
      job.reason = notes.missing;
      return canWait ? WAIT_METADATA : null;
    }
    job.reportable = item.incognito === false && !item.byExtensionId;
    if (!job.reportable || item.id !== job.id || item.startTime !== job.startTime ||
        job.source && item.url && item.url !== job.source) return null;
    job.source ||= item.url;
    const result = decision(item, rules);
    job.rules = rules;
    if (job.suggest && result.url !== (job.url || job.initialUrl)) releaseFilename(job);
    job.reason = result.reason || null;
    if (result.retry && canWait) return WAIT_METADATA;
    return result.url;
  }

  async function refreshed(job) {
    // An onChanged callback can invalidate a snapshot while search is pending.
    // Re-read just this ID before any native request or browser cancellation.
    let url;
    do {
      job.dirty = false;
      url = await current(job);
    } while (job.dirty && !job.dropped);
    return url;
  }

  function retryDelay(job) {
    if (job.waiting) {
      return Math.min(500, Math.max(0, job.created + METADATA_MS - clock.now()));
    }
    return POLL_MS;
  }

  async function run(job) {
    if (job.busy || jobs.get(job.id) !== job) return;
    job.busy = true;
    clock.clearTimeout(job.timer);
    const key = PREFIX + job.id;
    let repeat = false;
    let terminal = false;
    job.outcome = null;
    try {
      if (job.dropped) return;
      if (clock.now() >= job.created + 2 * WINDOW_MS) {
        job.reason = notes.expired;
        return;
      }
      if (job.waiting && clock.now() >= job.created + METADATA_MS) {
        job.waiting = false;
        return;
      }
      const url = await refreshed(job);
      job.waiting = url === WAIT_METADATA;
      if (!url || job.dropped) return;
      if (job.waiting) {
        repeat = true;
        return;
      }
      if (!job.receipt) {
        job.url = url;
        job.created = clock.now();
        job.receipt = await requestCapture(api, url, clock);
        if (job.dropped) return;
        if (!job.receipt) {
          job.outcome = "failed";
          job.reason = notes.rejected;
          return;
        }
        const { receipt, startTime, created } = job;
        const target = await fingerprint(job.source, url);
        if (job.dropped) return;
        await api.storage.local.set({ [key]: { receipt, startTime, created, target } });
      } else if (job.url ? job.url !== url : await fingerprint(job.source, url) !== job.target) {
        return;
      }
      job.url = url;
      if (!job.armed) {
        await api.alarms.create(key, { periodInMinutes: 1 });
        job.armed = true;
      }
      if (job.dropped) return;
      // A click in the desktop dialog may race its expiry. The host reports
      // pending while finishing the queue transaction, even in reply to cancel.
      const op = clock.now() >= job.created + WINDOW_MS ? "cancel" : "poll";
      const { status } = await channel.send({ op, receipt: job.receipt });
      if (status === "pending") {
        if (job.dropped) return;
        job.outcome = "pending";
        repeat = true;
      } else if (status === "cancelled") {
        terminal = true;
        job.reason = op === "cancel" ? notes.timeout : notes.declined;
      } else if (status === "accepted") {
        terminal = true;
        job.outcome = "retained";
        if (await refreshed(job) === url && !job.dropped && clock.now() < job.created + 2 * WINDOW_MS) {
          await api.downloads.cancel(job.id);
          job.outcome = "accepted";
        }
      } else {
        job.outcome = "failed";
        job.reason = notes.noAdmission;
      }
    } catch {
      if (job.outcome === "retained") job.reason = notes.uncertain;
      else {
        job.outcome = "failed";
        job.reason = notes.disconnected;
      }
    } finally {
      job.busy = false;
      if (repeat && !job.dropped) {
        job.timer = clock.setTimeout(() => run(job), retryDelay(job));
      } else {
        jobs.delete(job.id);
        releaseFilename(job);
        if (job.receipt) {
          const cleanup = [api.storage.local.remove(key), api.alarms.clear(key)];
          if (!terminal) cleanup.push(channel.send({ op: "cancel", receipt: job.receipt }));
          const [, , cancellation] = await Promise.allSettled(cleanup);
          // A withdrawal may lose to a desktop commit. It can update the
          // diagnostic, never revive the right to stop the browser download.
          if (!terminal) {
            const status = cancellation.value?.status;
            if (status === "accepted") job.outcome = "retained";
            else if (status !== "cancelled") job.outcome = "failed";
          }
        }
        if (![...jobs.values()].some(active => active.receipt)) channel.closeIfIdle();
      }
      await report(job);
    }
  }

  function start(id, data) {
    if (jobs.has(id)) return;
    const job = { ...data, id, started: data.created };
    jobs.set(id, job);
    return run(job);
  }

  function drop(id, reason = notes.erased) {
    earlyStops?.add(id);
    creating.delete(id);
    const job = jobs.get(id);
    if (!job) return;
    job.dropped = true;
    job.stopReason ||= reason;
    releaseFilename(job);
    return run(job);
  }
  function dropAll(reason) {
    earlyStops?.add("all");
    creating.clear();
    return Promise.all([...jobs.keys()].map(id => drop(id, reason)));
  }

  async function created(item) {
    if (!Number.isInteger(item.id) || item.id < 0 || !item.startTime || item.incognito !== false ||
        item.paused || item.state !== "in_progress" || item.byExtensionId) return;
    // A cold worker can receive onCreated before its persisted receipts load.
    // Reserve the ID synchronously so pause, erase and revocation win the race.
    if (jobs.has(item.id) || creating.has(item.id)) return;
    if (jobs.size + creating.size >= 8) {
      if (knownRules) await saveHistory(api, { state: "skipped", reason: notes.busy }, clock);
      return;
    }
    const serial = ++latest;
    creating.set(item.id, serial);
    const keys = existingKeys || await existing;
    if (creating.get(item.id) !== serial) return;
    creating.delete(item.id);
    if (!keys || keys.has(PREFIX + item.id) || jobs.size >= 8) return;
    const blocked = item.error || item.danger !== "safe" && !scanning(item.danger) ? notes.unsafe : null;
    const initialUrl = knownRules && captureUrl(item, knownRules);
    return start(item.id, { serial, startTime: item.startTime, source: item.url, created: clock.now(), blocked,
      initialUrl, rules: knownRules });
  }

  function changed(delta) {
    const job = jobs.get(delta.id);
    const sent = job?.url || job?.receipt;
    const nameIssue = nameRisk(delta.filename?.current);
    const unsafe = nameIssue ||
      delta.danger && delta.danger.current !== "safe" && (sent || job?.suggest || !scanning(delta.danger.current));
    if (job && (unsafe || /^(?:FILE_BLOCKED|FILE_VIRUS_INFECTED|FILE_SECURITY_CHECK_FAILED)$/.test(delta.error?.current))) {
      job.blocked = nameIssue || notes.unsafe;
    }
    if (unsafe || delta.error?.current || delta.paused?.current || delta.state && delta.state.current !== "in_progress" ||
        job && delta.startTime && delta.startTime.current !== job.startTime ||
        sent && (delta.url && delta.url.current !== job.source || delta.finalUrl && delta.finalUrl.current !== job.url)) {
      const reason = delta.paused?.current ? notes.paused :
        delta.state?.current === "complete" ? notes.complete : notes.stopped;
      return drop(delta.id, reason);
    }
    if (!job || !(delta.url || delta.finalUrl || delta.danger || delta.filename || delta.totalBytes)) return;
    if (job.busy) job.dirty = true;
    else if (!sent) return run(job);
  }

  function attach() {
    const downloads = api.downloads;
    if (!downloads) return;
    for (const [event, callback] of [
      [downloads.onCreated, created], [downloads.onChanged, changed], [downloads.onErased, drop],
      [downloads.onDeterminingFilename, determining]
    ]) {
      if (event && !event.hasListener?.(callback)) event.addListener(callback);
    }
  }

  attach();
  api.permissions.onAdded.addListener(change => {
    if (change.permissions?.includes("downloads")) {
      attach();
      return loadRules();
    }
  });
  api.permissions.onRemoved.addListener(change => {
    if (!change.permissions?.includes("downloads")) return;
    ++generation;
    knownRules = null;
    return Promise.allSettled([dropAll(notes.revoked), api.storage.local.set({ automatic: false })]);
  });
  api.storage.onChanged.addListener((changes, area) => {
    if (area !== "local" || !(changes.rules || changes.automatic)) return;
    if (changes.automatic?.newValue === true) attach();
    if (changes.automatic && changes.automatic.newValue !== true) {
      ++generation;
      knownRules = null;
      return dropAll(notes.disabled);
    }
    return Promise.all([loadRules(), changes.rules && dropAll(notes.rules)]);
  });
  api.alarms.onAlarm.addListener(({ name }) => {
    if (name === HISTORY_ALARM) return saveHistory(api, null, clock);
    if (!name.startsWith(PREFIX)) return;
    const job = jobs.get(Number(name.slice(PREFIX.length)));
    return job ? run(job) : api.alarms.clear(name);
  });

  const ready = Promise.all([initial, platform, loadRules()]).then(async ([stored, desktop]) => {
    const restored = [];
    const stopped = earlyStops;
    earlyStops = null;
    for (const [key, data] of Object.entries(stored)) {
      if (!key.startsWith(PREFIX)) continue;
      const id = Number(key.slice(PREFIX.length));
      // Restored receipts can use a long-lived port, bypassing nativeRequest.
      if (!desktop || !Number.isInteger(id) || id < 0 || key !== PREFIX + id ||
          !validReceipt(data?.receipt) || !/^[0-9a-f]{64}$/.test(data.target) || !Number.isFinite(data.created) ||
          data.created > clock.now() || typeof data.startTime !== "string") {
        restored.push(api.storage.local.remove(key), api.alarms.clear(key));
        continue;
      }
      const { startTime, created, receipt, target } = data;
      const dropped = stopped.has("all") || stopped.has(id);
      restored.push(start(id, { startTime, created, receipt, target, dropped }));
    }
    if (stored.automatic === true && !await api.permissions.contains(ACCESS)) {
      restored.push(api.storage.local.set({ automatic: false }));
    }
    await Promise.allSettled(restored);
  }).catch(() => { earlyStops = null; }); // Storage unavailable. No new captures can pass preferences().
  // A browser profile restart can clear alarms. Wake the worker to restore
  // tracked receipts even before another download or popup action occurs.
  api.runtime.onStartup.addListener(() => ready);
  return ready;
}
