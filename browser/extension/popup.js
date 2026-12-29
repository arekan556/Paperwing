import { candidate, desktopAvailable, inspectLink, LinkError, prepare, visibleMedia } from "./common.js";
import {
  DEFAULT_RULES, DesktopVersionError, downloadProgress, parseRules, ping, preferences, readHistory, sendTrackedLinks, setAutomatic
} from "./capture.js";
import { hasOverlay, toggleOverlay } from "./observer.js";

const byId = id => document.getElementById(id);
const displayVersion = version => version.replace(/^(\d+\.\d+)\.0$/, "$1");

const field = byId("links");
const status = byId("status");
const scans = byId("results");
const send = byId("send");
const clear = byId("clear");
const scan = byId("scan");

let tabId;
let pageLink;
let pageUrl;
let pageChanged = false;
let webPage = false;
let reviewed = false;
let touched = false;
let desktop = false;

// A same-address reload can complete after the script returned but before
// delivery. The URL alone cannot distinguish the two documents.
chrome.tabs.onUpdated?.addListener((id, change) => {
  if (id === tabId && (change.status === "loading" || change.url && change.url !== pageUrl)) pageChanged = true;
});

function message(text, kind = "") {
  status.className = kind;
  status.textContent = text;
}

function errorText(error) {
  message(error instanceof LinkError ? error.message : "操作失败，请重试。", "error");
}

const picker = byId("picker");
const search = byId("resource-search");
const size = byId("resource-size");
const review = byId("review");
const kinds = { all: "全部", video: "视频", audio: "音频", subtitle: "字幕", file: "文件" };
const selected = new Set();
let rows = [];
let shown = [];
let filter = "all";
let original = "";
let busy = false;
let result, source, updating = false, sequence = 0;
const manifest = link => /^https?:/.test(link) && /\.(?:m3u8|mpd)$/i.test(new URL(link).pathname);
const stale = () => new LinkError("页面、权限或资源已变化，请重新查找。");

function displayBytes(bytes) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  return Number((bytes / 1024 ** i).toFixed(2)) + " " + units[i];
}

function resourceRows(values, nested = false) {
  const unique = new Map();
  for (const entry of values) {
    const file = inspectLink(typeof entry === "string" ? entry : entry?.url);
    if (!file || unique.has(file.url)) continue;
    const href = file.url;
    if (/^(?:magnet|ed2k):/.test(href)) {
      const magnet = href.startsWith("magnet:");
      const protocol = magnet ? "BT 磁力" : "eD2k";
      const secondary = magnet && file.name && file.bytes ? inspectLink(entry.pairedEd2k) : null;
      const pairedEd2k = secondary?.url.startsWith("ed2k:") &&
        file.name === secondary.name && file.bytes === secondary.bytes ? secondary.url : null;
      const name = file.name || "BTIH · " + new URL(href).searchParams.getAll("xt")
        .find(value => value.startsWith("urn:btih:")).slice(9);
      const tags = file.bytes ? [displayBytes(file.bytes), file.bytes.toLocaleString("zh-CN") + " 字节"] : [];
      if (entry.thunder) tags.push("迅雷");
      const host = pairedEd2k ? "BT / eD2k 已配对" : protocol;
      const title = [name, host, ...tags].join(" · ");
      unique.set(href, {
        href, pairedEd2k, protocol, kind: "file", name, host, tags, title, playing: false,
        keywords: [title, protocol, "文件"].join(" ").toLowerCase()
      });
      continue;
    }
    const url = new URL(href);
    const kind = Object.hasOwn(kinds, entry.kind) && entry.kind !== "all" ? entry.kind : "file";
    let path = url.pathname;
    try { path = decodeURIComponent(path); } catch { /* Keep malformed escapes as literal text. */ }
    path = path.replace(/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/g, "");
    const name = file.filename || path.split("/").filter(Boolean).at(-1) || url.hostname;
    const tags = entry.thunder ? ["迅雷"] : [];
    if (manifest(href)) tags.push((/\.mpd$/i.test(path) ? "DASH" : "HLS") + " · 桌面选画质");
    if ([entry.width, entry.height].every(n => Number.isInteger(n) && n > 0 && n < 65536)) {
      tags.push(entry.width + " × " + entry.height);
    } else if (kind === "video") {
      const quality = entry.quality || url.searchParams.get("quality") || "";
      if (/^(?:144|240|360|480|540|576|720|1080|1440|2160|4320)p?$/i.test(quality)) {
        tags.push(quality.replace(/p$/i, "") + "p");
      }
    }
    if (!manifest(href) && Number.isSafeInteger(entry.bytes) && entry.bytes > 0) tags.push(displayBytes(entry.bytes));
    if (typeof entry.language === "string" && /^[a-z0-9-]{2,22}$/i.test(entry.language)) tags.push(entry.language);
    const title = url.host + path;
    const row = {
      href, kind, name, title, host: url.host, tags, playing: entry.playing === true,
      keywords: [name, title, kinds[kind], ...tags].join(" ").toLowerCase()
    };
    if (!nested && kind === "video" && Array.isArray(entry.alternates)) {
      row.variants = [{ ...row }, ...resourceRows(entry.alternates, true)
        .filter(alt => alt.kind === "video" && alt.href !== href && /^https?:/.test(alt.href))];
      row.active = row.variants.find(alt => selected.has(alt.href)) || row.variants[0];
    }
    if (!nested && kind === "file" && Array.isArray(entry.volumes)) {
      const parts = entry.volumes.map(candidate);
      if (parts.length && parts.length < 100 && parts.every(part => /^https?:/.test(part))) {
        row.volumes = [href, ...parts];
        row.missing = /^\d{1,5}$/.test(entry.missing) ? entry.missing : "";
        row.active = row.volumes.filter(url => selected.has(url)).length === 1 ?
          row.volumes.find(url => selected.has(url)) : null;
      }
    }
    unique.set(href, row);
  }
  return [...unique.values()];
}

