"use strict";

// AIDM user interface. Talks to the Rust process only through `invoke` and events.
// Text coming from downloads is always inserted as text, never as HTML.
// User-visible strings go through `t()` and `tn()` from i18n.js.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const HISTORY_PAGE = 100;
const STATUS_TEXT = {
  queued: t("Queued"),
  running: t("Downloading"),
  paused: t("Paused"),
  completed: t("Completed"),
  failed: t("Failed"),
};
const STAGE_TEXT = {
  preparing: t("Preparing"),
  downloading: t("Downloading"),
  recording: t("Recording live"),
  muxing: t("Merging tracks"),
  moving: t("Moving…"),
  finished: t("Finished"),
};
const PROTOCOLS = [
  ["", t("Default")],
  ["auto", t("Automatic")],
  ["http1", "HTTP/1.1"],
  ["http2", "HTTP/2"],
  ["http3", "HTTP/3"],
];
const DAYS = [t("Sun"), t("Mon"), t("Tue"), t("Wed"), t("Thu"), t("Fri"), t("Sat")];

const state = {
  downloads: new Map(),
  progress: new Map(),
  queues: [],
  categories: [],
  overview: { openQueues: [], quotaExhausted: false, quotaReleasesAt: null },
  filter: { kind: "all" },
  history: [],
  historyDone: false,
  selected: null,
  // Multiple selection (Ctrl/Shift+click, Ctrl+A). `selected` is the last one clicked.
  picked: new Set(),
  banners: new Map(),
};

// ---------- utilities ----------

function h(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (key === "class") node.className = value;
    // CSSOM instead of an attribute: the window CSP forbids inline styles.
    else if (key === "style") node.style.cssText = value;
    else if (key in node && typeof value !== "string") node[key] = value;
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : String(child));
  }
  return node;
}

// Icons drawn for the project: strokes on a 24 grid, in the text color.
const ICONS = {
  add: "M12 5v14M5 12h14",
  media: "M4 5h16v14H4zM10 9v6l5-3z",
  music: "M9 18V5l11-2v13M9 18a3 3 0 1 1-6 0a3 3 0 0 1 6 0zM20 16a3 3 0 1 1-6 0a3 3 0 0 1 6 0z",
  start: "M12 4v11M7 10l5 5 5-5M5 20h14",
  pause: "M9 5v14M15 5v14",
  resume: "M8 5v14l11-7z",
  finish: "M7 7h10v10H7z",
  restart: "M4 12a8 8 0 1 0 2.3-5.7M4 4v4h4",
  remove: "M4 7h16M10 7V4h4v3M6 7l1 13h10l1-13M10 11v6M14 11v6",
  open: "M14 3H6v18h12V7zM14 3v4h4M9 13h6M9 17h4",
  folder: "M3 6h6l2 2h10v11H3z",
  pauseAll: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M10 9v6M14 9v6",
  resumeAll: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M10 8.5v7l5.5-3.5z",
  settings: "M18.9 10.0L21.5 10.5L21.5 13.5L18.9 14.0L18.3 15.5L19.8 17.6L17.6 19.8L15.5 18.3L14.0 18.9L13.5 21.5L10.5 21.5L10.0 18.9L8.5 18.3L6.4 19.8L4.2 17.6L5.7 15.5L5.1 14.0L2.5 13.5L2.5 10.5L5.1 10.0L5.7 8.5L4.2 6.4L6.4 4.2L8.5 5.7L10.0 5.1L10.5 2.5L13.5 2.5L14.0 5.1L15.5 5.7L17.6 4.2L19.8 6.4L18.3 8.5ZM12 8.8a3.2 3.2 0 1 0 0 6.4a3.2 3.2 0 1 0 0-6.4",
  info: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M12 11v6M12 7.5v.5",
  move: "M3 6h6l2 2h10v11H3zM10 13.5h6M13.5 11l2.5 2.5-2.5 2.5",
  link: "M9 15l6-6M10 6l1-1a4 4 0 0 1 6 6l-1 1M14 18l-1 1a4 4 0 0 1-6-6l1-1",
  queue: "M4 6h16M4 12h16M4 18h10",
  all: "M4 6h16M4 12h16M4 18h16",
  done: "M5 12l5 5 9-10",
  failed: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M9 9l6 6M15 9l-6 6",
  tag: "M3 12V4h8l10 10-8 8zM7.5 8a.5.5 0 1 0 0 .1",
  history: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18M12 7v5l3 2",
  image: "M4 5h16v14H4zM4 16l5-5 4 4 2-2 5 5M15.5 9a1 1 0 1 0 0 .1",
  document: "M14 3H6v18h12V7zM14 3v4h4M9 12h6M9 16h6",
  archive: "M4 4h16v4H4zM5 8v12h14V8M10 12h4",
  program: "M4 5h16v14H4zM4 9h16M8 13l2 2-2 2M12 17h4",
  file: "M14 3H6v18h12V7zM14 3v4h4",
  blocks: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
};

// File type from the extension, for the list icon. Media without a known
// extension is video, or audio when the chosen quality is audio only.
const FILE_KINDS = {
  video: "mp4 m4v mkv webm avi mov wmv flv mpg mpeg ogv 3gp ts m2ts m3u8 mpd",
  audio: "mp3 m4a aac flac wav ogg oga opus wma aif aiff weba mka",
  image: "jpg jpeg png gif webp bmp svg tif tiff heic avif ico",
  document: "pdf doc docx xls xlsx ppt pptx odt ods odp txt rtf csv epub md",
  archive: "zip rar 7z tar gz tgz bz2 xz zst iso",
  program: "exe msi deb rpm apk appimage dmg pkg sh bat",
};
const KIND_ICONS = { video: "media", audio: "music", image: "image", document: "document", archive: "archive", program: "program", other: "file" };
const KIND_LABELS = { video: t("Video"), audio: t("Audio"), image: t("Image"), document: t("Document"), archive: t("Compressed"), program: t("Program"), other: t("File") };

function kindOf(download) {
  const extension = /\.([a-z0-9]{1,9})$/i.exec(nameOf(download))?.[1]?.toLowerCase();
  const found = Object.keys(FILE_KINDS).find((kind) => extension && FILE_KINDS[kind].split(" ").includes(extension));
  if (found) return found;
  if (download.media) return isAudioFormat(download.media.pageFormat) ? "audio" : "video";
  return "other";
}

function kindIcon(download) {
  const kind = kindOf(download);
  const svg = icon(KIND_ICONS[kind]);
  svg.classList.add("kind", `kind-${kind}`);
  const label = download.media ? t("{kind} (media)", { kind: KIND_LABELS[kind] }) : KIND_LABELS[kind];
  svg.setAttribute("aria-hidden", "false");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", label);
  const title = document.createElementNS("http://www.w3.org/2000/svg", "title");
  title.textContent = label;
  svg.prepend(title);
  return svg;
}

function icon(name) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", ICONS[name] ?? "");
  svg.append(path);
  return svg;
}

// Replaces a node's children with the same rules as `h`: lists are flattened and nulls skipped.
function fill(node, ...children) {
  node.replaceChildren();
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : String(child));
  }
}

function bytes(value) {
  if (value === null || value === undefined) return "?";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let n = value;
  let unit = 0;
  while (n >= 1024 && unit < units.length - 1) {
    n /= 1024;
    unit += 1;
  }
  return `${n.toFixed(unit === 0 || n >= 100 ? 0 : 1)} ${units[unit]}`;
}

// The database stores dates in milliseconds since 1970.
function date(millis) {
  return millis ? new Date(millis).toLocaleString(LOCALE) : "";
}

// Short form for the list: only the time if it is today.
function shortDate(millis) {
  if (!millis) return "";
  const d = new Date(millis);
  const time = d.toLocaleTimeString(LOCALE, { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === new Date().toDateString()) return time;
  return `${d.toLocaleDateString(LOCALE, { day: "2-digit", month: "2-digit", year: "2-digit" })} ${time}`;
}

// With no progress events for 3 s, the download is stalled.
function speedText(download) {
  if (download.status !== "running") return "";
  const live = state.progress.get(download.id);
  const fresh = live && Date.now() - live.receivedAt < 3000;
  return `${bytes(fresh ? live.speed : 0)}/s`;
}

function nameOf(download) {
  if (download.fileName) return download.fileName;
  try {
    const url = new URL(download.url);
    const last = url.pathname.split("/").filter(Boolean).pop();
    return decodeURIComponent(last || url.host);
  } catch {
    return download.url;
  }
}

function optionalNumber(text) {
  const trimmed = String(text ?? "").trim();
  if (!trimmed) return null;
  const n = Number(trimmed);
  return Number.isFinite(n) && n >= 0 ? Math.floor(n) : null;
}

function optionalText(text) {
  const trimmed = String(text ?? "").trim();
  return trimmed || null;
}

// Limits are shown in KB/s and sent in bytes per second.
function kbToBytes(text) {
  const n = optionalNumber(text);
  return n === null ? null : n * 1024;
}

function bytesToKb(value) {
  return value === null || value === undefined ? "" : String(Math.round(value / 1024));
}

function minutesText(minutes) {
  const hh = String(Math.floor(minutes / 60)).padStart(2, "0");
  const mm = String(minutes % 60).padStart(2, "0");
  return `${hh}:${mm}`;
}

function parseMinutes(text) {
  const match = /^(\d{1,2}):(\d{2})$/.exec(String(text).trim());
  if (!match) return null;
  const minutes = Number(match[1]) * 60 + Number(match[2]);
  return minutes < 24 * 60 ? minutes : null;
}

async function call(command, args) {
  try {
    return await invoke(command, args);
  } catch (error) {
    showBanner(`erro-${command}`, "bad", String(error));
    throw error;
  }
}

// ---------- banners at the top ----------

function showBanner(key, level, text, actions = []) {
  state.banners.set(key, { level, text, actions });
  renderBanners();
}

function hideBanner(key) {
  if (state.banners.delete(key)) renderBanners();
}

function renderBanners() {
  const root = document.getElementById("banners");
  fill(root,
    ...[...state.banners].map(([key, banner]) =>
      h(
        "div",
        { class: `banner ${banner.level}` },
        h("span", { class: "text", title: banner.text }, banner.text),
        banner.actions.map(([label, run]) => h("button", { onclick: run }, label)),
        h("button", { title: t("Close"), onclick: () => hideBanner(key) }, "✕"),
      ),
    ),
  );
}

function renderQuota() {
  const { quotaExhausted, quotaReleasesAt } = state.overview;
  if (!quotaExhausted) return hideBanner("quota");
  const when = quotaReleasesAt ? ` ${t("Releases at {date}.", { date: date(quotaReleasesAt) })}` : "";
  showBanner("quota", "warn", `${t("Download quota exhausted: new bytes are waiting.")}${when}`);
}

// ---------- loading ----------

async function reload() {
  const [downloads, queues, categories, overview] = await Promise.all([
    call("list"),
    call("queues"),
    call("categories"),
    call("overview"),
  ]);
  state.downloads = new Map(downloads.map((d) => [d.id, d]));
  state.queues = queues;
  state.categories = categories;
  state.overview = overview;
  if (state.filter.kind === "history") await loadHistory(true);
  renderQuota();
  render();
}

async function loadHistory(fresh) {
  if (fresh) {
    state.history = [];
    state.historyDone = false;
  }
  const page = await call("history", { limit: HISTORY_PAGE, offset: state.history.length });
  state.history.push(...page);
  state.historyDone = page.length < HISTORY_PAGE;
}

// ---------- list ----------

function visible() {
  const filter = state.filter;
  if (filter.kind === "history") return state.history;
  const all = [...state.downloads.values()];
  const match = {
    all: () => true,
    status: (d) => filter.statuses.includes(d.status),
    category: (d) => d.categoryId === filter.id,
    queue: (d) => d.queueId === filter.id,
  }[filter.kind];
  return all
    .filter(match)
    .sort((a, b) => a.queueId - b.queueId || a.position - b.position || a.id - b.id);
}

function render() {
  renderSidebar();
  renderRows();
  renderDetails();
  renderToolbar();
}

function renderSidebar() {
  const all = [...state.downloads.values()];
  const count = (pred) => all.filter(pred).length;
  const same = (a, b) => a.kind === b.kind && a.id === b.id && a.label === b.label;
  const link = (label, filter, total, extra = "", glyph = "all") =>
    h(
      "a",
      {
        class: `${same(state.filter, filter) ? "active" : ""} ${extra}`,
        onclick: () => selectFilter(filter),
      },
      icon(glyph),
      h("span", { class: "label" }, label),
      total === undefined ? null : h("span", { class: "count" }, total),
    );
  const status = (label, statuses, glyph) =>
    link(label, { kind: "status", statuses, label }, count((d) => statuses.includes(d.status)), "", glyph);
  const open = new Set(state.overview.openQueues);
  fill(document.getElementById("sidebar"),
    h("h4", {}, t("Downloads")),
    link(t("All"), { kind: "all" }, all.length),
    status(t("In progress"), ["running", "queued"], "start"),
    status(t("filter|Paused"), ["paused"], "pause"),
    status(t("filter|Completed"), ["completed"], "done"),
    status(t("filter|Failed"), ["failed"], "failed"),
    h("h4", {}, t("Categories")),
    ...state.categories.map((c) =>
      link(defaultName(c.name), { kind: "category", id: c.id }, count((d) => d.categoryId === c.id), "", "tag"),
    ),
    h("h4", {}, t("Queues")),
    ...state.queues.map((q) =>
      link(defaultName(q.name), { kind: "queue", id: q.id }, count((d) => d.queueId === q.id), open.has(q.id) ? "" : "closed", "queue"),
    ),
    h("h4", {}, t("History")),
    link(t("Older completed"), { kind: "history" }, undefined, "", "history"),
  );
}

async function selectFilter(filter) {
  state.filter = filter;
  if (filter.kind === "history") await loadHistory(true);
  render();
}

// The list is redrawn several times per second: the negative delay keeps the
// waiting animation at the same point instead of restarting it every frame.
const WAIT_MS = 1400;
function waiting() {
  return `animation-delay:-${Date.now() % WAIT_MS}ms`;
}

function progressBar(download) {
  const live = state.progress.get(download.id);
  const done = live?.downloadedBytes ?? download.downloadedBytes;
  const total = live?.totalBytes ?? download.totalBytes;
  if (download.status === "completed") {
    return h("div", { class: "bar" }, h("i", { style: "width:100%" }), h("span", {}, "100%"));
  }
  const media = live?.media;
  // Media with no bytes yet: yt-dlp is reading the page.
  if (download.status === "running" && download.media && !done && (!media || media.stage === "preparing")) {
    return h("div", { class: "bar unknown" }, h("i", { style: waiting() }), h("span", {}, t("Preparing…")));
  }
  if (media && media.segmentsTotal > 0) {
    const pct = Math.floor((media.segmentsDone / media.segmentsTotal) * 100);
    return h("div", { class: "bar" }, h("i", { style: `width:${pct}%` }), h("span", {}, `${pct}%`));
  }
  if (!total) {
    const running = download.status === "running";
    return h("div", { class: `bar ${running ? "unknown" : ""}` }, h("i", { style: running ? waiting() : "width:0" }), h("span", {}, bytes(done)));
  }
  const pct = Math.min(100, Math.floor((done / total) * 100));
  return h("div", { class: "bar" }, h("i", { style: `width:${pct}%` }), h("span", {}, `${pct}%`));
}

function statusText(download) {
  const media = state.progress.get(download.id)?.media;
  if (download.status === "running" && media) return STAGE_TEXT[media.stage] ?? STATUS_TEXT.running;
  return STATUS_TEXT[download.status] ?? download.status;
}

// List columns. A `null` width takes the remaining space.
const COLUMNS = [
  { key: "name", label: t("File"), width: null, fixed: true, cell: (d) => h("td", { title: d.url.length > 300 ? "" : d.url }, kindIcon(d), nameOf(d)) },
  { key: "size", label: t("Size"), width: 100, cell: (d, live) => h("td", {}, bytes(live?.totalBytes ?? d.totalBytes)) },
  { key: "progress", label: t("Progress"), width: 190, cell: (d) => h("td", {}, progressBar(d)) },
  { key: "speed", label: t("Speed"), width: 100, cell: (d) => h("td", {}, speedText(d)) },
  { key: "started", label: t("column|Start"), width: 110, cell: (d) => h("td", { title: date(d.startedAt) }, shortDate(d.startedAt)) },
  { key: "finished", label: t("column|End"), width: 110, cell: (d) => h("td", { title: date(d.finishedAt) }, shortDate(d.finishedAt)) },
  { key: "status", label: t("Status"), width: 120, cell: (d) => h("td", { class: `st-${d.status}`, title: d.error ?? "" }, statusText(d)) },
  { key: "type", label: t("Type"), width: 90, hidden: true, cell: (d) => h("td", {}, d.media ? t("Video") : extensionOf(nameOf(d))) },
  { key: "folder", label: t("Folder"), width: 220, hidden: true, cell: (d) => h("td", { title: d.directory ?? "" }, d.directory ?? "") },
  { key: "url", label: t("URL"), width: 260, hidden: true, cell: (d) => h("td", { title: d.url.length > 300 ? "" : d.url }, d.url) },
];
const MIN_WIDTH = 50;
const LAYOUT_KEY = "aidm.colunas";

function extensionOf(name) {
  const dot = String(name ?? "").lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toUpperCase() : "";
}

// Widths and hidden columns are kept in the window's local storage.
// The storage keys keep their original names so saved layouts survive.
function loadLayout() {
  try {
    const saved = JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}");
    return { widths: saved.widths ?? {}, hidden: saved.hidden ?? null };
  } catch {
    return { widths: {}, hidden: null };
  }
}
const layout = loadLayout();

