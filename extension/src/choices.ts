// Choices for a page video before downloading: quality, output format and
// subfolder. The values follow the app's allowed output list, which rejects
// anything else.
import { cleanSubfolder } from "./classify.ts";
import { t } from "./i18n.ts";
import type { PageFormat } from "./native.ts";

export const VIDEO_OUTPUTS: readonly (readonly [string, string])[] = [
  ["auto", t("outputAuto")],
  ["mp4", "MP4"],
  ["mkv", "MKV"],
];
export const AUDIO_OUTPUTS: readonly (readonly [string, string])[] = [
  ["auto", t("outputOriginal")],
  ["m4a", "M4A"],
  ["mp3", "MP3"],
  ["opus", "Opus"],
];
export const OUTPUT_HINTS: Record<string, string> = {
  "video:auto": t("hintVideoAuto"),
  "video:mp4": t("hintVideoMp4"),
  "video:mkv": t("hintVideoMkv"),
  "audio:auto": t("hintAudioAuto"),
  "audio:m4a": t("hintAudioM4a"),
  "audio:mp3": t("hintAudioMp3"),
  "audio:opus": t("hintAudioOpus"),
};
const OUTPUTS = new Set([...VIDEO_OUTPUTS, ...AUDIO_OUTPUTS].map(([value]) => value));

/** The selector asks for audio only, like "Audio only" (same as the app). */
export function isAudioFormat(format: string): boolean {
  return format.startsWith("ba");
}

export function splitFormats(formats: readonly PageFormat[]) {
  return {
    video: formats.filter((f) => !isAudioFormat(f.format)),
    audio: formats.filter((f) => isAudioFormat(f.format)),
  };
}

/** Direct download: the list goes from largest to smallest, so the first video wins. */
export function bestFormat(formats: readonly PageFormat[]): PageFormat | undefined {
  return formats.find((f) => !isAudioFormat(f.format)) ?? formats[0];
}

export interface PageChoice {
  output?: string;
  subfolder?: string;
}

/**
 * Filters what came from a page (untrusted): output format only from the fixed
 * list and a relative subfolder with up to 3 levels. Anything else is dropped.
 */
export function cleanChoice(output: unknown, subfolder: unknown): PageChoice {
  const choice: PageChoice = {};
  if (typeof output === "string" && OUTPUTS.has(output)) choice.output = output;
  const folder = typeof subfolder === "string" ? cleanSubfolder(subfolder.slice(0, 400)) : "";
  if (folder) choice.subfolder = folder;
  return choice;
}
