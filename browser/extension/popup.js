import { candidate, inspectLink, LinkError, prepare, sendLinks, visibleMedia } from "./common.js";
import { DEFAULT_RULES, parseRules, ping, preferences, setAutomatic } from "./capture.js";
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
let webPage = false;
let reviewed = false;
let touched = false;

function message(text, kind = "") {
  status.className = kind;
  status.textContent = text;
}

function errorText(error) {
  message(error instanceof LinkError ? error.message : "操作失败，请重试。", "error");
}

const picker = byId("picker");
const search = byId("resource-search");
const review = byId("review");
const kinds = { all: "全部", video: "视频", audio: "音频", subtitle: "字幕", file: "文件" };
const selected = new Set();
let rows = [];
let shown = [];
let filter = "all";
let original = "";
let busy = false;

function displayBytes(bytes) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  return Number((bytes / 1024 ** i).toFixed(2)) + " " + units[i];
}

function resourceRows(values) {
  const unique = new Map();
  for (const entry of values) {
    if (unique.size >= 100) break;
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
    const name = path.split("/").filter(Boolean).at(-1) || url.hostname;
    const tags = entry.thunder ? ["迅雷"] : [];
    if (/\.m3u8$/i.test(path)) tags.push("HLS");
    if ([entry.width, entry.height].every(n => Number.isInteger(n) && n > 0 && n < 65536)) {
      tags.push(entry.width + " × " + entry.height);
    } else if (kind === "video") {
      const quality = url.searchParams.get("quality") || "";
      if (/^(?:144|240|360|480|540|576|720|1080|1440|2160|4320)p?$/i.test(quality)) {
        tags.push(quality.replace(/p$/i, "") + "p");
      }
    }
    if (Number.isSafeInteger(entry.bytes) && entry.bytes > 0) tags.push(displayBytes(entry.bytes));
    if (typeof entry.language === "string" && /^[a-z0-9-]{2,22}$/i.test(entry.language)) tags.push(entry.language);
    const title = url.host + path;
    unique.set(href, {
      href, kind, name, title, host: url.host, tags, playing: entry.playing === true,
      keywords: [title, kinds[kind], ...tags].join(" ").toLowerCase()
    });
  }
  return [...unique.values()];
}

function chosen() {
  return rows.filter(row => selected.has(row.href)).map(row => row.useEd2k ? row.pairedEd2k : row.href);
}

function needsScan() {
  return webPage && pageLink && candidate(field.value.trim()) === pageLink;
}

function controls() {
  const picking = rows.length > 0;
  scan.disabled = !pageLink || busy;
  clear.disabled = field.disabled = picker.inert = busy;
  send.disabled = busy || (picking && !selected.size);
  clear.hidden = picking;
  review.hidden = !picking;
  review.disabled = busy || !selected.size;
  send.textContent = picking ? "发送已选（" + selected.size + "）" : needsScan() ? "识别此页下载链接" : "发送到桌面端";
}

function reflectSelection() {
  let visibleChosen = 0;
  for (const row of shown) {
    const checked = selected.has(row.href);
    row.checkbox.checked = checked;
    row.item.className = [row.protocol ? "peer" : "", checked ? "selected" : ""].join(" ").trim();
    if (checked) visibleChosen++;
  }
  const hidden = selected.size - visibleChosen;
  field.value = selected.size ? chosen().join("\n") : original;
  byId("select-visible").textContent = shown.length && visibleChosen === shown.length ? "取消勾选" : "全选可见";
  byId("select-visible").disabled = byId("invert").disabled = !shown.length;
  byId("playing").hidden = !shown.some(row => row.playing);
  byId("visible-count").textContent = shown.length + " 项可见";
  const summary = "已选 " + selected.size + " 项" + (hidden ? "，含筛选外的 " + hidden + " 项" : "");
  message(selected.size ? summary + "。仅发送勾选的资源。" :
    rows.some(row => row.pairedEd2k) ? "已按文件名和大小配对。可逐项选择 BT 磁力或 eD2k。" :
      "勾选下载链接，发送后在桌面端确认。");
  controls();
}

