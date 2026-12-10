// Messages from the extension pages and the content script to the service worker.
import { skipNext } from "./capture.ts";
import { cleanSubfolder, KINDS, titleFileName } from "./classify.ts";
import { buildRequest, isEmbedded, tabStoreId } from "./context.ts";
import { t } from "./i18n.ts";
import {
  MAX_BATCH,
  type BatchGroup,
  type BatchItem,
  type ContentMessage,
  type PageMessage,
  type Status,
} from "./messages-types.ts";
import { sendNative, sendOne, type Download, type ItemResult } from "./native.ts";
import { forgetIds, requestIds, sendSource } from "./request-ids.ts";
import { findRequest } from "./requests.ts";
import { isHttp } from "./rules.ts";
import { loadSettings, overlayShown } from "./settings.ts";
import { ready, state } from "./state.ts";
import { trackElementMedia } from "./media.ts";
import { inspectPage, openPageInApp, prefetchPage, sendPageVideo, videoPage } from "./page-video.ts";
import { setError } from "./status.ts";

/** Margin below the host's 1 MiB limit. */
const MAX_BATCH_BYTES = 900_000;

const failure = (message: string): ItemResult => ({ status: "error", message });

export async function handleMessage(
  message: PageMessage | ContentMessage,
  sender: chrome.runtime.MessageSender,
): Promise<unknown> {
  if (sender.id !== chrome.runtime.id) return undefined;
  if (sender.url?.startsWith(chrome.runtime.getURL(""))) {
    return handlePage(message as PageMessage);
  }
  return sender.tab ? handleContent(message as ContentMessage, sender, sender.tab) : undefined;
}

async function handlePage(message: PageMessage): Promise<unknown> {
  await ready();
  switch (message.type) {
    case "status":
      return { media: state.media[message.tabId] ?? [], lastError: state.lastError } satisfies Status;
    case "ping":
    case "showApp":
      return sendOne({ type: message.type });
    case "clearError":
      return setError("");
    case "sendMedia":
      return sendTabMedia(message.tabId, message.url);
    case "sendBatch":
      return sendBatch(message.tabId, message.items, message.group);
    case "pageFormats": {
      const tab = await chrome.tabs.get(message.tabId).catch(() => undefined);
      return inspectPage(message.tabId, tab?.url);
    }
    case "sendPageVideo": {
      const tab = await chrome.tabs.get(message.tabId).catch(() => undefined);
      return sendPageVideo(message.tabId, tab?.url, message.format, message.output, message.subfolder);
    }
    case "openInApp": {
      const tab = await chrome.tabs.get(message.tabId).catch(() => undefined);
      return openPageInApp(tab?.url);
    }
  }
}

async function handleContent(
  message: ContentMessage,
  sender: chrome.runtime.MessageSender,
  tab: chrome.tabs.Tab,
): Promise<unknown> {
  await ready();
  const tabId = tab.id ?? -1;
  switch (message.type) {
    case "skipNext":
      return skipNext(tabId, message.url, sender.url);
    case "overlayEnabled":
      return overlayShown(await loadSettings(), tab.url, videoPage(tab.url, message.url));
    case "tabMedia":
      return state.media[tabId] ?? [];
    case "pageFormats":
      return inspectPage(tabId, videoPage(tab.url, message.url));
    case "prefetchFormats":
      return prefetchPage(videoPage(tab.url, message.url));
    case "sendPageVideo":
      return sendPageVideo(
        tabId,
        videoPage(tab.url, message.url),
        String(message.format),
        message.output,
        message.subfolder,
      );
    case "openInApp":
      return openPageInApp(videoPage(tab.url, message.url));
    case "sendTabMedia":
      return sendTabMedia(tabId, message.url);
    case "elementMedia":
      return trackElementMedia(
        tabId,
        message.url,
        message.kind === "audio" ? "audio" : "video",
        sender.url,
      );
    case "sendElement": {
      if (!isHttp(message.url)) return failure(t("errorInvalidUrl"));
      const known = state.media[tabId]?.find((media) => media.url === message.url);
      const storeId = await tabStoreId(tabId);
      return sendSource(tabId, {
        url: message.url,
        mime: known?.mime,
        kind: known?.kind,
        // Reported by the browser, not by the page.
        page: sender.url,
        topPage: tab.url,
        authorization: (await findRequest(message.url, storeId, tabId))?.authorization,
        title: tab.title,
        // The button sits over the on-screen video: the tab title names it better.
        fileName: titleFileName(tab.title, message.url, known?.mime),
        storeId,
      });
    }
  }
}