function linksFor(row) {
  if (row.volumes) return row.active ? [row.active] : row.volumes;
  return [row.useEd2k ? row.pairedEd2k : row.active?.href || row.href];
}
function allLinks(row) {
  if (row.volumes) return row.volumes;
  if (row.variants) return row.variants.map(v => v.href);
  return row.pairedEd2k ? [row.href, row.pairedEd2k] : [row.href];
}
function chosen() {
  return result?.pages ? [...selected] : rows.flatMap(linksFor).filter(href => selected.has(href));
}
const checked = row => linksFor(row).every(url => selected.has(url));
function changeSelection(items, mode) {
  if (busy || updating) return;
  const next = new Set(selected);
  for (const row of items) {
    for (const url of allLinks(row)) next.delete(url);
    if (mode === "playing") next.add(row.href);
    else if (mode === "add" || (mode === "toggle" && !checked(row))) {
      for (const url of linksFor(row)) next.add(url);
    }
  }
  try {
    if (next.size) prepare([...next].join("\n"));
  } catch (error) {
    reflectSelection();
    errorText(error);
    return false;
  }
  selected.clear();
  for (const url of next) selected.add(url);
  if (mode === "playing") {
    for (const row of items) if (row.variants) row.active = row.variants[0];
    drawRows(true);
  } else reflectSelection();
  return true;
}

function needsScan() {
  return webPage && pageLink && candidate(field.value.trim()) === pageLink;
}

function controls() {
  const picking = !!result;
  scan.disabled = !pageLink || busy;
  clear.disabled = field.disabled = picker.inert = busy;
  picker.setAttribute("aria-busy", String(updating));
  scans.inert = updating;
  byId("pick-actions").inert = updating;
  const scanPage = !picking && needsScan();
  send.disabled = busy || updating || (picking && !selected.size) || (!desktop && !scanPage);
  clear.hidden = picking;
  review.hidden = !picking;
  review.disabled = busy || updating || !selected.size;
  send.textContent = picking ? "发送已选（" + selected.size + "）" : scanPage ? "识别此页下载链接" : "发送到桌面端";
}

function reflectSelection() {
  let visibleChosen = 0;
  for (const row of shown) {
    const count = allLinks(row).filter(url => selected.has(url)).length;
    row.checkbox.checked = checked(row);
    row.checkbox.indeterminate = !!count && !row.checkbox.checked;
    row.item.className = [row.protocol ? "peer" : "", count ? "selected" : ""].join(" ").trim();
    visibleChosen += count;
  }
  const hidden = selected.size - visibleChosen;
  field.value = selected.size ? chosen().join("\n") : original;
  byId("select-visible").textContent = shown.length && shown.every(checked) ? "取消本页" : "全选本页";
  byId("select-visible").disabled = byId("invert").disabled = !shown.length;
  byId("playing").hidden = !shown.some(row => row.playing);
  byId("clear-selection").hidden = !selected.size;
  byId("visible-count").textContent = (result?.found ?? shown.length) + " 项";
  const summary = "已选 " + selected.size + " 项" + (hidden ? "，其中 " + hidden + " 项在本页外" : "");
  message(selected.size ? summary + (chosen().some(manifest) ? "。请在桌面端选画质。" : "。仅发送勾选的资源。") :
    rows.some(row => row.pairedEd2k) ? "已按文件名和大小配对。可逐项选择 BT 磁力或 eD2k。" :
      "勾选下载链接，发送后在桌面端确认。");
  controls();
}

