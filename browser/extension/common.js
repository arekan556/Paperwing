export const HOST = "app.peregrine_falcon.bridge";
export const MAX_LINKS = 100;
const MAX_BYTES = 128 * 1024;

export class LinkError extends Error {}

// Keep platform detection local. The popup, context menus and download worker
// share one check per runtime, including while the first query is in flight.
const desktopChecks = new WeakMap();

async function detectDesktop(runtime) {
  if (typeof runtime.sendNativeMessage !== "function") return false;
  const nav = globalThis.navigator;
  const hints = nav?.userAgentData;
  const agent = nav?.userAgent || "";
  // Android tablets can report Linux, and iPad desktop mode can report Mac.
  if (hints?.mobile || /Android|iOS|Chrome OS|Fuchsia/i.test(hints?.platform) ||
      /Android|iPhone|iPad|iPod|Mobile|CrOS|Fuchsia/i.test(agent) ||
      /^Mac/.test(nav?.platform) && nav.maxTouchPoints > 1) return false;
  try {
    const platform = await runtime.getPlatformInfo?.();
    // Browser process bitness does not determine whether Windows runs x64 apps.
    if (platform?.os) return ["win", "mac", "linux"].includes(platform.os);
  } catch { /* Older or restricted runtimes may only expose navigator. */ }
  const name = hints?.platform || nav?.platform;
  return name ? /^(?:Windows|Win32|Win64|macOS|MacIntel|MacARM|Linux(?: .*)?)$/i.test(name) :
    /\b(?:Windows NT|Macintosh|Linux)\b/i.test(agent);
}

// Return the resolved boolean synchronously so a subsequent permission request
// can still run directly in the original click handler.
export function desktopAvailable(runtime) {
  if (!desktopChecks.has(runtime)) {
    const pending = detectDesktop(runtime).then(allowed => {
      desktopChecks.set(runtime, allowed);
      return allowed;
    });
    desktopChecks.set(runtime, pending);
  }
  return desktopChecks.get(runtime);
}

// Use the injected parser in explicit-link mode so a pasted URL and a scanned
// URL agree on protocols, credentials, trackers and public addresses.
export function inspectLink(value) {
  if (typeof value !== "string" || !value || value.length > MAX_BYTES) return null;
  return visibleMedia(true, value);
}

export function candidate(value) {
  return inspectLink(value)?.url ?? null;
}

export function prepare(input) {
  if (typeof input !== "string" || !input.trim()) throw new LinkError("请输入下载链接。");
  if (input.length > MAX_BYTES) throw new LinkError("链接内容超过 128 KiB，请分批发送。");
  const links = new Set();
  for (const raw of input.trim().split(/\s+/)) {
    const url = candidate(raw);
    if (!url) throw new LinkError("请检查 HTTP(S)、磁力、eD2k 或迅雷链接，移除登录信息。");
    links.add(url);
    if (links.size > MAX_LINKS) throw new LinkError("一次最多发送 100 个链接。");
  }
  const message = { links: [...links] };
  if (new TextEncoder().encode(JSON.stringify(message)).byteLength > MAX_BYTES) {
    throw new LinkError("链接内容超过 128 KiB，请分批发送。");
  }
  return message;
}

export async function nativeRequest(runtime, message, { clock = globalThis, onLateReply } = {}) {
  const desktop = desktopAvailable(runtime);
  if (desktop !== true && !await desktop) throw new LinkError("当前设备不支持连接 Paperwing 桌面端。");
  let timer;
  try {
    const response = Promise.resolve(runtime.sendNativeMessage(HOST, message));
    const deadline = new Promise((_, reject) => {
      timer = clock.setTimeout(() => {
        // A timeout cannot cancel sendNativeMessage. A delayed receipt can
        // still be withdrawn, but must never reactivate the expired request.
        if (onLateReply) response.then(onLateReply).catch(() => {});
        reject();
      }, 6000);
    });
    return await Promise.race([response, deadline]);
  } catch {
    throw new LinkError("请在桌面端设置中注册当前浏览器，再点「重新检测」。");
  } finally {
    clock.clearTimeout(timer);
  }
}

export async function sendLinks(input, runtime = chrome.runtime) {
  const message = prepare(input);
  const reply = await nativeRequest(runtime, message);
  if (reply?.ok !== true) throw new LinkError("桌面端未接收链接，请检查内容后重试。");
  return message.links.length;
}

