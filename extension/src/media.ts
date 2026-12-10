// Media detected per tab, only by reading response headers.
import { describeHls, knownSegment, variantOfListed } from "./hls-info.ts";
import {
  classify,
  dispositionName,
  isPage,
  isSegment,
  manifestKind,
  mimeType,
  urlFileName,
} from "./classify.ts";
import { withoutHash } from "./context.ts";
import { isHttp } from "./rules.ts";
import { ready, save, state, type MediaItem } from "./state.ts";
import { showMediaCount } from "./status.ts";

export const MAX_PER_TAB = 30;
/** Sound effects and previews are not of interest. */
const MIN_SIZE = 100 * 1024;

export type HeadersDetails = Pick<
  chrome.webRequest.OnHeadersReceivedDetails,
  "url" | "tabId" | "type" | "statusCode" | "responseHeaders" | "initiator"
> & { documentUrl?: string | undefined };

function header(details: HeadersDetails, name: string): string | undefined {
  return details.responseHeaders?.find((h) => h.name.toLowerCase() === name)?.value;
}

/** Pure logic: interprets a response as media. */
export function detectMedia(details: HeadersDetails): MediaItem | undefined {
  const { url, type, statusCode } = details;
  const success = (statusCode >= 200 && statusCode < 300) || statusCode === 304;
  if (!isHttp(url) || !success) return undefined;
  const mime = mimeType(header(details, "content-type"));
  const disposition = header(details, "content-disposition");
  // Opened in the tab itself as an attachment: it is a regular download.
  if (type === "main_frame" && /^\s*attachment/i.test(disposition ?? "")) return undefined;

  const hints = { url, mime, disposition };
  const manifest = manifestKind(hints);
  const item: MediaItem = {
    url: withoutHash(url),
    type: manifest ?? "file",
    kind: "video",
    name: dispositionName(disposition) || urlFileName(url) || new URL(url).hostname,
    mime,
    withOrigin: type === "xmlhttprequest",
  };
  // Firefox reports the document. Chromium, only the origin.
  const page = details.documentUrl ?? details.initiator;
  if (isHttp(page)) item.page = page;
  if (manifest) return item;

  if (/^(text|image|font)\/|json|javascript|xhtml/.test(mime)) return undefined;
  const kind = classify(hints);
  if ((kind !== "video" && kind !== "audio") || isSegment(url, mime)) return undefined;
  const total = /\/(\d+)$/.exec(header(details, "content-range") ?? "")?.[1];
  const length = statusCode === 200 ? header(details, "content-length") : undefined;
  const size = Number(total ?? length ?? 0) || 0;
  if (size > 0 && size < MIN_SIZE) return undefined;
  return { ...item, kind, ...(size > 0 && { size }) };
}

export async function trackMedia(details: HeadersDetails): Promise<void> {
  const { tabId, type, statusCode } = details;
  if (tabId < 0) return;
  const media = detectMedia(details);
  const redirect = statusCode >= 300 && statusCode < 400 && statusCode !== 304;
  const navigated =
    type === "main_frame" && !redirect && isPage(header(details, "content-type"));
  if (!media && !navigated) return;
  await ready();
  if (navigated) delete state.media[tabId];
  if (media && !knownSegment(media.url)) {
    const list = state.media[tabId] ?? [];
    if (list.some((other) => other.url === media.url)) return;
    // When the limit is reached, the oldest are dropped.
    state.media[tabId] = [...list, media].slice(-MAX_PER_TAB);
  }
  await save("media");
  await showMediaCount(tabId);
  if (media?.type === "hls") void describe(tabId, media.url);
}

/** Reads the HLS manifest to show the quality and approximate size. */
async function describe(tabId: number, url: string): Promise<void> {
  const item = state.media[tabId]?.find((entry) => entry.url === url);
  if (!item) return;
  const found = await describeHls(item);
  if (Object.keys(found).length === 0) return;
  const current = state.media[tabId]?.find((entry) => entry.url === url);
  if (!current) return;
  Object.assign(current, found);
  // A master opened later provides the quality of variants already listed.
  for (const other of state.media[tabId] ?? []) {
    if (other !== current && other.type === "hls" && !other.height) {
      const more = await describeHls(other);
      Object.assign(other, more);
    }
  }
  const list = state.media[tabId] ?? [];
  const urls = list.filter((entry) => entry.type === "hls").map((entry) => entry.url);
  state.media[tabId] = list.filter((entry) =>
    entry.type === "hls" ? !variantOfListed(entry.url, urls) : !knownSegment(entry.url),
  );
  await save("media");
  await showMediaCount(tabId);
}

/** Media played by a <video> or <audio> element, reported by the content script. */
export async function trackElementMedia(
  tabId: number,
  url: string,
  kind: "video" | "audio",
  page: string | undefined,
): Promise<void> {
  if (tabId < 0 || !isHttp(url)) return;
  await ready();
  const clean = withoutHash(url);
  const list = state.media[tabId] ?? [];
  if (list.some((other) => other.url === clean)) return;
  const manifest = manifestKind({ url: clean, mime: "", disposition: undefined });
  const item: MediaItem = {
    url: clean,
    type: manifest ?? "file",
    kind,
    name: urlFileName(clean) || new URL(clean).hostname,
    mime: "",
    withOrigin: false,
  };
  if (isHttp(page)) item.page = page;
  Object.assign(item, await probe(clean));
  if (state.media[tabId]?.some((other) => other.url === clean)) return;
  state.media[tabId] = [...list, item].slice(-MAX_PER_TAB);
  await save("media");
  await showMediaCount(tabId);
  if (item.type === "hls") void describe(tabId, item.url);
}

export async function forgetTab(tabId: number): Promise<void> {
  await ready();
  if (!(tabId in state.media)) return;
  delete state.media[tabId];
  await save("media");
}

/** Size and type of a direct file, via HEAD. Failures leave the item as is. */
async function probe(url: string): Promise<Partial<MediaItem>> {
  try {
    const response = await fetch(url, { method: "HEAD", credentials: "include", signal: AbortSignal.timeout(5000) });
    if (!response.ok) return {};
    const size = Number(response.headers.get("content-length") ?? 0);
    const mime = (response.headers.get("content-type") ?? "").split(";")[0]!.trim();
    return { ...(size > 0 ? { size } : {}), ...(mime ? { mime } : {}) };
  } catch {
    return {};
  }
}