function sourceMenu(row) {
  const select = document.createElement("select");
  select.className = "resource-source";
  select.setAttribute("aria-label", row.name + (row.volumes ? " 分卷" : " 视频来源"));
  const variants = row.variants || [null, ...row.volumes];
  for (const [index, option] of variants.entries()) {
    const node = document.createElement("option");
    node.value = String(index);
    if (row.volumes) {
      node.textContent = option ? decodeURIComponent(new URL(option).pathname.split("/").at(-1)) :
        "全部 " + row.volumes.length + " 卷";
    } else {
      const quality = option.tags.find(text => /×|\d+p/.test(text));
      const format = option.tags.find(text => /^(?:DASH|HLS)/.test(text))?.split(" · ")[0];
      node.textContent = [quality, format, option.name, option.host].filter(Boolean).join(" · ");
    }
    select.append(node);
  }
  select.value = String(variants.indexOf(row.active));
  select.addEventListener("change", () => {
    if (busy || updating || !shown.includes(row)) return;
    const prior = row.active;
    const wasChecked = allLinks(row).some(url => selected.has(url));
    row.active = variants[Number(select.value)];
    if (wasChecked && !changeSelection([row], "add")) {
      row.active = prior;
      select.value = String(variants.indexOf(prior));
      return;
    }
    drawRows(true);
    row.menu?.focus({ preventScroll: true });
  });
  return select;
}

function textPart(parent, name, value) {
  const span = document.createElement("span");
  span.className = name;
  span.textContent = value;
  parent.append(span);
}

function drawRows(preserveScroll = false) {
  const top = preserveScroll ? scans.scrollTop : 0;
  const terms = search.value.trim().toLowerCase().split(/\s+/);
  shown = result.pages ? rows : rows.filter(row => (filter === "all" || row.kind === filter) &&
    terms.every(term => row.keywords.includes(term)));
  for (const key of Object.keys(kinds)) {
    const button = byId("kind-" + key);
    button.setAttribute("aria-pressed", String(filter === key));
    button.disabled = key !== "all" && !(result.kinds?.includes(key) ?? rows.some(row => row.kind === key));
  }
  scans.replaceChildren();
  scans.scrollTop = 0;
  for (const [index, row] of shown.entries()) {
    const item = document.createElement("li");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.id = "resource-" + index;
    checkbox.addEventListener("click", () => {
      if (shown.includes(row)) changeSelection([row], "toggle");
    });
    const label = document.createElement("label");
    label.htmlFor = checkbox.id;
    const active = row.variants ? row.active : row;
    label.title = active.title;
    if (!row.protocol) textPart(label, "type " + row.kind, kinds[row.kind]);
    const description = document.createElement("span");
    description.className = "description";
    const heading = document.createElement("span");
    heading.className = "heading";
    const title = row.volumes && row.active ? decodeURIComponent(new URL(row.active).pathname.split("/").at(-1)) : active.name;
    textPart(heading, "filename", title);
    if (row.playing) textPart(heading, "live", active.playing ? "播放中" : "同组播放中");
    description.append(heading);
    const metadata = document.createElement("span");
    metadata.className = "metadata";
    textPart(metadata, "host", active.host);
    if (row.missing) textPart(metadata, "tag missing", "可能缺 " + row.missing + " 卷");
    if (!row.volumes) for (const value of active.tags) textPart(metadata, /画质/.test(value) ? "tag quality" : "tag", value);
    description.append(metadata);
    label.append(description);
    item.append(checkbox);
    item.append(label);
    if (row.variants || row.volumes) {
      row.menu = sourceMenu(row);
      item.append(row.menu);
    }
    if (row.pairedEd2k) {
      const protocol = document.createElement("select");
      protocol.className = "protocol";
      protocol.setAttribute("aria-label", row.name + " 下载方式");
      for (const [value, text] of [["bt", "BT 磁力"], ["ed2k", "eD2k"]]) {
        const option = document.createElement("option");
        option.value = value;
        option.textContent = text;
        protocol.append(option);
      }
      protocol.value = row.useEd2k ? "ed2k" : "bt";
      protocol.addEventListener("change", () => {
        if (busy || updating || !shown.includes(row)) return;
        const wasChecked = checked(row);
        const prior = row.useEd2k;
        row.useEd2k = protocol.value === "ed2k";
        if (wasChecked && !changeSelection([row], "add")) {
          row.useEd2k = prior;
          protocol.value = prior ? "ed2k" : "bt";
        }
      });
      item.append(protocol);
    }
    row.item = item;
    row.checkbox = checkbox;
    scans.append(item);
  }
  byId("no-results").hidden = shown.length > 0;
  scans.scrollTop = top;
  byId("resource-limit").hidden = !result.limited;
  byId("resource-limit").textContent = result.limited ? "已达扫描上限（" + result.limitNote + "），可能还有其他资源。" : "";
  byId("resource-pager").hidden = !(result.pages > 1);
  byId("resource-page").textContent = (result.page + 1) + " / " + result.pages;
  byId("resource-prev").disabled = !result.page;
  byId("resource-next").disabled = result.page + 1 >= result.pages;
  reflectSelection();
}

