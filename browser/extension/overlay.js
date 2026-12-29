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
    refresh: "M20 6v5h-5m5 0a8 8 0 1 0-2.1 6.5"
  };
  function icon(name) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", glyphs[name]);
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.85");
    path.setAttribute("stroke-linejoin", "round");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("fill", "none");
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
      --ink:#10294f; --blue:#0942b9; --muted:#334f72; --line:#4b7bc63d; --rim:white;
      --glass:linear-gradient(164deg,#ffffff38,#ffffff73 13%,transparent 13.8%),
        radial-gradient(ellipse at 47% 45%,#f5fcffda,transparent 76%),
        linear-gradient(130deg,#e6f4fff5,#a5d9fff0 42%,#c6e6fff2 66%,#b5c4ffed);
      --hover:#ffffff73; --tab:#f6fbffbf; --list:#f5fbff88; --picked:#b3dcff; --border:#7393c061;
      --live:#005d48; --error:#951835;
      --shadow:0 10px 20px -8px #1551b37a,0 2px 6px #1243aa40,inset 2px 2px 2px #fffd,
        inset -2px -2px 2px #eafcffbc,inset -4px -2px 6px #2d6ce653;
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
    .trigger { height:36px; padding:0 12px; border-radius:11px; gap:7px; touch-action:none;
      color:var(--blue); font-weight:650 }
    .trigger:enabled:hover { background:var(--glass); filter:brightness(1.05) saturate(1.1) }
    .trigger svg { width:18px; height:18px }
    .toast { pointer-events:none; padding:7px 12px; color:var(--live); font-size:12px; border-radius:12px;
      white-space:nowrap; max-width:calc(100vw - 16px); overflow:hidden; text-overflow:ellipsis }
    .panel { display:flex; flex-direction:column; width:min(392px,100vw - 16px);
      max-height:min(550px,100vh - 16px); padding:11px 13px 13px; border-radius:18px; overflow:auto; overscroll-behavior:contain }
    .head,.handle,.tools,.foot,.heading,.meta,.actions,.choice,.feedback { display:flex; align-items:center; gap:6px }
    .head,.tools,.foot,.filters,.feedback,.handle { flex:none }
    .head { gap:2px; margin-bottom:7px }
    .handle { flex:1; gap:9px; cursor:grab; touch-action:none }
    .handle:active,.trigger:active { cursor:grabbing }
    .title { font-size:15px; font-weight:650 }
    .count { color:var(--blue); font-weight:650; font-size:13px }
    .head button,.download { width:30px; height:30px; color:var(--muted); flex:none }
    .dismiss:enabled:hover { color:var(--error) }
    .filters { display:grid; grid-template-columns:repeat(5,1fr); border-bottom:1px solid var(--line) }
    .filters button { position:relative; padding:0; color:var(--muted); font-size:12px; min-width:0; border-radius:5px 5px 0 0 }
    .filters button[aria-pressed=true] { color:var(--blue); font-weight:650 }
    .filters button[aria-pressed=true]::after { content:""; position:absolute; inset:auto 21% -2px; border-bottom:2px solid }
    .searchbar,.pager { display:flex; flex:none; align-items:center; gap:6px; font-size:12px; color:var(--blue) }
    .searchbar { margin-bottom:5px }
    .search,.size,.source { border:1px solid var(--rim); border-radius:9px; color:var(--ink); background:var(--tab);
      box-shadow:inset 0 2px 4px #206ab317,0 1px 2px #1b59a121;
      min-width:0; height:32px; padding:4px 7px }
    .search { flex:1; cursor:text; user-select:text }
    .search::placeholder { color:var(--muted) }
    .size { max-width:98px; padding:0 3px }
    .source { max-width:min(99px,29vw); color:var(--blue); font-size:11.5px; padding:0 3px;
      height:26px; border-radius:6px; text-overflow:ellipsis }
    .pager { justify-content:center; gap:12px; margin-top:3px }
    .position,.empty { color:var(--muted) }
    .empty { text-align:center; margin:16px 0; font-size:12px }
    .limit { margin-top:5px; color:var(--muted); font-size:11.5px }
    .panel[aria-busy=true] .list { opacity:.65 }
    .tools { margin:3px -3px; gap:0; color:var(--blue); font-size:12px }
    .tools .visible { margin-left:auto; color:var(--muted); padding-right:6px }
    .list { margin:0 -4px; padding:2px 4px; min-height:62px; overflow:auto; overscroll-behavior:contain;
      list-style:none; background:var(--list); border-radius:10px; box-shadow:inset 0 1px 2px #2b5b9a24;
      scrollbar-width:thin; scrollbar-color:var(--border) transparent; }
    .list::-webkit-scrollbar { width:5px }
    .list::-webkit-scrollbar-thumb { background:var(--border); border-radius:3px }
    .item { display:flex; align-items:center; gap:5px; padding:0 3px 0 7px;
      border:1px solid transparent; border-radius:5px; }
    .item+.item { border-top-color:var(--line) }
    .item:hover { background:var(--hover) }
    .item.chosen { background:var(--picked); box-shadow:inset 2px 0 var(--blue) }
    .choice { flex:1; padding:7px 0; gap:8px; min-width:0; cursor:pointer }
    .check { width:15px; height:15px; flex:none; accent-color:var(--blue) }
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
    .download { color:var(--blue); border-radius:6px }
    .download:enabled:hover { background:#164fd1; color:white }
    .foot { margin-top:9px; padding-top:10px; border-top:1px solid var(--line); justify-content:space-between }
    .summary,.feedback { font-size:12px; color:var(--muted) }
    .send,.send:enabled:hover {
      height:35px; padding:0 16px; border-radius:10px; font-weight:600; flex:none; color:white; border-color:#93dcff;
      background:linear-gradient(165deg,#93dcff99,transparent 28%),linear-gradient(125deg,#007bf6,#1050ee 58%,#312de5);
      text-shadow:0 1px 2px #1036a0ad; box-shadow:0 5px 10px -4px #0950da88,
        inset 0 2px 2px #dcfbffb8,inset 0 -2px 3px #8eceff66,inset -2px 0 4px #132fe66e;
    }
    .send:enabled:hover { filter:brightness(1.06) }
    .send:disabled { color:var(--muted); background:var(--list); border-color:var(--rim);
      text-shadow:none; box-shadow:none; opacity:1 }
    .feedback { color:var(--live); justify-content:space-between }
    .feedback.error { color:var(--error) }
    .feedback:not([hidden]) { margin-top:7px }
    .restore { flex:none; color:var(--blue); border-color:var(--border); background:var(--tab) }
    .ignore { color:var(--muted); padding:0 4px }
    @media (prefers-color-scheme:dark) {
      .widget { color-scheme:dark; --ink:#f2f7ff; --blue:#aebfff; --muted:#b0bddf; --line:#394968; --rim:#435675;
        --glass:linear-gradient(135deg,#254773f5,#132349f2 60%,#282c55f5); --tab:#253a68; --list:#0b173770;
        --shadow:0 9px 20px #030b237d,inset 1px 2px 3px #aed9ff3d,inset -2px -2px 4px #79aeff33;
        --hover:#263a68; --picked:#2a3b6b; --border:#566eb4; --live:#77e1be; --error:#ffa0b1 }
    }
    @media (max-width:360px) {
      .panel { padding:9px } .visible { display:none } .choice { gap:7px }
      .tools { flex-wrap:wrap } .size { max-width:80px }
      .send { padding:0 9px } .title { font-size:14px } .handle { gap:5px }
      .item:has(.source) { display:grid; grid-template-columns:15px minmax(0,1fr) 49px 28px;
        gap:0 5px; padding:1px 2px 5px 4px }
      .item:has(.source) :is(.choice,.description) { display:contents }
      .item:has(.source) .check { grid-area:1 / 1 / 3 / 2 }
      .item:has(.source) .heading { grid-area:1 / 2 / 2 / 4; min-width:0 }
      .item:has(.source) .meta { grid-area:2 / 2 / 3 / 3; min-width:0; margin:0 }
      .item:has(.source) .host { display:none }
      .item:has(.source) .details { white-space:normal; overflow-wrap:anywhere }
      .item:has(.source) .download { grid-area:1 / 4 / 2 / 5; height:26px; min-height:26px }
      .item .source { grid-area:2 / 3 / 3 / 5; width:100%; max-width:none }
    }
    @media (max-width:290px) {
      .item { padding:0 1px 0 4px }
      .filters button,.tools button { padding:0 2px; font-size:11px }
      .meta { flex-wrap:wrap } .host { display:none }
    }
    @media (max-height:360px) {
      .head { margin-bottom:5px }
      .panel { padding:7px 9px } .tools { margin:1px -3px } .foot { margin-top:4px; padding-top:4px }
    }
    @media (prefers-reduced-motion:no-preference) {
      @keyframes enter { from { opacity:0; transform:translateY(4px) scale(.987) } }
      @keyframes line { from { opacity:.3; transform:scaleX(.55) } }
      .panel,.trigger,.toast { animation:enter .16s ease-out }
      .filters button[aria-pressed=true]::after { animation:line .16s ease-out }
      button,.item { transition:background-color .12s,border-color .12s,box-shadow .12s }
    }
    @media (forced-colors:active) {
      .trigger svg,.send,.download { forced-color-adjust:auto; color:ButtonText; background:ButtonFace }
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
  let listing, index = 0, revision = 0, updating = false;
  let page = location.href, epoch = 0, dismissed = false, stopped = false;
  let intercept = false, busy = false, fallback = "", toastTimer, watchdog;
  let anchor, suppressClick = false;

  // The layout viewport excludes classic scrollbars. innerWidth and vw both
  // include the scrollbar and would let it obscure the panel's right edge.
  function viewport() {
    const root = document.documentElement;
    return { width: Math.min(window.innerWidth, root.clientWidth || window.innerWidth),
      height: Math.min(window.innerHeight, root.clientHeight || window.innerHeight) };
  }
  function place(target, x, y) {
    const clamp = (n, max) => Math.max(8, Math.min(Math.round(n), max - 8));
    const { width, height } = viewport();
    target.style.left = clamp(x, width - target.offsetWidth) + "px";
    target.style.top = clamp(y, height - target.offsetHeight) + "px";
  }
  function layout() {
    if (!ui?.host.isConnected) return;
    const { width, height } = viewport();
    ui.panel.style.maxWidth = ui.toast.style.maxWidth = Math.max(0, width - 16) + "px";
    ui.panel.style.maxHeight = Math.max(0, Math.min(550, height - 16)) + "px";
    const node = ui.panel.hidden ? ui.trigger : ui.panel;
    const x = width - (anchor?.right ?? 14) - node.offsetWidth;
    const y = anchor?.top ?? height * .36;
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
      anchor = { right: viewport().width - parseInt(target.style.left) - target.offsetWidth,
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
    panel.setAttribute("aria-label", "Paperwing 页面资源");
    const head = element("div", "head");
    const handle = element("div", "handle");
    handle.title = "Paperwing · 拖动面板";
    const count = element("span", "count");
    handle.append(element("span", "title", "页面资源"), count);
    draggable(handle, panel);
    const refresh = button("refresh", "重新探测", () => request(true), "refresh");
    const collapse = button("collapse", "收起（Esc）", () => expand(false), "collapse");
    const dismiss = button("dismiss", "在本页隐藏", () => { dismissed = true; clearPage(); }, "close");
    head.append(handle, refresh, collapse, dismiss);

    const searchbar = element("div", "searchbar");
    const search = element("input", "search");
    search.type = "search";
    search.maxLength = 128;
    search.autocomplete = "off";
    search.spellcheck = false;
    search.placeholder = "搜索页面资源";
    search.title = "搜索文件名、格式、协议、域名或分辨率";
    search.setAttribute("aria-label", "搜索页面资源");
    search.addEventListener("input", () => filterRows());
    const size = element("select", "size");
    size.setAttribute("aria-label", "按已知文件大小筛选");
    for (const [value, text] of [["all", "全部大小"], ["known", "大小已知"], ["unknown", "大小未知"],
      ["1", "≥ 1 MiB"], ["10", "≥ 10 MiB"], ["100", "≥ 100 MiB"], ["1024", "≥ 1 GiB"]]) {
      const option = element("option", "", text);
      option.value = value;
      size.append(option);
    }
    size.value = "all";
    size.addEventListener("change", () => filterRows());
    const reset = button("reset", "重置", () => {
      filter = size.value = "all";
      search.value = "";
      filterRows();
    });
    searchbar.append(search, size, reset);
    const filters = element("div", "filters");
    filters.setAttribute("role", "group");
    filters.setAttribute("aria-label", "资源分类");
    const tabs = {};
    for (const [kind, label] of Object.entries(kinds)) {
      tabs[kind] = button("filter-" + kind, label, () => { filter = kind; filterRows(); });
      filters.append(tabs[kind]);
    }
    const tools = element("div", "tools");
    const select = button("select", "全选本页", () => changeSelection(shown, shown.every(checked) ? "remove" : "add"));
    const invert = button("invert", "反选", () => changeSelection(shown, "toggle"));
    const playing = button("playing", "选中播放项", () => changeSelection(shown.filter(row => row.playing), "playing"));
    const clear = button("clear", "清空勾选", () => { selected.clear(); reflect(); });
    const visible = element("span", "visible");
    tools.append(select, invert, playing, clear, visible);
    const list = element("ul", "list");
    list.setAttribute("aria-label", "探测到的资源");
    const empty = element("div", "empty", "没有匹配的资源，请调整筛选条件。");
    const pager = element("nav", "pager");
    pager.setAttribute("aria-label", "资源分页");
    const prev = button("prev", "上一页", () => filterRows(index - 1));
    const next = button("next", "下一页", () => filterRows(index + 1));
    const position = element("span", "position");
    position.setAttribute("aria-live", "polite");
    pager.append(prev, position, next);
    const limit = element("div", "limit");
    const foot = element("div", "foot");
    const summary = element("span", "summary");
    summary.setAttribute("aria-live", "polite");
    const send = button("send", "发送已选", event => {
      sendLinks(event, [...selected]);
    });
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
    panel.append(head, searchbar, filters, tools, list, empty, pager, limit, foot, feedback);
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
    for (const type of ["keyup", "click", "pointerdown", "pointerup", "input", "beforeinput", "paste"]) {
      shadow.addEventListener(type, event => event.stopPropagation());
    }
    return { host, shadow, lease, trigger, caption, panel, count, refresh, collapse, dismiss, tabs, select, invert,
      search, size, reset, clear, empty, pager, prev, next, position, limit,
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
  function describe(entry, nested = false) {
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
      const leaf = decodeURIComponent(url.pathname.split("/").filter(Boolean).at(-1) || "");
      // Only a filename selected by the scanner for this exact URL may
      // replace an extensionless path. Never expose raw query strings.
      name = !leaf.includes(".") && entry.filename &&
        [...url.searchParams].some(([k, v]) => /^(?:file|filename|download)$/i.test(k) && v === entry.filename)
        ? entry.filename : leaf || url.hostname;
      if (/\.(?:m3u8|mpd)$/i.test(url.pathname)) {
        details.push(/\.mpd$/i.test(url.pathname) ? "DASH" : "HLS", "桌面选画质");
        bytes = 0;
      }
      if ([entry.width, entry.height].every(n => Number.isInteger(n) && n > 0 && n < 65536)) {
        details.push(entry.width + " × " + entry.height);
      } else if (kind === "video") {
        const quality = entry.quality || url.searchParams.get("quality") || url.searchParams.get("resolution") ||
          url.searchParams.get("res") || "";
        if (/^(144|240|360|480|540|576|720|1080|1440|2160|4320)p?$/i.test(quality)) {
          details.push(quality.replace(/p$/i, "") + "p");
        }
      }
      if (typeof entry.language === "string" && /^[a-z0-9-]{2,22}$/i.test(entry.language)) details.push(entry.language);
    }
    if (Number.isSafeInteger(bytes) && bytes > 0) details.push(bytesLabel(bytes));
    name = name.replace(/[\x00-\x1f\x7f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]/g, "") || kinds[kind];
    const row = { url: link, kind, name, host, paired, details: [kinds[kind], ...details].join(" · "),
      playing: entry.playing === true, thunder: entry.thunder === true,
      pairedThunder: !!paired && entry.pairedThunder === true };
    if (!nested && kind === "video" && Array.isArray(entry.alternates)) {
      row.variants = [{ ...row }, ...entry.alternates.map(item => describe(item, true))
        .filter(item => item?.kind === "video" && item.url !== link)];
      row.active = row.variants.find(alt => selected.has(alt.url)) || row.variants[0];
    }
    if (!nested && kind === "file" && /^https?:/.test(link) && Array.isArray(entry.volumes) &&
        entry.volumes.length < 100 && entry.volumes.every(url => /^https?:/.test(url) && describe({ url }, true))) {
      row.volumes = [link, ...entry.volumes];
      row.details = row.volumes.length + " 卷" + (/^\d{1,5}$/.test(entry.missing) ? " · 可能缺 " + entry.missing + " 卷" : "");
      const checked = row.volumes.filter(url => selected.has(url));
      row.active = checked.length === 1 ? checked[0] : null;
    }
    return row;
  }

  function chosen(row) {
    if (row.volumes) return row.active ? [row.active] : row.volumes;
    return [row.useEd2k ? row.paired : row.active?.url || row.url];
  }
  function allLinks(row) {
    if (row.volumes) return row.volumes;
    if (row.variants) return row.variants.map(v => v.url);
    return row.paired ? [row.url, row.paired] : [row.url];
  }
  const checked = row => chosen(row).every(url => selected.has(url));
  function withinLimit(links) {
    const reason = links.length > 100 ? "每次最多发送 100 项，请分批勾选。" :
      new TextEncoder().encode(JSON.stringify({ links })).length > 128 * 1024 ? "链接超过 128 KiB，请分批勾选。" : "";
    if (!reason) return true;
    ui.feedback.className = "feedback error";
    ui.result.textContent = reason;
    ui.feedback.hidden = false;
    ui.restore.hidden = ui.ignore.hidden = true;
    layout();
    return false;
  }
  function changeSelection(items, mode) {
    if (busy || updating || fallback) return false;
    const next = new Set(selected);
    for (const row of items) {
      for (const link of allLinks(row)) next.delete(link);
      if (mode === "playing") next.add(row.url);
      else if (mode === "add" || (mode === "toggle" && !checked(row))) {
        for (const link of chosen(row)) next.add(link);
      }
    }
    if (!withinLimit([...next])) { reflect(); return false; }
    selected.clear();
    for (const link of next) selected.add(link);
    ui.feedback.hidden = true;
    if (mode === "playing") {
      for (const row of items) if (row.variants) {
        row.active = row.variants[0];
        row.view = null;
      }
      draw();
    } else reflect();
    return true;
  }

  function sourceMenu(row) {
    const menu = element("select", "source");
    menu.setAttribute("aria-label", row.name + (row.volumes ? " 分卷" : " 视频来源"));
    const alternatives = row.variants || [null, ...row.volumes];
    for (const [index, item] of alternatives.entries()) {
      const tags = item?.details?.split(" · ") || [];
      const title = row.volumes ? (item ? describe({ url: item }, true).name : "全部 " + row.volumes.length + " 卷") :
        [tags.find(text => /×|\d+p/.test(text)), tags.find(text => /^(?:HLS|DASH)$/.test(text)),
          item.name, item.host].filter(Boolean).join(" · ");
      const option = element("option", "", title);
      option.value = String(index);
      menu.append(option);
    }
    menu.value = String(alternatives.indexOf(row.active));
    menu.addEventListener("change", () => {
      if (busy || updating || fallback || !shown.includes(row)) return;
      const prior = row.active;
      const wasChecked = allLinks(row).some(url => selected.has(url));
      row.active = alternatives[Number(menu.value)];
      if (wasChecked && !changeSelection([row], "add")) {
        row.active = prior;
        menu.value = String(alternatives.indexOf(prior));
        return;
      }
      row.view = null;
      draw();
      row.view.protocol.focus({ preventScroll: true });
    });
    return menu;
  }
  function buildItem(row) {
    const item = element("li", "item");
    const active = row.variants ? row.active : row;
    const name = row.volumes && row.active ? describe({ url: row.active }, true).name : active.name;
    const label = element("label", "choice");
    label.title = [name, active.details, active.host].filter(Boolean).join(" · ");
    const check = element("input", "check");
    check.type = "checkbox";
    check.addEventListener("change", () => {
      if (shown.includes(row)) changeSelection([row], check.checked ? "add" : "remove");
    });
    const text = element("span", "description");
    const heading = element("span", "heading");
    heading.append(element("span", row.kind === "file" ? "name multiline" : "name", name));
    if (row.playing) heading.append(element("span", "live", active.playing ? "播放中" : "同组播放中"));
    const meta = element("span", "meta");
    meta.append(element("span", "details", active.details));
    if (active.host) meta.append(element("span", "host", active.host));
    text.append(heading, meta);
    label.append(check, text);
    item.append(label);
    let protocol;
    if (row.volumes || row.variants) {
      protocol = sourceMenu(row);
      item.append(protocol);
    }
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
      protocol.addEventListener("change", () => {
        if (!shown.includes(row) || busy || updating || fallback) return;
        const wasChecked = checked(row), previous = row.useEd2k;
        row.useEd2k = protocol.value === "ed2k";
        if (wasChecked && !changeSelection([row], "add")) {
          row.useEd2k = previous;
          protocol.value = previous ? "ed2k" : "bt";
        }
      });
      item.append(protocol);
    }
    const download = button("download", "发送到桌面端 " + name, event => {
      if (shown.includes(row)) sendLinks(event, chosen(row));
    }, "download");
    item.append(download);
    return { item, check, protocol, download };
  }

  function reflect() {
    const locked = busy || !!fallback || updating;
    ui.panel.setAttribute("aria-busy", String(updating));
    ui.dismiss.disabled = busy;
    ui.refresh.disabled = locked;
    ui.send.disabled = locked || !selected.size;
    let total = 0;
    for (const row of shown) {
      const { item, check, protocol, download } = row.view;
      check.disabled = locked;
      download.disabled = locked;
      if (protocol) protocol.disabled = locked;
      const count = allLinks(row).filter(url => selected.has(url)).length;
      check.checked = checked(row);
      check.indeterminate = !!count && !check.checked;
      item.className = count ? "item chosen" : "item";
      total += count;
    }
    const outside = selected.size - total;
    ui.summary.textContent = "已选 " + selected.size + " 项" + (outside ? "，本页外 " + outside + " 项" : "");
    ui.select.textContent = shown.length && shown.every(checked) ? "取消本页" : "全选本页";
    ui.select.disabled = ui.invert.disabled = ui.playing.disabled = locked || !shown.length;
    ui.clear.disabled = locked;
    ui.clear.hidden = !selected.size;
    ui.search.disabled = ui.size.disabled = ui.reset.disabled = busy || !!fallback;
    ui.prev.disabled = locked || !index;
    ui.next.disabled = locked || index + 1 >= listing?.pages;
  }
  function filterRows(pageIndex = 0) {
    if (busy || fallback || !current()) return;
    ui.feedback.hidden = true;
    if (!listing?.pages) { draw(true); return; }
    index = pageIndex;
    revision++;
    updating = true;
    reflect();
    request(true);
  }
  function draw(reset = false) {
    const active = ui.shadow.activeElement;
    const top = reset ? 0 : ui.list.scrollTop;
    if (!listing?.pages && !rows.some(row => row.kind === filter)) filter = "all";
    shown = listing?.pages ? rows : rows.filter(row => filter === "all" || filter === row.kind);
    for (const [kind, tab] of Object.entries(ui.tabs)) {
      tab.setAttribute("aria-pressed", String(kind === filter));
      tab.disabled = kind !== "all" && !(listing?.kinds?.includes(kind) ?? rows.some(row => row.kind === kind));
    }
    ui.visible.textContent = (listing?.found ?? shown.length) + " 项";
    ui.pager.hidden = !(listing?.pages > 1);
    ui.position.textContent = (index + 1) + " / " + (listing?.pages || 1);
    ui.limit.hidden = !listing?.limited;
    ui.limit.textContent = listing?.limited ? "已达扫描上限（" + listing.limitNote + "），可能还有其他资源。" : "";
    ui.empty.hidden = !!shown.length;
    ui.list.hidden = !shown.length;
    ui.playing.hidden = !shown.some(row => row.playing);
    ui.list.replaceChildren(...shown.map(row => (row.view ??= buildItem(row)).item));
    ui.list.scrollTop = top;
    if (active?.isConnected && active !== ui.shadow.activeElement) active.focus({ preventScroll: true });
    reflect();
    layout();
  }

  function display(reply, sent) {
    const entries = reply?.ok && Array.isArray(reply.rows) ? reply.rows : [];
    const reset = updating;
    updating = false;
    // A background refresh should not close the source chooser or reset
    // keyboard focus when the resource list has not changed.
    if (!reset && ui?.host.isConnected && JSON.stringify(reply) === JSON.stringify(listing)) return;
    listing = reply;
    if (listing?.kind) filter = listing.kind;
    index = listing?.page || 0;
    const before = selected.size;
    if (Array.isArray(reply?.kept)) {
      const kept = new Set(reply.kept);
      sent.forEach((link, i) => { if (!kept.has(i)) selected.delete(link); });
    }
    const prior = new Map(rows.map(row => [row.url, row]));
    const next = new Map();
    for (const entry of entries) {
      let row;
      try { row = describe(entry); } catch { continue; }
      if (!row || next.has(row.url)) continue;
      const previous = prior.get(row.url);
      if (row.variants && previous?.active && !allLinks(row).some(link => selected.has(link))) {
        row.active = row.variants.find(item => item.url === previous.active.url) || row.active;
      }
      if (row.volumes?.includes(previous?.active) && !row.volumes.some(link => selected.has(link))) row.active = previous.active;
      if (previous && Object.keys(row).every(field => row[field] === previous[field])) row = previous;
      else if (row.paired && selected.has(row.paired)) row.useEd2k = true;
      else if (previous?.useEd2k) {
        // A rescan must not silently substitute a different selected source.
        if (row.paired && row.paired === previous.paired) row.useEd2k = true;
        else selected.delete(previous.paired);
      }
      next.set(row.url, row);
    }
    if (!next.size && !listing?.total) {
      clearRows();
      return;
    }
    rows = [...next.values()];
    if (!listing?.pages) {
      const available = new Set(rows.flatMap(allLinks));
      for (const link of selected) if (!available.has(link)) selected.delete(link);
    }
    if (!ui) {
      ui = build();
      checkContext();
    }
    if (!ui.host.isConnected) document.documentElement.append(ui.host);
    const total = listing?.total ?? rows.length;
    ui.caption.textContent = "资源 · " + total;
    ui.trigger.setAttribute("aria-label", "查看 " + total + " 项页面资源");
    ui.count.textContent = String(total);
    if (before > selected.size) {
      ui.feedback.className = "feedback";
      ui.result.textContent = "已移除 " + (before - selected.size) + " 个失效选择，请核对其余资源。";
      ui.feedback.hidden = false;
      ui.restore.hidden = ui.ignore.hidden = true;
    }
    if (ui.panel.hidden) { shown = []; layout(); }
    else draw(reset);
  }

  function current() {
    return !stopped && !dismissed && !document.hidden && alive() && location.href === page && ui?.host.isConnected;
  }
  async function sendLinks(event, links, original = "") {
    if (event.isTrusted !== true || !current() || busy || updating || fallback || !links.length || !withinLimit(links)) return;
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
      for (const link of links) selected.delete(link);
    } else fallback = original;
    const quality = links.some(url => /^https?:/.test(url) && /\.(?:m3u8|mpd)$/i.test(new URL(url).pathname));
    const status = ok ? "已发送 " + links.length + " 项，请在桌面端" + (quality ? "检查清单并选择画质。" : "确认。") :
      "发送失败，请重新探测并检查桌面端连接。";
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
    if (/^magnet:\?/i.test(link) ||
        (thunder && /^https?:\/\/[^/]/i.test(link) && !/^https?:\/\/[^/?#]*@/i.test(link))) {
      const url = new URL(link);
      url.hash = "";
      link = url.href;
    } else if (/^ed2k:\/\/\|file\|/i.test(link)) {
      link = link.replace(/^ed2k:\/\/\|file\|/i, "ed2k://|file|");
    } else return;
    const matches = row => (link === row.url && (!thunder || row.thunder)) ||
      (link === (row.paired || row.pairedEd2k) && (!thunder || row.pairedThunder));
    if (rows.some(matches) || listing?.anchors?.some(matches)) return link;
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
    listing = null;
    index = 0;
    updating = false;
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
    const at = updating ? Date.now() + 120 : Math.max(Date.now() + (urgent ? 150 : 650), last + (urgent ? 700 : 3500));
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
    const action = revision;
    const view = { page: index, query: ui?.search.value || "", kind: filter, resetMissing: true,
      size: ui?.size.value || "all", selected: [...selected] };
    deferred = false;
    scanning = true;
    last = Date.now();
    let reply;
    try { reply = await runtime.sendMessage({ op: "pf-overlay-scan", view }); }
    catch { /* A failed lookup never exposes a partial list. */ }
    scanning = false;
    if (stopped) return;
    if (!alive()) return stop();
    if (version === epoch && action === revision && page === location.href && !busy && !fallback) {
      intercept = reply?.ok === true && reply.intercept === true;
      display(reply, view.selected);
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