function textPart(parent, name, value) {
  const span = document.createElement("span");
  span.className = name;
  span.textContent = value;
  parent.append(span);
}

function drawRows() {
  const terms = search.value.trim().toLowerCase().split(/\s+/);
  shown = rows.filter(row => (filter === "all" || row.kind === filter) &&
    terms.every(term => row.keywords.includes(term)));
  for (const key of Object.keys(kinds)) {
    const button = byId("kind-" + key);
    button.setAttribute("aria-pressed", String(filter === key));
    button.disabled = key !== "all" && !rows.some(row => row.kind === key);
  }
  scans.replaceChildren();
  scans.scrollTop = 0;
  for (const [index, row] of shown.entries()) {
    const item = document.createElement("li");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.id = "resource-" + index;
    checkbox.addEventListener("click", () => {
      if (selected.has(row.href)) selected.delete(row.href);
      else selected.add(row.href);
      reflectSelection();
    });
    const label = document.createElement("label");
    label.htmlFor = checkbox.id;
    label.title = row.title;
    if (!row.protocol) textPart(label, "type " + row.kind, kinds[row.kind]);
    const description = document.createElement("span");
    description.className = "description";
    const heading = document.createElement("span");
    heading.className = "heading";
    textPart(heading, "filename", row.name);
    if (row.playing) textPart(heading, "live", "播放中");
    description.append(heading);
    const metadata = document.createElement("span");
    metadata.className = "metadata";
    textPart(metadata, "host", row.host);
    for (const value of row.tags) textPart(metadata, "tag", value);
    description.append(metadata);
    label.append(description);
    item.append(checkbox);
    item.append(label);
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
        row.useEd2k = protocol.value === "ed2k";
        reflectSelection();
      });
      item.append(protocol);
    }
    row.item = item;
    row.checkbox = checkbox;
    scans.append(item);
  }
  byId("no-results").hidden = shown.length > 0;
  reflectSelection();
}

function leavePicker(value = original) {
  field.value = value;
  rows = shown = [];
  selected.clear();
  picker.hidden = true;
  byId("editor").hidden = false;
  scans.replaceChildren();
  controls();
}

function showChoices(values) {
  if (!rows.length) original = field.value;
  const previous = new Map(rows.map(row => [row.href, row]));
  rows = resourceRows(values);
  for (const row of rows) {
    const prior = previous.get(row.href);
    if (!prior?.useEd2k) continue;
    if (row.pairedEd2k && row.pairedEd2k === prior.pairedEd2k) row.useEd2k = true;
    else selected.delete(row.href);
  }
  if (!rows.length) {
    leavePicker();
    message("未找到可用资源，未发送页面地址。可粘贴下载链接。");
    return;
  }
  for (const href of selected) if (!rows.some(row => row.href === href)) selected.delete(href);
  byId("editor").hidden = true;
  picker.hidden = false;
  byId("resource-title").textContent = "页面资源 · " + rows.length;
  search.value = "";
  filter = "all";
  drawRows();
}

for (const key of Object.keys(kinds)) {
  byId("kind-" + key).addEventListener("click", () => { filter = key; drawRows(); });
}
search.addEventListener("input", drawRows);
byId("select-visible").addEventListener("click", () => {
  const all = shown.every(row => selected.has(row.href));
  for (const row of shown) all ? selected.delete(row.href) : selected.add(row.href);
  reflectSelection();
});
byId("invert").addEventListener("click", () => {
  for (const row of shown) selected.has(row.href) ? selected.delete(row.href) : selected.add(row.href);
  reflectSelection();
});
byId("playing").addEventListener("click", () => {
  for (const row of shown) if (row.playing) selected.add(row.href);
  reflectSelection();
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
    leavePicker(links.join("\n"));
    touched = reviewed = true;
    controls();
    message("共 " + links.length + " 个链接，请核对后发送。");
    field.focus();
  } catch (error) { errorText(error); }
});

