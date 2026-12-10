// Download capture. The file leaves the browser only after the app confirms.
// On any failure, the download stays in the browser.
import { buildRequest, withoutHash } from "./context.ts";
import { t } from "./i18n.ts";
import { sendOne, type ItemResult } from "./native.ts";
import { findRequest, type SentRequest } from "./requests.ts";
import { downloadUrl, isHttp, shouldCapture, type DownloadItem } from "./rules.ts";
import { loadSettings } from "./settings.ts";
import { ready, save, state, type Pending, type Skip } from "./state.ts";
import { setError } from "./status.ts";

const POST_TTL = 60_000;
const SKIP_TTL = 20_000;
const MAX_SKIPS = 20;
const MAX_SKIP_URL = 16_384;
const MAX_HANDLED = 200;
/** How long to look for a pending item that vanished from the browser's list. */
const PENDING_TTL = 24 * 60 * 60_000;

export async function captureDownload(item: DownloadItem): Promise<void> {
  await ready();
  if (state.handled.includes(item.id)) return;
  state.handled = [...state.handled, item.id].slice(-MAX_HANDLED);
  const url = downloadUrl(item);
  const isPost = state.posts.some(([u, time]) => u === url && Date.now() - time < POST_TTL);
  const request = isHttp(url) ? await findRequest(url, downloadStoreId(item)) : undefined;
  const skip = !item.byExtensionId && takeSkip(item, request);
  await save("handled", "skips");
  if (skip || !shouldCapture(item, await loadSettings(), isPost)) return;
  // Without site access there are no cookies, and the app would download something else.
  if (!(await hasAccess(url))) return;

  // Saved before pausing, so `recoverPending` can continue if the worker dies.
  const pending: Pending = {
    id: crypto.randomUUID(),
    download: item.id,
    fingerprint: await fingerprint(item),
    incognito: item.incognito,
    authorized: !!request?.authorization,
    time: Date.now(),
  };
  state.pending.push(pending);
  await save("pending");
  try {
    await chrome.downloads.pause(item.id);
  } catch {
    // Already finished or cannot be paused.
    await removePending(pending);
    return;
  }
  await finish(pending, item, await sendItem(pending.id, item, request));
}

/** Removes the download from the browser or gives it back, depending on the reply. */
async function finish(pending: Pending, item: DownloadItem, result: ItemResult): Promise<void> {
  if (result.status === "ok") {
    await chrome.downloads.cancel(item.id).catch(() => {});
    const current = await findDownload(item.id);
    if (current && current.state !== "complete") {
      await chrome.downloads.erase({ id: item.id }).catch(() => {});
    }
  } else {
    await giveBack(item.id);
  }
  await removePending(pending);
  if (result.status === "error") {
    await setError(t("captureKept", result.message));
  }
}

async function sendItem(
  id: string,
  item: DownloadItem,
  sent?: SentRequest,
): Promise<ItemResult> {
  try {
    const request = await buildRequest(id, {
      url: downloadUrl(item),
      topPage: await sent?.topPage,
      authorization: sent?.authorization,
      referrer: item.referrer ?? "",
      storeId: downloadStoreId(item),
      fileName: item.filename,
      mime: item.mime,
    });
    return await sendOne(request);
  } catch (error) {
    return { status: "error", message: String(error) };
  }
}

function downloadStoreId(item: DownloadItem): string | undefined {
  // Only Firefox reports the container.
  const { cookieStoreId } = item as { cookieStoreId?: string };
  if (cookieStoreId) return cookieStoreId;
  if (!item.incognito) return undefined;
  return chrome.downloads.onDeterminingFilename ? "1" : "firefox-private";
}

async function findDownload(id: number): Promise<DownloadItem | undefined> {
  return (await chrome.downloads.search({ id }).catch(() => []))[0];
}

/** Firefox reports a paused download as interrupted with USER_CANCELED. */
function isStopped(item: DownloadItem): boolean {
  return item.paused || (item.state === "interrupted" && item.error !== "USER_CANCELED");
}