function leavePicker(value = original) {
  ++sequence;
  busy = updating = false;
  source = result = null;
  field.value = value;
  rows = shown = [];
  selected.clear();
  picker.hidden = true;
  byId("editor").hidden = false;
  scans.replaceChildren();
  controls();
}

function showChoices(packet, keepFilters = false) {
  if (!result) original = field.value;
  const previous = new Map(rows.map(row => [row.href, row]));
  const before = selected.size;
  source = packet.source;
  result = packet;
  if (packet.kept) {
    const urls = [...selected];
    selected.clear();
    for (const index of packet.kept) if (urls[index]) selected.add(urls[index]);
  }
  rows = resourceRows(packet.rows);
  for (const row of rows) {
    const prior = previous.get(row.href);
    if (row.variants && prior?.active && !allLinks(row).some(link => selected.has(link))) {
      row.active = row.variants.find(source => source.href === prior.active.href) || row.active;
    }
    if (row.volumes?.includes(prior?.active) && !row.volumes.some(link => selected.has(link))) row.active = prior.active;
    if (row.pairedEd2k && (selected.has(row.pairedEd2k) ||
        (prior?.useEd2k && row.pairedEd2k === prior.pairedEd2k && !selected.has(row.href)))) row.useEd2k = true;
  }
  if (!packet.pages) {
    const available = new Set(rows.flatMap(allLinks));
    for (const link of selected) if (!available.has(link)) selected.delete(link);
  }
  if (!rows.length && !packet.total) {
    leavePicker();
    message(packet.limited ? "已达扫描上限（" + packet.limitNote + "），未找到资源。可粘贴直链。" :
      "未找到可用资源，未发送页面地址。可粘贴下载链接。");
    return;
  }
  byId("editor").hidden = true;
  picker.hidden = false;
  byId("resource-title").textContent = "页面资源 · " + (packet.total ?? rows.length);
  if (!keepFilters) resetFilters();
  else if (packet.kind) filter = packet.kind;
  drawRows();
  if (before > selected.size) message("已移除 " + (before - selected.size) + " 个失效选择，仍选中 " + selected.size + " 项。");
}

function resetFilters() {
  search.value = "";
  size.value = filter = "all";
}
function filterRows(page = 0, typing = false) {
  if (result?.pages) return findResources(true, page, typing);
  if (result) drawRows();
}
for (const key of Object.keys(kinds)) {
  byId("kind-" + key).addEventListener("click", () => { filter = key; return filterRows(); });
}
search.addEventListener("input", () => filterRows(0, true));
size.addEventListener("change", () => filterRows());
byId("resource-prev").addEventListener("click", () => filterRows(result.page - 1));
byId("resource-next").addEventListener("click", () => filterRows(result.page + 1));
byId("resource-reset").addEventListener("click", () => { resetFilters(); return filterRows(); });
byId("clear-selection").addEventListener("click", () => { selected.clear(); reflectSelection(); });
byId("select-visible").addEventListener("click", () => {
  changeSelection(shown, shown.every(checked) ? "remove" : "add");
});
byId("invert").addEventListener("click", () => changeSelection(shown, "toggle"));
byId("playing").addEventListener("click", () => {
  changeSelection(shown.filter(row => row.playing), "playing");
});
byId("back").addEventListener("click", () => {
  leavePicker();
  message("已保留原来的链接，未发送资源。");
  scan.focus();
});
review.addEventListener("click", () => {
  try {
    const base = touched && !(webPage && candidate(original.trim()) === pageLink) ? original.trim() : "";
    const { links } = prepare([base, ...chosen()].filter(Boolean).join("\n"));
    const previous = reviewed ? reviewed.links.filter(link => links.includes(link)) : [];
    if (previous.length && source.documentId !== reviewed.source.documentId) throw stale();
    reviewed = { source, links: [...new Set([...previous, ...chosen()])] };
    leavePicker(links.join("\n"));
    touched = true;
    controls();
    message("共 " + links.length + " 个链接，请核对后发送。");
    field.focus();
  } catch (error) { errorText(error); }
});

