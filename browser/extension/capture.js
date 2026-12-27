import { HOST, LinkError, candidate, nativeRequest } from "./common.js";

export const DEFAULT_RULES = {
  extensions: [
    "exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "dmg", "pkg", "apk", "xapk", "deb", "rpm", "appimage",
    "zip", "7z", "rar", "tar", "tar.gz", "tar.xz", "tar.bz2", "tgz", "gz", "bz2", "xz", "zst", "cab", "iso", "img", "torrent",
    "pdf", "epub", "mobi", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "rtf", "odt", "ods", "odp",
    "mp4", "m4v", "mov", "mkv", "webm", "ogv", "flv", "wmv", "avi", "mpg", "mpeg", "3gp", "rmvb",
    "mp3", "m4a", "m4b", "flac", "ogg", "oga", "wav", "opus", "wma", "aac", "aiff", "ape",
    "srt", "vtt", "ass", "ssa", "m3u8",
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

export async function ping(api, automatic, agent) {
  const reply = await native(api, { op: "ping", ...metadata(api, agent), automatic: automatic === true });
  if (typeof reply.version !== "string" || reply.version.length > 40 ||
      !/^\d+\.\d+\.\d+(?:[-+][a-z0-9.+-]{1,32})?$/i.test(reply.version) ||
      !Array.isArray(reply.features) || !reply.features.includes("draft")) {
    throw new LinkError("桌面端版本不兼容，请更新后重新检测。");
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
  const [{ automatic, rules }, granted] = await Promise.all([
    api.storage.local.get(["automatic", "rules"]), api.permissions.contains(ACCESS)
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
  return { automatic: automatic === true && granted, granted, rules: current };
}

export async function setAutomatic(api, enabled) {
  if (enabled) {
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

const UNSAFE = "浏览器尚未确认下载安全。";
const LAUNCHER = "这是软件管家引导程序，请选择普通下载。";
const launcher = value => /qmsoft|qqpcdownload/i.test(value);
const basename = path => typeof path === "string" ? path.split(/[\\/]/).at(-1) : "";
function blockedName(path) {
  const name = basename(path);
  return launcher(name) || disguised(name);
}

// Only inspect the download being created. All exclusions are evaluated locally.
// Never transfer referrers, browser filenames, form data or the active page URL.
function decision(item, rules) {
  if (!item || item.incognito !== false || item.byExtensionId) return {};
  if (item.state !== "in_progress" || item.paused !== false || item.error) {
    return { reason: "浏览器下载已暂停、结束或被阻止。" };
  }
  if (item.danger !== "safe") {
    return { reason: UNSAFE, retry: scanning(item.danger) };
  }
  const filename = basename(item.filename);
  if ([item.url, item.finalUrl, filename].some(launcher)) return { reason: LAUNCHER };
  if (!item.url || !item.finalUrl) return { reason: "尚未取得最终下载地址。", retry: true };
  if (/[?#]/.test(item.url) || /[?#]/.test(item.finalUrl)) {
    return { reason: "链接含查询参数或片段，已留在浏览器。" };
  }
  const source = direct(item.url);
  const target = direct(item.finalUrl);
  if (!source || !target) return { reason: "只接管不含登录信息的公开 HTTPS 直链。" };
  if (!compatibleOrigins(source, target)) return { reason: "下载跳转到了其他来源。" };
  const hosts = [source.url.hostname, target.url.hostname];
  if (item.referrer) {
    try {
      const ref = new URL(item.referrer);
      if (ref.protocol !== "https:" || ref.username || ref.password || !candidate(ref.origin)) {
        return { reason: "来源页面不属于公开 HTTPS 网站。" };
      }
      hosts.push(ref.hostname);
    } catch { return { reason: "无法确认来源页面。" }; }
  }
  for (const hostname of hosts) {
    const host = hostname.replace(/\.$/, "");
    if (/\.(?:private|corp|localnet)$/.test(host)) return { reason: "下载地址或来源页面属于内部网络。" };
    if (rules.excluded.some(domain => host === domain || host.endsWith("." + domain))) {
      return { reason: "下载地址或来源页面在例外域名中。" };
    }
  }
  if (launcher(source.path) || launcher(target.path)) return { reason: LAUNCHER };
  if ([source.name, target.name, filename].some(disguised)) return { reason: "文件名可能伪装了安装包后缀。" };
  const path = target.path.toLowerCase();
  if (path.endsWith(".m3u8") && !/\.m3u8$/i.test(target.url.pathname)) {
    return { reason: "播放列表需要明确的 .m3u8 地址。" };
  }
  if (/\.(?:mp4|m4a|aac|webm|m4v|mp3|ogg|opus|srt|vtt|ass|ssa|m3u8)$/.test(path) &&
      (/(?:^|[./_-])(?:init|chunks?|segments?|seg|fragments?|frag|part)(?:[./_-]|\d|$)/.test(path) ||
       !path.endsWith(".m3u8") && /\/(?:dash|hls)\/(?:[^/]+\/)*\d+\.\w+$/.test(path))) {
    return { reason: "这是媒体分片，请选择完整文件。" };
  }
  if (!rules.extensions.some(extension => path.endsWith("." + extension))) {
    return { reason: "文件后缀不在接管规则中。", retry: !item.filename && !target.name.includes(".") };
  }
  if (rules.minimumMiB > 0 && !(item.totalBytes >= rules.minimumMiB * 1048576)) {
    return { reason: "文件过小或大小未知，未达到接管门槛。", retry: !(item.totalBytes >= 0) };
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
  let existingKeys;
  const existing = initial.then(values => {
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
        if (item.error || unsafe || blockedName(item.filename)) {
          job.blocked = true;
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
    if (!job.reportable || job.serial !== latest || !api.storage.session) return;
    if ((job.dropped || job.waiting) && !job.blocked) return;
    const reason = job.blocked ? UNSAFE : job.reason;
    if (job.reported === reason) return;
    job.reported = reason;
    const lastCaptureSkip = reason ? { reason, at: clock.now() } : null;
    try { await api.storage.session.set({ lastCaptureSkip }); }
    catch { /* A session diagnostic must never affect handoff. */ }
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
      job.reason = "浏览器未返回当前下载信息。";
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
    try {
      if (job.dropped || clock.now() >= job.created + 2 * WINDOW_MS) return;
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
        if (!job.receipt || job.dropped) {
          job.reason = "桌面端未接收下载，请检查浏览器接入设置。";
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
        repeat = true;
      } else if (status === "cancelled") {
        terminal = true;
      } else if (status === "accepted") {
        terminal = true;
        if (await refreshed(job) === url && !job.dropped && clock.now() < job.created + 2 * WINDOW_MS) {
          await api.downloads.cancel(job.id);
        }
      } else {
        job.reason = "桌面端没有确认入队，已保留浏览器下载。";
      }
    } catch {
      // A bridge or browser error always leaves the original in the browser.
      job.reason = "接管未完成，请检查桌面端连接和浏览器下载状态。";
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
          await Promise.allSettled(cleanup);
        }
        if (![...jobs.values()].some(active => active.receipt)) channel.closeIfIdle();
      }
      await report(job);
    }
  }

  function start(id, data) {
    if (jobs.has(id)) return;
    const job = { ...data, id };
    jobs.set(id, job);
    return run(job);
  }

  function drop(id) {
    earlyStops?.add(id);
    creating.delete(id);
    const job = jobs.get(id);
    if (!job) return;
    job.dropped = true;
    releaseFilename(job);
    return run(job);
  }
  function dropAll() {
    earlyStops?.add("all");
    creating.clear();
    return Promise.all([...jobs.keys()].map(drop));
  }

  async function created(item) {
    if (!Number.isInteger(item.id) || item.id < 0 || !item.startTime || item.incognito !== false ||
        item.paused || item.state !== "in_progress" || item.byExtensionId) return;
    // A cold worker can receive onCreated before its persisted receipts load.
    // Reserve the ID synchronously so pause, erase and revocation win the race.
    if (jobs.has(item.id) || creating.has(item.id) || jobs.size + creating.size >= 8) return;
    const serial = ++latest;
    creating.set(item.id, serial);
    const keys = existingKeys || await existing;
    if (creating.get(item.id) !== serial) return;
    creating.delete(item.id);
    if (!keys || keys.has(PREFIX + item.id) || jobs.size >= 8) return;
    const blocked = !!item.error || item.danger !== "safe" && !scanning(item.danger);
    const initialUrl = knownRules && captureUrl(item, knownRules);
    return start(item.id, { serial, startTime: item.startTime, source: item.url, created: clock.now(), blocked,
      initialUrl, rules: knownRules });
  }

  function changed(delta) {
    const job = jobs.get(delta.id);
    const sent = job?.url || job?.receipt;
    const unsafe = blockedName(delta.filename?.current) ||
      delta.danger && delta.danger.current !== "safe" && (sent || job?.suggest || !scanning(delta.danger.current));
    if (job && (unsafe || /^(?:FILE_BLOCKED|FILE_VIRUS_INFECTED|FILE_SECURITY_CHECK_FAILED)$/.test(delta.error?.current))) {
      job.blocked = true;
    }
    if (unsafe || delta.error?.current || delta.paused?.current || delta.state && delta.state.current !== "in_progress" ||
        job && delta.startTime && delta.startTime.current !== job.startTime ||
        sent && (delta.url && delta.url.current !== job.source || delta.finalUrl && delta.finalUrl.current !== job.url)) {
      return drop(delta.id);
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
    return Promise.allSettled([dropAll(), api.storage.local.set({ automatic: false })]);
  });
  api.storage.onChanged.addListener((changes, area) => {
    if (area !== "local" || !(changes.rules || changes.automatic)) return;
    if (changes.automatic?.newValue === true) attach();
    if (changes.automatic && changes.automatic.newValue !== true) {
      ++generation;
      knownRules = null;
      return dropAll();
    }
    return Promise.all([loadRules(), changes.rules && dropAll()]);
  });
  api.alarms.onAlarm.addListener(({ name }) => {
    if (!name.startsWith(PREFIX)) return;
    const job = jobs.get(Number(name.slice(PREFIX.length)));
    return job ? run(job) : api.alarms.clear(name);
  });

  const ready = Promise.all([initial, loadRules()]).then(async ([stored]) => {
    const restored = [];
    const stopped = earlyStops;
    earlyStops = null;
    for (const [key, data] of Object.entries(stored)) {
      if (!key.startsWith(PREFIX)) continue;
      const id = Number(key.slice(PREFIX.length));
      if (!Number.isInteger(id) || id < 0 || key !== PREFIX + id ||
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
