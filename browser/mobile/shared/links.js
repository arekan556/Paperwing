// executeScript serializes this function alone. Keep the public-link policy
// inside it so scanned, pasted and outgoing URLs use exactly the same parser.
export function inspectLinks(input) {
  const unsafe = /[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}\\]/u;
  const extension = /\.(?:7z|apk|appimage|avi|azw3|bmp|bz2|cab|csv|deb|dmg|docx?|epub|exe|flac|flv|gif|gz|heic|ico|img|iso|jpeg|jpg|m4[av]|mkv|mobi|mov|mp3|mp4|mpeg|msi|msix|odp|ods|odt|ogg|opus|pdf|pkg|png|pptx?|rar|rpm|rtf|srt|svg|tar|tgz|tiff?|torrent|txt|vtt|wav|webm|webp|wmv|xlsx?|xz|zip|zst|(?:7z|zip)\.\d{3})$/i;

  // No DNS requests. Restrict the picker to ordinary DNS names and exclude
  // literal addresses, including unusual IPv4 forms canonicalized by URL.
  function publicName(name) {
    return name.length <= 253 && name.includes(".") &&
      !/\.\d+$/.test(name) &&
      !/\.(?:internal|intranet|local|localdomain|localhost|home|lan|corp|arpa|onion)$/i.test(name) &&
      name.split(".").every(part => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(part));
  }

  // Only accept small, recognizable public query fields. A denylist of
  // token names would also pass arbitrary site-specific credentials.
  function queryFile(url) {
    let file = "";
    const keys = new Set();
    if (url.search && !/^\?[^&]+(?:&[^&]+)*$/.test(url.search)) return null;
    for (const [rawKey, value] of url.searchParams) {
      const key = rawKey.toLowerCase();
      if (keys.has(key) || keys.size >= 5) return null;
      keys.add(key);
      if (["download", "dl", "raw"].includes(key) && /^(?:0|1|true|false)$/i.test(value)) continue;
      if (["v", "version"].includes(key) && /^\d{1,10}(?:\.\d{1,5}){0,3}$/.test(value)) continue;
      if (key === "lang" && /^[a-z]{2,3}(?:-[a-z]{2,4})?$/i.test(value)) continue;
      if (["file", "filename", "download"].includes(key) && !file && extension.test(value) &&
          /^[\p{L}\p{N}_() .-]{1,120}$/u.test(value) && !value.includes("..") && !value.startsWith(".")) {
        file = value;
        continue;
      }
      return null;
    }
    return file;
  }

  function inspect(raw, base, download = false) {
    if (typeof raw !== "string" || !raw || raw.length > 4096 || unsafe.test(raw) ||
        /\s/.test(raw) || raw.startsWith("#") || /^\/{3}/.test(raw)) return null;
    if (/[^\x00-\x7f]/.test(raw) && new TextEncoder().encode(raw).length > 4096) return null;
    if (!base && !/^https:\/\/[^/?#]/i.test(raw)) return null;
    if (/^[a-z][\w+.-]*:/i.test(raw) && !/^https:\/\/[^/?#]/i.test(raw)) return null;
    const authority = raw.match(/^(?:https:)?\/\/([^/?#]*)/i)?.[1];
    if (authority !== undefined && (!authority || /[@%]|:$/.test(authority))) return null;
    try {
      if (unsafe.test(decodeURIComponent(raw))) return null;
      const url = new URL(raw, base);
      if (url.protocol !== "https:" || url.username || url.password || url.port === "0" ||
          !publicName(url.hostname) || /[\[\]|^{}]/.test(url.pathname)) return null;
      url.hash = "";
      if (url.href.length > 4096 || unsafe.test(decodeURIComponent(url.href))) return null;
      const file = queryFile(url);
      if (file === null) return null;
      const leaf = decodeURIComponent(url.pathname.split("/").at(-1));
      if (base && !download && !file && !extension.test(leaf)) return null;
      const name = (leaf && (extension.test(leaf) || !file) ? leaf : file) || "下载文件";
      return { url: url.href, name, host: url.host };
    } catch {
      return null;
    }
  }

  if (arguments.length) return inspect(input);

  if (location.protocol !== "https:" || !publicName(location.hostname)) return null;
  const found = new Set();
  let inspected = 0;
  let size = 0;
  const base = document.baseURI;
  // Live collections avoid materializing an unbounded list of DOM elements.
  for (const tag of ["a", "area", "video", "audio", "source", "track"]) {
    const elements = document.getElementsByTagName(tag);
    for (let index = 0; index < elements.length; index++) {
      if (++inspected > 2000) return { urls: [...found], truncated: true };
      const element = elements[index];
      const anchor = tag === "a" || tag === "area";
      const raw = element.getAttribute(anchor ? "href" : "src");
      const item = inspect(raw, base, anchor && element.hasAttribute("download"));
      if (!item || found.has(item.url)) continue;
      size += item.url.length;
      if (found.size >= 100 || size > 262144) return { urls: [...found], truncated: true };
      found.add(item.url);
    }
  }
  return { urls: [...found], truncated: false };
}

export const MAX_LINKS = 20;
const MAX_BYTES = 65536;
export class LinkError extends Error {}

export async function findFiles(api, clock = globalThis) {
  let timer;
  const stop = new Promise((_, reject) => { timer = clock.setTimeout(() => reject(new LinkError()), 8000); });
  try {
    const [tab] = await Promise.race([api.tabs.query({ active: true, currentWindow: true }), stop]);
    if (!Number.isInteger(tab?.id) || tab.id < 0) throw new LinkError();
    const target = { tabId: tab.id };
    const [frame] = await Promise.race([api.scripting.executeScript({ target, func: inspectLinks }), stop]);
    const urls = frame?.result?.urls;
    if (frame?.error || !Array.isArray(urls) || urls.length > 100) throw new LinkError();
    return { files: urls.map(url => inspectLinks(url)).filter(Boolean), truncated: frame.result.truncated === true };
  } finally {
    clock.clearTimeout(timer);
  }
}

export function parseBatch(values) {
  if (!Array.isArray(values) || !values.length) throw new LinkError("请先添加或选择文件。");
  if (values.length > MAX_LINKS) throw new LinkError("每次最多 20 条，请分批处理。");
  const files = new Map();
  let bytes = 0;
  for (const [index, raw] of values.entries()) {
    const file = inspectLinks(raw);
    if (!file) {
      throw new LinkError("第 " + (index + 1) + " 条不可用。请检查 HTTPS 域名、登录信息、参数和长度。");
    }
    if (files.has(file.url)) continue;
    // URL.href is ASCII. Include line separators used by both text fallbacks.
    bytes += file.url.length + (files.size ? 1 : 0);
    if (bytes > MAX_BYTES) throw new LinkError("链接总长度超过 64 KiB，请分批处理。");
    files.set(file.url, file);
  }
  return [...files.values()];
}

export function parsePaste(value) {
  if (typeof value !== "string" || value.length > MAX_BYTES ||
      new TextEncoder().encode(value).length > MAX_BYTES) {
    throw new LinkError("粘贴内容超过 64 KiB，请分批添加。");
  }
  const lines = value.split(/\r\n?|\n/).map(line => line.replace(/^ +| +$/g, "")).filter(Boolean);
  return parseBatch(lines);
}

export function selectedUrls(values) {
  return parseBatch(values).map(file => file.url);
}

export function deepLink(values) {
  const link = "paperwing://add?" + selectedUrls(values).map(url => "url=" + encodeURIComponent(url)).join("&");
  if (link.length > MAX_BYTES) throw new LinkError("编码后链接过长，请减少选择或使用复制。");
  return link;
}

export async function saveDraft(runtime, values, clock = globalThis) {
  const urls = selectedUrls(values);
  let timer;
  try {
    const reply = await Promise.race([
      runtime.sendNativeMessage("app.paperwing.mobile", { op: "draft", urls }),
      new Promise((_, reject) => { timer = clock.setTimeout(reject, 8000); }),
    ]);
    if (reply?.ok === false) throw new LinkError("未保存草稿。请检查链接，或复制到 Paperwing。");
    if (reply?.ok !== true || reply.count !== urls.length) throw new Error();
    return reply.count;
  } catch (error) {
    if (error instanceof LinkError) throw error;
    throw new LinkError("无法确认草稿是否保存。请先打开本机 Paperwing 查看，再决定是否重试。");
  } finally {
    clock.clearTimeout(timer);
  }
}
