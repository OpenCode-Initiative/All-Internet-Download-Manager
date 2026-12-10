// Alt on click and the "Download" button over videos and audio. The page is not
// trusted: only real user events count, and only the media or link URL leaves here.
import { choicePanel } from "./choice-panel.ts";
import { bestFormat } from "./choices.ts";
import { titleFileName } from "./classify.ts";
import { debugLog } from "./debug.ts";
import { chips, element } from "./dom.ts";
import { mediaDetails, mediaTags } from "./format.ts";
import { t } from "./i18n.ts";
import { sendMessage, type ContentMessage } from "./messages-types.ts";
import type { ItemResult } from "./native.ts";
import type { PageAnswer } from "./page-video.ts";
import { loadSettings } from "./settings.ts";
import type { MediaItem } from "./state.ts";

/** Fails when the extension is updated while the page is open. */
const ask = <T>(message: ContentMessage) => sendMessage<T>(message).catch(() => undefined);

window.addEventListener(
  "click",
  (event) => {
    if (!event.isTrusted || !event.altKey) return;
    const link = event
      .composedPath()
      .find((node) => node instanceof HTMLAnchorElement || node instanceof HTMLAreaElement);
    void ask({ type: "skipNext", url: link?.href });
  },
  true,
);

const STYLE = `
  :host { all: initial; }
  .box { position: fixed; z-index: 2147483647; font: 13px system-ui, sans-serif; color: #fff; }
  .box[hidden] { display: none; }
  button { font: inherit; color: inherit; border: 0; cursor: pointer; border-radius: 6px;
    background: rgb(15 23 42 / .82); padding: 6px 10px; }
  .main { background: #0f766e; font-weight: 600; font-size: 14px; padding: 8px 14px;
    box-shadow: 0 2px 8px rgb(0 0 0 / .45); }
  .main:hover, .main:focus-visible { background: #115e59; }
  button:hover, button:focus-visible { background: #0f766e; }
  .panel { position: relative; margin-top: 4px; width: 300px; border-radius: 6px;
    background: rgb(15 23 42 / .96); }
  .panel[hidden] { display: none; }
  .close { position: absolute; top: 6px; right: 6px; width: 24px; height: 24px; padding: 0;
    background: none; font-size: 15px; line-height: 24px; text-align: center; }
  .list { max-height: min(420px, 70vh); overflow: auto; padding: 6px; box-sizing: border-box;
    scrollbar-width: thin; scrollbar-color: rgb(255 255 255 / .3) transparent; }
  .list > :first-child { margin-right: 30px; }
  .list h3 { margin: 6px 10px; font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .list button { display: block; width: 100%; text-align: left; background: none;
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .list button:hover, .list button:focus-visible { background: #0f766e; }
  .list small { display: block; opacity: .75; }
  .list button.choice { display: flex; align-items: center; gap: 8px; padding: 4px 8px; }
  .choice .label { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .list button.more { text-align: center; font-size: 12px; opacity: .85; }
  .list button.dismiss { margin-top: 2px; padding: 2px 8px; text-align: center; font-size: 11px;
    font-weight: 300; color: #f87171; }
  .list button.dismiss:hover, .list button.dismiss:focus-visible { background: none; color: #fca5a5;
    text-decoration: underline; }
  .choice .size { opacity: .75; font-size: 12px; }
  .choice .tag { flex: none; min-width: 34px; text-align: center; padding: 1px 6px; border-radius: 4px;
    font-size: 11px; font-weight: 700; letter-spacing: .03em; color: #fff; }
  .list p { margin: 6px 10px; }
  .list > .picker:first-child { margin-right: 0; }
  .picker > h3 { margin-right: 30px; }
  .picker .section { margin: 8px 10px 2px; font-size: 12px; opacity: .75; }
  .list .seg, .list .outputs { display: flex; flex-wrap: wrap; gap: 4px; margin: 4px 6px; }
  .list .seg button, .list .outputs button, .list .actions button { display: block; width: auto;
    text-align: center; background: rgb(255 255 255 / .1); }
  .list .seg button { flex: 1; }
  .list .outputs button { padding: 3px 9px; font-size: 12px; }
  .list .seg button.on, .list .outputs button.on { background: #0f766e; }
  .list .qualities button.on { background: rgb(15 118 110 / .6); }
  .list button:disabled { opacity: .4; cursor: default; }
  .picker .hint { margin: 2px 10px 4px; font-size: 11px; opacity: .7; white-space: normal; }
  .picker .folder { display: flex; flex-direction: column; gap: 3px; margin: 6px 10px; font-size: 12px; }
  .picker input { font: inherit; color: #fff; background: rgb(255 255 255 / .08);
    border: 1px solid rgb(255 255 255 / .25); border-radius: 5px; padding: 5px 7px; }
  .list .actions { display: flex; gap: 6px; margin: 8px 6px 4px; }
  .list .actions button { flex: 1; }
  .list .actions button.primary { background: #0f766e; font-weight: 600; }
  .list .actions button.primary:hover { background: #115e59; }
`;

