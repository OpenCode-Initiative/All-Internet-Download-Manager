// Quality and approximate size of HLS manifests detected in the tab.
import type { MediaItem } from "./state.ts";

export interface Variant {
  url: string;
  bandwidth: number;
  height?: number;
}

const MAX_TEXT = 2_000_000;
/** Qualities seen in master playlists, keyed by variant URL without the query. */
const known = new Map<string, Variant>();
const key = (url: string) => url.split(/[?#]/)[0]!;
/** Best variant of each master playlist read, keyed like `known`, with the master's key. */
const bestOf = new Map<string, string>();

/**
 * A variant playlist that is the best quality of a master in `urls`: downloading
 * either gives the same file, so only the master is listed.
 */
export function sameAsMaster(url: string, urls: string[]): boolean {
  const master = bestOf.get(key(url));
  return master !== undefined && master !== key(url) && urls.some((other) => key(other) === master);
}

/** Variants of a master playlist; empty for a media playlist. */
export function parseMaster(text: string, base: string): Variant[] {
  const lines = text.split(/\r?\n/).map((line) => line.trim());
  const found: Variant[] = [];
  for (const [index, line] of lines.entries()) {
    if (!line.startsWith("#EXT-X-STREAM-INF:")) continue;
    const uri = lines.slice(index + 1).find((next) => next && !next.startsWith("#"));
    if (!uri || !URL.canParse(uri, base)) continue;
    const bandwidth = Number(/(?:AVERAGE-)?BANDWIDTH=(\d+)/.exec(line)?.[1] ?? 0);
    const height = Number(/RESOLUTION=\d+x(\d+)/.exec(line)?.[1] ?? 0);
    found.push({ url: new URL(uri, base).href, bandwidth, ...(height ? { height } : {}) });
  }
  return found;
}

/** Total duration of a media playlist's segments, in seconds. */
export function mediaDuration(text: string): number {
  let total = 0;
  for (const match of text.matchAll(/#EXTINF:\s*([\d.]+)/g)) total += Number(match[1]);
  return total;
}

/** Best variant: greatest height and, on a tie, highest bitrate. */
export function bestVariant(variants: Variant[]): Variant | undefined {
  return [...variants].sort((a, b) => (b.height ?? 0) - (a.height ?? 0) || b.bandwidth - a.bandwidth)[0];
}

async function text(url: string): Promise<string | undefined> {
  try {
    const response = await fetch(url, { credentials: "include", signal: AbortSignal.timeout(8000) });
    if (!response.ok) return undefined;
    const body = await response.text();
    return body.length <= MAX_TEXT && body.startsWith("#EXTM3U") ? body : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Fills in `height` and `size` (estimated: bitrate × duration). Failures are
 * ignored: the item stays without that data.
 */
export async function describeHls(item: MediaItem): Promise<Partial<MediaItem>> {
  const body = await text(item.url);
  if (!body) return {};
  const variants = parseMaster(body, item.url);
  if (variants.length > 0) {
    for (const variant of variants) known.set(key(variant.url), variant);
    const best = bestVariant(variants)!;
    bestOf.set(key(best.url), key(item.url));
    const playlist = await text(best.url);
    const duration = playlist ? mediaDuration(playlist) : 0;
    return {
      ...(best.height ? { height: best.height } : {}),
      ...(duration && best.bandwidth ? { size: Math.round((best.bandwidth * duration) / 8) } : {}),
    };
  }
  const variant = known.get(key(item.url));
  const duration = mediaDuration(body);
  return {
    ...(variant?.height ? { height: variant.height } : {}),
    ...(variant?.bandwidth && duration ? { size: Math.round((variant.bandwidth * duration) / 8) } : {}),
  };
}
