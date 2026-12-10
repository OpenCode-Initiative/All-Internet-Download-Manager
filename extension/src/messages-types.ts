// Messages to the service worker, without the code that handles them.
import { t } from "./i18n.ts";
import type { Kind } from "./classify.ts";
import type { MediaItem } from "./state.ts";

/** Items per message in a batch. */
export const MAX_BATCH = 25;

export interface BatchItem {
  url: string;
  kind: Kind;
  page: string;
  fileName?: string;
  subfolder?: string;
}

/** Group the batch appears under in the app. `key` is the same for every part. */
export interface BatchGroup {
  name: string;
  key: string;
}

/** Group of a batch sent in parts: only exists with more than one item. */
export function batchGroup(name: string, count: number): BatchGroup | undefined {
  const clean = [...name.replace(/\p{Cc}+/gu, " ").replace(/\s+/g, " ").trim()].slice(0, 200).join("");
  return count > 1 ? { name: clean || t("batchDefaultGroup"), key: crypto.randomUUID() } : undefined;
}
/** Only the extension's own pages. */
export type PageMessage =
  | { type: "status"; tabId: number }
  | { type: "ping" | "showApp" | "clearError" }
  | { type: "sendMedia"; tabId: number; url: string }
  | { type: "sendBatch"; tabId: number; items: BatchItem[]; group?: BatchGroup | undefined }
  | { type: "pageFormats"; tabId: number }
  | {
      type: "sendPageVideo";
      tabId: number;
      format: string;
      output?: string | undefined;
      subfolder?: string | undefined;
    }
  | { type: "openInApp"; tabId: number };
/** Content script. No field carries cookies, headers or referrer. */
export type ContentMessage =
  | { type: "skipNext"; url?: string | undefined }
  | { type: "tabMedia" }
  // url: as in pageFormats, so the popup's "on this video" choice applies.
  | { type: "overlayEnabled"; url?: string | undefined }
  | { type: "sendElement"; url: string }
  | { type: "sendTabMedia"; url: string }
  | { type: "elementMedia"; url: string; kind: "video" | "audio" }
  // url: the video page when it is not the tab's (preview on the home page).
  | { type: "pageFormats" | "prefetchFormats"; url?: string | undefined }
  // output and subfolder: output format and subfolder chosen in the page panel.
  | {
      type: "sendPageVideo";
      format: string;
      url?: string | undefined;
      output?: string | undefined;
      subfolder?: string | undefined;
    }
  // Secondary link: opens the app's "Add" dialog.
  | { type: "openInApp"; url?: string | undefined };
export interface Status {
  media: MediaItem[];
  lastError: string;
}

export const sendMessage = <T>(message: PageMessage | ContentMessage): Promise<T> =>
  chrome.runtime.sendMessage(message);
