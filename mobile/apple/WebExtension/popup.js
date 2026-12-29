import { deepLink, findFiles, LinkError, MAX_LINKS, parsePaste, saveDraft, selectedUrls } from "./links.js";

export function startPopup(doc, api, device, protocol) {
  const byId = id => doc.getElementById(id);
  const declared = api?.runtime?.getManifest?.()?.permissions;
  const native = declared?.includes("nativeMessaging") ?? (protocol === "safari-web-extension:");
  const files = new Map();
  const pasted = new Set();
  const selected = new Set();
  const rows = new Map();
  const search = byId("filter");
  const paste = byId("input");
  const all = byId("all");
  const open = byId("open");
  const save = byId("save");
  const notice = byId("notice");
  let chosenOnly = false;
  let saving = false;
  let scanning = false;
  let saved = false;
  let activity = 0;

  open.hidden = native;
  save.hidden = !native;

  function tell(message = "", error = false) {
    activity++;
    notice.textContent = message;
    notice.dataset.error = String(error);
    byId("plain").value = "";
    byId("fallback").hidden = true;
  }

  function showText(text) {
    byId("fallback").hidden = false;
    const output = byId("plain");
    output.value = text;
    output.focus();
    output.select();
  }

  function update() {
    const visible = [...rows.keys()];
    const checked = visible.filter(url => selected.has(url)).length;
    all.checked = checked > 0 && checked === visible.length;
    all.indeterminate = checked > 0 && checked < visible.length;
    all.disabled = !visible.length;
    byId("allLabel").textContent = "全选结果 (" + visible.length + ")";
    byId("count").textContent = "已选 " + selected.size + " / " + MAX_LINKS;
    byId("chosen").setAttribute("aria-pressed", String(chosenOnly));
    byId("clear").disabled = !selected.size;
    byId("copy").disabled = byId("share").disabled = !selected.size || saving;
    byId("picker").inert = saving;
    byId("refresh").disabled = scanning || saving;

    const hidden = selected.size - checked;
    const warning = hidden ? "含筛选外 " + hidden + " 条。" : "";
    byId("privacy").textContent = warning + (native
      ? "仅保存所选公开链接。请打开本机 Paperwing 确认下载。"
      : "仅发送公开链接。其他应用也可能拦截打开请求，请核对接收应用。");
    save.disabled = !selected.size || saving || scanning || saved;
    save.textContent = saving ? "正在保存…" : saved ? "已保存草稿" : "保存到 Paperwing";
    open.removeAttribute("href");
    if (!native && selected.size) {
      try {
        open.setAttribute("href", deepLink([...selected]));
      } catch (error) {
        tell(error.message, true);
      }
    }
    open.setAttribute("aria-disabled", String(!open.hasAttribute("href")));
    for (const [url, row] of rows) {
      row.querySelector("input").checked = selected.has(url);
      row.classList.toggle("selected", selected.has(url));
    }
  }

  function choose(urls, enable) {
    if (enable) {
      const next = new Set([...selected, ...urls]);
      selectedUrls([...next]); // Check count and size before mutating anything.
      for (const url of urls) selected.add(url);
    } else {
      for (const url of urls) selected.delete(url);
    }
    saved = false;
    tell();
  }

  function toggle(urls, enable) {
    try {
      choose(urls, enable);
    } catch (error) {
      tell(error.message, true);
    }
    if (chosenOnly && !enable) {
      if (!selected.size) chosenOnly = false;
      render();
    } else update();
  }

  function createRow(file, index) {
    const row = byId("row").content.firstElementChild.cloneNode(true);
    const type = file.name.match(/\.([a-z0-9]{1,4})$/i)?.[1].toUpperCase();
    row.querySelector(".type").textContent = type || "文件";
    row.querySelector(".name").textContent = file.name;
    row.querySelector(".host").textContent = file.host;
    const check = row.querySelector("input");
    check.addEventListener("change", () => toggle([file.url], check.checked));
    const detail = row.querySelector(".detail");
    const address = row.querySelector(".address");
    address.textContent = file.url;
    address.id = "url-" + index;
    detail.setAttribute("aria-label", "完整地址 · " + file.name);
    detail.setAttribute("aria-controls", address.id);
    detail.addEventListener("click", () => {
      address.hidden = !address.hidden;
      detail.setAttribute("aria-expanded", String(!address.hidden));
    });
    return row;
  }

  function render() {
    const term = search.value.trim().toLowerCase();
    rows.clear();
    for (const file of files.values()) {
      if (chosenOnly && !selected.has(file.url)) continue;
      if (term && ![file.name, file.host].some(value => value.toLowerCase().includes(term))) continue;
      rows.set(file.url, createRow(file, rows.size));
    }
    byId("files").replaceChildren(...rows.values());
    byId("results").hidden = !files.size;
    byId("empty").hidden = scanning || files.size > 0 || !byId("entry").hidden;
    byId("noMatch").hidden = rows.size > 0;
    update();
  }

  async function refresh() {
    if (scanning || saving) return;
    scanning = true;
    const scan = byId("scan");
    scan.textContent = "正在查找本页文件…";
    byId("empty").hidden = true;
    update();
    try {
      const result = await findFiles(api);
      for (const url of files.keys()) if (!pasted.has(url)) files.delete(url);
      for (const file of result.files) files.set(file.url, file);
      const removed = [...selected].filter(url => !files.has(url));
      if (removed.length) choose(removed, false);
      if (!selected.size) chosenOnly = false;
      scan.textContent = result.files.length
        ? "本页找到 " + result.files.length + " 个文件" + (result.truncated ? "，仅显示部分结果。" : " · 仅限公开 HTTPS")
        : result.truncated ? "本页链接过多，已检查的部分没有可用文件。" : "本页没有找到可用的公开文件链接。";
    } catch {
      scan.textContent = files.size ? "无法刷新，仍显示之前的结果。" : "无法读取此页，请允许访问当前 HTTPS 网页或手动粘贴。";
    } finally {
      scanning = false;
      render();
    }
  }

  function edit(expanded) {
    byId("entry").hidden = !expanded;
    byId("empty").hidden = expanded || scanning || files.size > 0;
    byId("paste").setAttribute("aria-expanded", String(expanded));
    byId("inputError").hidden = true;
    paste.removeAttribute("aria-invalid");
    if (expanded) paste.focus();
    else byId("paste").focus();
  }

  byId("paste").addEventListener("click", () => edit(byId("entry").hidden));
  byId("emptyPaste").addEventListener("click", () => edit(true));
  byId("cancel").addEventListener("click", () => {
    paste.value = "";
    edit(false);
  });
  byId("add").addEventListener("click", () => {
    try {
      const entries = parsePaste(paste.value);
      const urls = entries.map(file => file.url);
      if (new Set([...pasted, ...urls]).size > 100) {
        throw new LinkError("手动添加的文件已达上限。请先处理，再重新打开扩展。");
      }
      choose(urls, true);
      for (const file of entries) {
        pasted.add(file.url);
        files.set(file.url, file);
      }
      paste.value = search.value = "";
      chosenOnly = true;
      edit(false);
      render();
    } catch (error) {
      byId("inputError").textContent = error.message;
      byId("inputError").hidden = false;
      paste.setAttribute("aria-invalid", "true");
      paste.focus();
    }
  });

  search.addEventListener("input", render);
  byId("chosen").addEventListener("click", () => {
    chosenOnly = !chosenOnly;
    search.value = "";
    render();
  });
  all.addEventListener("change", () => toggle([...rows.keys()], all.checked));
  byId("clear").addEventListener("click", () => {
    chosenOnly = false;
    toggle([...selected], false);
    render();
  });
  byId("refresh").addEventListener("click", refresh);

  save.addEventListener("click", async event => {
    if (!event.isTrusted || !native || save.disabled || saving) return;
    saving = true;
    tell();
    update();
    try {
      const count = await saveDraft(api.runtime, [...selected]);
      saved = true;
      tell("已保存 " + count + " 条链接。请打开本机 Paperwing 确认下载。");
    } catch (error) {
      tell(error instanceof LinkError ? error.message : "无法保存草稿，请复制链接后手动添加。", true);
    } finally {
      saving = false;
      update();
    }
  });

  // A real link preserves the user gesture on mobile. The browser may ignore
  // the custom scheme or dispatch it to another app. There is no receipt.
  open.addEventListener("click", event => {
    if (!event.isTrusted || native || !open.hasAttribute("href")) {
      event.preventDefault();
      return;
    }
    tell("请在 Paperwing 中确认。若未打开，请复制链接并手动粘贴。");
  });

  async function exportText(event, share) {
    if (!event.isTrusted || !selected.size || saving) return;
    const text = selectedUrls([...selected]).join("\n");
    tell();
    // OS prompts may resolve after a new selection or another action.
    const request = activity;
    try {
      if (share) {
        await device.share({ text });
        if (activity === request) tell("请到所选应用中检查链接。");
      } else {
        await device.clipboard.writeText(text);
        if (activity === request) tell("已复制所选链接。请打开 Paperwing 粘贴并确认。");
      }
    } catch (error) {
      if (activity !== request) return;
      if (share && error?.name === "AbortError") return;
      tell(share ? "系统分享不可用，请手动复制。" : "无法写入剪贴板，请手动复制。", true);
      showText(text);
    }
  }

  byId("copy").addEventListener("click", event => exportText(event, false));
  byId("share").addEventListener("click", event => exportText(event, true));
  return refresh();
}

if (typeof document !== "undefined") {
  startPopup(document, globalThis.browser ?? globalThis.chrome, navigator, location.protocol);
}
