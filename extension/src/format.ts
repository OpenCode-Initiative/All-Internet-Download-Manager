import { t, uiLanguage } from "./i18n.ts";
import type { MediaItem } from "./state.ts";

export function formatSize(bytes: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${bytes.toLocaleString(uiLanguage(), { maximumFractionDigits: 1 })} ${units[unit]}`;
}

const CONTAINER_COLORS: Record<string, string> = {
  MP4: "#2563eb",
  MKV: "#7c3aed",
  WEBM: "#ea580c",
  M4A: "#16a34a",
  MP3: "#db2777",
  OPUS: "#ca8a04",
  OGG: "#0891b2",
  FLV: "#dc2626",
};

/** Fixed color per format; unknown ones get a stable color from the name. */
export function containerColor(name: string): string {
  // Quality ("720p"): neutral color, so it does not look like another format.
  if (/^\d+p$/i.test(name)) return "#475569";
  const known = CONTAINER_COLORS[name.toUpperCase()];
  if (known) return known;
  let hash = 0;
  for (const char of name.toUpperCase()) hash = (hash * 31 + char.charCodeAt(0)) % 360;
  return `hsl(${hash} 60% 40%)`;
}

export function mediaDetails(media: MediaItem): string {
  const type =
    media.type === "file" ? (media.kind === "audio" ? t("kindAudio") : t("kindVideo")) : media.type.toUpperCase();
  return [type, media.size && formatSize(media.size), new URL(media.url).hostname]
    .filter(Boolean)
    .join(", ");
}

/**
 * Tags of the file that will be saved: the extension or, for HLS/DASH, the final
 * container (the app joins the pieces into MP4, or M4A for audio only). Plus an
 * "AUDIO" tag for audio only.
 */
export function mediaTags(media: MediaItem): string[] {
  const audio = media.kind === "audio" || /audio/i.test(media.name);
  let format = audio ? "M4A" : "MP4";
  if (media.type === "file") {
    const ext = /\.([a-z0-9]{2,4})$/i.exec(media.name)?.[1];
    format = (ext ?? media.mime.split("/")[1]?.split(/[;+]/)[0] ?? t("tagFile")).toUpperCase();
  }
  if (audio) return [format, t("tagAudio")];
  return media.height ? [`${media.height}p`, format] : [format];
}