let target: HTMLMediaElement | undefined;
/** Video page of `target`: "" is the tab itself. */
let targetAddress = "";
/** Whether the button shows, per video page ("" is the tab itself). */
const enabled = new Map<string, Promise<boolean | undefined>>();
let hideTimer: ReturnType<typeof setTimeout> | undefined;
/** "Hide" was clicked: no button on this tab until the page reloads. */
let dismissed = false;
let lastMove = 0;
/** Last pointer position, to show the button when a video appears under it. */
let pointer: { x: number; y: number } | undefined;
let ui: ReturnType<typeof createUi> | undefined;

function createUi() {
  const host = document.createElement("div");
  const root = host.attachShadow({ mode: "closed" });
  const style = element("style", STYLE);
  const box = element("div", "", "box");
  const button = element("button", `⬇ ${t("contentDownloadVideo")}`, "main");
  button.title = t("contentDownloadTitle");
  const panel = element("div", "", "panel");
  panel.hidden = true;
  const close = element("button", "✕", "close");
  close.title = t("close");
  close.setAttribute("aria-label", t("close"));
  const list = element("div", "", "list");
  list.setAttribute("role", "status");
  panel.append(close, list);
  box.append(button, panel);
  root.append(style, box);
  // Keeps the click from also pausing the video or following a page link.
  for (const type of ["click", "dblclick", "pointerdown", "mousedown", "pointerup", "mouseup"]) {
    box.addEventListener(type, (event) => event.stopPropagation());
  }
  // Clicking the button again closes the list.
  onClick(button, () => (panel.hidden ? void download() : closePanel()));
  onClick(close, closePanel);
  return { host, box, button, panel, list };
}

function openPanel(...nodes: HTMLElement[]) {
  if (!ui) return;
  // Always last: hides the button on this tab until the page is reloaded.
  const dismiss = element("button", t("contentHide"), "dismiss");
  dismiss.title = t("contentHideTitle");
  onClick(dismiss, () => {
    dismissed = true;
    closePanel();
    hide();
  });
  ui.list.replaceChildren(...nodes, dismiss);
  ui.panel.hidden = false;
}

function closePanel() {
  if (!ui) return;
  ui.panel.hidden = true;
  ui.list.replaceChildren();
}

// Clicking outside the list, or Esc, also closes it.
window.addEventListener(
  "pointerdown",
  (event) => {
    if (ui && !ui.panel.hidden && !event.composedPath().includes(ui.host)) closePanel();
  },
  true,
);
window.addEventListener(
  "keydown",
  (event) => {
    if (event.key === "Escape" && ui && !ui.panel.hidden) closePanel();
  },
  true,
);

// On the YouTube home page, previews play without opening the video: the tab URL
// is of no use, so the video link around the preview applies.
const YOUTUBE_HOST = /(^|\.)youtube\.com$/i;
const YOUTUBE_VIDEO = /^\/(watch|shorts\/|live\/|embed\/)/;
const VIDEO_LINK = 'a[href*="/watch?v="], a[href*="/shorts/"]';
const LINK_DEPTH = 12;

/**
 * Video page: "" for the tab itself, the video link in a preview, or `undefined`
 * without a single link (then the button does not show, since it could not download).
 */
function videoAddress(media: HTMLMediaElement): string | undefined {
  if (!YOUTUBE_HOST.test(location.hostname) || YOUTUBE_VIDEO.test(location.pathname)) return "";
  let node: Element | null = media;
  for (let depth = 0; node && depth < LINK_DEPTH; depth++) {
    const links = new Set<string>();
    const own = node.closest("a");
    if (own?.matches(VIDEO_LINK)) links.add(videoLink(own.href));
    for (const link of node.querySelectorAll<HTMLAnchorElement>(VIDEO_LINK)) {
      links.add(videoLink(link.href));
    }
    // More than one video around: this is the whole list, not the preview.
    if (links.size > 0) return links.size === 1 ? [...links][0] : undefined;
    node = node.parentElement ?? (node.getRootNode() as ShadowRoot).host ?? null;
  }
  return undefined;
}