field.addEventListener("input", () => { touched = true; controls(); });
clear.addEventListener("click", () => {
  touched = true;
  reviewed = false;
  field.value = "";
  controls();
  message("仅发送链接，下载前在桌面端确认。");
  field.focus();
});

async function checkPage() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (pageChanged || tab?.id !== tabId || tab.incognito || pageUrl !== tab.url || !pageLink) {
    if (result) leavePicker();
    if (!touched || needsScan()) field.value = "";
    pageLink = null;
    throw new LinkError("页面已变化，请重新打开扩展。");
  }
}

send.addEventListener("click", async () => {
  if (send.disabled) return;
  if (!result && needsScan()) return findResources();
  busy = true;
  controls();
  message("正在连接桌面端…");
  try {
    const { links } = prepare(result ? chosen().join("\n") : field.value);
    const checkedLinks = result ? links : reviewed ? links.filter(link => reviewed.links.includes(link)) : [];
    if (checkedLinks.length || (!touched && pageLink)) await checkPage();
    if (checkedLinks.length) {
      const snapshot = await queryPage({ selected: checkedLinks, verify: true }, result ? source : reviewed.source);
      await checkPage();
      const valid = snapshot.kept ?? [];
      if (valid.length !== checkedLinks.length || valid.some((n, i) => n !== i)) throw stale();
      // Optional access can be revoked between receiving the worker reply
      // and the final tab lookup. Never substitute a manual activeTab scan.
      if ((snapshot.source.observed && !await hasOverlay(chrome)) || pageChanged) throw stale();
    }
    const count = await sendTrackedLinks(links.join("\n"));
    if (result) leavePicker();
    message("已发送 " + count + " 个链接，请在桌面端" +
      (links.some(manifest) ? "检查清单并选择画质。" : "确认。"), "success");
  } catch (error) { errorText(error); }
  finally { busy = false; controls(); }
});

function shortcut(event) {
  if (event.ctrlKey && event.key === "Enter" && !event.isComposing) {
    event.preventDefault();
    send.click();
  }
}
field.addEventListener("keydown", shortcut);
picker.addEventListener("keydown", shortcut);

async function findResources(keepFilters = false, page = 0, typing = false) {
  if (tabId == null || !pageLink || busy) return;
  const request = ++sequence;
  busy = !keepFilters;
  updating = true;
  controls();
  if (!keepFilters) message("正在查找公开的下载资源…");
  const view = { selected: [...selected], page };
  if (keepFilters) Object.assign(view, { query: search.value, size: size.value, kind: filter, resetMissing: true });
  try {
    if (typing) {
      await new Promise(resolve => setTimeout(resolve, 150));
      if (request !== sequence) return;
    }
    await checkPage();
    if (request !== sequence) return;
    const packet = await queryPage(view, source);
    if (request !== sequence) return;
    await checkPage();
    if (request === sequence) showChoices(packet, keepFilters);
  } catch (error) {
    if (request !== sequence && pageLink) return;
    if (result) leavePicker();
    message(error instanceof LinkError ? error.message : "此页面不允许读取资源，可手动粘贴直链。", "error");
  } finally {
    if (request === sequence) {
      updating = busy = false;
      controls();
      if (result && !keepFilters) search.focus();
    }
  }
}

scan.addEventListener("click", () => findResources());
byId("rescan").addEventListener("click", () => findResources());

async function queryPage(view, expected, automatic = false) {
  const documentId = expected?.documentId;
  const observed = !!(chrome.runtime.sendMessage && webPage && pageLink && await hasOverlay(chrome));
  if (expected?.observed && !observed) throw stale();
  if (!observed && automatic) return;
  if (observed && expected?.observed !== false) {
    const packet = await chrome.runtime.sendMessage({ op: "pf-popup-rows", tabId, documentId, view });
    if (!packet?.ok || !packet.documentId || (documentId && documentId !== packet.documentId)) throw stale();
    return { ...packet, source: { documentId: packet.documentId, observed: true } };
  }
  const { rules, invalid } = await preferences(chrome);
  const host = new URL(pageLink).hostname.replace(/\.$/, "");
  if (invalid || rules.excluded.some(name => host === name || host.endsWith("." + name))) {
    throw new LinkError("当前页面已被规则排除，请检查接管设置。");
  }
  const target = documentId ? { tabId, documentIds: [documentId] } : { tabId };
  let frame;
  try {
    [frame] = await chrome.scripting.executeScript({
      target, func: visibleMedia, args: [{ ...view, pageUrl, excluded: rules.excluded }]
    });
  } catch (error) { throw documentId ? stale() : error; }
  if (!frame?.documentId || frame.frameId !== 0 || (documentId && frame.documentId !== documentId) || !frame.result) {
    throw stale();
  }
  const packet = Array.isArray(frame.result) ? { rows: frame.result } : frame.result;
  if (!packet.pages && Array.isArray(packet.rows)) {
    const available = new Set(resourceRows(packet.rows).flatMap(allLinks));
    packet.kept = view.selected.flatMap((url, i) => available.has(url) ? [i] : []);
  }
  return { ...packet, source: { documentId: frame.documentId, observed: false } };
}

