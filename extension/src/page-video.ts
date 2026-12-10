// Page videos (YouTube and the like): the app lists the qualities with yt-dlp
// and then downloads the chosen one. Only the tab URL goes to the app.
import { cleanChoice } from "./choices.ts";
import { sendNative, sendOne, type ItemResult, type PageFormat } from "./native.ts";
import { debugLog } from "./debug.ts";
import { t } from "./i18n.ts";
import { isHttp } from "./rules.ts";

export interface PageVideo {
  title: string;
  formats: PageFormat[];
}
export type PageAnswer = ({ status: "ok" } & PageVideo) | { status: "error"; message: string };

/** Qualities offered per tab: only these can be requested later. */
const offered = new Map<number, { url: string; formats: Set<string> }>();

function pageUrl(url: string | undefined): string | undefined {
  if (!isHttp(url)) return undefined;
  const clean = new URL(url);
  clean.hash = "";
  return clean.href;
}

/**
 * URL to inspect: the tab's or, if the page points to another one (the video of
 * a preview), that one, as long as it is on the same site as the tab.
 */
export function videoPage(tabUrl: string | undefined, url: unknown): string | undefined {
  if (typeof url !== "string" || !isHttp(url) || !isHttp(tabUrl)) return tabUrl;
  return new URL(url).hostname === new URL(tabUrl).hostname ? url : undefined;
}

/** yt-dlp takes seconds per page: recent answers are cached. */
const CACHE_MS = 30 * 60_000;
const CACHE_MAX = 30;
const answers = new Map<string, { at: number; answer: Promise<PageAnswer> }>();
/**
 * Copy of successful answers in storage.session: the browser stops an idle
 * service worker after about 30 s, and a prefetch would be lost with its memory.
 */
const SAVED_KEY = "pageAnswers";
type Saved = Record<string, { at: number; answer: PageAnswer }>;

/** Identical requests in flight or recent reuse the same answer. */
function lookup(url: string): Promise<PageAnswer> {
  const now = Date.now();
  const cached = answers.get(url);
  if (cached && now - cached.at < CACHE_MS) {
    debugLog("qualities: reused from memory", { host: host(url), ageMs: now - cached.at });
    return cached.answer;
  }
  const answer = fromSaved(url, now);
  answers.delete(url);
  answers.set(url, { at: now, answer });
  if (answers.size > CACHE_MAX) answers.delete(answers.keys().next().value as string);
  // Errors are not kept: the next attempt asks again.
  void answer.then((result) => {
    if (result.status === "error" && answers.get(url)?.answer === answer) answers.delete(url);
  });
  return answer;
}

async function fromSaved(url: string, now: number): Promise<PageAnswer> {
  const saved = await readSaved();
  const entry = saved[url];
  if (entry && now - entry.at < CACHE_MS) {
    answers.set(url, { at: entry.at, answer: Promise.resolve(entry.answer) });
    debugLog("qualities: reused from session", { host: host(url), ageMs: now - entry.at });
    return entry.answer;
  }
  const answer = await ask(url);
  if (answer.status === "ok") {
    const latest = await readSaved();
    latest[url] = { at: now, answer };
    const kept = Object.entries(latest)
      .filter(([, item]) => now - item.at < CACHE_MS)
      .sort(([, a], [, b]) => a.at - b.at)
      .slice(-CACHE_MAX);
    await chrome.storage.session.set({ [SAVED_KEY]: Object.fromEntries(kept) }).catch(() => undefined);
  }
  return answer;
}

async function readSaved(): Promise<Saved> {
  const stored = await chrome.storage.session.get(SAVED_KEY).catch(() => ({}));
  const saved = (stored as Record<string, unknown>)[SAVED_KEY];
  return saved && typeof saved === "object" ? { ...(saved as Saved) } : {};
}

/** Only the site, for logs: the URL may identify the person. */
function host(url: string): string {
  return URL.canParse(url) ? new URL(url).hostname : "";
}

async function ask(url: string): Promise<PageAnswer> {
  const started = Date.now();
  debugLog("qualities: asking the app", { host: host(url) });
  const response = await sendNative({ type: "inspectPage", url });
  debugLog("qualities: app reply", {
    host: host(url),
    ms: Date.now() - started,
    status: response.status,
  });
  if (response.status === "error") return response;
  if (response.status !== "formats") {
    return { status: "error", message: t("errorUnexpectedReply") };
  }
  const formats = response.formats.filter(
    (f) => typeof f.label === "string" && typeof f.format === "string",
  );
  return { status: "ok", title: response.title, formats };
}

export async function inspectPage(tabId: number, tabUrl: string | undefined): Promise<PageAnswer> {
  const url = pageUrl(tabUrl);
  if (!url) return { status: "error", message: t("errorPageNotDownloadable") };
  const answer = await lookup(url);
  if (answer.status === "ok") {
    offered.set(tabId, { url, formats: new Set(answer.formats.map((f) => f.format)) });
  }
  return answer;
}

/** Prefetch: only warms the answer, without unlocking qualities for the tab. */
export function prefetchPage(tabUrl: string | undefined) {
  const url = pageUrl(tabUrl);
  debugLog("qualities: prefetch requested", { host: url ? host(url) : "" });
  if (url) void lookup(url);
}

/**
 * Sends the quality chosen in the browser, with optional output format and
 * subfolder (`output` and `subfolder` come from the page and are filtered here).
 */
export async function sendPageVideo(
  tabId: number,
  tabUrl: string | undefined,
  format: string,
  output?: unknown,
  subfolder?: unknown,
): Promise<ItemResult> {
  const url = pageUrl(tabUrl);
  // The service worker may have restarted since the list was shown.
  if (url && offered.get(tabId)?.url !== url) await inspectPage(tabId, tabUrl);
  const known = offered.get(tabId);
  if (!url || known?.url !== url || !known.formats.has(format)) {
    return { status: "error", message: t("errorReopenQualities") };
  }
  return sendOne({
    type: "addMedia",
    id: crypto.randomUUID(),
    url,
    kind: "page",
    format,
    chosen: true,
    ...cleanChoice(output, subfolder),
  });
}

/** Opens the page in the app's "Add" dialog, the choice screen before downloading. */
export async function openPageInApp(tabUrl: string | undefined): Promise<ItemResult> {
  const url = pageUrl(tabUrl);
  if (!url) return { status: "error", message: t("errorPageNotDownloadable") };
  return sendOne({ type: "openAdd", url });
}

export function forgetPage(tabId: number) {
  offered.delete(tabId);
}