/** The link without tracking parameters, so two links to the same video match. */
function videoLink(href: string): string {
  const url = new URL(href);
  const id = url.searchParams.get("v");
  return url.pathname === "/watch" && id ? `${url.origin}/watch?v=${id}` : url.origin + url.pathname;
}

function onClick(button: HTMLButtonElement, action: () => void) {
  button.addEventListener("click", (event) => {
    if (event.isTrusted) action();
  });
}

window.addEventListener(
  "pointermove",
  (event) => {
    if (!event.isTrusted || event.timeStamp - lastMove < 150) return;
    lastMove = event.timeStamp;
    pointer = { x: event.clientX, y: event.clientY };
    if (ui && event.composedPath().includes(ui.host)) return keep();
    // Site controls often cover the video, so event.target is not enough.
    const media = mediaAt(event.clientX, event.clientY);
    if (media && isLarge(media)) void show(media);
    else if (target) hideTimer ??= setTimeout(hide, 1200);
  },
  { capture: true, passive: true },
);
// Any page scroll (carousels, self-moving lists) arrives here: the button follows
// the video instead of vanishing while it is still on screen.
let placing = false;
window.addEventListener(
  "scroll",
  () => {
    if (!target || placing) return;
    placing = true;
    requestAnimationFrame(() => {
      placing = false;
      place();
    });
  },
  { capture: true, passive: true },
);

// A video that opens in a page popup (quick preview, featured player) may appear
// under a still pointer: without movement, the button would not show.
for (const type of ["play", "loadeddata"]) {
  addEventListener(
    type,
    (event) => {
      const media = event.target;
      if (!(media instanceof HTMLMediaElement) || !pointer || media === target) return;
      if (mediaAt(pointer.x, pointer.y) === media && isLarge(media)) void show(media);
    },
    true,
  );
}

/**
 * Many players cover the video with layers or set `pointer-events: none` on it,
 * so `elementsFromPoint` does not find it. That is why geometry also counts.
 */
function mediaAt(x: number, y: number): HTMLMediaElement | undefined {
  const hit = document
    .elementsFromPoint(x, y)
    .find((element) => element instanceof HTMLMediaElement);
  if (hit) return hit;
  return allMedia().find((media) => {
    const rect = media.getBoundingClientRect();
    return x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
  });
}

/** Page videos and audio, including inside open shadow roots. */
function allMedia(): HTMLMediaElement[] {
  const found: HTMLMediaElement[] = [];
  const visit = (root: Document | ShadowRoot) => {
    found.push(...root.querySelectorAll<HTMLMediaElement>("video, audio"));
    for (const element of root.querySelectorAll("*")) {
      if (element.shadowRoot) visit(element.shadowRoot);
    }
  };
  visit(document);
  return found;
}

// Reports media with their own URL, so the extension popup can list them.
// Media assembled from pieces (blob:) have no URL and are left out.
const reported = new Set<string>();
for (const type of ["loadedmetadata", "play"]) {
  addEventListener(
    type,
    (event) => {
      const media = event.target;
      if (!(media instanceof HTMLMediaElement) || media.mediaKeys) return;
      const url = media.currentSrc || media.src;
      if (!/^https?:/i.test(url) || reported.has(url)) return;
      reported.add(url);
      const kind = media instanceof HTMLAudioElement ? "audio" : "video";
      void ask({ type: "elementMedia", url, kind });
    },
    true,
  );
}

// Videos assembled from pieces (YouTube and the like) can only be downloaded
// through the page qualities, which the app takes a few seconds to list. Shortly
// after such a video starts, the lookup runs, once per page URL.
let prefetched = "";
let prefetchTimer: ReturnType<typeof setTimeout> | undefined;
window.addEventListener(
  "play",
  (event) => {
    if (!pagePlayer(event.target)) return;
    clearTimeout(prefetchTimer);
    debugLog("video started: prefetch in 1 s");
    prefetchTimer = setTimeout(() => void prefetch(), 1000);
  },
  true,
);