function saveLayout() {
  localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout));
}

function shown() {
  const hidden = new Set(layout.hidden ?? COLUMNS.filter((c) => c.hidden).map((c) => c.key));
  return COLUMNS.filter((c) => c.fixed || !hidden.has(c.key));
}

function widthOf(column) {
  return layout.widths[column.key] ?? column.width;
}

// When the name has a fixed width, an empty column at the end absorbs the rest,
// so the chosen widths apply exactly.
function renderHead() {
  const columns = shown();
  const filler = columns.every((c) => widthOf(c) !== null);
  const cols = columns.map((c) => {
    const col = h("col");
    if (widthOf(c) !== null) col.style.width = `${widthOf(c)}px`;
    return col;
  });
  fill(document.getElementById("cols"), ...cols, filler ? h("col") : null);
  fill(document.getElementById("head"),
    ...columns.map((c, index) => h("th", { "data-key": c.key }, c.label,
      h("span", { class: "resizer", title: t("Drag to adjust the width"), onmousedown: (e) => resize(e, c, index) }))),
    filler ? h("th", { class: "filler" }) : null,
  );
  const table = document.querySelector("table.downloads");
  table.style.minWidth = `${columns.reduce((sum, c) => sum + (widthOf(c) ?? 200), 0)}px`;
}

function resize(e, column, index) {
  if (e.button !== 0) return;
  e.preventDefault();
  e.stopPropagation();
  const th = e.target.closest("th");
  const start = e.clientX;
  const initial = th.getBoundingClientRect().width;
  document.body.classList.add("resizing");
  const move = (ev) => {
    const width = Math.max(MIN_WIDTH, Math.round(initial + ev.clientX - start));
    if (column.fixed && layout.widths[column.key] === undefined) {
      // The name stops taking the rest: the empty column takes its place.
      layout.widths[column.key] = width;
      renderHead();
      return;
    }
    layout.widths[column.key] = width;
    // Looked up on every move: the header may have been rebuilt.
    document.getElementById("cols").children[index].style.width = `${width}px`;
  };
  const up = () => {
    document.removeEventListener("mousemove", move);
    document.removeEventListener("mouseup", up);
    document.body.classList.remove("resizing");
    saveLayout();
    renderHead();
  };
  document.addEventListener("mousemove", move);
  document.addEventListener("mouseup", up);
}

function columnsMenu(x, y) {
  const visibleKeys = new Set(shown().map((c) => c.key));
  const toggle = (column, checked) => {
    if (checked) visibleKeys.add(column.key);
    else visibleKeys.delete(column.key);
    layout.hidden = COLUMNS.filter((c) => !c.fixed && !visibleKeys.has(c.key)).map((c) => c.key);
    saveLayout();
    renderHead();
    renderRows();
  };
  const reset = () => {
    layout.widths = {};
    layout.hidden = null;
    saveLayout();
    closeMenu();
    renderHead();
    renderRows();
  };
  fill(menu,
    h("div", { class: "title" }, t("Visible columns")),
    ...COLUMNS.map((c) => h("label", { class: "item check" },
      h("input", { type: "checkbox", checked: visibleKeys.has(c.key), disabled: !!c.fixed, onchange: (e) => toggle(c, e.target.checked) }),
      h("span", {}, c.label))),
    h("hr"),
    h("button", { class: "item", onclick: reset }, h("span", {}, t("Restore default columns"))),
  );
  menu.hidden = false;
  const { width, height } = menu.getBoundingClientRect();
  menu.style.left = `${Math.min(x, innerWidth - width - 4)}px`;
  menu.style.top = `${Math.min(y, innerHeight - height - 4)}px`;
}

document.getElementById("head").addEventListener("contextmenu", (e) => {
  e.preventDefault();
  columnsMenu(e.clientX, e.clientY);
});
renderHead();

// ---------- groups ----------

// Downloads added together (gallery, batch, playlist) appear as a single row,
// collapsed by default. Whether each group is open is kept in local storage.
const GROUPS_KEY = "aidm.grupos.abertos";
const openGroups = (() => {
  try {
    return new Set(JSON.parse(localStorage.getItem(GROUPS_KEY) ?? "[]"));
  } catch {
    return new Set();
  }
})();

function toggleGroup(id) {
  if (openGroups.has(id)) openGroups.delete(id);
  else openGroups.add(id);
  localStorage.setItem(GROUPS_KEY, JSON.stringify([...openGroups]));
  renderRows();
}

// The list in screen order: a group's items stay together, where the first one is.
function entries(list = visible()) {
  const out = [];
  const groups = new Map();
  for (const d of list) {
    if (d.groupId === null || d.groupId === undefined) {
      out.push({ download: d });
      continue;
    }
    let group = groups.get(d.groupId);
    if (!group) {
      group = { id: d.groupId, name: defaultName(d.groupName ?? "Group"), items: [] };
      groups.set(d.groupId, group);
      out.push({ group });
    }
    group.items.push(d);
  }
  return out;
}

// Rows on screen, for the keyboard and Shift+click.
function displayed() {
  return entries().flatMap((e) => (e.download ? [e.download] : openGroups.has(e.group.id) ? e.group.items : []));
}

// All items of each group, in the order they were added. The filter only decides
// which rows appear; the count and the bar cover the whole group.
function groupMembers() {
  const all = state.filter.kind === "history" ? state.history : [...state.downloads.values()];
  const members = new Map();
  for (const d of all) {
    if (d.groupId === null || d.groupId === undefined) continue;
    if (!members.has(d.groupId)) members.set(d.groupId, []);
    members.get(d.groupId).push(d);
  }
  for (const list of members.values()) list.sort((a, b) => a.id - b.id);
  return members;
}

const SEGMENT_COLORS = { completed: "var(--accent)", running: "var(--running)", failed: "var(--bad)" };
const SEGMENT_LIMIT = 200;
const segmentColor = (d) => SEGMENT_COLORS[d.status] ?? "var(--idle)";
const percent = (value) => `${(value * 100).toFixed(3)}%`;

// One slice per item, in order: a failure in item 10 shows in the middle of the bar.
// With many items the bar becomes proportional and failures become marks at their
// position. It is a computed gradient, not one element per item.
function segmentedBar(items) {
  const n = items.length;
  const layers = [];
  if (n <= SEGMENT_LIMIT) {
    const stops = [];
    let start = 0;
    for (let i = 1; i <= n; i++) {
      if (i < n && segmentColor(items[i]) === segmentColor(items[start])) continue;
      stops.push(`${segmentColor(items[start])} ${percent(start / n)} ${percent(i / n)}`);
      start = i;
    }
    if (n > 1 && n <= 60) {
      // Thin dividers between slices.
      layers.push(`repeating-linear-gradient(to right, transparent 0 calc(${100 / n}% - 1px), var(--panel) calc(${100 / n}% - 1px) ${100 / n}%)`);
    }
    layers.push(`linear-gradient(to right, ${stops.join(", ")})`);
  } else {
    const count = (status) => items.filter((d) => d.status === status).length;
    const done = count("completed") / n;
    const running = done + count("running") / n;
    const ticks = [];
    let last = 0;
    items.forEach((d, i) => {
      if (d.status !== "failed") return;
      const from = Math.max(last, i / n);
      const to = Math.min(1, Math.max(from + 0.004, (i + 1) / n));
      ticks.push(`transparent ${percent(last)} ${percent(from)}`, `var(--bad) ${percent(from)} ${percent(to)}`);
      last = to;
    });
    if (ticks.length) layers.push(`linear-gradient(to right, ${ticks.join(", ")}, transparent ${percent(last)} 100%)`);
    layers.push(`linear-gradient(to right, var(--accent) 0 ${percent(done)}, var(--running) ${percent(done)} ${percent(running)}, var(--idle) ${percent(running)} 100%)`);
  }
  const completed = items.filter((d) => d.status === "completed").length;
  const active = items.some((d) => d.status === "running");
  const bar = h(
    "div",
    {
      class: `bar segbar ${active ? "active" : ""}`,
      style: `background:${layers.join(", ")}`,
      // Hovering over a slice shows the item.
      onmousemove: (e) => {
        const box = bar.getBoundingClientRect();
        const d = items[Math.min(n - 1, Math.max(0, Math.floor(((e.clientX - box.left) / box.width) * n)))];
        if (d) bar.title = `${items.indexOf(d) + 1}. ${nameOf(d)}: ${STATUS_TEXT[d.status] ?? d.status}`;
      },
    },
    h("span", {}, `${completed}/${n}`),
  );
  return bar;
}

function groupStatus(items) {
  const failed = items.filter((d) => d.status === "failed").length;
  const has = (status) => items.some((d) => d.status === status);
  const main = has("running") ? "running" : items.every((d) => d.status === "completed") ? "completed"
    : has("queued") ? "queued" : has("paused") ? "paused" : failed ? "failed" : "completed";
  const failures = failed ? tn("{n} failed", "{n} failed", failed) : "";
  const text = main === "failed" ? failures : [STATUS_TEXT[main], failures].filter(Boolean).join(", ");
  return { cls: failed ? "st-failed" : `st-${main}`, text };
}

function groupIcon(items) {
  const counts = new Map();
  for (const d of items) counts.set(kindOf(d), (counts.get(kindOf(d)) ?? 0) + 1);
  const [kind] = [...counts].sort((a, b) => b[1] - a[1])[0];
  return kindIcon(items.find((d) => kindOf(d) === kind));
}

// Cells of the group row. Columns that make no sense for a group stay empty.
function groupCell(column, group, members) {
  const items = members.length ? members : group.items;
  const sum = (pick) => items.reduce((total, d) => total + (pick(d) ?? 0), 0);
  const live = (d) => state.progress.get(d.id);
  const open = openGroups.has(group.id);
  switch (column.key) {
    case "name":
      return h("td", { class: "group-name", title: group.name },
        h("span", { class: "twist", title: open ? t("Collapse") : t("Expand") }, open ? "▾" : "▸"),
        groupIcon(items),
        h("span", { class: "group-title" }, group.name),
        h("span", { class: "group-count" }, tn("{n} item", "{n} items", items.length)));
    case "size":
      return h("td", {}, bytes(sum((d) => live(d)?.totalBytes ?? d.totalBytes)));
    case "progress":
      return h("td", {}, segmentedBar(items));
    case "speed": {
      if (!items.some((d) => d.status === "running")) return h("td");
      const fresh = (d) => d.status === "running" && live(d) && Date.now() - live(d).receivedAt < 3000;
      return h("td", {}, `${bytes(sum((d) => (fresh(d) ? live(d).speed : 0)))}/s`);
    }
    case "started": {
      const first = Math.min(...items.map((d) => d.startedAt ?? Infinity));
      return h("td", { title: date(Number.isFinite(first) ? first : null) }, shortDate(Number.isFinite(first) ? first : null));
    }
    case "finished": {
      const finished = items.every((d) => d.finishedAt) ? Math.max(...items.map((d) => d.finishedAt)) : null;
      return h("td", { title: date(finished) }, shortDate(finished));
    }
    case "status": {
      const { cls, text } = groupStatus(items);
      return h("td", { class: cls }, text);
    }
    case "folder": {
      const folders = new Set(items.map((d) => d.directory));
      const folder = folders.size === 1 ? [...folders][0] : "";
      return h("td", { title: folder }, folder);
    }
    default:
      return h("td");
  }
}

