// Optional, persistent on-page picker. Resource URLs never enter disk storage.
// Keep the user's browsing tab, Chromium document ID and accepted rows together.
import { candidate, inspectLink, MAX_LINKS, prepare, visibleMedia } from "./common.js";
import { preferences, sendTrackedLinks } from "./capture.js";

const SCRIPT = "peregrine-resources";
const PAGES = ["https://*/*", "http://*/*"];
const ACCESS = { permissions: ["webRequest"], origins: PAGES };
const MAX_TABS = 32, MAX_EVENTS = 100, TTL = 180000;
const SCAN = "pf-overlay-scan", SEND = "pf-overlay-send";
const web = raw => typeof raw === "string" && /^https?:\/\//i.test(raw) && !!candidate(raw);
const inactive = () => ({ ok: false });

export function hasOverlay(api) {
  return api.permissions.contains(ACCESS);
}

// Chromium requires an extension user gesture at the moment of the request.
export async function toggleOverlay(api, on) {
  if (on) {
    if (!await api.permissions.request(ACCESS)) return false;
  } else {
    await api.permissions.remove(ACCESS);
  }
  const result = await api.runtime.sendMessage({ op: "pf-overlay-sync" });
  return result?.ok === true && result.enabled === on;
}

function header(info, name) {
  return info.responseHeaders?.find(item => item.name?.toLowerCase() === name)?.value || "";
}