/** The page's main video, assembled from pieces (not previews). */
function pagePlayer(media: EventTarget | null): media is HTMLVideoElement {
  if (!(media instanceof HTMLVideoElement) || media.mediaKeys || !isLarge(media)) return false;
  if (/^https?:/i.test(media.currentSrc || media.src)) return false;
  // Home page previews are left out: they would cause many useless lookups.
  return videoAddress(media) === "";
}

// When the page is opened directly, the video may have started before this
// script: "play" already fired, so the lookup goes out now.
for (const video of document.querySelectorAll("video")) {
  if (!video.paused && pagePlayer(video)) {
    debugLog("video already playing on load: prefetch");
    void prefetch();
    break;
  }
}

async function prefetch() {
  const page = location.href.split("#")[0] ?? "";
  if (page === prefetched) return;
  if (!(await overlayAllowed(""))) return;
  prefetched = page;
  debugLog("prefetch sent");
  void ask({ type: "prefetchFormats" });
}

function isLarge(media: HTMLMediaElement): boolean {
  const { width, height } = media.getBoundingClientRect();
  return media instanceof HTMLAudioElement ? width > 0 : width >= 160 && height >= 90;
}

function keep() {
  clearTimeout(hideTimer);
  hideTimer = undefined;
}

async function show(media: HTMLMediaElement) {
  if (dismissed) return;
  keep();
  // The video may have moved (popup opening, layout changing).
  if (media === target) return place();
  const address = media.mediaKeys || isDirect(media) ? "" : videoAddress(media);
  if (address === undefined) return debugLog("button: preview without a single video link");
  if (!(await overlayAllowed(address))) return debugLog("button: off for this page or no reply from the extension");
  ui ??= createUi();
  target = media;
  targetAddress = address;
  closePanel();
  // In fullscreen only what is inside the displayed element shows.
  const full = document.fullscreenElement;
  (full && !(full instanceof HTMLMediaElement) ? full : document.documentElement).append(ui.host);
  place();
  // The button appeared: the user will likely click soon, so the lookup starts now.
  if (address === "" && pagePlayer(media)) void prefetch();
}

/** When YouTube switches videos, the tab URL changes without reloading. */
async function overlayAllowed(address: string): Promise<boolean> {
  const key = address || location.href.split("#")[0] || "";
  let answer = enabled.get(key);
  if (!answer) {
    answer = ask<boolean>({ type: "overlayEnabled", url: address || undefined });
    enabled.set(key, answer);
  }
  const allowed = await answer;
  // Without a reply (service worker restarting), try again on the next move.
  if (allowed === undefined) enabled.delete(key);
  return allowed === true;
}

// The extension popup turns the button on and off: it applies at once, without reloading.
chrome.storage.onChanged.addListener((changes, area) => {
  if (area !== "local" || !("settings" in changes)) return;
  enabled.clear();
  hide();
});

function isDirect(media: HTMLMediaElement): boolean {
  return /^https?:/i.test(media.currentSrc || media.src);
}

/** Places the button in the video's corner, or removes it if the video left the screen. */
function place() {
  if (!target || !ui) return;
  const rect = target.getBoundingClientRect();
  const visible =
    rect.width > 0 && rect.bottom > 0 && rect.right > 0 && rect.top < innerHeight && rect.left < innerWidth;
  if (!visible || !target.isConnected) return hide();
  ui.box.hidden = false;
  ui.box.style.top = `${Math.max(rect.top, 0) + 8}px`;
  ui.box.style.left = `${Math.max(rect.left, 0) + 8}px`;
}

function hide() {
  keep();
  target = undefined;
  ui?.host.remove();
}

function showText(text: string) {
  openPanel(element("p", text));
}

/** Last list of qualities, until the page reloads or switches videos. */
let answered: { address: string; page: PageAnswer } | undefined;

