// "Files and links on this page": collection in the tab and handling of the result.
import { classify, cleanText, urlFileName, type Kind } from "./classify.ts";
import { withoutHash } from "./context.ts";
import { isHttp } from "./rules.ts";

type Tag = "link" | "image" | "video" | "audio" | "document";
export interface RawItem {
  tag: Tag;
  url?: string;
  srcset?: string;
  text?: string;
  /** Natural size, when the page already knows it. */
  width?: number;
  height?: number;
}
export interface RawPage {
  page: string;
  base: string;
  items: RawItem[];
}
export interface PageItem {
  url: string;
  kind: Kind;
  name: string;
  text: string;
  page: string;
  width?: number;
  height?: number;
  /** Came only from links (`<a href>`), not from a displayed image. */
  linked?: boolean;
  /** Image type found from the response ("gif"), for a URL without extension. */
  type?: string;
}

const MAX_ITEMS = 5000;

/**
 * Injected into the tab by `scripting.executeScript`. It is serialized, so it
 * cannot use anything outside its own body.
 */
export function collectPage(selectionOnly: boolean): RawPage {
  const items: RawItem[] = [];
  const add = (item: RawItem) => {
    if (items.length < 5000 && (item.url || item.srcset)) items.push(item);
  };
  const selection = getSelection();
  const ranges = Array.from({ length: selection?.rangeCount ?? 0 }, (_, i) =>
    selection!.getRangeAt(i),
  ).filter((range) => !range.collapsed);
  const find = <E extends Element>(selector: string) =>
    [...document.querySelectorAll<E>(selector)].filter(
      (element) => !selectionOnly || ranges.some((range) => range.intersectsNode(element)),
    );

  for (const link of find<HTMLAnchorElement>("a[href], area[href]")) {
    add({ tag: "link", url: link.href, text: (link.textContent || link.title).slice(0, 300) });
  }
  for (const image of find<HTMLImageElement>("img")) {
    const text = image.alt.slice(0, 300);
    const size = image.naturalWidth
      ? { width: image.naturalWidth, height: image.naturalHeight }
      : {};
    add({ tag: "image", url: image.currentSrc || image.src, text, ...size });
    add({ tag: "image", srcset: image.srcset, text, ...size });
    // Lazy loading: the real URL sits in an attribute until scrolling.
    for (const name of ["data-src", "data-original", "data-lazy-src", "data-url", "data-lazy"]) {
      const value = image.getAttribute(name)?.trim();
      if (value) add({ tag: "image", url: new URL(value, document.baseURI).href, text });
    }
    for (const name of ["data-srcset", "data-lazy-srcset"]) {
      const value = image.getAttribute(name)?.trim();
      if (value) add({ tag: "image", srcset: value, text });
    }
  }
  for (const meta of find<HTMLMetaElement>(
    'meta[property="og:image"], meta[name="twitter:image"], link[rel="image_src"]',
  )) {
    const value = meta.getAttribute("content") ?? meta.getAttribute("href");
    if (value) add({ tag: "image", url: new URL(value, document.baseURI).href });
  }
  // Background images. Limited: reading the computed style of everything is costly.
  for (const node of find<HTMLElement>("body *").slice(0, 4000)) {
    const background = getComputedStyle(node).backgroundImage;
    if (!background || background === "none") continue;
    for (const match of background.matchAll(/url\(["']?([^"')]+)["']?\)/g)) {
      add({ tag: "image", url: new URL(match[1]!, document.baseURI).href });
    }
  }
  for (const source of find<HTMLSourceElement>("picture > source[srcset]")) {
    add({ tag: "image", srcset: source.srcset });
  }
  for (const media of find<HTMLMediaElement>("video, audio")) {
    const tag = media.localName === "audio" ? "audio" : "video";
    add({ tag, url: media.currentSrc || media.src, text: media.title });
    for (const source of media.querySelectorAll("source")) add({ tag, url: source.src });
    if (media instanceof HTMLVideoElement) add({ tag: "image", url: media.poster });
  }
  for (const embed of find<HTMLEmbedElement>("embed[src]")) add({ tag: "document", url: embed.src });
  for (const object of find<HTMLObjectElement>("object[data]")) {
    add({ tag: "document", url: object.data });
  }
  if (selectionOnly) {
    // URLs written as text, without a link.
    for (const url of selection?.toString().match(/https?:\/\/[^\s<>"']+/gi) ?? []) {
      add({ tag: "link", url: url.replace(/[.,;:!?)\]}]+$/, "") });
    }
  }
  return { page: location.href, base: document.baseURI, items };
}

/** Highest resolution candidate of a srcset. */
export function largestSource(srcset: string): string | undefined {
  // Avoids spending too long on an absurd value from the page.
  if (srcset.length > 8000) return undefined;
  let best: { url: string; size: number } | undefined;
  // A comma inside the URL belongs to it. Split only at the end or after the descriptor.
  for (const [, url, size] of srcset.matchAll(/[\s,]*(\S*[^\s,])(?:\s+([\d.]+)[wx])?\s*(?:,|$)/g)) {
    const value = Number(size ?? 1);
    if (!best || value > best.size) best = { url: url!, size: value };
  }
  return best?.url;
}