function groupRow(group, members, columns, filler) {
  const picked = group.items.every((d) => state.picked.has(d.id));
  return h(
    "tr",
    { class: `group ${picked ? "selected" : ""}`, "data-group": String(group.id) },
    columns.map((c) => groupCell(c, group, members)),
    filler ? h("td") : null,
  );
}

// Table row or Blocks card.
function groupAt(e) {
  const id = Number(e.target.closest?.("tr[data-group], .card[data-group]")?.dataset.group);
  return Number.isNaN(id) ? undefined : entries().find((x) => x.group?.id === id)?.group;
}

// Clicking a group selects all of its visible items.
function selectGroup(group, e = {}) {
  const ids = group.items.map((d) => d.id);
  if (e.ctrlKey || e.metaKey) {
    const all = ids.every((id) => state.picked.has(id));
    for (const id of ids) {
      if (all) state.picked.delete(id);
      else state.picked.add(id);
    }
  } else {
    state.picked = new Set(ids);
  }
  state.selected = ids[0] ?? null;
  state.cursor = state.selected;
  renderSelection();
}

async function retryFailed(groupId) {
  const failed = [...state.downloads.values()].filter((d) => d.groupId === groupId && d.status === "failed");
  for (const d of failed) await call("resume", { id: d.id });
}

function renderRows() {
  // Blocks view: draws cards instead of the table.
  if (renderView()) return;
  const list = visible();
  const columns = shown();
  const filler = columns.every((c) => widthOf(c) !== null);
  const row = (d, extra = "") => {
    const live = state.progress.get(d.id);
    return h(
      "tr",
      {
        class: `${state.picked.has(d.id) ? "selected" : ""} ${extra}`,
        "data-id": String(d.id),
      },
      columns.map((c) => c.cell(d, live)),
      filler ? h("td") : null,
    );
  };
  const members = groupMembers();
  const rows = entries(list).flatMap(({ download, group }) => {
    if (download) return [row(download)];
    return [
      groupRow(group, members.get(group.id) ?? [], columns, filler),
      ...(openGroups.has(group.id) ? group.items.map((d) => row(d, "in-group")) : []),
    ];
  });
  fill(document.getElementById("rows"), ...rows);
  document.getElementById("empty").hidden = list.length > 0;
  document.getElementById("more").hidden = state.filter.kind !== "history" || state.historyDone;
}

// The selected items shown in the current list, in its order.
function selection() {
  return visible().filter((d) => state.picked.has(d.id));
}

function select(id, e = {}) {
  if (e.shiftKey && state.selected !== null) {
    const ids = displayed().map((d) => d.id);
    const [a, b] = [ids.indexOf(state.selected), ids.indexOf(id)].sort((x, y) => x - y);
    if (a >= 0) {
      if (!e.ctrlKey) state.picked.clear();
      for (const each of ids.slice(a, b + 1)) state.picked.add(each);
      return renderSelection();
    }
  }
  if (e.ctrlKey || e.metaKey) {
    if (state.picked.has(id)) state.picked.delete(id);
    else state.picked.add(id);
  } else {
    state.picked = new Set([id]);
  }
  state.selected = id;
  state.cursor = id;
  renderSelection();
}