async function init() {
  try {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    if (tab?.incognito || !Number.isInteger(tab?.id) || tab.id < 0) return;
    tabId = tab.id;
    pageUrl = tab.url;
    const page = /^https?:\/\//i.test(pageUrl) ? inspectLink(pageUrl) : null;
    pageLink = page?.url;
    webPage = !!page && !page.kind;
    if (pageLink && !touched) field.value = pageLink;
    if (webPage && !touched) message("识别后勾选资源，或直接粘贴下载链接。");
    controls();
    const observed = await queryPage({}, null, true);
    if (observed?.ok) {
      if (observed.rows.length && !touched && !busy && !result && byId("preferences").hidden) {
        await checkPage();
        if (!touched && !busy && !result) showChoices(observed);
      }
      return;
    }
    await Promise.allSettled([
      chrome.action.setBadgeText({ tabId, text: "" }),
      chrome.action.setTitle({ tabId, title: "Paperwing" })
    ]);
  } catch { message("请手动粘贴需要下载的链接。"); }
}

init();

const connection = byId("connection");
const help = byId("help");
const setupLinks = byId("setup-links");
const desktopAvailability = "Windows x64 版可用，macOS 和 Linux 版尚未全面公开。";
const desktopRequired = "发送和接管下载需要对应系统的 Paperwing 桌面端。" + desktopAvailability + "当前设备仍可查看页面资源。";
const desktopSetup = desktopAvailability + "请在对应桌面端的「设置 → 浏览器扩展」中为当前用户注册或更新 Edge 或 Chrome 连接，再点「重新检测」。";
if (chrome.i18n?.getUILanguage?.().startsWith("en")) {
  for (const link of document.querySelectorAll(".support-links a")) {
    const dest = new URL(link.href);
    dest.searchParams.set("lang", "en");
    link.href = dest.href;
    link.textContent = dest.hash === "#start" ? "Desktop setup" : dest.hash ? "Extension guide" : "Privacy";
  }
}
const recheck = byId("recheck");
const settings = byId("settings");
const automatic = byId("automatic");
const overlay = byId("overlay");
const revoke = byId("revoke");
const feedback = byId("feedback");
const extensions = byId("extensions");
const excluded = byId("excluded");
const minimum = byId("minimum");
const save = byId("save");
let prefs;
let supported = false;
let dirty = false;
let changing = false;

function notice(text, kind = "") {
  feedback.textContent = text;
  feedback.className = kind;
}

async function readOverlay() {
  if (!overlay || !chrome.runtime.sendMessage) return;
  try {
    overlay.checked = await hasOverlay(chrome);
    overlay.disabled = false;
  } catch { overlay.disabled = true; }
}

overlay?.addEventListener("change", async () => {
  const enabled = overlay.checked;
  const status = byId("overlay-status");
  overlay.disabled = true;
  try {
    const ok = await toggleOverlay(chrome, enabled);
    status.className = ok ? "success" : "error";
    status.textContent = ok ? (enabled ? "资源悬浮栏已开启，有资源时自动显示。" : "已关闭悬浮栏并撤销网站权限。") :
      "未能更改权限，请检查扩展的网站访问设置。";
  } catch {
    status.className = "error";
    status.textContent = "请检查网站访问权限并重新打开扩展。";
  } finally { await readOverlay(); }
});

const capturePanel = byId("capture-history");
const captureToggle = byId("capture-toggle");
const moreCaptures = byId("capture-more");
const captureList = byId("capture-list");
const captureLabels = {
  pending: "等待确认", accepted: "已接管", retained: "已入队，请核对两端",
  skipped: "已跳过", withdrawn: "未接管", failed: "接管未确认", "send-failed": "发送失败"
};
const progressLabels = {
  queued: "排队中", running: "下载中", paused: "已暂停", completed: "已完成",
  failed: "下载失败", cancelled: "下载已取消"
};
let canShowProgress = false;
let progressBusy = false;
let progressTimer;
let historyRevision = 0;

