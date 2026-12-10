import { KINDS, type Kind } from "./classify.ts";

export interface Settings {
  /** Automatic capture of browser downloads. */
  enabled: boolean;
  kinds: Record<Kind, boolean>;
  /** Smaller downloads stay in the browser. Unknown size is captured. */
  minSizeKb: number;
  excludedExtensions: string[];
  excludedDomains: string[];
  incognito: boolean;
  /** Button over the page's videos and audio. */
  overlay: boolean;
  overlayExcluded: string[];
  /** Videos where the button does not show, as [`videoKey`] keys. */
  overlayHiddenVideos: string[];
  /**
   * Page videos: show the options (quality, output format, subfolder) in the
   * browser before downloading. When off, downloads directly in the best quality.
   */
  askBeforeDownload: boolean;
}

/** The oldest entries leave the list of videos without the button. */
export const MAX_HIDDEN_VIDEOS = 500;

export const DEFAULTS: Settings = {
  enabled: true,
  kinds: Object.fromEntries(KINDS.map((kind) => [kind, true])) as Record<Kind, boolean>,
  minSizeKb: 1024,
  excludedExtensions: ["crx", "xpi"],
  excludedDomains: [],
  incognito: false,
  overlay: true,
  overlayExcluded: [],
  overlayHiddenVideos: [],
  askBeforeDownload: true,
};

export async function loadSettings(): Promise<Settings> {
  const { settings } = await chrome.storage.local.get("settings");
  const saved = (settings ?? {}) as Partial<Settings>;
  return { ...DEFAULTS, ...saved, kinds: { ...DEFAULTS.kinds, ...saved.kinds } };
}

export async function updateSettings(change: Partial<Settings>): Promise<void> {
  await chrome.storage.local.set({ settings: { ...(await loadSettings()), ...change } });
}

export function parseExtensions(text: string): string[] {
  return unique(text.split(/[\s,;]+/).map((item) => item.replace(/^\*?\./, "").toLowerCase()));
}

/** Accepts domains or full URLs. Ignores anything invalid. */
export function parseDomains(text: string): string[] {
  return unique(
    text.split(/[\s,;]+/).map((item) => {
      const url = item.includes("://") ? item : `http://${item.replace(/^\*?\./, "")}`;
      return item && URL.canParse(url) ? new URL(url).hostname : "";
    }),
  );
}

function unique(items: string[]): string[] {
  return [...new Set(items.filter(Boolean))];
}

/**
 * Key of a video by its page: site, path and, if present, the `v` parameter
 * (YouTube). Other parameters are usually tracking or position.
 */
export function videoKey(url: string | undefined): string | undefined {
  if (!url || !URL.canParse(url)) return undefined;
  const page = new URL(url);
  if (!/^https?:$/.test(page.protocol)) return undefined;
  const host = page.hostname.replace(/^(www|m)\./, "");
  const id = page.searchParams.get("v");
  return `${host}${page.pathname}${id ? `?v=${id}` : ""}`;
}

/** The button shows when enabled, except on disabled sites and videos. */
export function overlayShown(settings: Settings, tabUrl: string | undefined, video: string | undefined) {
  const key = videoKey(video);
  return (
    settings.overlay &&
    !matchesDomain(tabUrl, settings.overlayExcluded) &&
    !(key && settings.overlayHiddenVideos.includes(key))
  );
}

/** A listed domain also covers its subdomains. */
export function matchesDomain(url: string | undefined, domains: string[]): boolean {
  if (!url || !URL.canParse(url)) return false;
  const host = new URL(url).hostname;
  return domains.some((domain) => host === domain || host.endsWith(`.${domain}`));
}