// List keyboard: arrows, Home/End and PgUp/PgDn move; with Shift they extend the
// selection from the anchor (`state.selected`), as in a file manager.
const NAV_KEYS = new Set(["ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);
// In Blocks view the left and right arrows also move (in the list they scroll the table).
const SIDE_KEYS = new Set(["ArrowLeft", "ArrowRight"]);
function moveSelection(key, shift) {
  if (view.mode === "blocks") return moveCard(key, shift);
  const ids = displayed().map((d) => d.id);
  if (!ids.length) return;
  const from = ids.indexOf(state.cursor ?? state.selected);
  const firstRow = document.querySelector("tr[data-id]");
  const page = Math.max(1, Math.floor((firstRow?.closest(".content")?.clientHeight ?? 400) / (firstRow?.offsetHeight || 33)) - 1);
  const step = { ArrowUp: -1, ArrowDown: 1, PageUp: -page, PageDown: page }[key];
  const to = key === "Home" ? 0 : key === "End" ? ids.length - 1
    : from < 0 ? 0 : Math.min(ids.length - 1, Math.max(0, from + step));
  const id = ids[to];
  if (shift && state.selected !== null && ids.includes(state.selected)) {
    const [a, b] = [ids.indexOf(state.selected), to].sort((x, y) => x - y);
    state.picked = new Set(ids.slice(a, b + 1));
    renderSelection();
  } else {
    select(id);
  }
  state.cursor = id;
  document.querySelector(`tr[data-id="${id}"], .card[data-id="${id}"]`)?.scrollIntoView({ block: "nearest" });
}

function selectAll() {
  const ids = visible().map((d) => d.id);
  state.picked = new Set(ids);
  state.selected ??= ids[0] ?? null;
  renderSelection();
}

function clearSelection() {
  state.picked.clear();
  state.selected = null;
  renderSelection();
}

function renderSelection() {
  renderRows();
  renderDetails();
  renderToolbar();
}

// With several selected, an action is allowed if it is allowed for any of them.
function allowedForAll(list) {
  const allowed = {};
  for (const d of list) {
    for (const [k, v] of Object.entries(allowedFor(d))) allowed[k] ||= !!v;
  }
  if (list.length > 1) {
    allowed.folder = false;
  }
  return allowed;
}

function allowedFor(d) {
  return {
    start: d && ["queued", "paused", "failed"].includes(d.status),
    pause: d && ["queued", "running"].includes(d.status),
    resume: d && ["paused", "failed"].includes(d.status),
    finish: d && d.status === "running" && state.progress.get(d.id)?.media?.stage === "recording",
    restart: d && d.status !== "running",
    remove: !!d,
    open: d && d.status === "completed",
    folder: !!d,
  };
}

function renderToolbar() {
  const allowed = allowedForAll(selection());
  for (const button of document.querySelectorAll("#toolbar [data-needs]")) {
    button.disabled = !allowed[button.dataset.action];
  }
}

/** Selection whose panel was closed with "×": it only reopens for another selection. */
let detailsClosed = "";

function detailsHeader(panel, key) {
  return h("div", { class: "details-head" },
    h("strong", {}, t("Details")),
    h("button", {
      class: "close", title: t("Close"), "aria-label": t("Close details"),
      onclick: () => { detailsClosed = key; panel.hidden = true; },
    }, "×"));
}

function renderDetails() {
  const panel = document.getElementById("details");
  const list = selection();
  const key = list.map((d) => d.id).join(",");
  if (key !== detailsClosed) detailsClosed = "";
  if (detailsClosed) {
    panel.hidden = true;
    return;
  }
  if (list.length > 1) {
    panel.hidden = false;
    const size = list.reduce((sum, d) => sum + (d.totalBytes ?? d.downloadedBytes ?? 0), 0);
    const count = (status) => list.filter((d) => d.status === status).length;
    fill(panel, detailsHeader(panel, key), h(
      "dl",
      {},
      h("dt", {}, t("Selected")), h("dd", {}, tn("{n} download", "{n} downloads", list.length)),
      h("dt", {}, t("Size")), h("dd", {}, bytes(size)),
      h("dt", {}, t("filter|Completed")), h("dd", {}, String(count("completed"))),
      h("dt", {}, t("In progress")), h("dd", {}, String(count("running"))),
    ));
    return;
  }
  const d = list[0];
  if (!d) {
    panel.hidden = true;
    return;
  }
  panel.hidden = false;
  const live = state.progress.get(d.id);
  const queue = state.queues.find((q) => q.id === d.queueId);
  const category = state.categories.find((c) => c.id === d.categoryId);
  const item = (label, value) => (value === null || value === undefined || value === "" ? [] : [h("dt", {}, label), h("dd", {}, value)]);
  const media = live?.media;
  const segments = live?.segments ?? [];
  fill(panel,
    detailsHeader(panel, key),
    h(
      "dl",
      {},
      item(t("URL"), d.url),
      item(t("Folder"), d.directory),
      item(t("File"), d.fileName),
      item(t("Downloaded"), t("{done} of {total}", { done: bytes(live?.downloadedBytes ?? d.downloadedBytes), total: bytes(live?.totalBytes ?? d.totalBytes) })),
      item(t("Protocol"), live?.httpVersion ?? d.httpVersion),
      item(t("Queue"), queue && defaultName(queue.name)),
      item(t("Category"), category && defaultName(category.name)),
      item(t("Priority"), d.priority ? String(d.priority) : ""),
      item(t("Connections"), d.connections ? String(d.connections) : ""),
      item(t("Limit"), d.speedLimit ? `${bytesToKb(d.speedLimit)} KB/s` : ""),
      item(t("Stage"), media ? STAGE_TEXT[media.stage] : ""),
      item(t("Segments"), media?.segmentsTotal ? t("{done} of {total}", { done: media.segmentsDone, total: media.segmentsTotal }) : ""),
      item(t("Recorded"), media?.recordedSeconds ? `${media.recordedSeconds} s` : ""),
      item("SHA-256", d.sha256),
      item(t("Created"), date(d.createdAt)),
      item(t("Started"), date(d.startedAt)),
      item(t("Completed"), date(d.finishedAt)),
      item(t("Error"), d.error),
    ),
    segments.length > 1
      ? h(
          "div",
          { class: "segments", title: t("Connections") },
          segments.map((s) => {
            const size = Math.max(1, s.end - s.start);
            const pct = Math.min(100, ((s.position - s.start) / size) * 100);
            return h("div", {}, h("i", { style: `width:${pct}%` }));
          }),
        )
      : null,
    d.status === "completed" || state.filter.kind === "history"
      ? null
      : h("div", { class: "row", style: "margin-top:8px" }, h("button", { onclick: () => propertiesDialog(d) }, t("Properties…"))),
  );
}

// ---------- actions ----------

async function act(action, options = {}) {
  const list = selection();
  const d = list.length === 1 ? list[0] : null;
  const simple = { start: "start", pause: "pause", resume: "resume", finish: "finish", restart: "restart" };
  if (simple[action]) {
    for (const each of list.filter((x) => allowedFor(x)[action])) await call(simple[action], { id: each.id });
    return;
  }
  switch (action) {
    case "add":
      return addDialog();
    case "remove":
      return list.length && removeDialog(list, options);
    case "open":
      for (const each of list.filter((x) => x.status === "completed").slice(0, 10)) await call("open_file", { id: each.id });
      return;
    case "folder":
      return d && call("open_folder", { id: d.id });
    case "pauseAll":
      return call("pause_all");
    case "resumeAll":
      return call("resume_all");
    case "settings":
      return settingsDialog();
    case "properties":
      return d && propertiesDialog(d);
    case "copyUrl":
      return list.length && navigator.clipboard.writeText(list.map((x) => x.url).join("\n"));
    case "move": {
      if (!d) return;
      const directory = await call("pick_folder");
      if (directory) await call("move_file", { id: d.id, directory });
      return;
    }
  }
}

// ---------- context menu ----------

const menu = document.getElementById("menu");

function contextMenu(clicked, x, y, group = null) {
  const list = selection();
  const many = list.length > 1;
  const d = many ? clicked : list[0] ?? clicked;
  const allowed = allowedForAll(list.length ? list : [d]);
  const entry = (label, glyph, run, enabled = true, extra = "") =>
    h("button", {
      class: `item ${extra}`,
      disabled: !enabled,
      onclick: () => {
        closeMenu();
        Promise.resolve(run()).catch((error) => showBanner("action", "bad", String(error)));
      },
    }, icon(glyph), h("span", {}, label));
  const sep = () => h("hr");
  const queues = state.queues.length > 1
    ? [sep(), h("div", { class: "title" }, t("Move to queue")),
       ...state.queues.map((q) => entry(defaultName(q.name), "queue", async () => {
         for (const each of (many ? list : [d]).filter((x) => x.queueId !== q.id)) await call("move_to_queue", { id: each.id, queueId: q.id });
       }, many || q.id !== d.queueId))]
    : [];
  fill(menu,
    entry(t("Open"), "open", () => act("open"), allowed.open, "strong"),
    entry(t("Open file location"), "folder", () => act("folder"), allowed.folder),
    sep(),
    entry(t("Start"), "start", () => act("start"), allowed.start),
    entry(t("Pause"), "pause", () => act("pause"), allowed.pause),
    entry(t("Resume"), "resume", () => act("resume"), allowed.resume),
    entry(t("Restart"), "restart", () => act("restart"), allowed.restart),
    group
      ? entry(t("Retry failed items"), "restart", () => retryFailed(group.id),
          [...state.downloads.values()].some((x) => x.groupId === group.id && x.status === "failed"))
      : null,
    sep(),
    entry(many ? t("Copy URLs") : t("Copy URL"), "link", () => act("copyUrl")),
    entry(t("Move file…"), "move", () => act("move"), !many && d.status === "completed"),
    ...queues,
    sep(),
    entry(many ? t("Remove {n}…", { n: list.length }) : t("Remove…"), "remove", () => act("remove"), true, "danger"),
    sep(),
    entry(t("Properties"), "info", () => act("properties"), !many),
  );
  menu.hidden = false;
  // Keeps the menu inside the window.
  const { width, height } = menu.getBoundingClientRect();
  menu.style.left = `${Math.min(x, innerWidth - width - 4)}px`;
  menu.style.top = `${Math.min(y, innerHeight - height - 4)}px`;
  menu.querySelector("button:not(:disabled)")?.focus();
}

function closeMenu() {
  menu.hidden = true;
}

document.addEventListener("mousedown", (e) => {
  if (!menu.hidden && !menu.contains(e.target)) closeMenu();
});
window.addEventListener("blur", closeMenu);
window.addEventListener("resize", closeMenu);

// ---------- dialogs ----------

const dialog = document.getElementById("dialog");

function openDialog(title, body, buttons, { wide = false } = {}) {
  dialog.className = wide ? "wide" : "";
  const form = h(
    "form",
    { method: "dialog", onsubmit: (e) => e.preventDefault() },
    dialogTitle(title),
    h("div", { class: "body" }, body),
    h("div", { class: "actions" }, buttons),
  );
  fill(dialog, form);
  if (!dialog.open) dialog.showModal();
  // When reused while open, the dialog does not apply autofocus again.
  form.querySelector("[autofocus]")?.focus();
  return form;
}

// Every dialog has an X: there is always a way back to the main screen.
function dialogTitle(title) {
  return h("div", { class: "title" },
    h("h3", {}, title),
    h("button", { type: "button", class: "close", title: t("Close (Esc)"), "aria-label": t("Close"), onclick: closeDialog }, "×"),
  );
}

function closeDialog() {
  dialog.close();
  fill(dialog);
}

function field(label, input) {
  return h("label", { class: input.type === "checkbox" ? "field check" : "field" }, input.type === "checkbox" ? [input, h("span", {}, label)] : [h("span", {}, label), input]);
}

function select_(options, value) {
  return h(
    "select",
    {},
    options.map(([v, label]) => h("option", { value: v, selected: String(v) === String(value ?? "") }, label)),
  );
}

function folderInput(value, placeholder = t("Default folder")) {
  const input = h("input", { value: value ?? "", placeholder });
  const pick = h("button", {
    type: "button",
    onclick: async () => {
      const chosen = await call("pick_folder");
      if (chosen) input.value = chosen;
    },
  }, t("Choose…"));
  return { input, row: h("div", { class: "row" }, h("label", { class: "field" }, h("span", {}, t("Folder")), input), pick) };
}

function queueOptions() {
  return [["", t("Default queue")], ...state.queues.map((q) => [q.id, defaultName(q.name)])];
}

function reportAdded(results) {
  const existing = results.filter((r) => r.result === "existing").length;
  const removed = results.filter((r) => r.result === "removed").length;
  if (existing) showBanner("added", "info", tn("{n} URL was already in the list.", "{n} URLs were already in the list.", existing));
  if (removed) showBanner("added-removed", "info", tn("{n} request was removed before finishing.", "{n} requests were removed before finishing.", removed));
  const created = results.find((r) => r.download);
  if (created) select(created.download.id);
}

const VIDEO_PAGE =
  /^https?:\/\/([^/]+\.)?(youtube\.com|youtu\.be|vimeo\.com|dailymotion\.com|twitch\.tv|tiktok\.com|instagram\.com|facebook\.com|x\.com|twitter\.com|soundcloud\.com|bandcamp\.com|mixcloud\.com|audiomack\.com|bilibili\.com|rumble\.com|kick\.com|open\.spotify\.com)\//i;
// Music sites: the switch starts on Audio. Deezer, Apple Music and Tidal use DRM
// and yt-dlp does not download them, but they are listed in case of a public link.
// For Spotify only the track data comes from there: the audio is searched on YouTube.
const SPOTIFY = /^https?:\/\/open\.spotify\.com\//i;
const MUSIC_PAGE =
  /^https?:\/\/([^/]+\.)?(music\.youtube\.com|soundcloud\.com|bandcamp\.com|mixcloud\.com|audiomack\.com|jamendo\.com|open\.spotify\.com|deezer\.com|music\.apple\.com|tidal\.com)\//i;
const MANIFEST = /\.(m3u8|mpd)(\?|#|$)/i;
const BATCH_LIMIT = 200;

// Items added together appear as a group. The key joins the parts of a batch
// larger than BATCH_LIMIT; a single item does not become a group.
function newGroup(name, count) {
  return count > 1 ? { name, key: crypto.randomUUID() } : null;
}

// YouTube playlist inside a video link ("watch?v=...&list=...").
function playlistOf(address) {
  try {
    const url = new URL(address);
    const list = url.searchParams.get("list");
    // Mixes (RD...) are endless lists generated by YouTube: they stay a single video.
    if (!list || list.startsWith("RD") || !/(^|\.)youtube\.com$/i.test(url.hostname) || url.pathname === "/playlist") return null;
    return `https://www.youtube.com/playlist?list=${encodeURIComponent(list)}`;
  } catch {
    return null;
  }
}

// A single place to add: the dialog adapts to what was pasted (a file, several
// files, a video page, a playlist or an HLS/DASH manifest).
// `asPage`: the extension sent the URL as a video page, even outside the known sites.
// `format`: quality already chosen in the extension, checked when the list appears.
function addDialog(prefill = "", { asPage = false, format = null } = {}) {
  const urls = h("textarea", { rows: 3, placeholder: t("Link to a file, video, playlist or stream (.m3u8/.mpd). Several files: one per line.") });
  urls.value = prefill;
  const folder = folderInput("", t("Default folder (or the category's)"));
  // A name without a leading slash or drive goes inside the default folder; the backend does the same.
  const folderHint = h("p", { class: "hint" });
  const showFolder = async () => {
    const typed = folder.input.value.trim();
    const base = (await defaults).defaultDirectory || t("Downloads folder");
    const sep = navigator.userAgent.includes("Windows") ? "\\" : "/";
    const native = (path) => path.replace(/[\\/]+/g, sep);
    const absolute = /^([a-zA-Z]:|[\\/])/.test(typed);
    folderHint.textContent = !typed
      ? t("Empty: uses the default folder or the file's category folder.")
      : absolute
        ? t("Full path: {path}", { path: native(typed) })
        : t("Saved in: {path} (start with \\ or / or C:\\ for a full path)", { path: `${native(base).replace(/[\\/]+$/, "")}${sep}${native(typed)}` });
  };
  folder.input.addEventListener("input", showFolder);
  const name = h("input", { placeholder: t("Automatic") });
  const queue = select_(queueOptions(), "");
  const paused = h("input", { type: "checkbox" });
  const sha = h("input", { placeholder: t("Optional") });
  const user = h("input", { autocomplete: "off" });
  const pass = h("input", { type: "password", autocomplete: "off" });
  const source = h("div", { class: "source" });
  const nameRow = field(t("File name"), name);
  const fileOnly = h("div", { class: "body", style: "padding:0" },
    h("div", { class: "row" }, field(t("Username"), user), field(t("Password"), pass)),
    field(t("Expected SHA-256"), sha),
  );
  const add = h("button", { type: "button", class: "primary" }, t("Download"));
  const failure = h("p", { class: "alert bad", hidden: true });
  // Final format defaults; analyzing the page takes longer than this.
  const defaults = call("settings").catch(() => ({}));

  // `mode` says what the Download button does; `choose` builds the media options.
  let mode = "file";
  let choose = null;
  let analyzed = "";
  let turn = 0;
  // "watch?v=...&list=..." links the user asked to download as a single video.
  const single = new Set();

  const show = (next, ...content) => {
    mode = next;
    fill(source, ...content);
    nameRow.hidden = mode === "batch" || mode === "playlist";
    fileOnly.hidden = mode !== "file" && mode !== "batch";
    add.disabled = mode === "busy" || mode === "error";
    add.textContent = mode === "playlist" ? t("Download selected") : t("Download");
  };

  const lines = () => urls.value.split(/\s+/).map((u) => u.trim()).filter(Boolean);

  const analyze = async (address, asPage) => {
    // Video inside a playlist: opens the whole playlist, with a way back to the single video.
    const playlist = single.has(address) ? null : playlistOf(address);
    const target = playlist ?? address;
    const mine = ++turn;
    analyzed = address;
    show("busy", h("p", { class: "hint" }, SPOTIFY.test(address)
      ? t("Looking for the tracks on YouTube… (a large playlist takes up to a minute)")
      : t("Analyzing… (video pages take a few seconds)")));
    let pageError = null;
    if (!MANIFEST.test(address) || asPage) {
      try {
        const info = await invoke("inspect_page", { url: target });
        if (mine !== turn) return;
        const settings = await defaults;
        if (mine !== turn) return;
        if (info.entries?.length) {
          showPlaylist(info, settings, target);
          if (playlist) {
            source.prepend(h("button", { type: "button", class: "link", onclick: () => { single.add(address); analyzed = ""; analyze(address, asPage); } }, t("Download only the video in this link")));
          }
          return;
        }
        choose = renderPageChoices(source, info, settings, address, address === prefill.trim() ? format : null);
        if (!choose) return show("error", ...source.childNodes);
        const extra = single.has(address)
          ? h("button", { type: "button", class: "link", onclick: () => { single.delete(address); analyzed = ""; analyze(address, asPage); } }, t("Show the whole playlist"))
          : null;
        return show("page", ...source.childNodes, extra);
      } catch (error) {
        if (mine !== turn) return;
        pageError = String(error);
        if (asPage) return show("error", h("p", { class: "alert bad" }, t("No video found: {error}", { error: pageError })));
      }
    }
    const [info, ffmpeg] = await Promise.allSettled([
      invoke("inspect", { url: address, credentials: { headers: [] } }),
      invoke("check_ffmpeg"),
    ]);
    if (mine !== turn) return;
    if (info.status === "rejected") {
      const text = pageError ?? String(info.reason);
      const drm = /protected|protegido|DRM/i.test(text);
      return show("error",
        h("p", { class: "alert bad" }, drm ? t("This content has DRM and cannot be downloaded. AIDM does not bypass protections.") : t("Could not analyze: {error}", { error: text })),
      );
    }
    choose = renderMediaChoices(source, info.value, ffmpeg);
    show("media", ...source.childNodes);
  };

  const showPlaylist = (info, settings, address) => {
    const boxes = info.entries.map((entry, index) =>
      h("input", { type: "checkbox", checked: true, "data-index": index }),
    );
    const count = h("span", { class: "hint" });
    // Footer: how many, approximate size (from the rate table) and total duration.
    const recount = () => {
      const picked = info.entries.filter((_, i) => boxes[i].checked);
      const n = picked.length;
      const seconds = picked.reduce((sum, entry) => sum + (entry.durationSeconds || 0), 0);
      const unknown = picked.filter((entry) => !entry.durationSeconds).length;
      const parts = [t("{n} of {total} selected", { n, total: boxes.length })];
      if (seconds) {
        parts.push(
          t("about {size}", { size: bytes(estimateSize(seconds, quality.value, output.value())) }),
          isAudioFormat(quality.value) ? t("{duration} of audio", { duration: hoursOf(seconds) }) : t("{duration} of video", { duration: hoursOf(seconds) }),
        );
      }
      if (unknown && seconds) parts.push(t("{n} without a duration, left out of the estimate", { n: unknown }));
      count.textContent = parts.join(" · ");
      add.disabled = n === 0;
    };
    const all = h("input", { type: "checkbox", checked: true, onchange: () => { boxes.forEach((b) => (b.checked = all.checked)); recount(); } });
    const list = h(
      "div",
      { class: "choices tall", onchange: recount },
      info.entries.map((entry, index) =>
        h("label", { title: entry.source ? `YouTube: ${entry.source}` : null }, boxes[index], `${index + 1}. ${entry.title}`, entry.durationSeconds ? h("small", {}, minutesOf(entry.durationSeconds)) : null),
      ),
    );
    const quality = h("select");
    const output = outputPicker(settings);
    const kind = kindSwitch(info.formats, address, (formats) => {
      fill(quality, ...formats.map((f) => h("option", { value: f.format }, f.label)));
      // A single quality (audio often has only "Audio only"): nothing to choose.
      quality.disabled = formats.length === 1;
      output.update(quality.value);
      recount();
    });
    quality.addEventListener("change", () => { output.update(quality.value); recount(); });
    // The final format buttons change the rate (e.g. MP3 is larger than the original audio).
    output.row.addEventListener("click", recount);
    choose = () => ({ quality: quality.value, output: output.value(), title: info.title, picked: boxes.filter((b) => b.checked).map((b) => info.entries[Number(b.dataset.index)]) });
    const spotify = SPOTIFY.test(address);
    const missing = info.missing?.length
      ? h("details", { class: "hint" },
        h("summary", {}, tn("{n} track with no match on YouTube", "{n} tracks with no match on YouTube", info.missing.length)),
        h("ul", {}, info.missing.map((title) => h("li", {}, title))))
      : null;
    show("playlist",
      h("p", { class: "hint" }, spotify ? `Spotify: ${info.title}` : `Playlist: ${info.title}`),
      spotify
        ? h("p", { class: "hint" }, t("Spotify uses DRM: each track is downloaded from YouTube, from the video with the closest duration. Hover over a track to see the chosen video."))
        : null,
      missing,
      kind.row,
      h("div", { class: "row" }, field(t("Quality (applies to all)"), quality), h("label", { class: "field check" }, all, h("span", {}, t("All")))),
      output.row,
      list,
      count,
    );
    recount();
  };

  // Decides from the pasted text; only pages and manifests need analysis.
  const detect = () => {
    const list = lines();
    choose = null;
    if (list.length === 0) {
      turn++;
      analyzed = "";
      return show("file", h("p", { class: "hint" }, t("Paste a URL. Videos and playlists show their qualities here.")));
    }
    if (list.length > 1) {
      turn++;
      analyzed = "";
      return show("batch", h("p", { class: "hint" }, t("{n} URLs: each one becomes a file download.", { n: list.length })));
    }
    const address = list[0];
    if (address === analyzed && mode !== "file") return;
    if (VIDEO_PAGE.test(address) || MANIFEST.test(address)) return analyze(address, false);
    turn++;
    analyzed = "";
    show("file",
      h("p", { class: "hint" }, t("File download.")),
      /^https?:\/\//i.test(address)
        ? h("button", { type: "button", class: "link", onclick: () => analyze(address, true) }, t("Is it a page with a video? Look for videos in it"))
        : null,
    );
  };

  let timer = null;
  urls.addEventListener("input", () => {
    clearTimeout(timer);
    timer = setTimeout(detect, 500);
  });

  const base = () => ({
    directory: optionalText(folder.input.value),
    queueId: optionalNumber(queue.value),
    paused: paused.checked,
  });

  const submit = async () => {
    clearTimeout(timer);
    const list = lines();
    if (!list.length) return urls.focus();
    if (list.length === 1 && list[0] !== analyzed && (VIDEO_PAGE.test(list[0]) || MANIFEST.test(list[0]))) return detect();
    if (mode === "busy" || mode === "error") return;
    failure.hidden = true;
    add.disabled = true;
    try {
      let results;
      if (mode === "playlist") {
        const { quality, output, title, picked } = choose();
        // A playlist becomes a group, with the same name in every part.
        const group = newGroup(title || "Playlist", picked.length);
        const items = picked.map((entry) => ({ ...base(), url: entry.url, fileName: entry.fileName ?? null, media: { pageFormat: quality, pageOutput: output }, group }));
        results = [];
        for (let i = 0; i < items.length; i += BATCH_LIMIT) {
          results.push(...(await call("add_batch", { items: items.slice(i, i + BATCH_LIMIT) })));
        }
      } else if (mode === "page" || mode === "media") {
        results = [await call("add", { new: { ...base(), url: list[0], fileName: optionalText(name.value), media: choose() } })];
      } else {
        const credentials = { headers: [], username: optionalText(user.value), password: optionalText(pass.value) };
        if (list.length === 1) {
          results = [await call("add", { new: { ...base(), credentials, url: list[0], fileName: optionalText(name.value), sha256: optionalText(sha.value) } })];
        } else {
          results = [];
          const group = newGroup(t("{n} URLs", { n: list.length }), list.length);
          for (let i = 0; i < list.length; i += BATCH_LIMIT) {
            const items = list.slice(i, i + BATCH_LIMIT).map((url) => ({ ...base(), credentials, url, group }));
            results.push(...(await call("add_batch", { items })));
          }
        }
      }
      closeDialog();
      reportAdded(results);
    } catch (error) {
      // The top banner is hidden behind the dialog: the error shows here too.
      failure.textContent = t("Could not add: {error}", { error });
      failure.hidden = false;
      add.disabled = false;
    }
  };
  add.addEventListener("click", submit);

  openDialog(
    t("Add download"),
    [
      field(t("URL"), urls),
      source,
      folder.row,
      folderHint,
      h("div", { class: "row" }, nameRow, field(t("Queue"), queue)),
      fileOnly,
      field(t("Add paused"), paused),
      failure,
    ],
    [h("button", { type: "button", onclick: closeDialog }, t("Cancel")), add],
    { wide: true },
  );
  urls.focus();
  if (asPage && prefill && !VIDEO_PAGE.test(prefill) && !MANIFEST.test(prefill)) analyze(prefill.trim(), true);
  else detect();
}

function minutesOf(seconds) {
  const s = Math.round(seconds);
  const hours = Math.floor(s / 3600);
  const mm = String(Math.floor((s % 3600) / 60)).padStart(hours ? 2 : 1, "0");
  const ss = String(s % 60).padStart(2, "0");
  return hours ? `${hours}:${mm}:${ss}` : `${mm}:${ss}`;
}

// Total duration in the playlist footer: "2 h 05 min" or "15 min".
function hoursOf(seconds) {
  const minutes = Math.round(seconds / 60);
  if (minutes < 1) return t("less than 1 min");
  const hours = Math.floor(minutes / 60);
  return hours ? `${hours} h ${String(minutes % 60).padStart(2, "0")} min` : `${minutes} min`;
}

// Typical rates in kb/s (video plus audio) to estimate the size of a playlist
// without querying each video. It is only an approximation.
const VIDEO_RATES = [[2160, 20000], [1440, 9000], [1080, 3000], [720, 1500], [480, 800], [360, 500], [240, 300], [0, 150]];
const BEST_RATE = 5000;
const AUDIO_RATES = { auto: 130, m4a: 130, opus: 130, mp3: 256 };

function rateOf(format, output) {
  if (isAudioFormat(format)) return AUDIO_RATES[output] ?? AUDIO_RATES.auto;
  const height = Number(/height<?=(\d+)/.exec(format ?? "")?.[1]);
  if (!height) return BEST_RATE;
  return VIDEO_RATES.find(([min]) => height >= min)[1];
}

// Approximate bytes for `seconds` of media at the chosen quality and final format.
function estimateSize(seconds, format, output) {
  return (seconds * rateOf(format, output) * 1000) / 8;
}

function trackLabel(parts) {
  return parts.filter(Boolean).join(" · ");
}

// Final formats for pages (yt-dlp). The values follow `PAGE_OUTPUTS` in Rust.
const VIDEO_OUTPUTS = [["auto", t("Automatic (MP4 or MKV)")], ["mp4", "MP4"], ["mkv", "MKV"]];
const AUDIO_OUTPUTS = [["auto", t("Original, no conversion")], ["m4a", "M4A (AAC)"], ["mp3", "MP3"], ["opus", "Opus"]];
const OUTPUT_HINTS = {
  "video:auto": t("Merges video and audio into MP4 when the codecs allow it, otherwise into MKV. No re-encoding."),
  "video:mp4": t("Always .mp4, only changing the container (no re-encoding, no loss). Video in H.264, VP9 or AV1 and audio in AAC or Opus, as the site delivers them. Older players may not open VP9/AV1."),
  "video:mkv": t("Always .mkv, only changing the container (no re-encoding, no loss). Accepts any codec."),
  "audio:auto": t("The track as the site delivers it, with no conversion. On YouTube it is usually AAC in .m4a (about 128 kb/s) or Opus in .webm."),
  "audio:m4a": t("AAC audio in .m4a. No conversion when the site already delivers AAC (YouTube); otherwise it converts."),
  "audio:mp3": t("Converts to high-quality VBR MP3 (about 220 to 260 kb/s). Takes longer and loses a little quality, but plays on any device."),
  "audio:opus": t("Opus audio in .opus. No conversion when the site already delivers Opus (YouTube)."),
};

// Short labels for the "Final format" buttons; the long text goes in the hint.
const OUTPUT_CHIPS = { "video:auto": t("Automatic"), "audio:auto": t("Original") };

// "Final format" as buttons, switching between video and audio with the quality.
function outputPicker(settings) {
  const chips = h("div", { class: "chips", role: "radiogroup", "aria-label": t("Final format") });
  const hint = h("p", { class: "hint" });
  let audio = null;
  let value = "auto";
  const key = (v) => `${audio ? "audio" : "video"}:${v}`;
  const choose = (v) => {
    value = v;
    for (const chip of chips.children) {
      const on = chip.dataset.value === v;
      chip.classList.toggle("on", on);
      chip.setAttribute("aria-checked", String(on));
    }
    hint.textContent = OUTPUT_HINTS[key(v)] ?? "";
  };
  const update = (format) => {
    const now = isAudioFormat(format);
    if (now === audio) return;
    audio = now;
    const options = audio ? AUDIO_OUTPUTS : VIDEO_OUTPUTS;
    const wanted = audio ? settings?.pageAudioOutput : settings?.pageVideoOutput;
    fill(chips, ...options.map(([v, label]) =>
      h("button", { type: "button", role: "radio", "data-value": v, title: label, onclick: () => choose(v) }, OUTPUT_CHIPS[key(v)] ?? label.replace(/ \(.*\)$/, "")),
    ));
    choose(options.some(([v]) => v === wanted) ? wanted : "auto");
  };
  const row = h("div", { class: "field" }, h("span", {}, t("Final format (conversion)")), chips, hint);
  return { row, update, value: () => value };
}

// Video | Audio switch for a page's qualities. Splits `formats` by selector
// ("ba..." is audio only), starts on Audio for music sites (or when there is no
// video) and calls `onChange` with the qualities of the chosen side.
function kindSwitch(formats, address, onChange, preferred = null) {
  const sides = {
    video: formats.filter((f) => !isAudioFormat(f.format)),
    audio: formats.filter((f) => isAudioFormat(f.format)),
  };
  let current = (MUSIC_PAGE.test(address ?? "") && sides.audio.length) || !sides.video.length ? "audio" : "video";
  if (preferred && formats.some((f) => f.format === preferred)) current = isAudioFormat(preferred) ? "audio" : "video";
  const buttons = {};
  const pick = (side) => {
    if (!sides[side].length) return;
    current = side;
    for (const [name, button] of Object.entries(buttons)) {
      button.classList.toggle("on", name === side);
      button.setAttribute("aria-checked", String(name === side));
    }
    onChange(sides[side]);
  };
  for (const [side, label, glyph] of [["video", t("Video"), "media"], ["audio", t("Audio"), "music"]]) {
    buttons[side] = h("button", { type: "button", role: "radio", disabled: !sides[side].length, onclick: () => pick(side) }, icon(glyph), h("span", {}, label));
  }
  const row = h("div", { class: "segmented", role: "radiogroup", "aria-label": t("Download as") }, buttons.video, buttons.audio);
  pick(current);
  return { row, value: () => current };
}

function isAudioFormat(format) {
  return String(format ?? "").startsWith("ba");
}

// Qualities of a page (yt-dlp); returns the function that builds `MediaOptions`.
function renderPageChoices(root, page, settings, address, preferred = null) {
  if (!page.formats.length) {
    fill(root, h("p", { class: "alert bad" }, t("No quality available for this URL.")));
    return null;
  }
  const choices = h("div", { class: "choices" });
  const output = outputPicker(settings);
  let shown = page.formats;
  const picked = () => choices.querySelector("input[name=pageFormat]:checked")?.value ?? shown[0].format;
  const kind = kindSwitch(page.formats, address, (formats) => {
    shown = formats;
    const marked = formats.some((f) => f.format === preferred) ? preferred : formats[0].format;
    fill(choices, ...formats.map((f) =>
      h(
        "label",
        {},
        h("input", { type: "radio", name: "pageFormat", value: f.format, checked: f.format === marked, disabled: formats.length === 1 }),
        [f.label, f.size && t("about {size}", { size: bytes(f.size) }), f.container].filter(Boolean).join(" · "),
      ),
    ));
    output.update(picked());
  }, preferred);
  choices.addEventListener("change", () => output.update(picked()));
  fill(root, h("p", { class: "hint" }, page.title), kind.row, h("div", { class: "field" }, h("span", {}, t("Quality")), choices), output.row);
  return () => ({ pageFormat: picked(), pageOutput: output.value() });
}

// Draws the choices and returns a function that builds `MediaOptions`.
function renderMediaChoices(root, info, ffmpeg) {
  const warnings = [];
  if (ffmpeg.status === "rejected") {
    warnings.push(h("p", { class: "alert warn" }, t("ffmpeg not found. Without it, separate video and audio cannot be merged and subtitles cannot be embedded. Reinstall the app to restore it.")));
  }
  if (info.live) {
    warnings.push(h("p", { class: "alert warn" }, t("Live stream: recording starts now and continues until you stop it or until the limit below.")));
  }
  const group = (nameAttr, items, type = "radio") =>
    h(
      "div",
      { class: "choices" },
      items.map(([value, label, checked]) =>
        h("label", {}, h("input", { type, name: nameAttr, value, checked }), label),
      ),
    );
  const videos = group("video", [
    ["auto", t("Best quality"), true],
    ...info.videos.map((v) => [
      `id:${v.id}`,
      trackLabel([
        v.height ? `${v.height}p` : v.width ? `${v.width}px` : v.id,
        v.fps ? `${Math.round(v.fps)} fps` : null,
        v.bandwidth ? `${(v.bandwidth / 1e6).toFixed(1)} Mb/s` : null,
        v.codecs,
      ]),
      false,
    ]),
    ["none", t("No video (audio only)"), false],
  ]);
  const audios = info.audios.length
    ? group("audio", [
        ["auto", t("Default audio"), true],
        ...info.audios.map((a) => [`id:${a.id}`, trackLabel([a.name, a.language, a.channels ? t("{n} channels", { n: a.channels }) : null, a.codecs]), false]),
        ["none", t("No audio"), false],
      ])
    : null;
  const subtitles = info.subtitles.length
    ? group(
        "subtitle",
        info.subtitles.map((s) => [s.id, trackLabel([s.name, s.language, s.forced ? t("forced") : null]), false]),
        "checkbox",
      )
    : null;
  const output = select_([["embedded", t("Embedded in the video")], ["separate", t("Separate .vtt files")]], "embedded");
  const maxMinutes = h("input", { type: "number", min: "1", placeholder: t("No limit") });
  const duration = info.durationSeconds ? ` · ${Math.round(info.durationSeconds / 60)} min` : "";
  fill(root,
    warnings,
    h("p", { class: "hint" }, `${info.live ? t("{kind} live", { kind: info.kind.toUpperCase() }) : info.kind.toUpperCase()}${duration}`),
    h("div", { class: "field" }, h("span", {}, t("Video")), videos),
    audios && h("div", { class: "field" }, h("span", {}, t("Audio")), audios),
    subtitles && h("div", { class: "field" }, h("span", {}, t("Subtitles")), subtitles, field(t("Subtitle output"), output)),
    info.live ? field(t("Record at most (minutes)"), maxMinutes) : null,
  );
  const choice = (value) => {
    if (!value || value === "auto") return { type: "auto" };
    if (value === "none") return { type: "none" };
    return { type: "id", id: value.slice(3) };
  };
  const picked = (nameAttr) => root.querySelector(`input[name=${nameAttr}]:checked`)?.value;
  return () => {
    const minutes = optionalNumber(maxMinutes.value);
    return {
      video: choice(picked("video")),
      audio: choice(picked("audio")),
      subtitles: [...root.querySelectorAll("input[name=subtitle]:checked")].map((i) => i.value),
      subtitleOutput: output.value,
      maxLiveSeconds: info.live && minutes ? minutes * 60 : null,
    };
  };
}

// Shift+Delete opens it with "Also delete the files" already checked.
function removeDialog(list, { deleteFiles = false } = {}) {
  const files = h("input", { type: "checkbox", checked: deleteFiles });
  const many = list.length > 1;
  openDialog(
    many ? t("Remove downloads") : t("Remove download"),
    [h("p", {}, many ? t("Remove {n} downloads from the list?", { n: list.length }) : t("Remove “{name}” from the list?", { name: nameOf(list[0]) })),
     field(t("Also delete the files from disk"), files)],
    [
      h("button", { type: "button", onclick: closeDialog }, t("Cancel")),
      h("button", {
        class: "primary danger",
        // Delete (or Shift+Delete) then Enter removes: focus starts here, not on the X.
        autofocus: true,
        onclick: async (e) => {
          e.target.disabled = true;
          try {
            for (const each of list) await call("remove", { id: each.id, deleteFiles: files.checked });
          } finally {
            closeDialog();
          }
        },
      }, t("Remove")),
    ],
  );
}

function infoDialog(d) {
  const rows = [
    [t("File"), nameOf(d)],
    [t("Folder"), d.directory],
    [t("Size"), bytes(d.totalBytes ?? d.downloadedBytes)],
    [t("URL"), d.url],
    [t("Protocol"), d.httpVersion],
    ["SHA-256", d.sha256],
    [t("Created"), date(d.createdAt)],
    [t("Started"), date(d.startedAt)],
    [t("Completed"), date(d.finishedAt)],
  ].filter(([, v]) => v);
  openDialog(
    t("Properties"),
    h("dl", { class: "info" }, rows.map(([k, v]) => [h("dt", {}, k), h("dd", {}, v)])),
    [h("button", { type: "button", class: "primary", onclick: closeDialog }, t("Close"))],
  );
}

function propertiesDialog(d) {
  if (d.status === "completed") return infoDialog(d);
  const url = h("input", { value: d.url });
  const priority = h("input", { type: "number", value: String(d.priority) });
  const connections = h("input", { type: "number", min: "1", max: "32", value: d.connections ?? "", placeholder: t("Default") });
  const limit = h("input", { type: "number", min: "0", value: bytesToKb(d.speedLimit), placeholder: t("No limit") });
  const protocol = select_(PROTOCOLS, d.protocol ?? "");
  const queue = select_(state.queues.map((q) => [q.id, defaultName(q.name)]), d.queueId);
  const submit = async () => {
    if (url.value.trim() !== d.url) await call("replace_url", { id: d.id, url: url.value.trim(), credentials: { headers: [] } });
    const prio = Number(priority.value) || 0;
    if (prio !== d.priority) await call("set_priority", { id: d.id, priority: prio });
    await call("set_limits", { id: d.id, connections: optionalNumber(connections.value), speedLimit: kbToBytes(limit.value) });
    await call("set_protocol", { id: d.id, protocol: optionalText(protocol.value) });
    if (Number(queue.value) !== d.queueId) await call("move_to_queue", { id: d.id, queueId: Number(queue.value) });
    closeDialog();
  };
  openDialog(
    t("Properties"),
    [
      field(t("URL (replace it when the link expires)"), url),
      h("div", { class: "row" }, field(t("Priority"), priority), field(t("Queue"), queue)),
      h("div", { class: "row" }, field(t("Connections"), connections), field(t("Limit (KB/s)"), limit), field(t("Protocol"), protocol)),
    ],
    [h("button", { type: "button", onclick: closeDialog }, t("Cancel")), h("button", { class: "primary", onclick: submit }, t("Save"))],
  );
}

// ---------- settings ----------

async function settingsDialog(tab = "general") {
  const tabs = [
    ["general", t("General"), generalTab],
    ["network", t("Proxy and certificates"), networkTab],
    ["queues", t("Queues"), queuesTab],
    ["categories", t("Categories"), categoriesTab],
    ["rules", t("Server rules"), rulesTab],
    ["quotas", t("Quotas"), quotasTab],
  ];
  const body = h("div", { class: "body" });
  const bar = h(
    "div",
    { class: "tabs" },
    tabs.map(([key, label]) => h("button", { type: "button", class: key === tab ? "active" : "", onclick: () => settingsDialog(key) }, label)),
  );
  dialog.className = "wide";
  fill(dialog,
    h(
      "form",
      { method: "dialog", onsubmit: (e) => e.preventDefault() },
      dialogTitle(t("Settings")),
      bar,
      body,
      h(
        "div",
        { class: "actions" },
        h("button", { type: "button", title: t("Saves the settings to a file, without passwords"), onclick: exportSettings }, t("Export...")),
        h("button", { type: "button", class: "push", title: t("Loads the settings from an exported file"), onclick: () => importSettings(tab) }, t("Import...")),
        h("button", { type: "button", onclick: closeDialog }, t("Close")),
      ),
    ),
  );
  if (!dialog.open) dialog.showModal();
  await tabs.find(([key]) => key === tab)[2](body);
}

// ---------- export and import settings ----------

async function exportSettings() {
  const path = await call("export_settings");
  if (path) showBanner("settings-file", "info", t("Settings exported to {path}. Passwords and tokens were not included.", { path }));
}

function importCounts(label, counts) {
  if (!counts.created && !counts.updated) return null;
  return h("li", {}, t("{label}: {created} new, {updated} updated.", { label, created: counts.created, updated: counts.updated }));
}

async function importSettings(tab) {
  const preview = await call("preview_settings_import");
  if (!preview) return;
  const s = preview.summary;
  const items = [
    s.settings && h("li", {}, t("General, proxy and certificates: replaced by the ones in the file.")),
    preview.prefs && h("li", {}, t("Interface preferences: replaced by the ones in the file.")),
    importCounts(t("Queues"), s.queues),
    importCounts(t("Categories"), s.categories),
    importCounts(t("Server rules"), s.rules),
    importCounts(t("Quotas"), s.quotas),
  ].filter(Boolean);
  const apply = async () => {
    await call("import_settings", { path: preview.path });
    showBanner("settings-file", "info", t("Settings imported."));
    await settingsDialog(tab);
  };
  openDialog(
    t("Import settings"),
    [
      h("p", { class: "hint" }, t("File: {path}", { path: preview.path })),
      items.length ? h("ul", {}, items) : h("p", {}, t("The file contains no settings.")),
      h("p", {}, t("Items with the same name (or the same server) are updated; new ones are created. Nothing is deleted.")),
      h("p", { class: "hint" }, s.rulesWithoutPassword
        ? tn("Passwords not included: {n} rule with a username will need its password again.", "Passwords not included: {n} rules with a username will need their password again.", s.rulesWithoutPassword)
        : t("Passwords and tokens are not part of the file.")),
      s.warnings.length ? h("ul", { class: "hint" }, s.warnings.map((warning) => h("li", {}, warning))) : null,
    ],
    [
      h("button", { type: "button", onclick: () => settingsDialog(tab) }, t("Cancel")),
      h("button", { type: "button", class: "primary", onclick: apply }, t("Import")),
    ],
    { wide: true },
  );
}

async function generalTab(root) {
  const [settings, prefs, autostart] = await Promise.all([call("settings"), call("prefs"), call("autostart").catch(() => false)]);
  const folder = folderInput(settings.defaultDirectory, t("User's Downloads folder"));
  const tempMode = select_([["beside", t("Next to the destination (hidden .aidm-… folder)")], ["fixed", t("Fixed folder")]], settings.tempDir ? "fixed" : "beside");
  const tempFolder = folderInput(settings.tempDir, t("Folder for temporary files"));
  fill(tempFolder.row.querySelector(".field > span"), t("Temporary folder"));
  const syncTemp = () => { tempFolder.row.hidden = tempMode.value !== "fixed"; };
  tempMode.addEventListener("change", syncTemp);
  syncTemp();
  const counts = [...new Set([1, ...Array.from({ length: 16 }, (_, i) => (i + 1) * 2), settings.connections])].sort((a, b) => a - b);
  const connections = select_(counts.map((n) => [n, String(n)]), settings.connections);
  const protocol = select_(PROTOCOLS.slice(1), settings.protocol);
  const limit = h("input", { type: "number", min: "0", value: bytesToKb(settings.speedLimit), placeholder: t("No limit") });
  const total = h("input", { type: "number", min: "0", value: bytesToKb(settings.totalSpeedLimit), placeholder: t("No limit") });
  const retries = h("input", { type: "number", min: "0", value: String(settings.maxRetries) });
  const videoOutput = select_(VIDEO_OUTPUTS, settings.pageVideoOutput ?? "mp4");
  const audioOutput = select_(AUDIO_OUTPUTS, settings.pageAudioOutput ?? "auto");
  const notifications = h("input", { type: "checkbox", checked: prefs.notifications });
  const clipboard = h("input", { type: "checkbox", checked: prefs.clipboard });
  const tray = h("input", { type: "checkbox", checked: prefs.closeToTray });
  const minimize = h("input", { type: "checkbox", checked: prefs.minimizeToTray ?? true });
  const confirmPage = h("input", { type: "checkbox", checked: prefs.confirmPage ?? true });
  const trayThumbnails = h("input", { type: "checkbox", checked: prefs.trayThumbnails ?? true });
  const start = h("input", { type: "checkbox", checked: autostart });
  // Language names stay in their own language.
  const language = select_([["auto", t("Automatic (system)")], ["en", "English"], ["pt-BR", "Português (Brasil)"]], prefs.language ?? "auto");
  const status = h("span", { class: "hint" });
  const save = async () => {
    const tempDir = tempMode.value === "fixed" ? optionalText(tempFolder.input.value) : null;
    status.classList.remove("bad");
    if (tempMode.value === "fixed" && !tempDir) {
      status.classList.add("bad");
      status.textContent = t("Choose the temporary folder.");
      return;
    }
    // The error shows next to the button: the top banner is behind this dialog.
    const saved = await invoke("save_settings", {
      settings: {
        ...settings,
        tempDir,
        defaultDirectory: optionalText(folder.input.value),
        connections: Number(connections.value),
        protocol: protocol.value,
        speedLimit: kbToBytes(limit.value),
        totalSpeedLimit: kbToBytes(total.value),
        maxRetries: optionalNumber(retries.value) ?? settings.maxRetries,
        pageVideoOutput: videoOutput.value,
        pageAudioOutput: audioOutput.value,
        // The app ships ffmpeg and yt-dlp: old custom paths no longer apply.
        ffmpeg: null,
        ytDlp: null,
      },
    }).then(() => true, (error) => {
      status.classList.add("bad");
      status.textContent = String(error);
      return false;
    });
    if (!saved) return;
    await call("save_prefs", { prefs: { notifications: notifications.checked, clipboard: clipboard.checked, closeToTray: tray.checked, minimizeToTray: minimize.checked, confirmPage: confirmPage.checked, trayThumbnails: trayThumbnails.checked, language: language.value } });
    if (start.checked !== autostart) await call("set_autostart", { enabled: start.checked });
    status.textContent = t("Saved.");
    syncLanguage(language.value);
  };
  fill(root,
    field(t("Language"), language),
    folder.row,
    field(t("Temporary files while downloading"), tempMode),
    tempFolder.row,
    h("p", { class: "hint" }, t("Partial data stays in a hidden folder until the end, and only then does the finished file go to the destination. A fixed folder on another disk requires copying the file at the end (status \"{moving}\"). Downloads already started stay in the folder where they started.", { moving: STAGE_TEXT.moving })),
    h("div", { class: "row" }, field(t("Connections per download"), connections), field(t("Protocol"), protocol), field(t("Retries"), retries)),
    h("div", { class: "row" }, field(t("Limit per download (KB/s)"), limit), field(t("Total limit (KB/s)"), total)),
    h("div", { class: "row" }, field(t("Final format for page videos"), videoOutput), field(t("Final format for audio only"), audioOutput)),
    field(t("Notify when a download finishes or fails"), notifications),
    field(t("Offer to download copied links"), clipboard),
    field(t("Browser videos with no choice yet: open the \"Add\" dialog (the extension lets you choose in the browser itself)"), confirmPage),
    field(t("Closing the window keeps the app in the tray"), tray),
    field(t("Minimizing the window hides the app in the tray"), minimize),
    field(t("Thumbnails in the tray menu"), trayThumbnails),
    field(t("Start with the system (in the tray)"), start),
    h("div", { class: "row" }, h("button", { type: "button", class: "primary", onclick: save }, t("Save")), status),
  );
}

// Common browsers: some servers refuse clients that do not look like a browser.
// The version in "(AIDM/x.y.z)" is rewritten by ci/release/set-version.sh.
const USER_AGENTS = [
  ["", `${t("App default")} (AIDM/0.1.0)`],
  ["Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36", t("Chrome on Windows")],
  ["Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0", t("Edge on Windows")],
  ["Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:146.0) Gecko/20100101 Firefox/146.0", t("Firefox on Windows")],
  ["Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15", t("Safari on macOS")],
  ["other", t("Other...")],
];

// User-Agent picker: `value()` returns null for the default and undefined if "Other" is empty.
function userAgentPicker(current) {
  const known = USER_AGENTS.some(([v]) => v && v !== "other" && v === current);
  const choice = select_(USER_AGENTS, current == null ? "" : known ? current : "other");
  const custom = h("input", { value: known || current == null ? "" : current, placeholder: "Mozilla/5.0 ..." });
  const customField = field(t("Custom User-Agent"), custom);
  const sync = () => { customField.hidden = choice.value !== "other"; };
  choice.addEventListener("change", sync);
  sync();
  const hint = h("p", { class: "hint" }, t("Identification sent to servers. The default presents itself as the app; choose a browser if a site refuses the download. Server rules can use a different one."));
  return {
    row: h("div", {}, field("User-Agent", choice), customField, hint),
    value: () => {
      if (choice.value === "other") return optionalText(custom.value) ?? undefined;
      return choice.value || null;
    },
  };
}

async function networkTab(root) {
  const settings = await call("settings");
  const current = settings.proxy ? "manual" : settings.noProxy ? "none" : "system";
  const mode = select_([["system", t("Use the system proxy")], ["none", t("Never use a proxy (direct connection)")], ["manual", t("Use this proxy:")]], current);
  const proxy = h("input", { value: settings.proxy ?? "", placeholder: t("http://host:port or socks5://user:password@host:port") });
  const agent = userAgentPicker(settings.userAgent);
  const ca = h("textarea", { rows: 6, placeholder: "-----BEGIN CERTIFICATE-----" });
  ca.value = settings.caPem ?? "";
  const status = h("span", { class: "hint" });
  const sync = () => { proxy.disabled = mode.value !== "manual"; };
  mode.addEventListener("change", sync);
  sync();
  const save = async () => {
    const manual = mode.value === "manual";
    if (manual && !proxy.value.trim()) {
      status.textContent = t("Enter the proxy address.");
      return;
    }
    if (agent.value() === undefined) {
      status.textContent = t("Enter the User-Agent.");
      return;
    }
    try {
      await call("save_settings", {
        settings: {
          ...settings,
          proxy: manual ? optionalText(proxy.value) : null,
          noProxy: mode.value === "none",
          caPem: optionalText(ca.value),
          userAgent: agent.value(),
        },
      });
      status.textContent = t("Saved.");
    } catch (error) {
      status.textContent = String(error);
    }
  };
  fill(root,
    field(t("Proxy"), mode),
    field(t("Proxy address"), proxy),
    h("p", { class: "hint" }, t("The username and password in the URL are encrypted and not shown again. Saving the same address without them keeps the current ones. HTTP/3 is only used without a proxy.")),
    agent.row,
    field(t("Extra root certificates (PEM), for networks with TLS inspection or servers with their own certificate"), ca),
    h("div", { class: "row" }, h("button", { type: "button", class: "primary", onclick: save }, t("Save")), status),
  );
}

// Generic editable table: each row saves and deletes on its own.
function grid(root, headers, items, blank, cells, onSave, onDelete) {
  const rows = [...items, blank].map((item) => {
    const inputs = cells(item);
    const isNew = !item.id;
    return h(
      "tr",
      {},
      inputs.map((input) => h("td", {}, input)),
      h(
        "td",
        { style: "white-space:nowrap" },
        h("button", { type: "button", onclick: () => onSave(item, inputs) }, isNew ? t("Add") : t("Save")),
        isNew ? null : h("button", { type: "button", class: "danger", onclick: () => onDelete(item) }, t("Delete")),
      ),
    );
  });
  fill(root, h("table", { class: "grid" }, h("tr", {}, headers.map((label) => h("th", {}, label)), h("th", {})), rows));
}

async function queuesTab(root) {
  const queues = await call("queues");
  const daysInput = (schedule) =>
    h("div", { class: "row", style: "gap:2px" }, DAYS.map((label, day) => h("label", { title: label }, h("input", { type: "checkbox", checked: schedule ? schedule.days.includes(day) : false }), label[0])));
  grid(
    root,
    [t("Name"), t("Concurrent"), t("Active"), t("Limit (KB/s)"), t("Schedule (HH:MM-HH:MM)"), t("Days")],
    queues,
    { id: 0, name: "", maxConcurrent: 3, active: true, schedule: null, speedLimit: null },
    (q) => [
      h("input", { value: q.name }),
      h("input", { type: "number", min: "1", value: String(q.maxConcurrent) }),
      h("input", { type: "checkbox", checked: q.active }),
      h("input", { type: "number", min: "0", value: bytesToKb(q.speedLimit), placeholder: t("No limit") }),
      h("input", { value: q.schedule ? `${minutesText(q.schedule.startMinute)}-${minutesText(q.schedule.endMinute)}` : "", placeholder: t("Always") }),
      daysInput(q.schedule),
    ],
    async (q, [name, max, active, limit, window_, days]) => {
      let schedule = null;
      if (window_.value.trim()) {
        const [a, b] = window_.value.split("-").map(parseMinutes);
        if (a === null || b === null || a === undefined || b === undefined) return showBanner("agenda", "bad", t("Invalid schedule. Use HH:MM-HH:MM."));
        const picked = [...days.querySelectorAll("input")].flatMap((input, day) => (input.checked ? [day] : []));
        schedule = { days: picked.length ? picked : [0, 1, 2, 3, 4, 5, 6], startMinute: a, endMinute: b };
      }
      await call("save_queue", { queue: { ...q, name: name.value, maxConcurrent: optionalNumber(max.value) ?? 1, active: active.checked, speedLimit: kbToBytes(limit.value), schedule } });
      queuesTab(root);
    },
    async (q) => {
      await call("delete_queue", { id: q.id });
      queuesTab(root);
    },
  );
}

async function categoriesTab(root) {
  const categories = await call("categories");
  const save = async (c, [enabled, name, extensions, folder]) => {
    const list = extensions.value.split(/[\s,;]+/).map((e) => e.replace(/^\./, "").trim()).filter(Boolean);
    const directory = folder.querySelector("input").value;
    await call("save_category", {
      category: { ...c, enabled: enabled.checked, name: name.value, extensions: list, directory: optionalText(directory) },
    });
    categoriesTab(root);
  };
  fill(root,
    h("p", { class: "hint" },
      t("When categories are off, all files go to the default folder. Turn a category on to put files with those extensions in its folder.")),
    h("div", {}),
  );
  grid(
    root.lastChild,
    [t("Active"), t("Name"), t("Extensions (separated by spaces)"), t("Folder")],
    categories,
    { id: 0, name: "", extensions: [], directory: null, enabled: true },
    (c) => {
      const cells = [];
      const enabled = h("input", {
        type: "checkbox",
        checked: c.enabled,
        title: t("Put these files in the category folder"),
        // Existing category: turns on and off immediately.
        onchange: () => c.id && save(c, cells).catch((error) => showBanner("action", "bad", String(error))),
      });
      const input = h("input", { value: c.directory ?? "", placeholder: t("Default folder") });
      const pick = h("button", {
        type: "button",
        title: t("Choose folder"),
        onclick: async () => {
          const chosen = await call("pick_folder");
          if (chosen) input.value = chosen;
        },
      }, icon("folder"));
      cells.push(
        enabled,
        h("input", { value: c.name }),
        h("input", { value: c.extensions.join(" ") }),
        h("div", { class: "row", style: "gap:4px;flex-wrap:nowrap" }, input, pick),
      );
      return cells;
    },
    save,
    async (c) => {
      await call("delete_category", { id: c.id });
      categoriesTab(root);
    },
  );
}

async function rulesTab(root) {
  const rules = await call("rules");
  grid(
    root,
    [t("Server (e.g. *.example.com)"), t("Connections"), t("Protocol"), t("Limit (KB/s)"), "User-Agent", t("Username"), t("Password")],
    rules,
    { id: 0, host: "", connections: null, protocol: null, speedLimit: null, userAgent: null, username: null },
    (r) => [
      h("input", { value: r.host }),
      h("input", { type: "number", min: "1", value: r.connections ?? "" }),
      select_(PROTOCOLS, r.protocol ?? ""),
      h("input", { type: "number", min: "0", value: bytesToKb(r.speedLimit) }),
      h("input", { value: r.userAgent ?? "" }),
      h("input", { value: r.username ?? "", autocomplete: "off" }),
      h("input", { type: "password", autocomplete: "off", placeholder: r.id ? t("Keep") : "" }),
    ],
    async (r, [host, connections, protocol, limit, agent, user, pass]) => {
      const rule = {
        ...r,
        host: host.value,
        connections: optionalNumber(connections.value),
        protocol: optionalText(protocol.value),
        speedLimit: kbToBytes(limit.value),
        userAgent: optionalText(agent.value),
        username: optionalText(user.value),
      };
      await call("save_rule", { rule, password: optionalText(pass.value) });
      rulesTab(root);
    },
    async (r) => {
      await call("delete_rule", { id: r.id });
      rulesTab(root);
    },
  );
}

async function quotasTab(root) {
  const quotas = await call("quotas");
  grid(
    root,
    [t("Limit (MB)"), t("Period (hours)"), t("Used")],
    quotas,
    { id: 0, bytes: 1024 * 1024 * 1024, hours: 24, usedBytes: 0 },
    (q) => [
      h("input", { type: "number", min: "1", value: String(Math.round(q.bytes / 1048576)) }),
      h("input", { type: "number", min: "1", value: String(q.hours) }),
      h("span", {}, q.id ? bytes(q.usedBytes) : ""),
    ],
    async (q, [size, hours]) => {
      await call("save_quota", { quota: { ...q, bytes: (optionalNumber(size.value) ?? 1) * 1048576, hours: optionalNumber(hours.value) ?? 1 } });
      quotasTab(root);
    },
    async (q) => {
      await call("delete_quota", { id: q.id });
      quotasTab(root);
    },
  );
}

// ---------- events ----------

function onEvent(event) {
  switch (event.type) {
    case "downloadAdded":
    case "downloadUpdated": {
      const d = event.download;
      state.downloads.set(d.id, d);
      if (d.status !== "running") state.progress.delete(d.id);
      break;
    }
    case "downloadRemoved":
      state.downloads.delete(event.id);
      state.progress.delete(event.id);
      state.history = state.history.filter((d) => d.id !== event.id);
      state.picked.delete(event.id);
      if (state.selected === event.id) state.selected = null;
      break;
    case "progress":
      state.progress.set(event.id, { ...event, receivedAt: Date.now() });
      return scheduleProgress(event.id);
    case "orderChanged":
      return reload();
    case "configChanged":
    case "queueWindowChanged":
      return reload();
    case "quotaExhausted":
      state.overview.quotaExhausted = true;
      state.overview.quotaReleasesAt = event.releasesAt;
      renderQuota();
      return;
    case "quotaReleased":
      state.overview.quotaExhausted = false;
      renderQuota();
      return;
    case "vaultUnavailable":
      showBanner("vault", "bad", t("Credential vault unavailable: {error}", { error: event.message }));
      return;
    case "storageError":
      showBanner("storage", "bad", t("Error saving the list: {error}", { error: event.message }));
      return;
  }
  scheduleRender();
}

// Full renders are batched into one animation frame.
let pending = false;
// Progress arrives many times per second (yt-dlp sends one line per fragment).
// Redrawing the whole window on every event froze the interface with large
// lists: here only the rows that changed are rebuilt, at most 4 times per second.
const PROGRESS_MS = 250;
const dirtyProgress = new Set();
let progressTimer = null;
function scheduleProgress(id) {
  dirtyProgress.add(id);
  if (progressTimer) return;
  progressTimer = setTimeout(() => {
    progressTimer = null;
    const ids = [...dirtyProgress];
    dirtyProgress.clear();
    if (pending) return;
    const blocks = view.mode === "blocks";
    const columns = shown();
    const filler = columns.every((c) => widthOf(c) !== null);
    // Visible groups and all items of each, computed once per frame and only if
    // some grouped item changed.
    let groups = null;
    const context = () => {
      if (!groups) {
        groups = { shown: new Map(), members: groupMembers() };
        for (const e of entries()) if (e.group) groups.shown.set(e.group.id, e.group);
      }
      return groups;
    };
    const redrawnGroups = new Set();
    const swap = (old, fresh) => {
      if (!old) return;
      old.replaceWith(fresh);
      if (fresh.hasAttribute("data-thumb")) thumbObserver?.observe(fresh);
    };
    // No full render on progress: only the item's row or card and, if it belongs
    // to a group, the group's row or card (which sums the items).
    for (const id of ids) {
      const d = state.downloads.get(id);
      if (!d) continue;
      if (blocks) {
        swap(document.querySelector(`#cards .card[data-id="${id}"]`), cardFor(d, d.groupId !== null && d.groupId !== undefined));
      } else {
        const row = document.querySelector(`#rows tr[data-id="${id}"]`);
        if (row) fill(row, ...columns.map((c) => c.cell(d, state.progress.get(id))), filler ? h("td") : null);
      }
      const gid = d.groupId;
      if (gid === null || gid === undefined || redrawnGroups.has(gid)) continue;
      redrawnGroups.add(gid);
      const group = context().shown.get(gid);
      // Group outside the current filter: nothing on screen to update.
      if (!group) continue;
      const members = context().members.get(gid) ?? [];
      if (blocks) swap(document.querySelector(`#cards .card[data-group="${gid}"]`), groupCard(group, members));
      else swap(document.querySelector(`#rows tr[data-group="${gid}"]`), groupRow(group, members, columns, filler));
    }
    if (ids.includes(state.selected)) renderDetails();
  }, PROGRESS_MS);
}

function scheduleRender() {
  if (pending) return;
  pending = true;
  requestAnimationFrame(() => {
    pending = false;
    render();
  });
}

function offerClipboard(url) {
  const short = url.length > 90 ? `${url.slice(0, 87)}...` : url;
  showBanner("clipboard", "info", t("Copied link: {url}", { url: short }), [
    [t("Download"), () => { hideBanner("clipboard"); addDialog(url); }],
  ]);
}

// ---------- blocks ----------

// View mode (List or Blocks) and card size, remembered by the window.
const VIEW_KEY = "aidm.visualizacao";
const CARD_SIZES = ["p", "m", "g"];

function loadView() {
  try {
    const saved = JSON.parse(localStorage.getItem(VIEW_KEY) ?? "{}");
    return {
      mode: saved.mode === "blocks" ? "blocks" : "list",
      size: CARD_SIZES.includes(saved.size) ? saved.size : "m",
    };
  } catch {
    return { mode: "list", size: "m" };
  }
}
const view = loadView();

function setView(changes) {
  Object.assign(view, changes);
  localStorage.setItem(VIEW_KEY, JSON.stringify(view));
  renderViewSwitch();
  renderRows();
}

function renderViewSwitch() {
  for (const button of document.querySelectorAll("#view [data-view]")) {
    const on = button.dataset.view === view.mode;
    button.classList.toggle("active", on);
    button.setAttribute("aria-checked", String(on));
  }
  const size = document.getElementById("cardSize");
  size.value = view.size;
  size.hidden = view.mode !== "blocks";
}

// Previews already requested, by id. The key changes if the download is redone,
// and then the preview is requested again. A null `img` means no preview (the
// icon stays). The same <img> is reused on every redraw so it does not flicker.
const thumbs = new Map();
let thumbObserver = null;

function thumbKey(d) {
  return `${d.status}:${d.finishedAt ?? ""}:${nameOf(d)}`;
}

function canPreview(d) {
  return d.status === "completed" && ["image", "video", "audio"].includes(kindOf(d));
}

function thumbOf(d) {
  const entry = thumbs.get(d.id);
  return entry && entry.key === thumbKey(d) ? entry : null;
}

async function loadThumb(id) {
  const d = state.downloads.get(id) ?? state.history.find((x) => x.id === id);
  if (!d || !canPreview(d) || thumbOf(d)) return;
  const entry = { key: thumbKey(d), img: null, loading: true };
  thumbs.set(id, entry);
  try {
    const url = await invoke("thumbnail", { id });
    if (typeof url === "string" && url.startsWith("data:image/jpeg;base64,")) {
      entry.img = h("img", { src: url, alt: "", draggable: "false", decoding: "async" });
      scheduleRender();
    }
  } catch {
    // No preview: the card keeps the file type icon.
  } finally {
    entry.loading = false;
    // A group card moves on to the next item if this one has no preview.
    if (!entry.img && d.groupId !== null && d.groupId !== undefined && view.mode === "blocks") scheduleRender();
  }
}

// Only visible cards (with a margin) request their preview.
function observeThumbs(root) {
  thumbObserver?.disconnect();
  const pending = root.querySelectorAll(".card[data-thumb]");
  if (!pending.length) return;
  thumbObserver = new IntersectionObserver((entries, observer) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      observer.unobserve(entry.target);
      // A group card requests the preview of one of its items (`data-thumb-id`).
      loadThumb(Number(entry.target.dataset.thumbId ?? entry.target.dataset.id));
    }
  }, { root: document.querySelector(".content"), rootMargin: "300px" });
  for (const card of pending) thumbObserver.observe(card);
}

function cardFor(d, inGroup = false) {
  const kind = kindOf(d);
  const thumb = thumbOf(d);
  const badge = kindIcon(d);
  if (!thumb?.img) badge.classList.add("big-kind");
  return h(
    "div",
    {
      class: `card${inGroup ? " in-group" : ""}${state.picked.has(d.id) ? " selected" : ""}`,
      "data-id": String(d.id),
      "data-thumb": !thumb && canPreview(d) ? "" : null,
      title: nameOf(d),
    },
    h("div", { class: `preview kind-${kind}` }, thumb?.img ?? null, badge),
    h("div", { class: "card-name" }, nameOf(d)),
    h("div", { class: "card-meta" },
      h("span", {}, bytes(state.progress.get(d.id)?.totalBytes ?? d.totalBytes)),
      h("span", { class: `st-${d.status}`, title: d.error ?? "" }, statusText(d))),
    d.status === "completed" ? null : progressBar(d),
  );
}

// Group card preview: the one from the first item that has one. While an item is
// being read, it waits for it; if it ends up without a preview, it tries the next.
// The <img> is a copy (the original may be on the item's card when the group is
// open), kept per group so it does not flicker on every redraw.
const groupThumbs = new Map();
function groupPreview(group, items) {
  for (const d of items) {
    if (!canPreview(d)) continue;
    const thumb = thumbOf(d);
    if (!thumb) return { want: d.id };
    if (thumb.loading) return {};
    if (!thumb.img) continue;
    let copy = groupThumbs.get(group.id);
    if (copy?.from !== thumb.img) {
      copy = { from: thumb.img, img: thumb.img.cloneNode() };
      groupThumbs.set(group.id, copy);
    }
    return { img: copy.img };
  }
  return {};
}

// One card per group: preview, name, total size, status and the same segmented
// bar as the list, with the completed/total count.
function groupCard(group, members) {
  const items = members.length ? members : group.items;
  const open = openGroups.has(group.id);
  const picked = group.items.every((d) => state.picked.has(d.id));
  const { img, want } = groupPreview(group, items);
  const badge = groupIcon(items);
  if (!img) badge.classList.add("big-kind");
  const size = items.reduce((total, d) => total + ((state.progress.get(d.id)?.totalBytes ?? d.totalBytes) ?? 0), 0);
  const { cls, text } = groupStatus(items);
  return h(
    "div",
    {
      class: `card group-card${open ? " open" : ""}${picked ? " selected" : ""}`,
      "data-group": String(group.id),
      "data-thumb": want === undefined ? null : "",
      "data-thumb-id": want === undefined ? null : String(want),
      title: `${group.name} (${tn("{n} item", "{n} items", items.length)})`,
    },
    h("div", { class: "preview" }, img ?? null, badge, h("span", { class: "group-badge" }, tn("{n} item", "{n} items", items.length))),
    h("div", { class: "card-name" },
      h("span", { class: "twist", title: open ? t("Collapse") : t("Expand") }, open ? "▾" : "▸"),
      group.name),
    h("div", { class: "card-meta" },
      h("span", {}, bytes(size)),
      h("span", { class: cls, title: text }, text)),
    segmentedBar(items),
  );
}

// Returns true when Blocks view drew the list instead of the table.
function renderView() {
  const blocks = view.mode === "blocks";
  document.querySelector("table.downloads").hidden = blocks;
  const cards = document.getElementById("cards");
  cards.hidden = !blocks;
  if (!blocks) {
    thumbObserver?.disconnect();
    return false;
  }
  // No hidden rows: partial progress updates the cards.
  fill(document.getElementById("rows"));
  const list = visible();
  cards.className = `cards size-${view.size}`;
  // One card per group; when open, the item cards come right after it.
  const members = groupMembers();
  fill(cards, ...entries(list).flatMap(({ download, group }) => download ? [cardFor(download)] : [
    groupCard(group, members.get(group.id) ?? []),
    ...(openGroups.has(group.id) ? group.items.map((d) => cardFor(d, true)) : []),
  ]));
  observeThumbs(cards);
  document.getElementById("empty").hidden = list.length > 0;
  document.getElementById("more").hidden = state.filter.kind !== "history" || state.historyDone;
  return true;
}

// Same rules as the table: select on "mousedown" (cards are rebuilt on every
// progress update), double click opens and the right button shows the menu.
function cardAt(e) {
  const id = Number(e.target.closest?.(".card[data-id]")?.dataset.id);
  return visible().find((d) => d.id === id);
}

// ---------- keyboard and Shift in Blocks view ----------

// Grid cells in screen order: one card per ungrouped item, one per group and,
// when the group is open, its items' cards. Picking a group picks its items.
let cardCursor = null;
let cardAnchor = null;

function cardCells() {
  return entries().flatMap(({ download, group }) => download ? [{ key: `d:${download.id}`, ids: [download.id] }] : [
    { key: `g:${group.id}`, ids: group.items.map((d) => d.id), group },
    ...(openGroups.has(group.id) ? group.items.map((d) => ({ key: `d:${d.id}`, ids: [d.id] })) : []),
  ]);
}

// Finds the saved cell if it still matches the selected item; otherwise the
// item's cell (or that of the collapsed group containing it).
function cellOf(cells, key, id) {
  if (id === null || id === undefined) return -1;
  const saved = cells.findIndex((c) => c.key === key);
  if (saved >= 0 && cells[saved].ids.includes(id)) return saved;
  const own = cells.findIndex((c) => c.key === `d:${id}`);
  return own >= 0 ? own : cells.findIndex((c) => c.ids.includes(id));
}

function cellNode(cell) {
  const [kind, id] = cell.key.split(":");
  return document.querySelector(`#cards .card[data-${kind === "g" ? "group" : "id"}="${id}"]`);
}

// Grid columns as laid out by the browser (auto-fill changes with the width).
function gridColumns(root) {
  const tracks = getComputedStyle(root).gridTemplateColumns.split(/\s+/).filter((track) => track && track !== "none").length;
  if (tracks > 0) return tracks;
  const cards = [...root.children];
  const top = cards[0]?.offsetTop;
  const row = cards.findIndex((c) => c.offsetTop !== top);
  return Math.max(1, row < 0 ? cards.length : row);
}

function pickCell(cell, e = {}) {
  if (cell.group) selectGroup(cell.group, e);
  else select(cell.ids[0], e);
}

function pickCells(cells, from, to) {
  const [a, b] = [from, to].sort((x, y) => x - y);
  state.picked = new Set(cells.slice(a, b + 1).flatMap((c) => c.ids));
  renderSelection();
}

// Up and down arrows move one grid row; left and right, one card. Home/End and
// PgUp/PgDn work as in the list. With Shift, the selection extends from the anchor.
function moveCard(key, shift) {
  const cells = cardCells();
  if (!cells.length) return;
  const root = document.getElementById("cards");
  const cols = gridColumns(root);
  const first = root.firstElementChild;
  const gap = parseFloat(getComputedStyle(root).rowGap) || 0;
  const rows = Math.max(1, Math.floor((root.closest(".content")?.clientHeight ?? 400) / ((first?.offsetHeight || 150) + gap)));
  const from = cellOf(cells, cardCursor, state.cursor ?? state.selected);
  const last = cells.length - 1;
  let to;
  if (key === "Home") to = 0;
  else if (key === "End") to = last;
  else if (from < 0) to = 0;
  else {
    const step = { ArrowUp: -cols, ArrowDown: cols, ArrowLeft: -1, ArrowRight: 1, PageUp: -rows * cols, PageDown: rows * cols }[key] ?? 0;
    to = from + step;
    if (to < 0) to = key === "ArrowUp" ? from : 0;
    // Down with no card right below: goes to the last one if there is another row.
    else if (to > last) to = key === "ArrowDown" && Math.floor(last / cols) === Math.floor(from / cols) ? from : last;
  }
  const cell = cells[to];
  if (shift && from >= 0) {
    const anchor = cellOf(cells, cardAnchor, state.selected);
    pickCells(cells, anchor >= 0 ? anchor : from, to);
  } else {
    pickCell(cell);
    cardAnchor = cell.key;
  }
  cardCursor = cell.key;
  state.cursor = cell.ids[0] ?? null;
  cellNode(cell)?.scrollIntoView({ block: "nearest" });
}

// Shift+click: from the anchor card to the clicked one, groups included.
function clickCell(key, e) {
  const cells = cardCells();
  const to = cells.findIndex((c) => c.key === key);
  if (to < 0) return;
  const anchor = e.shiftKey ? cellOf(cells, cardAnchor, state.selected) : -1;
  if (anchor >= 0) {
    if (!e.ctrlKey && !e.metaKey) return pickCells(cells, anchor, to);
    for (const id of cells.slice(Math.min(anchor, to), Math.max(anchor, to) + 1).flatMap((c) => c.ids)) state.picked.add(id);
    renderSelection();
  } else {
    pickCell(cells[to], e);
    cardAnchor = key;
  }
  cardCursor = key;
  state.cursor = cells[to].ids[0] ?? null;
}

document.getElementById("cards").addEventListener("mousedown", (e) => {
  if (e.button !== 0) return;
  const plain = !e.shiftKey && !e.ctrlKey && !e.metaKey;
  const group = groupAt(e);
  if (group) {
    // The arrow and a double click expand or collapse; a click selects the group.
    if (e.target.closest(".twist") || (e.detail === 2 && plain)) return toggleGroup(group.id);
    return clickCell(`g:${group.id}`, e);
  }
  const d = cardAt(e);
  if (!d) return;
  if (e.detail === 2 && plain) {
    if (d.status === "completed") act("open");
    return;
  }
  clickCell(`d:${d.id}`, e);
});
document.getElementById("cards").addEventListener("contextmenu", (e) => {
  const group = groupAt(e);
  if (group) {
    e.preventDefault();
    if (!group.items.every((d) => state.picked.has(d.id))) clickCell(`g:${group.id}`, {});
    return contextMenu(group.items[0], e.clientX, e.clientY, group);
  }
  const d = cardAt(e);
  if (!d) return;
  e.preventDefault();
  if (!state.picked.has(d.id)) clickCell(`d:${d.id}`, {});
  contextMenu(d, e.clientX, e.clientY);
});
document.getElementById("view").addEventListener("click", (e) => {
  const button = e.target.closest("button[data-view]");
  if (button) setView({ mode: button.dataset.view });
});
document.getElementById("cardSize").addEventListener("change", (e) => {
  if (CARD_SIZES.includes(e.target.value)) setView({ size: e.target.value });
});
renderViewSwitch();

// ---------- startup ----------

for (const button of document.querySelectorAll("#toolbar [data-icon]")) {
  button.prepend(icon(button.dataset.icon));
}
document.getElementById("toolbar").addEventListener("click", (e) => {
  const button = e.target.closest("button[data-action]");
  if (button) act(button.dataset.action);
});
document.getElementById("loadMore").addEventListener("click", async () => {
  await loadHistory(false);
  render();
});
// A stalled download sends no events: rebuild the rows (or cards) of running
// downloads so the speed drops to zero, without redrawing the whole window.
setInterval(() => {
  for (const d of state.downloads.values()) if (d.status === "running") scheduleProgress(d.id);
}, 1000);

// The browser menu (Back, Reload, Print) is useless here. Text fields keep theirs.
document.addEventListener("contextmenu", (e) => {
  if (!e.target.closest("input, textarea")) e.preventDefault();
});

// Rows are rebuilt on every progress update: a "click" (press and release on the
// same row) is lost if the row is replaced in between. So selection happens on
// "mousedown", listened to on the table body, which is not rebuilt.
function rowAt(e) {
  const id = Number(e.target.closest?.("tr[data-id]")?.dataset.id);
  return visible().find((d) => d.id === id);
}
document.getElementById("rows").addEventListener("mousedown", (e) => {
  if (e.button !== 0) return;
  const group = groupAt(e);
  if (group) {
    // The arrow and a double click expand or collapse; a click selects the group.
    if (e.target.closest(".twist") || (e.detail === 2 && !e.shiftKey && !e.ctrlKey && !e.metaKey)) return toggleGroup(group.id);
    return selectGroup(group, e);
  }
  const d = rowAt(e);
  if (!d) return;
  // The second press in a row is a double click: opens the completed file.
  if (e.detail === 2 && !e.shiftKey && !e.ctrlKey && !e.metaKey) {
    if (d.status === "completed") act("open");
    return;
  }
  select(d.id, e);
});
document.getElementById("rows").addEventListener("contextmenu", (e) => {
  const group = groupAt(e);
  if (group) {
    e.preventDefault();
    if (!group.items.every((d) => state.picked.has(d.id))) selectGroup(group);
    return contextMenu(group.items[0], e.clientX, e.clientY, group);
  }
  const d = rowAt(e);
  if (!d) return;
  e.preventDefault();
  if (!state.picked.has(d.id)) select(d.id);
  contextMenu(d, e.clientX, e.clientY);
});

document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && !menu.hidden) return closeMenu();
  if (dialog.open) return;
  const typing = e.target.closest?.("input, textarea, select, [contenteditable]");
  if (e.ctrlKey && e.key.toLowerCase() === "n") {
    e.preventDefault();
    act("add");
  } else if (e.ctrlKey && e.key.toLowerCase() === "a" && !typing) {
    // Selects the downloads, not the window text.
    e.preventDefault();
    selectAll();
  } else if (e.key === "Escape" && !typing && state.picked.size) {
    clearSelection();
  } else if (e.key === "Delete" && !typing && selection().length) {
    act("remove", { deleteFiles: e.shiftKey });
  } else if ((NAV_KEYS.has(e.key) || (view.mode === "blocks" && SIDE_KEYS.has(e.key))) && !typing && !e.ctrlKey && !e.altKey) {
    e.preventDefault();
    moveSelection(e.key, e.shiftKey);
  }
});
// "close" arrives later: if another dialog already opened in its place, keep it.
dialog.addEventListener("close", () => {
  if (!dialog.open) fill(dialog);
});

