// Injected into the top frame's isolated world. Only the background worker
// discovers resources and authorizes delivery. The page never supplies messages.
(() => {
  "use strict";
  if (window.top !== window || !/^https?:$/.test(location.protocol)) return;
  const key = Symbol.for("peregrine-falcon.overlay");
  const runtime = chrome.runtime;
  function alive() {
    try { return !!runtime.id; } catch { return false; }
  }
  if (!alive() || globalThis[key]?.alive?.()) return;
  globalThis[key]?.stop?.();

  // Reloading an extension can leave a DOM node behind in a different world.
  // A public marker alone is never sufficient authority to remove a site node.
  const marker = "data-pf-resource-layer";
  for (const old of [...document.documentElement.children]) {
    if (old.tagName !== "DIV" || old.getAttribute(marker) !== "1") continue;
    try {
      const root = chrome.dom?.openOrClosedShadowRoot(old);
      if (root?.children[0]?.id === "pf-resource-widget") old.remove();
    } catch { /* An orphan also becomes invisible when its lease runs out. */ }
  }

  const kinds = { all: "全部", video: "视频", audio: "音频", subtitle: "字幕", file: "文件" };
  const glyphs = {
    download: "M12 3v12m-5-5 5 5 5-5M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3",
    close: "m6 6 12 12M6 18 18 6",
    collapse: "M5 12h14",
    refresh: "M20 6v5h-5m5 0a8 8 0 1 0-2.1 6.5",
    video: "M5 4h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Zm5 5 5 3-5 3Z",
    audio: "M9 17V6l11-2v11M9 17a3 2.5 0 1 1-6 0 3 2.5 0 0 1 6 0Zm11-2a3 2.5 0 1 1-6 0 3 2.5 0 0 1 6 0Z",
    subtitle: "M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM6 11h3m4 0h5M6 15h6m4 0h2",
    file: "M6 3h8l5 5v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Zm7 0v6h6M9 13h6m-6 4h4"
  };
  function icon(name) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(ns, "path");
    if (name === "falcon") {
      // Swept wing, notched flight feathers, hood and hooked beak.
      path.setAttribute("fill", "currentColor");
      path.setAttribute("fill-rule", "evenodd");
      path.setAttribute("d", "M1 3Q9 3 16 9C20 8 22 10 23 14L20 13Q17 13 16 18L13 16L5 21L9 14L4 13L10 11L4 8L9 8ZM16 10.5L18 12L19 10.5Z");
    } else {
      path.setAttribute("d", glyphs[name]);
      path.setAttribute("stroke", "currentColor");
      path.setAttribute("stroke-width", "1.85");
      path.setAttribute("stroke-linejoin", "round");
      path.setAttribute("stroke-linecap", "round");
      path.setAttribute("fill", "none");
    }
    svg.append(path);
    return svg;
  }

  const styles = `
    :host { all:initial!important; display:block!important; position:fixed!important; inset:0 auto auto 0!important;
      width:0!important; height:0!important; overflow:visible!important; pointer-events:none!important;
      z-index:2147483647!important; direction:ltr!important; isolation:isolate!important; }
    :host::before,:host::after,[hidden] { display:none!important }
    * { box-sizing:border-box }
    .widget {
      --ink:#163052; --blue:#0a58c6; --muted:#536984; --line:#cfdeee; --rim:#fff;
      --glass:linear-gradient(140deg,#e5f2fff7,#ffffffed 48%,#f2f8ffed);
      --card:#ffffffa3; --hover:#e6f1ff; --tint:#dfedff; --tab:#fff;
      --picked:#e5f1ff; --border:#91bffa; --live:#087255; --error:#ac2340;
      --shadow:0 12px 48px #1233672b,0 3px 10px #0a2f6512,0 0 0 1px #4879ab29;
      color-scheme:light; color:var(--ink); text-align:left;
      font:13px/1.45 "Segoe UI","Microsoft YaHei UI","PingFang SC",sans-serif;
      -webkit-font-smoothing:antialiased; font-variant-numeric:tabular-nums; user-select:none;
    }
    button,select,input { font:inherit; color:inherit; margin:0; cursor:pointer; }
    button,select { border:1px solid transparent; background:none; border-radius:8px; padding:0 6px; }
    button { display:inline-flex; align-items:center; justify-content:center; gap:5px; min-height:28px; white-space:nowrap; }
    button:enabled:hover { background:var(--hover); color:var(--blue) }
    button:disabled,select:disabled,input:disabled { opacity:.48; cursor:default }
    :focus-visible { outline:2px solid var(--blue); outline-offset:1px }
    svg { display:block; width:17px; height:17px; flex:none; pointer-events:none }
    .trigger,.panel,.toast {
      position:absolute; pointer-events:auto; background:var(--glass);
      border:1px solid var(--rim); backdrop-filter:blur(20px) saturate(145%); box-shadow:var(--shadow);
    }
    .trigger { height:38px; padding:0 13px 0 6px; border-radius:24px; gap:7px; touch-action:none;
      color:var(--blue); font-weight:650; box-shadow:0 4px 18px #173e852b,0 0 0 1px #2a74d541; }
    .trigger:enabled:hover { background:var(--glass); box-shadow:0 5px 22px #1268de45,0 0 0 1px var(--border) }
    .trigger svg,.mark,.send { background:linear-gradient(145deg,#2588ff,#0755cb 87%); color:white }
    .trigger svg { width:25px; height:25px; padding:4px; border-radius:50% }
    .toast { pointer-events:none; padding:7px 12px; color:var(--live); font-size:12px; border-radius:12px;
      white-space:nowrap; max-width:calc(100vw - 16px); overflow:hidden; text-overflow:ellipsis }
    .panel { display:flex; flex-direction:column; width:min(392px,100vw - 16px);
      max-height:min(550px,100vh - 16px); padding:12px; border-radius:19px; overflow:auto; overscroll-behavior:contain }
    .head,.handle,.tools,.foot,.heading,.meta,.actions,.choice,.feedback { display:flex; align-items:center; gap:6px }
    .head,.tools,.foot,.filters,.feedback,.handle { flex:none }
    .head { gap:2px; margin-bottom:10px }
    .handle { flex:1; gap:9px; cursor:grab; touch-action:none }
    .handle:active,.trigger:active { cursor:grabbing }
    .mark { display:grid; place-items:center; width:31px; height:31px; border-radius:10px;
      box-shadow:0 3px 7px #085ace26,inset 0 1px 1px #ffffff80; }
    .mark svg { width:25px; height:25px }
    .title { font-size:15px; font-weight:650 }
    .count { color:var(--blue); font-weight:650; padding:1px 6px; background:var(--tint); font-size:12px; border-radius:6px }
    .head button,.download { width:30px; height:30px; color:var(--muted); flex:none }
    .dismiss:enabled:hover { color:var(--error) }
    .filters { display:grid; grid-template-columns:repeat(5,1fr); gap:2px; background:var(--tint); border-radius:11px; padding:3px }
    .filters button { padding:0; color:var(--muted); font-size:12px; min-width:0 }
    .filters button[aria-pressed=true] { background:var(--tab); box-shadow:0 1px 5px #274d7c1c; color:var(--blue); font-weight:650 }
    .tools { margin:5px -3px; gap:0; color:var(--blue); font-size:12px }
    .tools .visible { margin-left:auto; color:var(--muted); padding-right:6px }
    .list { margin:0 -4px; padding:2px 4px; min-height:62px; overflow:auto; overscroll-behavior:contain;
      list-style:none; scrollbar-width:thin; scrollbar-color:var(--border) transparent; }
    .list::-webkit-scrollbar { width:5px }
    .list::-webkit-scrollbar-thumb { background:var(--border); border-radius:3px }
    .item { display:flex; align-items:center; gap:6px; padding:0 7px 0 10px;
      background:var(--card); border:1px solid var(--line); border-radius:12px; }
    .item+.item { margin-top:5px }
    .item:hover { border-color:var(--border) }
    .item.chosen { background:var(--picked); border-color:var(--border) }
    .choice { flex:1; padding:8px 0; gap:9px; min-width:0; cursor:pointer }
    .check { width:15px; height:15px; flex:none; accent-color:#1168d9 }
    .kind { display:grid; place-items:center; width:30px; height:32px; flex:none; border-radius:9px;
      background:var(--tint); color:var(--blue) }
    .kind svg { width:18px; height:18px }
    .kind.audio { background:#8c56fa1c; color:#7950bb }
    .kind.subtitle { background:#15aa791c; color:var(--live) }
    .kind.file { background:#e3a02321; color:#916011 }
    .description { min-width:0; flex:1 }
    .name,.host,.details { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; unicode-bidi:isolate }
    .name { font-weight:600; color:var(--ink) }
    .name.multiline { display:-webkit-box; -webkit-line-clamp:2; -webkit-box-orient:vertical;
      overflow-wrap:anywhere; white-space:normal; line-height:1.35 }
    .live { color:var(--live); font-size:11px; font-weight:600; white-space:nowrap }
    .live::before { content:""; display:inline-block; width:6px; height:6px; border-radius:50%; background:currentColor;
      margin:0 4px 1px 0; box-shadow:0 0 0 3px #08a07913 }
    .meta { gap:5px; font-size:11.5px; line-height:17px; margin-top:3px; color:var(--muted) }
    .details { flex:0 0 auto; max-width:100% }
    .host { flex:1 }
    .host::before { content:"·"; padding-right:5px }
    .protocol { flex:none; padding:1px 3px; border-color:var(--border); background:var(--tab);
      color:var(--blue); font-size:11.5px; height:24px; border-radius:6px }
    .download { color:var(--blue); background:var(--tint); border-radius:9px }
    .download:enabled:hover,.send:enabled:hover { background:#0855c5; color:#fff }
    .foot { margin-top:9px; padding-top:10px; border-top:1px solid var(--line); justify-content:space-between }
    .summary,.feedback { font-size:12px; color:var(--muted) }
    .send { height:35px; padding:0 14px; border-radius:10px; font-weight:600; flex:none }
    .feedback { color:var(--live); justify-content:space-between }
    .feedback.error { color:var(--error) }
    .feedback:not([hidden]) { margin-top:7px }
    .restore { flex:none; color:var(--blue); border-color:var(--border); background:var(--tab) }
    .ignore { color:var(--muted); padding:0 4px }
    @media (prefers-color-scheme:dark) {
      .widget { color-scheme:dark; --ink:#f2f7ff; --blue:#9ac9ff; --muted:#b0c4de; --line:#39516e; --rim:#435f7d;
        --glass:linear-gradient(130deg,#1d3958f7,#132337f7 60%,#122131f5); --tab:#24507c; --card:#1e344ced;
        --tint:#284665; --hover:#2c4f74; --picked:#1c4169; --border:#5289c4; --live:#77e1be; --error:#ffa0b1 }
      .kind.audio { color:#c8a6ff } .kind.file { color:#f4cb80 }
    }
    @media (max-width:360px) {
      .panel { padding:9px } .kind,.visible { display:none } .choice { gap:7px }
      .send { padding:0 9px } .title { font-size:14px } .handle { gap:5px }
    }
    @media (max-width:290px) {
      .mark,.count,.send svg { display:none } .item { padding:0 4px }
      .filters button,.tools button { padding:0 2px; font-size:11px }
      .meta { flex-wrap:wrap } .host { display:none }
    }
    @media (max-height:360px) {
      .head { margin-bottom:5px } .mark { width:26px; height:26px }
      .panel { padding:7px 9px } .tools { margin:1px -3px } .foot { margin-top:4px; padding-top:4px }
    }
    @media (prefers-reduced-motion:no-preference) {
      @keyframes enter { from { opacity:0; transform:translateY(4px) scale(.987) } }
      .panel,.trigger,.toast { animation:enter .16s ease-out }
      button,.item { transition:background-color .12s,border-color .12s,box-shadow .12s }
    }
    @media (forced-colors:active) {
      .mark,.trigger svg,.kind,.send,.download { forced-color-adjust:auto; color:ButtonText; background:ButtonFace }
      .trigger,.panel,.item { border-color:CanvasText }
      .filters button[aria-pressed=true],.item.chosen { border-color:Highlight }
    }
    @media print { :host { display:none!important } }
  `;

  function element(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text) node.textContent = text;
    return node;
  }
  function button(cls, label, action, glyph) {
    const node = element("button", cls);
    node.type = "button";
    if (glyph) {
      node.append(icon(glyph));
      node.title = label;
      node.setAttribute("aria-label", label);
    } else node.textContent = label;
    node.addEventListener("click", event => {
      if (event.isTrusted === true && node.isConnected && !node.disabled) action(event);
    });
    return node;
  }

  const selected = new Set();
  let rows = [], shown = [], filter = "all", ui;
  let page = location.href, epoch = 0, dismissed = false, stopped = false;
  let intercept = false, busy = false, fallback = "", toastTimer, watchdog;
  let anchor, suppressClick = false;

  function place(target, x, y) {
    const clamp = (n, max) => Math.max(8, Math.min(Math.round(n), max - 8));
    target.style.left = clamp(x, window.innerWidth - target.offsetWidth) + "px";
    target.style.top = clamp(y, window.innerHeight - target.offsetHeight) + "px";
  }
  function layout() {
    if (!ui?.host.isConnected) return;
    const node = ui.panel.hidden ? ui.trigger : ui.panel;
    const x = window.innerWidth - (anchor?.right ?? 14) - node.offsetWidth;
    const y = anchor?.top ?? window.innerHeight * .36;
    place(node, x, y);
    if (!ui.toast.hidden) {
      place(ui.toast, x + node.offsetWidth - ui.toast.offsetWidth, y < 58 ? y + node.offsetHeight + 8 : y - 44);
    }
  }
  function draggable(handle, target) {
    let start;
    handle.addEventListener("pointerdown", event => {
      if (!event.isTrusted || !event.isPrimary || event.button !== 0) return;
      suppressClick = false;
      const { left, top } = target.getBoundingClientRect();
      start = { x: event.clientX - left, y: event.clientY - top, left, top, id: event.pointerId };
      handle.setPointerCapture(event.pointerId);
    });
    handle.addEventListener("pointermove", event => {
      if (!start || start.id !== event.pointerId) return;
      const x = event.clientX - start.x, y = event.clientY - start.y;
      if (!suppressClick && Math.hypot(x - start.left, y - start.top) < 5) return;
      suppressClick = true;
      place(target, x, y);
      anchor = { right: window.innerWidth - parseInt(target.style.left) - target.offsetWidth,
        top: parseInt(target.style.top) };
    });
    for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) {
      handle.addEventListener(name, event => { if (event.pointerId === start?.id) start = null; });
    }
  }

  function expand(open, focus = true) {
    ui.panel.hidden = !open;
    ui.trigger.hidden = open;
    ui.trigger.setAttribute("aria-expanded", String(open));
    ui.toast.hidden = true;
    if (open) draw();
    else layout();
    if (focus) (open ? ui.collapse : ui.trigger).focus({ preventScroll: true });
  }

  function build() {
    const host = element("div");
    own.add(host);
    host.setAttribute(marker, "1");
    const shadow = host.attachShadow({ mode: "closed" });
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(styles);
    shadow.adoptedStyleSheets = [sheet];
    const widget = element("div", "widget");
    widget.id = "pf-resource-widget";
    widget.lang = "zh-CN";
    const trigger = button("trigger", "查看页面资源，可拖动", event => {
      if (suppressClick && event.detail) return;
      expand(true);
    }, "download");
    const caption = element("span");
    trigger.append(caption);
    trigger.setAttribute("aria-controls", "resources");
    trigger.setAttribute("aria-expanded", "false");
    draggable(trigger, trigger);

    const panel = element("section", "panel");
    panel.id = "resources";
    panel.hidden = true;
    panel.setAttribute("aria-label", "Peregrine Falcon 页面资源");
    const head = element("div", "head");
    const handle = element("div", "handle");
    handle.title = "Peregrine Falcon · 拖动面板";
    const mark = element("span", "mark");
    mark.append(icon("falcon"));
    const count = element("span", "count");
    handle.append(mark, element("span", "title", "页面资源"), count);
    draggable(handle, panel);
    const refresh = button("refresh", "重新探测", () => request(true), "refresh");
    const collapse = button("collapse", "收起（Esc）", () => expand(false), "collapse");
    const dismiss = button("dismiss", "在本页隐藏", () => { dismissed = true; clearPage(); }, "close");
    head.append(handle, refresh, collapse, dismiss);

    const filters = element("div", "filters");
    filters.setAttribute("role", "group");
    filters.setAttribute("aria-label", "资源分类");
    const tabs = {};
    for (const [kind, label] of Object.entries(kinds)) {
      tabs[kind] = button("filter-" + kind, label, () => { filter = kind; draw(true); });
      filters.append(tabs[kind]);
    }
    const tools = element("div", "tools");
    const select = button("select", "全选", () => {
      const all = shown.every(row => selected.has(row.url));
      for (const row of shown) all ? selected.delete(row.url) : selected.add(row.url);
      reflect();
    });
    const invert = button("invert", "反选", () => {
      for (const row of shown) selected.has(row.url) ? selected.delete(row.url) : selected.add(row.url);
      reflect();
    });
    const playing = button("playing", "选中播放项", () => {
      for (const row of shown) if (row.playing) selected.add(row.url);
      reflect();
    });
    const visible = element("span", "visible");
    tools.append(select, invert, playing, visible);
    const list = element("ul", "list");
    list.setAttribute("aria-label", "探测到的资源");
    const foot = element("div", "foot");
    const summary = element("span", "summary");
    summary.setAttribute("aria-live", "polite");
    const send = button("send", "发送已选", event => {
      sendLinks(event, rows.filter(row => selected.has(row.url)).map(chosen));
    }, "download");
    send.append(element("span", "", "发送已选"));
    foot.append(summary, send);
    const feedback = element("div", "feedback");
    const result = element("span", "result");
    result.setAttribute("role", "status");
    function clearFallback() {
      fallback = "";
      feedback.hidden = true;
      reflect();
      layout();
      request(true);
    }
    const restore = button("restore", "交还浏览器", () => {
      if (!fallback || !current()) return;
      try { window.location.assign(fallback); }
      catch { result.textContent = "无法打开，请检查默认下载程序。"; return; }
      clearFallback();
    });
    const ignore = button("ignore", "忽略本次接管", clearFallback, "close");
    feedback.hidden = true;
    feedback.append(result, restore, ignore);
    panel.append(head, filters, tools, list, foot, feedback);
    const toast = element("div", "toast");
    toast.hidden = true;
    toast.setAttribute("role", "status");
    widget.append(trigger, panel, toast);
    shadow.append(widget);
    // If Chromium destroys the isolated world entirely, no JavaScript cleanup
    // can run. A single discrete visibility step can still retire its UI.
    const lease = widget.animate?.([{ visibility: "visible" }, { visibility: "hidden" }],
      { duration: 20000, easing: "steps(1, end)", fill: "forwards" });
    shadow.addEventListener("keydown", event => {
      if (event.key === "Escape" && !panel.hidden) {
        event.preventDefault();
        expand(false);
      }
      event.stopPropagation();
    });
    for (const type of ["keyup", "click", "pointerdown", "pointerup"]) {
      shadow.addEventListener(type, event => event.stopPropagation());
    }
    return { host, shadow, lease, trigger, caption, panel, count, refresh, collapse, dismiss, tabs, select, invert,
      playing, visible, list, summary, send, feedback, result, restore, ignore, toast };
  }
  function renew() {
    if (ui?.lease) ui.lease.currentTime = 0;
  }
  function checkContext() {
    if (!alive()) return stop();
    if (!ui || stopped) return;
    renew();
    watchdog = setTimeout(checkContext, 4000);
  }

  function bytesLabel(bytes) {
    const index = Math.min(5, Math.floor(Math.log2(bytes) / 10));
    return Number((bytes / 1024 ** index).toFixed(2)) + " " + ["B", "KiB", "MiB", "GiB", "TiB", "PiB"][index];
  }
  function ed2kFile(url) {
    const parts = /^ed2k:\/\/\|file\|([^|]+)\|([1-9]\d*)\|[a-f0-9]{32}\|\/$/i.exec(url);
    if (!parts || !Number.isSafeInteger(Number(parts[2]))) return;
    try { return { name: decodeURIComponent(parts[1]), bytes: Number(parts[2]) }; }
    catch { return; }
  }
  // The worker already validated the URLs. Derive display text without writing
  // a URL, query, tracker, file hash or data attribute into the light DOM.
  function describe(entry) {
    const link = entry?.url;
    if (typeof link !== "string" || link.length > 8192 || /[\s\\\x00-\x1f\x7f]/.test(link)) return;
    const details = [];
    let kind = "file", name, host, paired, bytes = entry.bytes;
    if (link.startsWith("magnet:?")) {
      const params = new URL(link).searchParams;
      const hash = params.getAll("xt").find(xt => /^urn:btih:(?:[0-9a-f]{40}|[A-Z2-7]{32})$/i.test(xt));
      if (!hash) return;
      name = params.get("dn") || "BTIH · " + hash.slice(9);
      bytes = Number(params.get("xl"));
      const other = ed2kFile(entry.pairedEd2k);
      if (other && params.get("dn") === other.name && bytes === other.bytes) paired = entry.pairedEd2k;
      host = paired ? "" : "BT 磁力";
    } else if (link.startsWith("ed2k://")) {
      const file = ed2kFile(link);
      if (!file) return;
      ({ name, bytes } = file);
      host = "eD2k";
    } else {
      if (!/^https?:\/\//.test(link)) return;
      const url = new URL(link);
      if (url.username || url.password) return;
      if (Object.hasOwn(kinds, entry.kind) && entry.kind !== "all") kind = entry.kind;
      host = url.host;
      const filename = ["filename", "file", "download"].map(key => url.searchParams.get(key))
        .find(value => value && /^[^/\\?#:]+\.[a-z0-9]{1,12}$/i.test(value));
      name = filename || decodeURIComponent(url.pathname.split("/").filter(Boolean).at(-1) || url.hostname);
      if (/\.m3u8$/i.test(url.pathname)) details.push("HLS");
      if ([entry.width, entry.height].every(n => Number.isInteger(n) && n > 0 && n < 65536)) {
        details.push(entry.width + " × " + entry.height);
      } else if (kind === "video") {
        const quality = url.searchParams.get("quality") || url.searchParams.get("resolution") ||
          url.searchParams.get("res") || "";
        if (/^(144|240|360|480|540|576|720|1080|1440|2160|4320)p?$/i.test(quality)) {
          details.push(quality.replace(/p$/i, "") + "p");
        }
      }
      if (typeof entry.language === "string" && /^[a-z0-9-]{2,22}$/i.test(entry.language)) details.push(entry.language);
    }
    if (Number.isSafeInteger(bytes) && bytes > 0) details.push(bytesLabel(bytes));
    name = name.replace(/[\x00-\x1f\x7f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/g, "") || kinds[kind];
    return { url: link, kind, name, host, paired, details: [kinds[kind], ...details].join(" · "),
      playing: entry.playing === true, thunder: entry.thunder === true };
  }

  const chosen = row => row.useEd2k ? row.paired : row.url;
  function buildItem(row) {
    const item = element("li", "item");
    const label = element("label", "choice");
    label.title = [row.name, row.details, row.host].filter(Boolean).join(" · ");
    const check = element("input", "check");
    check.type = "checkbox";
    check.addEventListener("change", () => {
      check.checked ? selected.add(row.url) : selected.delete(row.url);
      reflect();
    });
    const symbol = element("span", "kind " + row.kind);
    symbol.append(icon(row.kind));
    const text = element("span", "description");
    const heading = element("span", "heading");
    heading.append(element("span", row.kind === "file" ? "name multiline" : "name", row.name));
    if (row.playing) heading.append(element("span", "live", "播放中"));
    const meta = element("span", "meta");
    meta.append(element("span", "details", row.details));
    if (row.host) meta.append(element("span", "host", row.host));
    text.append(heading, meta);
    label.append(check, symbol, text);
    item.append(label);
    let protocol;
    if (row.paired) {
      protocol = element("select", "protocol");
      protocol.setAttribute("aria-label", row.name + " 下载方式");
      protocol.title = "按名称和大小配对，选择下载方式";
      for (const [value, title] of [["bt", "BT 磁力"], ["ed2k", "eD2k"]]) {
        const option = element("option", "", title);
        option.value = value;
        protocol.append(option);
      }
      protocol.value = row.useEd2k ? "ed2k" : "bt";
      protocol.addEventListener("change", () => { row.useEd2k = protocol.value === "ed2k"; });
      item.append(protocol);
    }
    const download = button("download", "下载 " + row.name, event => {
      if (shown.includes(row)) sendLinks(event, [chosen(row)]);
    }, "download");
    item.append(download);
    return { item, check, protocol, download };
  }

  function reflect() {
    const locked = busy || !!fallback;
    ui.dismiss.disabled = busy;
    ui.refresh.disabled = locked;
    ui.send.disabled = locked || !selected.size;
    let total = 0;
    for (const row of shown) {
      const { item, check, protocol, download } = row.view;
      check.disabled = busy;
      download.disabled = locked;
      if (protocol) protocol.disabled = busy;
      check.checked = selected.has(row.url);
      item.className = check.checked ? "item chosen" : "item";
      if (check.checked) total++;
    }
    const outside = selected.size - total;
    ui.summary.textContent = "已选 " + selected.size + " 项" + (outside ? "，含其他分类 " + outside + " 项" : "");
    ui.select.textContent = total && total === shown.length ? "取消全选" : "全选";
    ui.select.disabled = ui.invert.disabled = ui.playing.disabled = busy;
  }
  function draw(reset = false) {
    const active = ui.shadow.activeElement;
    const top = reset ? 0 : ui.list.scrollTop;
    if (!rows.some(row => row.kind === filter)) filter = "all";
    shown = rows.filter(row => filter === "all" || filter === row.kind);
    for (const [kind, tab] of Object.entries(ui.tabs)) {
      tab.setAttribute("aria-pressed", String(kind === filter));
      tab.disabled = kind !== "all" && !rows.some(row => row.kind === kind);
    }
    ui.visible.textContent = shown.length + " 项可见";
    ui.playing.hidden = !shown.some(row => row.playing);
    ui.list.replaceChildren(...shown.map(row => (row.view ??= buildItem(row)).item));
    ui.list.scrollTop = top;
    if (active?.isConnected && active !== ui.shadow.activeElement) active.focus({ preventScroll: true });
    reflect();
    layout();
  }

  function display(entries) {
    const prior = new Map(rows.map(row => [row.url, row]));
    const next = new Map();
    for (const entry of entries.slice(0, 100)) {
      let row;
      try { row = describe(entry); } catch { continue; }
      if (!row || next.has(row.url)) continue;
      const previous = prior.get(row.url);
      if (previous && Object.keys(row).every(field => row[field] === previous[field])) row = previous;
      else if (previous?.useEd2k) {
        // A rescan must not silently substitute a different selected source.
        if (row.paired && row.paired === previous.paired) row.useEd2k = true;
        else selected.delete(row.url);
      }
      next.set(row.url, row);
    }
    if (!next.size) {
      clearRows();
      return;
    }
    if (ui?.host.isConnected && rows.length === next.size &&
        [...next.values()].every((row, index) => row === rows[index])) return;
    for (const link of selected) if (!next.has(link)) selected.delete(link);
    rows = [...next.values()];
    if (!ui) {
      ui = build();
      checkContext();
    }
    if (!ui.host.isConnected) document.documentElement.append(ui.host);
    ui.caption.textContent = "资源 · " + rows.length;
    ui.trigger.setAttribute("aria-label", "查看 " + rows.length + " 项页面资源");
    ui.count.textContent = String(rows.length);
    if (ui.panel.hidden) { shown = []; layout(); }
    else draw();
  }

  function current() {
    return !stopped && !dismissed && !document.hidden && alive() && location.href === page && ui?.host.isConnected;
  }
  async function sendLinks(event, links, original = "") {
    if (event.isTrusted !== true || !current() || busy || fallback || !links.length) return;
    if (!original && (ui.panel.hidden || event.detail > 1)) return;
    if (original) event.preventDefault();
    const version = epoch;
    busy = true;
    ui.feedback.hidden = ui.toast.hidden = true;
    reflect();
    let reply;
    const message = { op: "pf-overlay-send", links };
    if (original) message.intercepted = true;
    try { reply = await runtime.sendMessage(message); }
    catch { /* Show only a local error, never the worker's response text. */ }
    if (epoch !== version || stopped) return;
    if (location.href !== page) return request(true);
    busy = false;
    const ok = reply?.ok === true && reply.count === links.length;
    if (ok) {
      for (const row of rows) if (links.includes(chosen(row))) selected.delete(row.url);
    } else fallback = original;
    const status = ok ? "已发送 " + links.length + " 项，请在桌面端确认。" : "发送失败，请检查桌面端连接。";
    ui.result.textContent = status;
    ui.feedback.className = ok ? "feedback" : "feedback error";
    ui.restore.hidden = ui.ignore.hidden = !fallback;
    ui.feedback.hidden = false;
    if (!ok) expand(true, !!fallback);
    else if (ui.panel.hidden) {
      ui.toast.textContent = status;
      ui.toast.hidden = false;
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => { if (ui) ui.toast.hidden = true; }, 3200);
    }
    reflect();
    layout();
    if (deferred && !fallback) request(true);
  }

  // Only compare with links validated in the latest scan. Never take over
  // ordinary web links, indirect buttons, private controls or unknown schemes.
  function matchAnchor(raw) {
    if (!raw || raw.length > 8192 || /[\s\\\x00-\x1f\x7f]/.test(raw)) return;
    let link = raw;
    const thunder = /^thunder:\/\//i.test(raw);
    if (thunder) {
      const encoded = decodeURIComponent(raw.slice(10)).replaceAll("-", "+").replaceAll("_", "/");
      if (!/^[A-Za-z0-9+/]+={0,2}$/.test(encoded)) return;
      const decoded = atob(encoded);
      if (!decoded.startsWith("AA") || !decoded.endsWith("ZZ")) return;
      const bytes = Uint8Array.from(decoded.slice(2, -2), ch => ch.charCodeAt(0));
      try { link = new TextDecoder("utf-8", { fatal: true }).decode(bytes); }
      catch { link = new TextDecoder("gbk", { fatal: true }).decode(bytes); }
      if (/[\s\\\x00-\x1f\x7f]/.test(link)) return;
    }
    if (/^magnet:\?/i.test(link)) link = new URL(link).href;
    else if (/^ed2k:\/\/\|file\|/i.test(link)) link = link.replace(/^ed2k:\/\/\|file\|/i, "ed2k://|file|");
    else if (thunder && /^https?:\/\/[^/]/i.test(link) && !/^https?:\/\/[^/?#]*@/i.test(link)) {
      link = new URL(link).href;
    } else return;
    if (rows.some(row => (!thunder || row.thunder) && (link === row.url || link === row.paired))) return link;
  }
  function onAnchor(event) {
    if (!intercept || busy || fallback || event.isTrusted !== true || !event.cancelable || event.defaultPrevented ||
        event.button !== 0 || !event.detail || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
        !current()) return;
    const target = event.target;
    if (!target?.isConnected || target.isContentEditable ||
        target.closest?.("button, input, select, textarea, [role=button], [contenteditable], [data-no-sniff]")) return;
    const anchor = target.closest?.("a[href]");
    if (!anchor || anchor.closest("form, [data-private], [data-sensitive], [inert], [aria-hidden=true]")) return;
    const raw = anchor.getAttribute("href")?.trim();
    let link;
    try { link = matchAnchor(raw); } catch { return; }
    if (link) sendLinks(event, [link], raw);
  }

  // DOM, media and performance events share a single trailing scan. Background
  // tabs, dismissed documents and in-flight sends never start more scans.
  const own = new WeakSet();
  let deferred = false, scanning = false, last = -Infinity, due = Infinity, timer, idle;
  let resources, mutations;
  function clearRows() {
    clearTimeout(toastTimer);
    clearTimeout(watchdog);
    ui?.lease?.cancel();
    if (ui) ui.host.remove();
    ui = undefined;
    rows = shown = [];
    selected.clear();
    filter = "all";
    intercept = false;
  }
  function clearPage() {
    epoch++;
    clearTimeout(timer);
    if (idle != null) window.cancelIdleCallback(idle);
    idle = undefined;
    due = Infinity;
    clearRows();
    fallback = "";
    busy = deferred = false;
  }
  function request(urgent = false) {
    if (stopped) return;
    if (!alive()) return stop();
    if (page !== location.href) {
      clearPage();
      page = location.href;
      last = -Infinity;
      dismissed = false;
      urgent = true;
    }
    if (dismissed || document.hidden || idle != null) return;
    if (busy || fallback || scanning) { deferred = true; return; }
    const at = Math.max(Date.now() + (urgent ? 150 : 650), last + (urgent ? 700 : 3500));
    if (at >= due) return;
    clearTimeout(timer);
    due = at;
    timer = setTimeout(() => {
      due = Infinity;
      if (window.requestIdleCallback) idle = window.requestIdleCallback(scan, { timeout: 1200 });
      else scan();
    }, Math.max(0, at - Date.now()));
  }
  async function scan() {
    idle = undefined;
    if (stopped || dismissed || document.hidden) return;
    if (page !== location.href || busy || fallback) return request();
    const version = epoch;
    deferred = false;
    scanning = true;
    last = Date.now();
    let reply;
    try { reply = await runtime.sendMessage({ op: "pf-overlay-scan" }); }
    catch { /* A failed lookup never exposes a partial list. */ }
    scanning = false;
    if (stopped) return;
    if (!alive()) return stop();
    if (version === epoch && page === location.href && !busy && !fallback) {
      intercept = reply?.ok === true && reply.intercept === true;
      display(reply?.ok === true && Array.isArray(reply.rows) ? reply.rows : []);
    } else deferred = true;
    if (deferred || page !== location.href) request();
  }

  const cleanup = [];
  function listen(target, type, fn, capture = false) {
    target.addEventListener(type, fn, capture);
    cleanup.push(() => target.removeEventListener(type, fn, capture));
  }
  function stop() {
    stopped = true;
    mutations?.disconnect();
    resources?.disconnect();
    for (const remove of cleanup) remove();
    clearPage();
    if (globalThis[key]?.stop === stop) delete globalThis[key];
    try { runtime.onMessage.removeListener(message); } catch { /* Extension was unloaded. */ }
  }
  function message(data) {
    if (data?.op === "pf-overlay-stop") stop();
    else if (data?.op === "pf-overlay-refresh") request(true);
  }
  globalThis[key] = { alive, stop };
  runtime.onMessage.addListener(message);
  const update = () => { renew(); request(true); };
  listen(window, "resize", layout);
  listen(document, "click", onAnchor);
  listen(document, "visibilitychange", update);
  for (const type of ["pageshow", "popstate", "hashchange"]) listen(window, type, update);
  if (window.navigation) listen(window.navigation, "currententrychange", update);
  for (const type of ["loadedmetadata", "play", "pause", "ended", "emptied"]) listen(document, type, update, true);

  mutations = new MutationObserver(records => {
    if (dismissed && page === location.href) return;
    for (const record of records) {
      if (record.type !== "childList") return request();
      for (const nodes of [record.addedNodes, record.removedNodes]) {
        for (const node of nodes) if (!own.has(node)) return request();
      }
    }
  });
  mutations.observe(document, {
    subtree: true, childList: true, characterData: true, attributes: true,
    attributeFilter: ["src", "href", "download", "srclang", "hidden", "inert", "aria-hidden",
      "data-clipboard-text", "data-copy", "data-copy-text", "data-url", "data-link", "data-href",
      "data-download", "data-download-url", "data-magnet", "data-ed2k", "data-thunder"]
  });
  if (typeof PerformanceObserver !== "undefined") {
    resources = new PerformanceObserver(list => {
      if (list.getEntries().some(entry => /^(?:fetch|xmlhttprequest|audio|video|track|link|other)$/.test(entry.initiatorType))) {
        request();
      }
    });
    resources.observe({ type: "resource" });
  }
  request(true);
})();