async function fingerprint(item: DownloadItem): Promise<string> {
  const data = new TextEncoder().encode(`${item.startTime} ${downloadUrl(item)}`);
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
  return Array.from(digest, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** The download ID only persists across sessions in Chromium. */
async function findPending(pending: Pending): Promise<DownloadItem | undefined> {
  const same = await findDownload(pending.download);
  if (same && (await fingerprint(same)) === pending.fingerprint) return same;
  const items = await chrome.downloads
    .search({ orderBy: ["-startTime"], limit: 1000 })
    .catch(() => []);
  for (const item of items) {
    if ((await fingerprint(item)) === pending.fingerprint) return item;
  }
  return undefined;
}

async function giveBack(id: number): Promise<void> {
  try {
    await chrome.downloads.resume(id);
  } catch {
    const item = await findDownload(id);
    // Already complete, canceled by the user or resumed by them.
    if (!item || !isStopped(item)) return;
    // `download` does not open in incognito. The item stays in the browser's list.
    if (item.incognito) return;
    await chrome.downloads.download({ url: downloadUrl(item) }).catch(() => {});
  }
}

async function removePending({ id }: Pending): Promise<void> {
  state.pending = state.pending.filter((other) => other.id !== id);
  await save("pending");
}

/**
 * Resolves what was left paused when the service worker or the browser shut
 * down. The app may have already accepted the request, so it is resent with the
 * same ID instead of going straight back to the browser.
 */
export async function recoverPending(): Promise<void> {
  await ready();
  for (const pending of [...state.pending]) {
    const item = await findPending(pending);
    if (!item) {
      // The browser may not have loaded the list yet: try again next time.
      if (Date.now() - pending.time > PENDING_TTL) await removePending(pending);
      continue;
    }
    state.handled = [...state.handled, item.id].slice(-MAX_HANDLED);
    await save("handled");
    if (!isStopped(item)) {
      await removePending(pending);
    } else if (pending.authorized) {
      // Without the credential the app could not download it.
      await finish(pending, item, { status: "error", message: t("captureInterrupted") });
    } else {
      await finish(pending, item, await sendItem(pending.id, item));
    }
  }
}

async function hasAccess(url: string): Promise<boolean> {
  const { protocol, hostname } = new URL(url);
  return chrome.permissions
    .contains({ origins: [`${protocol}//${hostname}/*`] })
    .catch(() => false);
}

/** `url` is the clicked link, and `page` the document it is in. */
export async function skipNext(tabId: number, url?: unknown, page?: string): Promise<void> {
  await ready();
  const skip: Skip = { tabs: [tabId], until: Date.now() + SKIP_TTL };
  if (typeof url === "string" && url.length <= MAX_SKIP_URL && isHttp(url)) {
    const link = withoutHash(url);
    // A link to the page itself ("#") is just a button.
    if (!isHttp(page) || link !== withoutHash(page)) skip.url = link;
  }
  state.skips = [...liveSkips(), skip].slice(-MAX_SKIPS);
  await save("skips");
}

const liveSkips = () => state.skips.filter(({ until }) => Date.now() < until);

/** The link may open in another tab. */
export async function trackTab(tabId: number | undefined, opener: number | undefined): Promise<void> {
  if (tabId === undefined || opener === undefined) return;
  await ready();
  const opened = liveSkips().filter(({ tabs }) => tabs.includes(opener));
  if (opened.length === 0) return;
  for (const { tabs } of opened) tabs.push(tabId);
  await save("skips");
}

/** Each Alt applies to one download, from the same link and the same tab. */
function takeSkip(item: DownloadItem, request: SentRequest | undefined): boolean {
  state.skips = liveSkips();
  const urls = [item.url, downloadUrl(item)].filter(isHttp).map(withoutHash);
  urls.push(...(request?.urls ?? []));
  // A negative number means a request without a tab.
  const tabId = request && request.tabId >= 0 ? request.tabId : undefined;
  const index = state.skips.findIndex(({ tabs, url }) => {
    const sameTab = tabId !== undefined && tabs.includes(tabId);
    // Without knowing the tab, the link URL is enough.
    return url ? urls.includes(url) && (sameTab || tabId === undefined) : sameTab;
  });
  if (index < 0) return false;
  state.skips.splice(index, 1);
  return true;
}

/** Records responses to POST, which the app could not repeat. */
export async function trackPost(method: string, url: string, status: number): Promise<void> {
  // A redirect will still produce the response that matters.
  if (status >= 300 && status < 400) return;
  await ready();
  const posts = state.posts.filter(([u, time]) => u !== url && Date.now() - time < POST_TTL);
  if (method === "POST") posts.push([url, Date.now()]);
  else if (posts.length === state.posts.length) return;
  state.posts = posts;
  await save("posts");
}