async function download() {
  const media = target;
  if (!media || !ui) return;
  if (media.mediaKeys) return showText(t("contentProtected"));
  const url = media.currentSrc || media.src;
  if (/^https?:/i.test(url)) return offerFile(media, url);

  const videoPage = targetAddress || undefined;
  const address = videoPage ?? location.href.split("#")[0] ?? "";
  const started = performance.now();
  const local = answered?.address === address;
  debugLog("click on Download this video", { preview: !!videoPage, cached: local });
  if (!local) {
    showText(t("contentFetching"));
  }
  const [page, found] = await Promise.all([
    answered?.address === address ? answered.page : ask<PageAnswer>({ type: "pageFormats", url: videoPage }),
    ask<MediaItem[]>({ type: "tabMedia" }),
  ]);
  debugLog("qualities reached the page", {
    ms: Math.round(performance.now() - started),
    status: page?.status ?? "no reply",
  });
  if (page?.status === "ok") answered = { address, page };
  const list = found ?? [];
  if (media !== target) return;
  const nodes: HTMLElement[] = [];
  if (page?.status === "ok" && page.formats.length > 0) {
    const best = bestFormat(page.formats);
    if (!(await askFirst()) && best) {
      // Direct download: best quality and the app's default output format.
      debugLog("direct download", { quality: best.label });
      return send({ type: "sendPageVideo", format: best.format, url: videoPage });
    }
    if (media !== target) return;
    nodes.push(
      choicePanel(
        page.title,
        page.formats,
        async ({ format, output, subfolder }) => {
          await send({ type: "sendPageVideo", format, output, subfolder, url: videoPage });
          return true;
        },
        closePanel,
      ),
    );
    const more = element("button", t("contentOpenInApp"), "more");
    more.title = t("contentOpenInAppTitle");
    onClick(more, () => void send({ type: "openInApp", url: videoPage }, t("openedInAppDot")));
    nodes.push(more);
  }
  if (list.length > 0) {
    nodes.push(element("p", t("contentDetectedMedia")));
    for (const item of list) {
      const button = choiceButton(item.name, item.size, mediaTags(item));
      button.title = `${item.name}\n${mediaDetails(item)}`;
      onClick(button, () => void send({ type: "sendTabMedia", url: item.url }));
      nodes.push(button);
    }
  }
  if (nodes.length === 0) {
    const reason = page?.status === "error" ? ` (${page.message})` : "";
    return showText(t("contentNoQualities", reason));
  }
  openPanel(...nodes);
}

/**
 * Direct file: the site serves a single quality, the original. Even so the choice
 * shows first, with the name and size, so nothing is sent by accident.
 */
async function offerFile(media: HTMLMediaElement, url: string) {
  // Direct download: there is a single file, nothing to choose.
  if (!(await askFirst())) return send({ type: "sendElement", url });
  if (media !== target) return;
  showText(t("contentChecking"));
  const found = (await ask<MediaItem[]>({ type: "tabMedia" })) ?? [];
  if (media !== target) return;
  const item = found.find((entry) => entry.url === url);
  const title = element("h3", titleFileName(document.title, url, item?.mime) ?? item?.name ?? t("contentVideoFile"));
  title.title = title.textContent;
  const fallback = { url, type: "file", kind: "video", name: title.textContent, mime: "", withOrigin: false } as const;
  const button = choiceButton(t("contentOriginalQuality"), item?.size, mediaTags(item ?? fallback));
  button.title = item ? mediaDetails(item) : t("contentSingleFile");
  onClick(button, () => void send({ type: "sendElement", url }));
  openPanel(title, button);
}

/** "Ask before downloading" setting: without a reply, shows the options (the default). */
async function askFirst(): Promise<boolean> {
  const settings = await loadSettings().catch(() => undefined);
  return settings?.askBeforeDownload ?? true;
}

/** One-line button: label and badges (size and tags). */
function choiceButton(text: string, size: number | undefined, tags: readonly string[]): HTMLButtonElement {
  const button = element("button", "", "choice");
  button.append(element("span", text, "label"), ...chips(size, tags));
  return button;
}

async function send(message: ContentMessage, notice = t("sentToAppDot")) {
  const media = target;
  showText(t("sending"));
  const result = await ask<ItemResult>(message);
  if (media !== target) return;
  if (result?.status !== "ok") {
    return showText(t("contentSendFailed", result?.message ?? t("contentReloadPage")));
  }
  showText(notice);
  // The success notice goes away on its own, unless other content took over the panel.
  const shown = ui?.list.firstElementChild;
  setTimeout(() => {
    if (ui && !ui.panel.hidden && ui.list.firstElementChild === shown) closePanel();
  }, SENT_NOTICE_MS);
}

/** How long the "Sent to the app." notice stays on screen. */
const SENT_NOTICE_MS = 2000;