/** The data comes from the page: everything is checked and duplicates are dropped. */
export function pageItems(pages: (RawPage | null | undefined)[]): PageItem[] {
  const found = new Map<string, PageItem>();
  for (const frame of pages) {
    if (!frame) continue;
    for (const raw of frame.items) {
      const address = raw.srcset ? largestSource(raw.srcset) : raw.url;
      if (!address || !URL.canParse(address, frame.base)) continue;
      const full = new URL(address, frame.base).href;
      if (!isHttp(full)) continue;
      const url = withoutHash(full);
      const kind = kindOf(raw.tag, url);
      const text = cleanText((raw.text ?? "").replace(/\s+/g, " "));
      const previous = found.get(url);
      const linked = raw.tag === "link";
      const size = raw.width && raw.height ? { width: raw.width, height: raw.height } : {};
      if (previous) {
        previous.text ||= text;
        if (previous.kind === "other") previous.kind = kind;
        if (!linked) delete previous.linked;
        if (size.width && !previous.width) Object.assign(previous, size);
      } else if (found.size < MAX_ITEMS) {
        const name = urlFileName(url) || new URL(url).hostname;
        found.set(url, { url, kind, name, text, page: frame.page, ...size, ...(linked ? { linked } : {}) });
      }
    }
  }
  return [...found.values()];
}

function kindOf(tag: Tag, url: string): Kind {
  const kind = classify({ url });
  return kind !== "other" || tag === "link" ? kind : tag;
}

export function filterItems(items: PageItem[], kinds: ReadonlySet<Kind>, text: string): PageItem[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  return items.filter((item) => {
    const content = `${item.url} ${item.name} ${item.text}`.toLowerCase();
    return kinds.has(item.kind) && words.every((word) => content.includes(word));
  });
}

/** Lowercase extension of the name ("jpg"), or empty. JPEG counts as JPG. */
function nameType(name: string): string {
  const extension = /\.([a-z0-9]{2,5})$/i.exec(name)?.[1]?.toLowerCase() ?? "";
  return extension === "jpeg" ? "jpg" : extension;
}

/** The type found from the response or, failing that, the extension of the name. */
export function imageType(item: Pick<PageItem, "name" | "type">): string {
  return item.type ?? nameType(item.name);
}

/** Extension for an image `Content-Type` ("image/gif" → "gif"), or undefined. */
export function typeFromMime(contentType: string | null | undefined): string | undefined {
  const essence = contentType?.split(";")[0]?.trim().toLowerCase() ?? "";
  const types: Record<string, string> = {
    "image/jpeg": "jpg",
    "image/jpg": "jpg",
    "image/png": "png",
    "image/gif": "gif",
    "image/webp": "webp",
    "image/avif": "avif",
    "image/bmp": "bmp",
    "image/svg+xml": "svg",
  };
  return types[essence];
}

/** The name with the known type added when it has no extension ("123" → "123.gif"). */
export function itemFileName(item: Pick<PageItem, "name" | "type">): string {
  return item.type && !nameType(item.name) ? `${item.name}.${item.type}` : item.name;
}

export interface ImageFilter {
  minWidth: number;
  maxWidth: number;
  minHeight: number;
  maxHeight: number;
  text: string;
  /** "" accepts all. */
  type: string;
  onlyLinks: boolean;
  hideErrors: boolean;
}

/**
 * An unknown size is not rejected by the limits: it may still load.
 * `failed` holds the URLs that failed to load.
 */
export function filterImages(
  items: PageItem[],
  filter: ImageFilter,
  failed: ReadonlySet<string> = new Set(),
): PageItem[] {
  const words = filter.text.toLowerCase().split(/\s+/).filter(Boolean);
  const within = (value: number | undefined, min: number, max: number) =>
    value === undefined || (value >= min && (max <= 0 || value <= max));
  return items.filter((item) => {
    const content = `${item.url} ${item.text}`.toLowerCase();
    return (
      item.kind === "image" &&
      within(item.width, filter.minWidth, filter.maxWidth) &&
      within(item.height, filter.minHeight, filter.maxHeight) &&
      (!filter.type || imageType(item) === filter.type) &&
      (!filter.onlyLinks || item.linked === true) &&
      (!filter.hideErrors || !failed.has(item.url)) &&
      words.every((word) => content.includes(word))
    );
  });
}

/**
 * Sequential names in the given order: "001.jpg", "002.png"... with the prefix.
 * Without a known extension, the original name stays.
 */
export function sequenceNames(items: Pick<PageItem, "name" | "type">[], prefix = ""): string[] {
  const width = Math.max(3, String(items.length).length);
  const clean = prefix.replace(/[<>:"/\\|?*\u0000-\u001f]+/g, " ").trimStart();
  return items.map((item, index) => {
    const type = imageType(item);
    return type ? `${clean}${String(index + 1).padStart(width, "0")}.${type}` : item.name;
  });
}
