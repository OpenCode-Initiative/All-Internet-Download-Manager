import type { Kind } from "./classify.ts";
import { debugLog } from "./debug.ts";
import { t } from "./i18n.ts";

export const HOST = "com.aidm.host";
/** Longer than the sum of the host timeouts: ping, app launch and send. */
const TIMEOUT = 40_000;

// Same types as crates/ipc/src/message.rs.
export interface Context {
  referrer?: string;
  userAgent?: string;
  cookies?: string;
  headers?: Record<string, string>;
  fileName?: string;
  pageTitle?: string;
  /** Relative to the destination folder. */
  subfolder?: string;
}
/** `id`: request UUID, the same on every retry. */
export type Download = { id: string; url: string; kind?: Kind } & Context;
export type Media = { id: string; url: string; kind: "hls" | "dash" } & Context;
/**
 * Video page downloaded by the app's yt-dlp. `output`: output format (when
 * missing, the app default). `chosen`: the choice was already made in the
 * browser, so the app does not open the "Add" dialog.
 */
export type PageMedia = {
  id: string;
  url: string;
  kind: "page";
  format: string;
  output?: string;
  chosen?: boolean;
} & Context;
export interface PageFormat {
  label: string;
  format: string;
  size?: number;
  /** Likely file format, such as "MP4" or "M4A". */
  container?: string;
}
export type Request =
  | { type: "ping" | "showApp" }
  | ({ type: "addDownload" } & Download)
  // group and groupKey: a video or stream from a batch, in the same group as the other items.
  | ({ type: "addMedia"; group?: string; groupKey?: string } & (Media | PageMedia))
  | { type: "inspectPage"; url: string }
  /** Opens the app's "Add" dialog with the page. */
  | { type: "openAdd"; url: string }
  | { type: "addBatch"; items: Download[]; group?: string; groupKey?: string };
export type ItemResult = { status: "ok" } | { status: "error"; message: string };
export type Response =
  | ItemResult
  | { status: "batch"; results: ItemResult[] }
  | { status: "formats"; title: string; formats: PageFormat[] };

/** Never rejects: any failure becomes an error response. */
export function sendNative(request: Request): Promise<Response> {
  return new Promise((resolve) => {
    let port: chrome.runtime.Port | undefined;
    const started = Date.now();
    const finish = (response: Response) => {
      debugLog("native host: replied", {
        request: request.type,
        ms: Date.now() - started,
        status: response.status,
      });
      clearTimeout(timer);
      port?.disconnect();
      resolve(response);
    };
    const fail = (message: string) => finish({ status: "error", message });
    const timer = setTimeout(() => fail(t("errorTimeout")), TIMEOUT);
    try {
      // The open port keeps the service worker alive while waiting.
      port = chrome.runtime.connectNative(HOST);
      debugLog("native host: connected", { request: request.type, ms: Date.now() - started });
      port.onMessage.addListener((message: unknown) =>
        isResponse(message) ? finish(message) : fail(t("errorInvalidReply")),
      );
      port.onDisconnect.addListener((closed) => {
        // Firefox reports the reason on the port itself.
        const { error } = closed as { error?: { message?: string } };
        fail(explain((error ?? chrome.runtime.lastError)?.message ?? ""));
      });
      port.postMessage(request);
    } catch (error) {
      fail(explain(String(error)));
    }
  });
}

/** For requests that have a single result. */
export async function sendOne(request: Request): Promise<ItemResult> {
  const response = await sendNative(request);
  return response.status === "ok" || response.status === "error"
    ? response
    : { status: "error", message: t("errorUnexpectedReply") };
}

function isResponse(value: unknown): value is Response {
  const response = value as {
    status?: unknown;
    message?: unknown;
    results?: unknown;
    title?: unknown;
    formats?: unknown;
  } | null;
  return (
    (response?.status === "formats" &&
      typeof response.title === "string" &&
      Array.isArray(response.formats)) ||
    response?.status === "ok" ||
    (response?.status === "error" && typeof response.message === "string") ||
    (response?.status === "batch" && Array.isArray(response.results))
  );
}

function explain(message: string): string {
  if (/not found|no such native/i.test(message)) {
    return t("errorNotRegistered");
  }
  if (/forbidden/i.test(message)) return t("errorForbidden");
  return message ? t("errorHost", message) : t("errorHostClosed");
}