/** Only accepts what was detected in the same tab. */
async function sendTabMedia(tabId: number, url: string): Promise<ItemResult> {
  const media = state.media[tabId]?.find((item) => item.url === url);
  if (!media) return failure(t("errorMediaGone"));
  const tab = await chrome.tabs.get(tabId).catch(() => undefined);
  const storeId = await tabStoreId(tabId);
  return sendSource(tabId, {
    url,
    mime: media.mime,
    kind: media.kind,
    page: media.page ?? tab?.url,
    topPage: tab?.url,
    authorization: (await findRequest(url, storeId, tabId))?.authorization,
    withOrigin: media.withOrigin,
    title: tab?.title,
    storeId,
    // A manifest name (index.m3u8) is no use for the final file.
    fileName: media.type === "file" ? media.name : undefined,
  });
}

/** Returns one result per item, in the same order. */
export async function sendBatch(
  tabId: number,
  items: BatchItem[],
  group?: BatchGroup,
): Promise<ItemResult[]> {
  if (items.length > MAX_BATCH) return items.map(() => failure(t("errorBatchTooLarge")));
  const storeId = await tabStoreId(tabId);
  const tab = await chrome.tabs.get(tabId).catch(() => undefined);
  const results: ItemResult[] = items.map(() => failure(t("errorInvalidUrl")));
  const ids = await requestIds(tabId, items.map(({ url }) => url));
  const downloads: { index: number; item: Download }[] = [];
  const grouped = validGroup(group);
  for (const [index, { url, kind, page, fileName, subfolder }] of items.entries()) {
    if (!isHttp(url) || !KINDS.includes(kind)) continue;
    const request = await buildRequest(ids[index]!, {
      url,
      kind,
      page,
      topPage: isEmbedded(kind) ? tab?.url : undefined,
      storeId,
      title: tab?.title,
      fileName: typeof fileName === "string" ? fileName : undefined,
    });
    const folder = typeof subfolder === "string" ? cleanSubfolder(subfolder) : "";
    if (folder) request.subfolder = folder;
    if (request.type === "addMedia") {
      // Videos and streams go one by one, but with the batch group and key.
      results[index] = await sendOne({ ...request, ...grouped });
    } else {
      const { type: _, ...item } = request;
      downloads.push({ index, item });
    }
  }
  const sent = await sendDownloads(downloads.map(({ item }) => item), grouped);
  downloads.forEach(({ index }, i) => (results[index] = sent[i]!));
  const done = items.filter((_, index) => results[index]!.status === "ok");
  await forgetIds(tabId, done.map(({ url }) => url));
  return results;
}

/** The name comes from the page: the app validates it again. */
function validGroup(group: BatchGroup | undefined): { group: string; groupKey: string } | undefined {
  if (typeof group?.name !== "string" || typeof group.key !== "string") return undefined;
  const name = group.name.trim();
  const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
  if (!name || [...name].length > 200 || /\p{Cc}/u.test(name) || !uuid.test(group.key)) return undefined;
  return { group: name, groupKey: group.key };
}

async function sendDownloads(
  items: Download[],
  group?: { group: string; groupKey: string },
): Promise<ItemResult[]> {
  if (items.length === 0) return [];
  const request = { type: "addBatch", items, ...group } as const;
  const size = new TextEncoder().encode(JSON.stringify(request)).length;
  if (size > MAX_BATCH_BYTES && items.length > 1) {
    const half = items.length >> 1;
    return [
      ...(await sendDownloads(items.slice(0, half), group)),
      ...(await sendDownloads(items.slice(half), group)),
    ];
  }
  const response = await sendNative(request);
  if (response.status === "batch" && response.results.length === items.length) {
    return response.results;
  }
  const message = response.status === "error" ? response.message : t("errorUnexpectedReply");
  return items.map(() => failure(message));
}