field.addEventListener("input", () => { touched = true; reviewed = false; controls(); });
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
  if (tab?.id !== tabId || tab.incognito || pageUrl !== tab.url || !pageLink) {
    if (rows.length) leavePicker();
    if (!touched || needsScan()) field.value = "";
    pageLink = null;
    throw new LinkError("页面已变化，请重新打开扩展。");
  }
}

send.addEventListener("click", async () => {
  if (send.disabled) return;
  if (!rows.length && needsScan()) return findResources();
  busy = true;
  controls();
  message("正在连接桌面端…");
  try {
    if (rows.length || reviewed || (!touched && pageLink)) await checkPage();
    const count = await sendLinks(rows.length ? chosen().join("\n") : field.value);
    if (rows.length) leavePicker();
    message("已发送 " + count + " 个链接，请在桌面端确认。", "success");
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

async function findResources() {
  if (tabId == null || scan.disabled || busy) return;
  busy = true;
  controls();
  message("正在查找文件、磁力和 eD2k 链接…");
  try {
    await checkPage();
    const observed = await pageResources();
    const [frame] = observed?.ok ? [{result: observed.rows}] :
      await chrome.scripting.executeScript({ target: { tabId }, func: visibleMedia, args: [true] });
    await checkPage();
    showChoices(frame?.result || []);
  } catch (error) {
    if (rows.length) leavePicker();
    message(error instanceof LinkError ? error.message : "此页面不允许读取资源，可手动粘贴直链。", "error");
  } finally {
    busy = false;
    controls();
    if (rows.length) search.focus();
  }
}

scan.addEventListener("click", findResources);
byId("rescan").addEventListener("click", findResources);

async function pageResources() {
  if (!chrome.runtime.sendMessage || !webPage || !pageLink) return;
  try {
    if (await hasOverlay(chrome)) {
      return await chrome.runtime.sendMessage({ op: "pf-popup-rows", tabId });
    }
  } catch { /* Optional access must not break the manual scanner. */ }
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
    const observed = await pageResources();
    if (observed?.ok) {
      if (observed.rows.length && !touched && !busy && !rows.length && byId("preferences").hidden) {
        await checkPage();
        if (!touched && !busy && !rows.length) showChoices(observed.rows);
      }
      return;
    }
    await Promise.allSettled([
      chrome.action.setBadgeText({ tabId, text: "" }),
      chrome.action.setTitle({ tabId, title: "Peregrine Falcon" })
    ]);
  } catch { message("请手动粘贴需要下载的链接。"); }
}

init();

const connection = byId("connection");
const help = byId("help");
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

async function showLastSkip() {
  if (!chrome.storage.session) return;
  try {
    const {lastCaptureSkip} = await chrome.storage.session.get("lastCaptureSkip");
    const line = byId("last-skip");
    const recent = !!lastCaptureSkip && Date.now() - lastCaptureSkip.at < 300000 &&
      typeof lastCaptureSkip.reason === "string" && lastCaptureSkip.reason.length < 100;
    line.hidden = !recent;
    line.textContent = recent ? "上次未接管 · " + lastCaptureSkip.reason : "";
  } catch { /* No download history is required to operate. */ }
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
  supported = false;
  renderControls();
  try {
    const { version, features } = await ping(chrome, prefs?.automatic);
    supported = features.includes("capture");
    connection.textContent = "已连接 · 桌面端 v" + displayVersion(version);
    connection.className = "success";
    if (!supported) {
      help.textContent = "当前桌面端只支持手动发送，请更新后再开启接管。";
      help.hidden = false;
    }
  } catch (error) {
    connection.textContent = "桌面端未连接";
    connection.className = "error";
    const reason = error instanceof LinkError ? error.message : "请检查桌面端的浏览器接入设置。";
    help.textContent = (prefs?.automatic ? "当前下载仍由浏览器处理。" : "") + reason;
    if (prefs?.automatic && feedback.className === "success") notice("");
    help.hidden = false;
  } finally {
    recheck.disabled = false;
    renderControls();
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

renderControls();
readOverlay();
showLastSkip();
readPreferences(true).then(checkConnection);