export function signal(info, priorMatch = false) {
  if (!info || info.tabId < 0 || info.frameId !== 0 || !info.documentId ||
      info.method !== "GET" || info.incognito || (info.documentLifecycle && info.documentLifecycle !== "active") ||
      !web(info.initiator) || typeof info.url !== "string" || info.url.length > 4096 ||
      !/^https?:\/\//i.test(info.url)) return;
  const link = inspectLink(info.url);
  if (!link) return;
  const url = new URL(link.url);
  url.hash = "";
  let path;
  try { path = decodeURIComponent(url.pathname); } catch { return; }
  if (/\.(?:mpd|m3u8)$/i.test(path) &&
      /(?:^|[./_-])(?:encrypted|cbcs|cenc|drm|widevine|playready|fairplay)(?:[./_-]|$)/i.test(path)) return;
  if (/[\x00-\x1f\x7f\\]|%[0-9a-f]{2}|(?:^|[\/;])(?:private|users?|profile|accounts?|session(?:id)?|jsessionid|token|access[-_]?token|api[-_]?key|auth(?:orization)?|password|signature|cookies?|credentials?|keys?|licen[sc]e|drm)(?:[=/.;_-]|$)/i.test(path)) return;
  // This is only a hint for the document's local scanner. Keep neither query
  // tokens nor request/response headers. Only public selectors survive.
  for (const [key, value] of url.searchParams) {
    if (/^(?:file|filename|download)$/i.test(key) && link.kind &&
        /^[\p{L}\p{N}_ .()-]{1,96}$/u.test(value) && !value.includes("..")) continue;
    if (!/^(?:id|v|ver|version|quality|res|resolution|lang|format|type|size|ext|codec|bitrate|width|height|video_id)$/i.test(key) ||
        !/^[\w.-]{1,48}$/.test(value)) return;
  }
  if (/(?:^|\/)(?:keys?|licen[cs]e|drm|tracking|token|password|auth|session|signature)(?:[=/._-]|$)/i.test(url.pathname) ||
      /\.(?:m4s|m4f|ts|key|cbcs|cmfv|cmfa|ism|isc|frag|part|vtt\.map)$/i.test(url.pathname)) return;
  const mime = header(info, "content-type").split(";")[0].toLowerCase().trim().slice(0, 96);
  // A first error or HTML response must veto any named file the DOM scanner
  // recognizes, even if Resource Timing has hidden the status across origins.
  if (!priorMatch && !link.kind &&
      !/^(?:audio\/|video\/|text\/vtt|application\/(?:pdf|zip|x-7z-compressed|x-msdownload|x-msi|x-subrip|ttml\+xml|vnd\.microsoft\.portable-executable|octet-stream|vnd\.apple\.mpegurl|x-mpegurl))/.test(mime)) return;
  const status = info.statusCode;
  const range = status === 206 && /^bytes (\d+)-(\d+)\/(\d+)$/i.exec(header(info, "content-range"));
  const size = range && +range[1] <= +range[2] && +range[2] < +range[3] ? range[3] :
    status === 200 && !header(info, "content-encoding") ? header(info, "content-length") : "";
  const hint = { url: url.href, status, mime };
  if (size && /^\d+$/.test(size) && Number.isSafeInteger(+size) && +size > 0) hint.bytes = +size;
  return hint;
}

function eligible(url, rules) {
  if (!web(url)) return false;
  const host = new URL(url).hostname.toLowerCase().replace(/\.$/, "");
  return !rules.excluded.some(ex => host === ex || host.endsWith("." + ex));
}

export function observePages(api) {
  if (!api.runtime?.onMessage || !api.scripting?.registerContentScripts) return;
  let active = false, epoch = 0, syncing = Promise.resolve();
  const documents = new Map();
  const running = new Set();
  function invalidate(tabId) {
    for (const action of running) if (action.tabId === tabId) action.stale = true;
    release(tabId);
  }
  const release = id => {
    const prior = documents.get(id);
    if (prior) clearTimeout(prior.timer);
    documents.delete(id);
  };
  function page(tab, id) {
    const now = Date.now();
    for (const [key, d] of documents) if (now - d.last > TTL) release(key);
    if (documents.get(tab)?.id !== id) release(tab);
    if (!documents.has(tab)) {
      if (documents.size >= MAX_TABS) release(documents.keys().next().value);
      documents.set(tab, { id, hints: new Map(), last: now });
    }
    const state = documents.get(tab);
    state.last = now;
    return state;
  }

  function completed(event) {
    if (!active) return;
    const tabId = event.tabId;
    const prior = documents.get(tabId);
    const hint = signal(event, prior?.id === event.documentId && prior?.hints.has(event.url));
    if (!hint) return;
    const state = page(event.tabId, event.documentId);
    state.hints.delete(hint.url);
    if (state.hints.size >= MAX_EVENTS) {
      state.hints.delete(state.hints.keys().next().value);
      state.limited = true;
    }
    state.hints.set(hint.url, hint);
    if (state.timer) return;
    state.timer = setTimeout(() => {
      state.timer = null;
      if (active && documents.get(tabId) === state) {
        api.tabs.sendMessage(tabId, { op: "pf-overlay-refresh" },
          { documentId: state.id }).catch(() => {});
      }
    }, 500);
  }

  function subscribe() {
    const event = api.webRequest?.onCompleted;
    if (event && !event.hasListener(completed)) {
      event.addListener(completed, { urls: PAGES, types: ["xmlhttprequest", "media", "other"] },
        ["responseHeaders"]);
    }
  }
  // Register wake-up events during the service worker's initial turn.
  // Some Chromium builds leave a stub object until optional access is granted.
  try { subscribe(); } catch { /* Recheck when the permission is granted. */ }
  api.tabs.onRemoved.addListener(invalidate);
  api.tabs.onUpdated.addListener((tabId, change) => {
    if (change.status === "loading" || change.url) {
      invalidate(tabId);
      if (active) api.action.setBadgeText({ tabId, text: "" }).catch(() => {});
    }
  });

  async function reconcile(updateOpenPages) {
    const enabled = await hasOverlay(api);
    const installed = await api.scripting.getRegisteredContentScripts({ ids: [SCRIPT] });
    if (!enabled) {
      active = false;
      epoch++;
      for (const id of documents.keys()) release(id);
      api.webRequest?.onCompleted.removeListener(completed);
      if (installed.length) await api.scripting.unregisterContentScripts({ ids: [SCRIPT] });
    } else {
      subscribe();
      if (!installed.length) {
        await api.scripting.registerContentScripts([{
          id: SCRIPT, matches: PAGES, js: ["overlay.js"], allFrames: false,
          persistAcrossSessions: true, runAt: "document_idle", world: "ISOLATED"
        }]);
      }
      active = true;
    }
    if ((enabled && updateOpenPages) || installed.length !== Number(enabled)) {
      const tabs = await api.tabs.query({});
      await Promise.allSettled(tabs.filter(tab => Number.isInteger(tab.id) && !tab.incognito && !tab.discarded)
        .map(async tab => {
          const tabId = tab.id;
          if (enabled && web(tab.url)) {
            await api.scripting.executeScript({ target: { tabId }, files: ["overlay.js"] });
          } else if (!enabled) {
            await Promise.allSettled([
              api.tabs.sendMessage(tabId, { op: "pf-overlay-stop" }),
              api.action.setBadgeText({ tabId, text: "" })
            ]);
          }
        }));
    }
    return { ok: true, enabled };
  }
  function sync(updateOpenPages = false) {
    syncing = syncing.then(() => reconcile(updateOpenPages)).catch(() => {
      active = false;
      return inactive();
    });
    return syncing;
  }

  async function scan(action, documentId, pageUrl, view, protocolClicks = false) {
    const { tabId, generation } = action;
    const current = () => active && generation === epoch && !action.stale;
    const { automatic, rules, invalid } = await preferences(api);
    if (invalid || !eligible(pageUrl, rules) || !await hasOverlay(api) || !current()) return inactive();
    if (Date.now() - documents.get(tabId)?.last > TTL) release(tabId);
    const prior = documents.get(tabId);
    if (!documentId && prior?.hints.size) {
      // Popup messages have no page document ID. Resolve it first without
      // exposing a previous document's response addresses to the new one.
      const [top] = await api.scripting.executeScript({ target: {tabId}, func: () => null });
      if (!current() || top?.frameId !== 0 || !top.documentId) return inactive();
      documentId = top.documentId;
    }
    const hints = prior && prior.id === documentId ? [...prior.hints.values()] : [];
    // A document-targeted injection cannot accidentally inspect its successor.
    const target = documentId ? { tabId, documentIds: [documentId] } : { tabId };
    let options = true;
    if (view != null) {
      if (typeof view !== "object" || typeof (view.query ?? "") !== "string" || view.query?.length > 128) return inactive();
      const selected = view.selected ?? [];
      if (!Array.isArray(selected) || selected.length > MAX_LINKS || selected.some(link =>
          typeof link !== "string" || link.length > 8192 || candidate(link) !== link)) return inactive();
      if (selected.length && prepare(selected.join("\n")).links.length !== selected.length) return inactive();
      options = { query: view.query, page: view.page, size: view.size, kind: view.kind, selected,
        verify: view.verify === true, intercepted: view.intercepted === true, excluded: rules.excluded,
        automatic: protocolClicks && automatic, resetMissing: view.resetMissing === true, pageUrl };
    }
    const [frame] = await api.scripting.executeScript({ target, func: visibleMedia, args: [options, null, hints] });
    if (!current() || !frame || frame.frameId !== 0 || !frame.documentId ||
        (documentId && frame.documentId !== documentId)) return inactive();
    const data = frame.result;
    if (view && (!Array.isArray(data?.kept) || data.kept.some(i =>
      !Number.isInteger(i) || i < 0 || i >= options.selected.length))) return inactive();
    if (options.verify) {
      if (!await hasOverlay(api) || !current()) return inactive();
      return { ok: true, kept: data.kept, intercept: automatic, documentId: frame.documentId };
    }
    const entries = view ? data.rows : data;
    if (!Array.isArray(entries)) return inactive();
    const rows = entries.slice(0, MAX_LINKS).filter(entry => {
      const raw = entry?.url;
      return !!candidate(raw) && (!/^https?:/i.test(raw) || eligible(raw, rules));
    });
    const state = page(tabId, frame.documentId);
    const count = view ? data.total : rows.length;
    if (!Number.isSafeInteger(count) || count < rows.length) return inactive();
    if (state.count !== count) {
      state.count = count;
      await Promise.allSettled([
        api.action.setBadgeBackgroundColor({ tabId, color: "#166bff" }),
        api.action.setBadgeText({ tabId, text: count ? String(count) : "" })
      ]);
    }
    if (!current()) return inactive();
    const response = { ok: true, rows, intercept: automatic };
    if (options.automatic && Array.isArray(data.anchors)) response.anchors = data.anchors;
    if (view) {
      const limitNote = [data.limitNote, state.limited ? "最近 100 条响应" : ""].filter(Boolean).join("、");
      Object.assign(response, { total: count, found: data.found, kinds: data.kinds, kind: data.kind,
        page: data.page, pages: data.pages, limited: !!limitNote, limitNote, kept: data.kept,
        documentId: frame.documentId });
    }
    return response;
  }

  async function dispatch(message, sender, action) {
    if (sender.id !== api.runtime.id || sender.tab?.incognito) return inactive();
    if (sender.url === api.runtime.getURL("popup.html") && !sender.tab) {
      if (message.op === "pf-overlay-sync") return sync(true);
      if (message.op !== "pf-popup-rows") return inactive();
      await syncing;
      const [tab] = await api.tabs.query({ active: true, currentWindow: true });
      if (!tab || tab.incognito || message.tabId !== tab.id || !web(tab.url)) return inactive();
      if (message.documentId != null && (typeof message.documentId !== "string" || !message.documentId)) return inactive();
      return scan(action, message.documentId, tab.url, message.view);
    }
    const tab = sender.tab?.id;
    if (!Number.isInteger(tab) || tab < 0 || !sender.documentId || sender.frameId !== 0 ||
        !web(sender.url) || ![SCAN, SEND].includes(message.op)) return inactive();
    await syncing;
    if (!active) return inactive();
    if (message.op === SCAN) return scan(action, sender.documentId, sender.url, message.view, true);
    const { links } = message;
    if (!Array.isArray(links) || !links.length || links.length > MAX_LINKS) return inactive();
    const intercepted = message.intercepted === true;
    if (intercepted && links.length !== 1) return inactive();
    const result = await scan(action, sender.documentId, sender.url, { selected: links, verify: true, intercepted });
    // The UI cannot forward a fabricated link, even if the page changes while
    // the list is open. Only rows still present in this exact document qualify.
    if (!result.ok || (intercepted && !result.intercept) || result.kept.length !== links.length ||
        result.kept.some((index, i) => index !== i) ||
        !await hasOverlay(api) || !active || action.stale || action.generation !== epoch) return inactive();
    return { ok: true, count: await sendTrackedLinks(links.join("\n"), api) };
  }

  api.runtime.onMessage.addListener((message, sender, respond) => {
    if (![SCAN, SEND, "pf-popup-rows", "pf-overlay-sync"].includes(message?.op)) return false;
    const action = { tabId: sender.tab?.id ?? message.tabId, generation: epoch, stale: false };
    running.add(action);
    dispatch(message, sender, action).then(respond, () => respond(inactive()))
      .finally(() => running.delete(action));
    return true;
  });
  const permissionChanged = event => {
    if (event.permissions?.includes("webRequest") || event.origins?.length) return sync(true);
  };
  api.permissions.onAdded.addListener(permissionChanged);
  api.permissions.onRemoved.addListener(permissionChanged);
  api.runtime.onInstalled.addListener(() => sync(true));
  api.runtime.onStartup.addListener(() => sync(true));
  api.storage.onChanged.addListener((change, area) => {
    if (area !== "local" || !active || (!change.automatic && !change.rules)) return;
    epoch++;
    for (const [tabId, document] of documents) {
      api.tabs.sendMessage(tabId, { op: "pf-overlay-refresh" }, { documentId: document.id })
        .catch(() => {});
    }
  });
  return sync();
}