// Chrome serializes this function into an isolated world. Keep all parsing
// helpers inside it. Explicit links return before any DOM or timing access.
export function visibleMedia(details = false, explicitLink = null, responses = []) {
  // A view request returns only one filtered page. Boolean callers still get
  // the small, ungrouped URL/row list (also used by older extension contexts).
  const view = details && typeof details === "object" ? details : null;
  const manifestPath = /\.(?:m3u8|mpd)$/i;
  // Reject local browser resources, embedded credentials and non-public literals.
  // This is an input filter, not a DNS check. Never resolve or request the URL here.
  function publicHost(host) {
    const name = host.toLowerCase().replace(/\.$/, "");
    if (!name.includes(".") || name.includes(":") || name.split(".").some(label => !label) ||
        /(?:^|\.)(local|localhost|internal|lan|home|localdomain|intranet|home\.arpa)$/.test(name)) {
      return false;
    }
    if (!/^\d+\.\d+\.\d+\.\d+$/.test(name)) return true;
    const [a, b, c] = name.split(".").map(Number);
    return !(
      [0, 10, 127].includes(a) || a >= 224 ||
      (a === 100 && b >= 64 && b <= 127) ||
      (a === 169 && b === 254) || (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && (b === 168 || (b === 0 && (c === 0 || c === 2)) || (b === 88 && c === 99))) ||
      (a === 198 && (b === 18 || b === 19 || (b === 51 && c === 100))) ||
      (a === 203 && b === 0 && c === 113)
    );
  }

  function hasCredentials(url, raw) {
    if (url.username || url.password || /^(?:https?|udp):\/\/[^/?#]*@/i.test(raw)) return true;
    for (const key of url.searchParams.keys()) {
      const normalized = key.toLowerCase().replace(/[-_+\s]/g, "");
      if (/^(?:authorization|passwd|pwd|passkey|authkey|cookie|sid|auth|sig|session|jwt)$/.test(normalized) ||
          /(?:password|token|apikey|accesskey|signature|secret|sessionid|credential)$/.test(normalized)) return true;
    }
    return false;
  }

  function kindOf(path, hint) {
    if (hint === "audio" || hint === "subtitle") return hint;
    if (/\.(?:vtt|srt|ass|ssa|ttml|dfxp)$/i.test(path)) return "subtitle";
    if (/\.(?:mp3|m4a|m4b|flac|ogg|oga|wav|opus|wma|aac|aiff|ape)$/i.test(path)) return "audio";
    if (/\.(?:mp4|m4v|mov|mkv|webm|ogv|flv|wmv|avi|mpg|mpeg|3gp|m3u8|mpd|rmvb)$/i.test(path)) return "video";
    if (/[^/]\.(?:7z|zip)\.(?!000$)\d{3}$/i.test(path)) return "file";
    if (/\.(?:zip|7z|rar|tar|tgz|gz|bz2|xz|zst|cab|iso|img|dmg|pkg|msi|msix(?:bundle)?|appx(?:bundle)?|exe|apk|xapk|deb|rpm|appimage|jar|torrent|pdf|epub|mobi|docx?|xlsx?|pptx?|csv|rtf|odt|ods|odp)$/i.test(path)) return "file";
    return hint;
  }

  function urlKind(url) {
    let path = url.pathname;
    try { path = decodeURIComponent(path); } catch { /* Keep the escaped path. */ }
    let kind = kindOf(path, null);
    for (const [key, value] of url.searchParams) {
      if (!kind && /^(?:file|filename|download)$/i.test(key)) kind = kindOf(value, null);
    }
    return kind;
  }

  function safeName(name) {
    return name && name.length <= 255 && name === name.trim() && !/[. ]$/.test(name) &&
      !/[<>:"/\\|?*\x00-\x1f\x7f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff\ufffd]/.test(name) &&
      !/%[0-9a-f]{2}/i.test(name);
  }

  // Both pickers consume this hint from the same parser. A query must never
  // relabel a named path (especially an installer) or expose arbitrary fields.
  function filenameHint(url) {
    if (!url.search) return;
    let leaf;
    try { leaf = decodeURIComponent(url.pathname.split("/").filter(Boolean).at(-1) || ""); }
    catch { return; }
    if (leaf.includes(".")) return;
    let filename;
    for (const [key, value] of url.searchParams) {
      if (!/^(?:file|filename|download)$/i.test(key)) continue;
      if (filename || !safeName(value) || !kindOf(value, null) || value.includes("..") ||
          !/^[\p{L}\p{N}_ .()-]{1,96}$/u.test(value) || excludedPath(value)) return;
      filename = value;
    }
    return filename;
  }

  function exactSize(value) {
    return /^[1-9]\d{0,15}$/.test(value) && Number.isSafeInteger(Number(value)) ? Number(value) : 0;
  }

  function ed2kFile(raw) {
    const match = /^ed2k:\/\/\|file\|([^|]+)\|(\d+)\|([a-f0-9]{32})\|\/$/i.exec(raw);
    // FileLink::parse rejects a raw fragment delimiter. An escaped %23 is a
    // valid part of the filename and must stay escaped in the forwarded URL.
    if (!match || match[1].includes("#")) return null;
    const name = decodeURIComponent(match[1]);
    const bytes = exactSize(match[2]);
    if (!safeName(name) || !bytes || bytes > 2 ** 38 || /[\x80-\x9f\u061c\u2028\u2029]/.test(name)) return null;
    // Keep invalid device names out of the scan before they can invalidate
    // the native host's entire batch. Windows also reserves superscript 1–3.
    const stem = name.split(".", 1)[0].trimEnd();
    if (/^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³])$/i.test(stem)) return null;
    return { url: "ed2k://|file|" + match[1] + "|" + bytes + "|" + match[3] + "|/", kind: "file", name, bytes };
  }

  function magnetFile(raw) {
    const url = new URL(raw);
    url.hash = "";
    const params = url.searchParams;
    const xt = params.getAll("xt");
    const hashes = xt.filter(value => /^urn:btih:(?:[0-9a-fA-F]{40}|[A-Z2-7]{32})$/.test(value));
    if (hashes.length !== 1 || xt.some(value => value !== hashes[0] && !/^urn:btmh:1220[0-9a-fA-F]{64}$/.test(value))) return null;
    // Never accept embedded web seeds, private tracker credentials or arbitrary
    // query fields from a page. Keep the original escaped magnet intact.
    for (const [key, value] of params) {
      if (!["xt", "dn", "xl", "tr", "so"].includes(key)) return null;
      if (key !== "tr") continue;
      if (!/^(?:https?|udp):\/\/[^/]/i.test(value) || /[\s\\\x00-\x1f\x7f]/.test(value)) return null;
      const tracker = new URL(value);
      if (hasCredentials(tracker, value) || tracker.hash ||
          !publicHost(new URL("https://" + tracker.host).hostname)) return null;
    }
    for (const field of ["dn", "xl", "so"]) if (params.getAll(field).length > 1) return null;
    const name = params.get("dn");
    const bytes = exactSize(params.get("xl"));
    if ((params.has("dn") && !safeName(name)) || (params.has("xl") && !bytes)) return null;
    if (params.has("so")) {
      const indices = new Set();
      for (const part of params.get("so").split(",")) {
        if (!/^\d+(?:-\d+)?$/.test(part)) return null;
        const [a, b = a] = part.split("-").map(Number);
        if (a > b || b > 65535 || b - a >= 4096 - indices.size) return null;
        for (let i = a; i <= b; i++) {
          if (indices.has(i)) return null;
          indices.add(i);
        }
      }
    }
    const file = { url: url.href, kind: "file" };
    if (name) file.name = name;
    if (bytes) file.bytes = bytes;
    return file;
  }

  function unwrapThunder(raw) {
    const encoded = decodeURIComponent(raw.slice(10)).replaceAll("-", "+").replaceAll("_", "/");
    if (!/^[A-Za-z0-9+/]+={0,2}$/.test(encoded)) return null;
    const payload = atob(encoded);
    if (!payload.startsWith("AA") || !payload.endsWith("ZZ")) return null;
    const bytes = Uint8Array.from(payload.slice(2, -2), ch => ch.charCodeAt(0));
    try { return new TextDecoder("utf-8", { fatal: true }).decode(bytes); }
    catch { return new TextDecoder("gbk", { fatal: true }).decode(bytes); }
  }

  function parseLink(raw, explicit = false) {
    if (typeof raw !== "string" || !raw || (!explicit && raw.length > 8192)) return null;
    try {
      const thunder = /^thunder:\/\//i.test(raw);
      if (thunder) raw = unwrapThunder(raw);
      if (!raw || /[\\\x00-\x1f\x7f]/.test(raw) ||
          ((explicit || thunder || /^(?:magnet|ed2k):/i.test(raw)) && /\s/.test(raw))) return null;
      let file;
      if (/^ed2k:\/\//i.test(raw)) file = ed2kFile(raw);
      else if (/^magnet:\?/i.test(raw)) file = magnetFile(raw);
      else {
        if ((explicit || thunder) && !/^https?:\/\/[^/]/i.test(raw)) return null;
        const url = explicit ? new URL(raw) : directUrl(raw);
        if (!url || !/^https?:$/.test(url.protocol) || !publicHost(url.hostname) || hasCredentials(url, raw)) return null;
        url.hash = "";
        // An automatically discovered Thunder wrapper can still point to
        // an ordinary web page or API response.
        if (thunder && !explicit && /\.(?:html?|xhtml|json|xml|js|css)$/i.test(url.pathname)) return null;
        file = { url: url.href, kind: urlKind(url) || (thunder ? "file" : null) };
        if (explicit) {
          const filename = filenameHint(url);
          if (filename) file.filename = filename;
        }
      }
      if (!file || (!explicit && file.url.length > 8192)) return null;
      if (thunder) file.thunder = true;
      return file;
    } catch { return null; }
  }

  if (explicitLink !== null) return parseLink(explicitLink, true);
  if (view?.pageUrl && location.href !== view.pageUrl) return null;

  function disguisedInstaller(path) {
    const name = path.split("/").at(-1).normalize("NFKC");
    if (!/\.(?:exe|msi|msix(?:bundle)?|appx(?:bundle)?|apk|xapk|dmg|pkg|deb|rpm|appimage)$/i.test(name)) return false;
    const stem = name.slice(0, name.lastIndexOf(".")).replace(/ \(\d+\)$/, "").replace(/[.\s]+$/, "");
    return Boolean(kindOf(stem, null)) || /\.(?:txt|html?|jpg|jpeg|png|gif|webp|avif|bmp|heic|heif|tiff?|jxl|svg|ico)$/i.test(stem);
  }

  function excludedPath(path) {
    // The QQ application catalogue also fetches its manager bootstrapper.
    // Keep the actual installers, even when served by the same CDN.
    return /qmsoft|qqpcdownload/i.test(path) || disguisedInstaller(path) ||
      /[\u061c\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/.test(path) ||
      /(?:^|\/)(?:ad|ads|advertising|analytics|beacon|pixel|tracking|preroll|midroll|postroll|drm|widevine|playready|fairplay|license|licence|keys?)(?:[./_-]|$)/i.test(path) ||
      /\.(?:mse|m4s|m4f|cbcs|cmfv|cmfa|ts|key|ism|ismc|isc|f4f|frag|part|vtt\.map)$/i.test(path) ||
      (manifestPath.test(path) && /(?:^|[./_-])(?:encrypted|cbcs|cenc|drm|widevine|fairplay|playready)(?:[./_-]|$)/i.test(path)) ||
      /(?:^|\/)(?:dash|hls)\/(?:[^/]+\/)*\d+(?:\.(?:mp4|m4a|aac|webm))?$/i.test(path) ||
      /(?:^|[/;])(?:private|users?|accounts?|profile|auth|(?:access[-_]?)?token|signature|session(?:id)?|jsessionid|authorization|password|passkey)(?:[=/;]|$)/i.test(path) ||
      // Only use generic stream-fragment words for media or unknown paths.
      // Ordinary packages often contain "init", "chunks" or "part1".
      (kindOf(path, null) !== "file" &&
        /(?:^|[./_-])(?:init|chunks?|segments?|seg|fragments?|frag|part)(?:[./_-]|\d|$)/i.test(path));
  }

  function directUrl(raw) {
    if (typeof raw !== "string" || !raw || raw.length > 8192 ||
        /^[#?]|[\\\u0000-\u001f\u007f]|^(?:https?:)?\/\/[^/?#]*@/i.test(raw)) return null;
    let url, path;
    try {
      url = new URL(raw, document.baseURI);
      path = decodeURIComponent(url.pathname);
    } catch { return null; }
    const host = url.hostname.toLowerCase().replace(/\.$/, "");
    if (!/^https?:$/.test(url.protocol) || hasCredentials(url, raw) || !publicHost(host)) return null;
    if (/\.(?:private|corp|localnet)$/.test(host)) return null;
    if (/(?:^|\.)(?:ads?\d*|adserver|adservice|adnxs|adroll|doubleclick|googlesyndication|google-analytics|googleadservices|googletagmanager|tracking|analytics|beacon|pixel)(?:\.|$)/i.test(host)) return null;
    const playlist = manifestPath.test(url.pathname);
    if (/[\u0000-\u001f\u007f\\?#]|%[0-9a-f]{2}|:\/\//i.test(path) || excludedPath(path) ||
        (!playlist && manifestPath.test(path))) return null;
    // A discovered URL is less explicit than a pasted one. Permit ordinary
    // media selectors only. Never collect signed or nested redirect parameters.
    for (const [key, value] of url.searchParams) {
      if (!/^(?:id|v|ver|version|file|filename|quality|resolution|res|lang|language|format|type|download|dl|variant|size|ext|codec|bitrate|video_id|width|height)$/i.test(key) ||
          value.length > 96 || /[\\/:?@#=;&\u0000-\u001f\u007f]|%[0-9a-f]{2}/i.test(value) ||
          (/^(?:file|filename|download)$/i.test(key) && excludedPath(value)) ||
          (/^(?:format|type|ext)$/i.test(key) && (/^(?:m4s|ts|key)$/i.test(value) ||
            (!/\.mpd$/i.test(url.pathname) && /^(?:dash|mpd)$/i.test(value)) ||
            (!/\.m3u8$/i.test(url.pathname) && /^(?:hls|mpegurl)$/i.test(value)))) ||
          (!playlist && /(?:^|\.)(?:m3u8|mpd)$/i.test(value))) return null;
    }
    url.hash = "";
    return url.href.length <= 8192 ? url : null;
  }

  const directLink = raw => directUrl(raw)?.href;
  const results = new Map();
  const aliases = new Map();
  const blocked = new Set();
  const hidden = new Set();
  const order = new Map();
  let restrictedPlayer = false;
  const limits = new Set();
  const playerSources = [];

  function add(url, hint, info = {}) {
    if (!url || blocked.has(url)) return;
    const existing = results.get(url);
    if (existing) {
      Object.assign(existing, info);
      return;
    }
    const kind = /^(?:ed2k|magnet):/.test(url) ? "file" : kindOf(new URL(url).pathname, hint);
    if (kind) results.set(url, { url, kind, ...info });
  }

  function visible(el) {
    if (el.hidden || el.closest?.("[hidden], [inert], [aria-hidden=true]") || !el.getClientRects().length) return false;
    if (el.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) === false) return false;
    const style = getComputedStyle(el);
    return style.visibility === "visible" && style.opacity !== "0" && style.display !== "none";
  }

  function privateElement(el) {
    return !el || el.isContentEditable ||
      /^(?:FORM|INPUT|TEXTAREA|SELECT|OPTION|SCRIPT|STYLE|NOSCRIPT|TEMPLATE|IFRAME|OBJECT)$/.test(el.tagName) ||
      el.closest?.("form, input, textarea, select, [contenteditable], [role=textbox], [role=searchbox], " +
        "[data-private], [data-sensitive], [data-no-sniff], " +
        "script, style, template, noscript, iframe, object");
  }

  const players = [];
  const files = new Map();
  const attribute = (el, key) => el.getAttribute ? el.getAttribute(key)?.trim() : el[key];
  function remember(raw, download = false) {
    if (!raw) return;
    if (files.size >= 3000) { limits.add("3,000 个下载链接"); return; }
    const file = parseLink(raw);
    if (!file || (!file.kind && !download)) return;
    if (!order.has(file.url)) order.set(file.url, order.size);
    if (files.has(file.url)) Object.assign(files.get(file.url), file);
    else files.set(file.url, file);
  }

  // Match complete URL tokens only. A nested URL in a login/redirect query must
  // never become a separate candidate if the containing URL is rejected.
  function scanText(text) {
    const tokens = /(?:^|[\s"'«“《【（(：:，、；])((?:https?:\/\/|magnet:\?|ed2k:\/\/|thunder:\/\/)[^\s<>"'»”》】（）。，、；！？]+)/gi;
    for (const [, raw] of text.matchAll(tokens)) {
      if (files.size >= 3000) { limits.add("3,000 个下载链接"); break; }
      remember(raw.replace(/[.,;!)]+$/, ""));
    }
  }

  const fields = ["data-clipboard-text", "data-copy", "data-copy-text", "data-url", "data-link",
    "data-href", "data-download", "data-download-url", "data-magnet", "data-ed2k", "data-thunder"];
  const selector = ["video", "audio", "a[href]", ...fields.map(key => "[" + key + "]")].join(", ");
  let scanned = 0;
  for (const element of document.querySelectorAll(selector)) {
    if (element.tagName === "VIDEO" || element.tagName === "AUDIO") {
      if (players.length >= 200) { limits.add("200 个播放器"); restrictedPlayer = true; continue; }
      if (privateElement(element)) { restrictedPlayer = true; continue; }
      const current = directLink(element.currentSrc);
      const original = directLink(attribute(element, "src"));
      if (!order.has(current || original)) order.set(current || original, order.size);
      players.push({ player: element, current, original });
      continue;
    }
    if (++scanned > 3000) { limits.add("3,000 个链接元素"); continue; }
    if (privateElement(element) || !visible(element)) continue;
    if (element.tagName === "A") remember(attribute(element, "href"), element.hasAttribute("download"));
    for (const key of fields) {
      const text = attribute(element, key);
      if (!text || text.length > 8192) continue;
      if (/^\.{0,2}\//.test(text) || (/^data-(?:url|link|href|download-url)$/.test(key) &&
          !/[:\r\n]/.test(text) && !text.startsWith("?"))) remember(text);
      else scanText(text);
    }
  }

  // Do not collect innerText, form values, script bodies or clipboard contents.
  // Inspect only bounded, individually visible text nodes in the top frame.
  if (document.body && document.createTreeWalker) {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let remaining = 512 * 1024;
    for (let i = 0; ; i++) {
      const node = walker.nextNode();
      if (!node) break;
      if (files.size >= 3000) { limits.add("3,000 个下载链接"); break; }
      if (i >= 12000) { limits.add("12,000 个文本节点"); break; }
      if (remaining <= 0) { limits.add("524,288 个文字字符"); break; }
      const parent = node.parentElement;
      if (privateElement(parent) || !visible(parent)) continue;
      const value = node.nodeValue;
      if (!value) continue;
      if (value.length > remaining) { limits.add("524,288 个文字字符"); continue; }
      remaining -= value.length;
      if (value.includes(":")) scanText(value);
    }
  }

  for (const { player, current, original } of players) {
    const sources = player.querySelectorAll?.("source[src], track[src]") || [];
    if (sources.length > 100) limits.add("每个播放器 100 个来源");
    const children = Array.prototype.slice.call(sources, 0, 100);
    const restricted = !!(player.mediaKeys || player.webkitKeys || player.srcObject ||
      /^(?:blob|data|mediasource):/i.test(player.currentSrc || player.src || ""));
    if (restricted) restrictedPlayer = true;
    if (restricted || !visible(player)) {
      for (const url of [current, original, ...children.map(child => directLink(attribute(child, "src")))]) {
        if (!url) continue;
        if (restricted) {
          results.delete(url);
          blocked.add(url);
        } else hidden.add(url);
      }
      continue;
    }
    const hint = player.tagName === "VIDEO" ? "video" : "audio";
    const info = {};
    if (player.paused === false && !player.ended) info.playing = true;
    if (player.videoWidth > 0 && player.videoHeight > 0) {
      info.width = player.videoWidth;
      info.height = player.videoHeight;
    }
    if (current && original && current !== original) aliases.set(original, current);
    const active = player.currentSrc ? current : original;
    add(active, hint, info);
    const alternatives = [active];
    for (const child of children) {
      const url = directLink(attribute(child, "src"));
      if (child.tagName === "SOURCE") {
        add(aliases.get(url) || url, hint);
        alternatives.push(aliases.get(url) || url);
      } else if (!child.kind || ["captions", "subtitles"].includes(child.kind)) {
        const lang = /^[a-z]{2,3}(?:-[a-z0-9]{2,8}){0,2}$/i.test(child.srclang) ? child.srclang : "";
        add(url, "subtitle", lang ? { language: lang } : {});
      }
    }
    if (view && hint === "video") playerSources.push(alternatives);
  }

  for (const { url, kind, ...info } of files.values()) add(aliases.get(url) || url, kind || "file", info);

  const fileTypes = new Set([
    "x-msdownload", "x-msdos-program", "x-dosexec", "x-msi", "msi", "x-ms-installer",
    "x-windows-installer", "x-ms-windows-installer", "vnd.microsoft.portable-executable",
    "vnd.ms-cab-compressed", "vnd.android.package-archive", "x-apple-diskimage", "java-archive",
    "x-debian-package", "vnd.debian.binary-package", "x-rpm", "x-bittorrent", "x-iso9660-image",
    "zip", "x-zip-compressed", "x-7z-compressed", "vnd.rar", "x-rar-compressed", "x-rar",
    "gzip", "x-gzip", "x-xz", "x-tar", "x-bzip2", "zstd", "pdf", "epub+zip", "rtf", "msword",
    "vnd.ms-excel", "vnd.ms-powerpoint", "vnd.openxmlformats-officedocument.wordprocessingml.document",
    "vnd.openxmlformats-officedocument.spreadsheetml.sheet", "vnd.openxmlformats-officedocument.presentationml.presentation",
    "vnd.oasis.opendocument.text", "vnd.oasis.opendocument.spreadsheet", "vnd.oasis.opendocument.presentation"
  ]);
  const mimeType = value => value.split(";", 1)[0].trim().toLowerCase();

  // An empty hint still needs a known filename or a visible player. Reject
  // unrelated response types even if the URL looks like a downloadable file.
  function responseKind(mime, path, named) {
    if (!mime || /^(?:application|binary)\/(?:octet-stream|binary|(?:x-)?(?:force-)?download)$/.test(mime)) return "";
    if (/\.mpd$/i.test(path)) return /^(?:application\/(?:dash\+xml|xml)|text\/(?:plain|xml))$/.test(mime) ? "video" : null;
    if (/^(?:application|audio|video)\/(?:vnd\.apple\.|x-)?(?:mpegurl|m3u8)$/.test(mime)) {
      return /\.m3u8$/i.test(path) ? "video" : null;
    }
    if (mime === "text/plain" && (named === "subtitle" || /\.(?:csv|m3u8)$/i.test(path))) return "";
    if (/^video\/(?:mp4|webm|ogg|quicktime|mpeg|3gpp|x-(?:m4v|matroska|msvideo|ms-wmv|flv))$/.test(mime)) return "video";
    if (/^audio\/(?:mpeg|mp3|mp4|ogg|flac|wav|wave|webm|opus|aac|aiff|x-(?:m4a|flac|wav|aac|aiff|ms-wma))$/.test(mime)) return "audio";
    if (/^(?:text\/(?:vtt|srt|x-ssa|x-ass)|application\/(?:x-subrip|ttml\+xml))$/.test(mime)) return "subtitle";
    if (mime === "text/csv" || (mime.startsWith("application/") && fileTypes.has(mime.slice(12)))) return "file";
    return null;
  }

  // Resource Timing can hide the status, MIME type and size across origins.
  // Prefer the latest completed GET for the same URL in this document, including
  // failed responses. A successful retry can replace a previous failure.
  const entries = globalThis.performance?.getEntriesByType?.("resource") || [];
  if (entries.length > 2000) limits.add("最近 2,000 条资源记录");
  if (Array.isArray(responses) && responses.length > 100) limits.add("最近 100 条响应");
  const latest = new Map();
  for (const entry of entries.slice(-2000)) {
    const source = directLink(entry.name);
    if (!source || blocked.has(source)) continue;
    const status = entry.responseStatus;
    latest.set(source, {
      timing: true, status, mime: mimeType(entry.contentType || ""),
      bytes: status === 200 ? entry.encodedBodySize : undefined,
      failed: (status && ![200, 206, 304].includes(status)) || (entry.redirectEnd > 0 && !aliases.has(source)),
      eligible: ["fetch", "xmlhttprequest", "video", "audio", "track", "link", "other"].includes(entry.initiatorType)
    });
  }
  for (const entry of Array.isArray(responses) ? responses.slice(-100) : []) {
    if (typeof entry?.url !== "string" || !/^https?:\/\/[^/]/i.test(entry.url) ||
        !Number.isInteger(entry.status) || typeof entry.mime !== "string") continue;
    const source = directLink(entry.url);
    if (!source || blocked.has(source)) continue;
    const { status } = entry;
    const previous = latest.get(source);
    const timing = previous?.timing && !previous.failed && previous.status === status ? previous : null;
    const mime = mimeType(entry.mime) || timing?.mime || "";
    const size = timing?.mime === mime ? timing.bytes : undefined;
    // Only the observer can supply a 206 total, from Content-Range. A partial
    // encodedBodySize from Resource Timing is never a complete file size.
    latest.set(source, {
      status, mime, bytes: status === 200 || status === 206 ? entry.bytes ?? size : undefined,
      failed: ![200, 206, 304].includes(status), eligible: true
    });
  }
  for (const [source, entry] of latest) {
    const url = aliases.get(source) || source;
    if (blocked.has(url) || (hidden.has(url) && !results.has(url))) continue;
    const parsed = new URL(url);
    const named = urlKind(parsed);
    const hint = responseKind(entry.mime, parsed.pathname, named);
    const existing = results.get(url);
    const conflicting = named && hint && (named === "file") !== (hint === "file");
    if (entry.failed || hint === null || conflicting) {
      results.delete(url);
      blocked.add(url);
      continue;
    }
    if (!entry.eligible) continue;
    const complete = Number.isSafeInteger(entry.bytes) && entry.bytes > 0 && !manifestPath.test(parsed.pathname);
    // The download attribute alone marks an untyped link as a file. A media
    // response can identify it more precisely, subject to player exclusions.
    if (!named && existing?.kind === "file" && hint && hint !== "file") {
      if (restrictedPlayer) { results.delete(url); continue; }
      existing.kind = hint;
    }
    const kind = existing?.kind || named || ((entry.status === 200 || complete) && hint);
    if (!kind || (restrictedPlayer && kind !== "file")) continue;
    add(url, kind, complete ? { bytes: entry.bytes } : {});
  }

  // Size and name alone are not a cross-protocol content hash. Offer a second
  // transport only for a unique pair, retaining both original, validated links.
  const groups = new Map();
  for (const row of results.values()) {
    if (!row.name || !row.bytes || !/^(?:magnet|ed2k):/.test(row.url)) continue;
    const key = row.bytes + "/" + row.name;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(row);
  }
  for (const group of groups.values()) {
    if (group.length !== 2) continue;
    const magnet = group.find(row => row.url.startsWith("magnet:"));
    const ed2k = group.find(row => row.url.startsWith("ed2k:"));
    if (magnet && ed2k) {
      magnet.pairedEd2k = ed2k.url;
      if (ed2k.thunder) magnet.pairedThunder = true;
      results.delete(ed2k.url);
      order.set(magnet.url, Math.min(order.get(magnet.url), order.get(ed2k.url)));
    }
  }

  const ranked = [...results.values()].sort((a, b) => Number(!!b.playing) - Number(!!a.playing) ||
    (order.get(a.url) ?? order.size) - (order.get(b.url) ?? order.size));
  for (const row of ranked) {
    // Include response-only resources as well as visible page anchors.
    if (/^https?:/.test(row.url) && row.url.includes("?")) {
      const filename = filenameHint(new URL(row.url));
      if (filename) row.filename = filename;
    }
  }
  const encoder = new TextEncoder();
  const byteLength = value => encoder.encode(JSON.stringify(value)).length;
  if (view) return resourcePage();
  const rows = [];
  let used = 0;
  for (const row of ranked) {
    const length = byteLength(row);
    if (used + length > 120 * 1024) continue;
    rows.push(row);
    used += length;
    if (rows.length === 100) break;
  }
  return details ? rows : rows.map(row => row.url);

  function resourcePage() {
    const selected = Array.isArray(view.selected) ? view.selected.slice(0, 100) : [];
    const excluded = Array.isArray(view.excluded) ? view.excluded.slice(0, 100) : [];
    const eligible = new Set();
    const entries = ranked.filter(row => {
      if (excluded.length && /^https?:/.test(row.url)) {
        const host = new URL(row.url).hostname.replace(/\.$/, "");
        if (excluded.some(domain => host === domain || host.endsWith("." + domain))) return false;
      }
      if (!view.intercepted || row.thunder || /^(?:magnet|ed2k):/.test(row.url)) eligible.add(row.url);
      if (row.pairedEd2k) eligible.add(row.pairedEd2k);
      return true;
    });
    // Verify the exact selected sources, including off-page alternatives.
    // Never echo the incoming selection, which could contain invented links.
    const kept = selected.flatMap((link, index) => eligible.has(link) ? [index] : []);
    if (view.verify) return { kept };

    // Connect sources on the same player. Otherwise only fold format/quality
    // variants with the same site, directory, title and identity parameters.
    const parent = new Map();
    function root(key) {
      let head = key;
      while (parent.has(head)) head = parent.get(head);
      if (head !== key) parent.set(key, head);
      return head;
    }
    function join(a, b) {
      const left = root(a), right = root(b);
      if (left !== right) parent.set(right, left);
    }
    for (const urls of playerSources) {
      const sources = urls.filter(url => eligible.has(url) && results.get(url)?.kind === "video");
      for (const src of sources.slice(1)) join(sources[0], src);
    }
    const videoNames = new Map();
    const masters = new Set();
    const archives = new Map();
    const qualitySuffix = /[._ -](144|240|360|480|540|576|720|1080|1440|2160|4320)p$/i;
    for (const row of entries) {
      if (!/^https?:/.test(row.url)) continue;
      const url = new URL(row.url);
      const path = decodeURIComponent(url.pathname);
      if (row.kind === "video") {
        const stem = path.replace(/\.(?:mp4|m4v|webm|mkv|mov|mpd|m3u8)$/i, "");
        const family = manifestPath.test(path) &&
          /^(\/.+?)\/(?:(144|240|360|480|540|576|720|1080|1440|2160|4320)p\/)?(?:master|index|playlist|manifest)$/i.exec(stem);
        if (family && !family[2]) masters.add(row.url);
        const params = url.searchParams;
        const quality = params.get("quality") || params.get("resolution") || params.get("res") ||
          params.get("height") || family?.[2] || qualitySuffix.exec(stem)?.[1];
        if (/^(?:144|240|360|480|540|576|720|1080|1440|2160|4320)p?$/i.test(quality)) {
          row.quality = parseInt(quality, 10) + "p";
        }
        for (const key of ["quality", "resolution", "res", "width", "height", "bitrate", "codec"]) params.delete(key);
        params.sort();
        const name = family ? family[1] + "/#manifest" : stem.replace(qualitySuffix, "");
        const identity = JSON.stringify([url.origin, name, params.toString()]);
        if (videoNames.has(identity)) join(videoNames.get(identity), row.url);
        else videoNames.set(identity, row.url);
      } else if (row.kind === "file" && !url.search) {
        const part = /^(.+[^/])(?:\.part(\d{1,5})\.rar|\.(7z|zip)\.(\d{3}))$/i.exec(path);
        if (!part) continue;
        const number = part[2] || part[4];
        if (!Number(number)) continue;
        const key = JSON.stringify([url.origin, part[1], part[3]?.toLowerCase() || "rar", number.length]);
        if (!archives.has(key)) archives.set(key, []);
        archives.get(key).push({ row, number });
      }
    }
    const volumes = new Map();
    for (const parts of archives.values()) {
      if (parts.length < 2 || parts.length > 100 ||
          new Set(parts.map(p => p.number)).size !== parts.length) continue;
      parts.sort((a, b) => Number(a.number) - Number(b.number));
      const first = parts[0];
      const gap = parts.findIndex((part, index) => Number(part.number) !== index + 1);
      if (gap >= 0) first.row.missing = String(gap + 1).padStart(first.number.length, "0");
      const keys = parts.map(p => p.row.url);
      for (const key of keys) {
        join(first.row.url, key);
        volumes.set(key, keys);
      }
    }
    const groups = new Map();
    for (const row of entries) {
      const group = root(row.url);
      if (!groups.has(group)) groups.set(group, []);
      groups.get(group).push(row);
    }

    const kinds = [...new Set(entries.map(row => row.kind))];
    const reset = view.resetMissing && view.kind !== "all" && !kinds.includes(view.kind);
    const kind = !reset && ["file", "audio", "video", "subtitle"].includes(view.kind) ? view.kind : "all";
    const terms = typeof view.query === "string" ? view.query.slice(0, 128).trim().toLowerCase().split(/\s+/) : [];
    function matches(row) {
      if ((view.size === "known" && !row.bytes) || (view.size === "unknown" && row.bytes)) return false;
      if (["1", "10", "100", "1024"].includes(view.size) && !(row.bytes >= Number(view.size) * 1024 ** 2)) return false;
      if (!terms[0]) return true;
      const url = new URL(row.url);
      const tags = [row.name, row.filename, row.language, row.quality, row.width, row.height,
        row.playing ? "播放中" : "", row.thunder ? "迅雷" : "",
        { video: "视频", audio: "音频", file: "文件", subtitle: "字幕" }[row.kind]];
      if (url.protocol === "magnet:") {
        tags.push("BT 磁力 magnet", row.pairedEd2k ? "eD2k" : "");
        if (!row.name) tags.push(...url.searchParams.getAll("xt"));
      } else if (url.protocol === "ed2k:") tags.push("eD2k");
      else {
        tags.push(url.host, decodeURIComponent(url.pathname));
        if (/\.m3u8$/i.test(url.pathname)) tags.push("HLS");
        if (/\.mpd$/i.test(url.pathname)) tags.push("DASH");
      }
      if (row.bytes) {
        const unit = Math.min(5, Math.floor(Math.log2(row.bytes) / 10));
        tags.push(row.bytes, Number((row.bytes / 1024 ** unit).toFixed(2)), ["B", "KiB", "MiB", "GiB", "TiB", "PiB"][unit]);
      }
      const text = tags.join(" ").toLowerCase();
      return terms.every(term => text.includes(term));
    }

    // Use both limits when making page boundaries. Long URLs move to another
    // page, rather than displacing the rest of the results or a later search.
    const pages = [[]];
    let used = 0, found = 0, total = groups.size;
    function append(row) {
      const bytes = byteLength(row) + 1;
      if (pages.at(-1).length >= 20 || used + bytes > 120 * 1024) {
        pages.push([]);
        used = 0;
      }
      pages.at(-1).push(row);
      used += bytes;
      found++;
    }
    for (const [key, members] of groups) {
      // Keep even very large source sets reachable and avoid serializing an
      // oversized group just to find out that it cannot fit into one page.
      let groupBytes = 32;
      const split = members.length > 1 && members.some(row => (groupBytes += byteLength(row) + 1) > 120 * 1024);
      if (split) total += members.length - 1;
      if (kind !== "all" && members[0].kind !== kind) continue;
      // A grouped selection must never quietly add a source hidden by the
      // active filters. Previously checked hidden URLs remain in kept.
      const matched = members.filter(matches);
      if (split || matched.length < 2) {
        for (const row of matched) append(row);
        continue;
      }
      const parts = volumes.get(key);
      if (parts) {
        const visible = new Set(matched.map(row => row.url));
        const [first, ...rest] = parts.filter(link => visible.has(link));
        append({ ...results.get(first), volumes: rest });
      } else {
        const first = matched.find(row => row.playing) || matched.find(row => masters.has(row.url)) || matched[0];
        append({ ...first, alternates: matched.filter(row => row !== first) });
      }
    }
    const page = !reset && Number.isInteger(view.page) ? Math.max(0, Math.min(view.page, pages.length - 1)) : 0;
    const packet = { rows: pages[page], total, found, kinds, kind, page, pages: pages.length,
      limited: !!limits.size, limitNote: [...limits].join("、"), kept };
    // A filter is a presentation choice. Preserve the prior interception
    // window for trusted protocol clicks without granting plain web anchors.
    if (view.automatic) {
      packet.anchors = [];
      let remaining = 124 * 1024 - byteLength(packet);
      for (const row of entries.slice(0, 100)) {
        if (!row.thunder && !/^(?:magnet|ed2k):/.test(row.url)) continue;
        const anchor = { url: row.url };
        if (row.thunder) anchor.thunder = true;
        if (row.pairedEd2k) anchor.pairedEd2k = row.pairedEd2k;
        if (row.pairedThunder) anchor.pairedThunder = true;
        const cost = byteLength(anchor) + 1;
        if (cost > remaining) continue;
        packet.anchors.push(anchor);
        remaining -= cost;
      }
    }
    return packet;
  }
}