listen("aidm://event", (e) => onEvent(e.payload));
listen("aidm://reload", () => reload());
listen("aidm://clipboard", (e) => offerClipboard(e.payload));
// Item clicked in the tray menu: shows all downloads, expands its group and selects it.
listen("aidm://select", async (e) => {
  const id = Number(e.payload);
  if (!Number.isInteger(id)) return;
  if (!state.downloads.has(id)) await reload();
  const d = state.downloads.get(id);
  if (!d) return;
  if (state.filter.kind !== "all") await selectFilter({ kind: "all" });
  if (d.groupId !== null && d.groupId !== undefined && !openGroups.has(d.groupId)) {
    openGroups.add(d.groupId);
    localStorage.setItem(GROUPS_KEY, JSON.stringify([...openGroups]));
  }
  select(id);
  document.querySelector(`tr[data-id="${id}"], .card[data-id="${id}"]`)?.scrollIntoView({ block: "nearest" });
});
// The extension's "More options in the app": the dialog becomes the choice screen
// before downloading. A click on a quality in the extension arrives as
// `{ url, format }`: the user picks the folder, Video/Audio and final format first.
listen("aidm://open-add", (e) => {
  const { url, format } = typeof e.payload === "string" ? { url: e.payload } : (e.payload ?? {});
  if (typeof url !== "string") return;
  if (dialog.open) closeDialog();
  addDialog(url, { asPage: true, format: typeof format === "string" ? format : null });
});

reload().catch(() => {});
// The language may have changed elsewhere (settings import, another window).
call("prefs").then((prefs) => syncLanguage(prefs?.language)).catch(() => {});
