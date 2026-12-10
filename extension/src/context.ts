// Builds the requests to the app. It is the only place that sets cookies and
// headers, and only the service worker uses it.
import { baseName, classify, cleanText, manifestKind, titleFileName, type Kind } from "./classify.ts";
import type { Context, Request } from "./native.ts";
import { isHttp } from "./rules.ts";

export interface Source {
  url: string;
  /** Source page, used to compute the referrer. */
  page?: string | undefined;
  /** Referrer already computed by the browser. Empty means none. */
  referrer?: string | undefined;
  /** Also sends `Origin`, like a script request to another origin. */
  withOrigin?: boolean | undefined;
  /** Page of the tab that embeds the file. Without it, it is a navigation to it. */
  topPage?: string | undefined;
  /** Only the one from the browser's request to this same URL. */
  authorization?: string | undefined;
  storeId?: string | undefined;
  fileName?: string | undefined;
  title?: string | undefined;
  mime?: string | undefined;
  kind?: Kind | undefined;
}

/** HLS and DASH manifests become `addMedia`, the rest `addDownload`. */
export async function buildRequest(
  id: string,
  source: Source,
): Promise<Extract<Request, { type: "addDownload" | "addMedia" }>> {
  const url = withoutHash(source.url);
  const context = await buildContext({ ...source, url });
  const manifest = manifestKind(source);
  if (manifest) {
    // The manifest name ("sd.m3u8", "index.m3u8") says nothing: without a given
    // name, use the tab title. The app replaces .m3u8/.mpd with the final extension.
    context.fileName ??= titleFileName(source.title, url) ?? undefined;
    if (!context.fileName) delete context.fileName;
    return { type: "addMedia", id, url, kind: manifest, ...context };
  }
  return { type: "addDownload", id, url, kind: source.kind ?? classify(source), ...context };
}

async function buildContext(source: Source): Promise<Context> {
  const context: Context = { userAgent: navigator.userAgent };
  const referrer = source.referrer ?? referrerFor(source.page, source.url);
  if (isHttp(referrer)) context.referrer = referrer;
  const cookies = await cookieHeader(source);
  if (cookies) context.cookies = cookies;
  if (source.withOrigin && isHttp(source.page)) {
    const { origin } = new URL(source.page);
    if (origin !== new URL(source.url).origin) context.headers = { Origin: origin };
  }
  if (source.authorization) {
    context.headers = { ...context.headers, Authorization: source.authorization };
  }
  const fileName = baseName(source.fileName ?? "");
  if (fileName) context.fileName = fileName;
  const title = cleanText(source.title ?? "");
  if (title) context.pageTitle = title;
  return context;
}

export function withoutHash(url: string): string {
  const parsed = new URL(url);
  parsed.hash = "";
  return parsed.href;
}

/** Browsers' default policy: strict-origin-when-cross-origin. */
export function referrerFor(page: string | undefined, target: string): string | undefined {
  if (!isHttp(page)) return undefined;
  const from = new URL(page);
  const to = new URL(target);
  if (from.protocol === "https:" && to.protocol === "http:") return undefined;
  if (from.origin !== to.origin) return `${from.origin}/`;
  from.hash = from.username = from.password = "";
  return from.href;
}

async function cookieHeader(source: Source): Promise<string> {
  const { url, storeId } = source;
  const cookies = await chrome.cookies
    // The empty key returns regular cookies and those of every partition.
    .getAll({ url, partitionKey: {}, ...(storeId && { storeId }) })
    // Without permission for the site, the request goes without cookies.
    .catch(() => []);
  return cookies
    .filter((cookie) => inPartition(cookie.partitionKey, source))
    .filter((cookie) => !/[\p{Cc};]/u.test(cookie.name + cookie.value))
    .sort((a, b) => b.path.length - a.path.length)
    .map((cookie) => (cookie.name ? `${cookie.name}=${cookie.value}` : cookie.value))
    .join("; ");
}

/** A partitioned cookie (CHIPS) only applies under the top-level site where it was set. */
export function inPartition(
  key: chrome.cookies.CookiePartitionKey | undefined,
  { url, page, topPage }: Pick<Source, "url" | "page" | "topPage">,
): boolean {
  const site = key?.topLevelSite;
  if (!site) return true;
  if (!sameSite(topPage ?? url, site)) return false;
  // Only Chromium 130 or newer also partitions by cross-site frames.
  if (key.hasCrossSiteAncestor === undefined) return true;
  const crossSite = !!topPage && !(sameSite(url, site) && sameSite(page ?? topPage, site));
  return key.hasCrossSiteAncestor === crossSite;
}

/** `site` comes from the browser, already reduced to the registrable domain. */
function sameSite(url: string, site: string): boolean {
  if (!URL.canParse(url) || !URL.canParse(site)) return false;
  const [a, b] = [new URL(url), new URL(site)];
  return (
    a.protocol === b.protocol &&
    (a.hostname === b.hostname || a.hostname.endsWith(`.${b.hostname}`))
  );
}

/** Kinds the page usually displays. The rest are links, opened by navigation. */
export const isEmbedded = (kind: unknown): kind is "image" | "video" | "audio" =>
  kind === "image" || kind === "video" || kind === "audio";

/** Cookie store of the tab: regular, incognito or a Firefox container. */
export async function tabStoreId(tabId: number | undefined): Promise<string | undefined> {
  const stores = await chrome.cookies.getAllCookieStores();
  return stores.find((store) => store.tabIds.includes(tabId ?? -1))?.id;
}
