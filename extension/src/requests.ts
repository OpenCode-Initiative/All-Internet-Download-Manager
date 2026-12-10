// Recent browser requests, in memory only: which tab and which redirects a
// download came from, and the `Authorization` it used.
import { tabStoreId, withoutHash } from "./context.ts";

export const REQUEST_TTL = 120_000;
const MAX_REQUESTS = 200;
const MAX_REDIRECTS = 20;
const MAX_AUTHORIZATION = 8192;

export type SentDetails = Pick<
  chrome.webRequest.OnSendHeadersDetails,
  "requestId" | "url" | "tabId" | "type" | "requestHeaders"
>;

export interface SentRequest {
  tabId: number;
  /** From the first URL to the final one, without fragments. */
  urls: string[];
  /** Tab page, when the request came from an inner frame. */
  topPage: Promise<string | undefined> | undefined;
  storeId: Promise<string | undefined>;
  /** Sent to the final URL. Never stored and never used for another URL. */
  authorization: string | undefined;
  time: number;
}

const requests = new Map<string, SentRequest>();

/** Called again, with the same `requestId`, on every redirect. */
export function trackRequest(details: SentDetails): void {
  const { requestId, tabId, type } = details;
  const previous = requests.get(requestId);
  // Reinserting keeps the map in time order.
  requests.delete(requestId);
  removeExpired();
  const authorization = details.requestHeaders?.find(
    ({ name }) => name.toLowerCase() === "authorization",
  )?.value;
  const navigation = type === "main_frame" || type === "sub_frame" || type === "other";
  if (!navigation && !authorization) return;
  // Only Firefox reports the container.
  const { cookieStoreId } = details as { cookieStoreId?: string };
  requests.set(requestId, {
    tabId,
    urls: [...(previous?.urls ?? []), withoutHash(details.url)].slice(-MAX_REDIRECTS),
    topPage:
      previous?.topPage ??
      (type === "sub_frame"
        ? chrome.tabs.get(tabId).then((tab) => tab.url, () => undefined)
        : undefined),
    storeId:
      previous?.storeId ??
      (cookieStoreId ? Promise.resolve(cookieStoreId) : tabStoreId(tabId).catch(() => undefined)),
    authorization:
      authorization && authorization.length <= MAX_AUTHORIZATION ? authorization : undefined,
    time: Date.now(),
  });
  if (requests.size > MAX_REQUESTS) requests.delete(requests.keys().next().value!);
}

function removeExpired(): void {
  for (const [id, { time }] of requests) {
    if (Date.now() - time < REQUEST_TTL) return;
    requests.delete(id);
  }
}

/**
 * The most recent request that ended at `url`, in the same cookie store and,
 * if given, the same tab. Without a store, Chromium's default one applies.
 */
export async function findRequest(
  url: string,
  storeId = "0",
  tabId?: number,
): Promise<SentRequest | undefined> {
  removeExpired();
  const target = withoutHash(url);
  const found: SentRequest[] = [];
  for (const request of [...requests.values()]) {
    if (request.urls.at(-1) !== target) continue;
    if (tabId !== undefined && request.tabId !== tabId) continue;
    if ((await request.storeId) === storeId) found.push(request);
  }
  const last = found.at(-1);
  // With different credentials there is no way to tell which one belongs to this download.
  return last && found.some(({ authorization }) => authorization !== last.authorization)
    ? { ...last, authorization: undefined }
    : last;
}

/** Simulates a service worker restart in tests. */
export function forgetRequestsForTest(): void {
  requests.clear();
}