function captureRow(entry, progress) {
  const row = document.createElement("div");
  row.className = "capture-row capture-" + entry.state;
  const info = document.createElement("div");
  info.className = "capture-info";
  const heading = document.createElement("div");
  heading.className = "capture-heading";
  const sent = entry.state === "sent";
  let title = sent ? "已发送 " + entry.count + " 项" : captureLabels[entry.state];
  let detail = sent ? "已发送草稿，请在桌面端确认。" :
    entry.state === "send-failed" ? "请检查链接和桌面端连接。" :
    entry.state === "pending" ? "确认前原下载仍由浏览器处理。" : entry.reason;
  if (progress) {
    const { state, done, total } = progress;
    title += " · " + progressLabels[state];
    if (state === "failed") row.className += " capture-failed";
    const bytes = value => value === 0 ? "0 B" : displayBytes(value);
    const amount = total === null ? "已下载 " + bytes(done) : bytes(done) + " / " + bytes(total);
    detail = detail ? detail + " " + amount : amount;
    if (total !== null) {
      const percent = Number(BigInt(done) * 100n / BigInt(total));
      const ring = document.createElement("span");
      ring.className = "capture-ring";
      ring.setAttribute("role", "progressbar");
      ring.setAttribute("aria-label", "桌面端下载进度");
      ring.setAttribute("aria-valuenow", String(percent));
      ring.setAttribute("aria-valuetext", percent + "% · " + amount);
      ring.style.setProperty("--capture-pct", percent + "%");
      textPart(ring, "capture-percent", percent + "%");
      row.append(ring);
    }
  }
  textPart(heading, "capture-label", title);
  textPart(heading, "capture-time", new Date(entry.at).toTimeString().slice(0, 8));
  info.append(heading);
  if (detail) textPart(info, "capture-detail", detail);
  row.append(info);
  return row;
}

function renderHistory(entries, snapshots = new Map()) {
  const latest = byId("capture-latest");
  capturePanel.hidden = !entries.length;
  latest.replaceChildren();
  captureList.replaceChildren();
  if (!entries.length) moreCaptures.hidden = true;
  captureToggle.setAttribute("aria-expanded", String(!moreCaptures.hidden));
  captureToggle.textContent = moreCaptures.hidden ? "记录 " + entries.length : "收起";
  captureList.hidden = entries.length < 2;
  for (const [index, entry] of entries.entries()) {
    const row = captureRow(entry, snapshots.get(entry.receipt));
    if (!index) latest.append(row);
    else {
      const item = document.createElement("li");
      item.append(row);
      captureList.append(item);
    }
  }
}

captureToggle.addEventListener("click", () => {
  moreCaptures.hidden = !moreCaptures.hidden;
  captureToggle.setAttribute("aria-expanded", String(!moreCaptures.hidden));
  captureToggle.textContent = moreCaptures.hidden ? "记录 " + (captureList.children.length + 1) : "收起";
});

async function refreshHistory(showLocal = true) {
  const revision = ++historyRevision;
  clearTimeout(progressTimer);
  if (document.hidden || !chrome.storage.session) return;
  const entries = await readHistory(chrome);
  if (revision !== historyRevision) return;
  if (showLocal) renderHistory(entries);
  const admitted = entries.filter(row => row.state === "accepted" || row.state === "retained");
  if (!canShowProgress || !admitted.length || progressBusy) return;
  progressBusy = true;
  const snapshots = await downloadProgress(chrome, admitted);
  progressBusy = false;
  if (revision !== historyRevision) return refreshHistory();
  renderHistory(entries, snapshots);
  const active = admitted.some(entry => !["completed", "failed", "cancelled"].includes(snapshots.get(entry.receipt)?.state));
  if (active) progressTimer = setTimeout(() => refreshHistory(false), snapshots.size ? 3000 : 10000);
}

if (chrome.storage.session) {
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "session" && changes.captureHistory) void refreshHistory();
  });
  document.addEventListener("visibilitychange", () => void refreshHistory());
}

function displayRules(rules) {
  extensions.value = rules.extensions.join(", ");
  excluded.value = rules.excluded.join(", ");
  minimum.value = String(rules.minimumMiB);
}

function renderControls() {
  const active = prefs?.automatic === true;
  const state = active && connection.className === "error" ? "接管等待连接" :
    active ? "自动接管已开启" : "自动接管已关闭";
  const manifest = chrome.runtime.getManifest();
  byId("version").textContent = "扩展 v" + (manifest.version_name || displayVersion(manifest.version)) +
    " · " + state;
  automatic.checked = active;
  automatic.disabled = changing || !prefs || (!active && (!supported || dirty || prefs.invalid === true));
  revoke.hidden = !prefs?.granted || active;
  revoke.disabled = changing;
  save.disabled = changing || !prefs || !dirty;
  for (const input of [extensions, excluded, minimum, byId("reset")]) input.disabled = changing || !prefs;
}

async function readPreferences(loadFields = false) {
  try {
    prefs = await preferences(chrome);
    if (loadFields) displayRules(prefs.rules);
    if (prefs.invalid) {
      dirty = true;
      notice("已暂停接管。请核对并保存有效规则。", "error");
    }
  } catch {
    prefs = null;
    notice("无法读取本机设置，请重新打开扩展。", "error");
  }
  renderControls();
}

async function checkConnection() {
  recheck.disabled = true;
  connection.textContent = "正在检测连接…";
  connection.className = "";
  help.hidden = true;
  setupLinks.hidden = true;
  supported = false;
  canShowProgress = false;
  renderControls();
  try {
    desktop = await desktopAvailable(chrome.runtime);
    controls();
    if (!desktop) {
      connection.textContent = "当前设备不支持连接桌面端";
      connection.className = "error";
      help.textContent = chrome.i18n?.getMessage?.("requiresDesktop") || desktopRequired;
      help.hidden = false;
      setupLinks.hidden = false;
      return;
    }
    const { version, features } = await ping(chrome, prefs?.automatic);
    supported = features.includes("capture");
    canShowProgress = features.includes("progress");
    connection.textContent = "已连接 · 桌面端 v" + displayVersion(version);
    connection.className = "success";
    if (!supported) {
      help.textContent = "当前桌面端只支持手动发送，请更新后再开启接管。";
      help.hidden = false;
    }
  } catch (error) {
    connection.textContent = "桌面端未连接";
    connection.className = "error";
    const advice = error instanceof DesktopVersionError ?
      chrome.i18n?.getMessage?.("upgradeHelp") || error.message :
      chrome.i18n?.getMessage?.("setupHelp") || desktopSetup;
    help.textContent = (prefs?.automatic ? "当前下载仍由浏览器处理。" : "") + advice;
    if (prefs?.automatic && feedback.className === "success") notice("");
    help.hidden = false;
    setupLinks.hidden = false;
  } finally {
    recheck.disabled = false;
    renderControls();
    void refreshHistory();
  }
}

async function refresh() {
  recheck.disabled = true;
  await readPreferences();
  await checkConnection();
}

async function toggle(enabled) {
  if (changing) return;
  changing = true;
  try {
    // Request optional access in the originating user gesture.
    const result = setAutomatic(chrome, enabled);
    renderControls();
    await result;
    notice(enabled ? "已开启，符合规则的下载会先在桌面端确认。" : "已关闭接管并撤销下载权限。", "success");
  } catch (error) {
    notice(error instanceof LinkError ? error.message : "无法更改权限，请检查浏览器设置。", "error");
  } finally {
    changing = false;
    await refresh();
  }
}

function edited() {
  dirty = true;
  notice(prefs?.automatic ? "保存后生效。更改规则会撤回等待确认的草稿。" : "请先保存规则，再开启接管。");
  renderControls();
}

settings.addEventListener("click", () => {
  const show = byId("preferences").hidden;
  byId("manual").hidden = show;
  byId("preferences").hidden = !show;
  settings.setAttribute("aria-expanded", String(show));
  settings.textContent = show ? (rows.length ? "返回资源" : "返回发送") : "接管设置";
});
recheck.addEventListener("click", refresh);
automatic.addEventListener("change", () => toggle(automatic.checked));
revoke.addEventListener("click", () => toggle(false));
for (const input of [extensions, excluded, minimum]) input.addEventListener("input", edited);
byId("reset").addEventListener("click", () => {
  displayRules(DEFAULT_RULES);
  edited();
});
byId("rules").addEventListener("submit", async event => {
  event.preventDefault();
  if (save.disabled) return;
  try {
    const rules = parseRules(extensions.value, excluded.value, minimum.value);
    changing = true;
    renderControls();
    await chrome.storage.local.set(prefs.invalid ? { rules, automatic: false } : { rules });
    dirty = false;
    await readPreferences(true);
    if (prefs) notice("已保存，规则仅保存在此浏览器。", "success");
  } catch (error) {
    notice(error instanceof LinkError ? error.message : "保存失败，请重试。", "error");
  } finally {
    changing = false;
    renderControls();
  }
});
chrome.permissions.onRemoved.addListener(change => {
  if (!changing && change.permissions?.includes("downloads")) return refresh();
});

controls();
renderControls();
readOverlay();
void refreshHistory();
readPreferences(true).then(checkConnection);
