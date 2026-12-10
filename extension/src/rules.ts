// Decides whether a browser download goes to the app. Pure logic.
import { baseName, classify, extension, isPage, urlFileName } from "./classify.ts";
import { matchesDomain, type Settings } from "./settings.ts";

export type DownloadItem = chrome.downloads.DownloadItem;

export const downloadUrl = (item: DownloadItem) => item.finalUrl || item.url;

export function isHttp(url: string | undefined): url is string {
  return !!url && /^https?:\/\//i.test(url) && URL.canParse(url);
}

export function shouldCapture(item: DownloadItem, settings: Settings, isPost: boolean): boolean {
  const url = downloadUrl(item);
  const name = baseName(item.filename) || urlFileName(url);
  const size = Math.max(item.totalBytes, item.fileSize);
  return (
    settings.enabled &&
    // Includes those the extension itself gives back to the browser, which avoids a loop.
    !item.byExtensionId &&
    item.state === "in_progress" &&
    !item.paused &&
    isHttp(url) &&
    !isPost &&
    (settings.incognito || !item.incognito) &&
    !isPage(item.mime) &&
    !(size > 0 && size < settings.minSizeKb * 1024) &&
    !settings.excludedExtensions.includes(extension(name)) &&
    ![url, item.url, item.referrer].some((u) => matchesDomain(u, settings.excludedDomains)) &&
    settings.kinds[classify({ url, mime: item.mime, fileName: name })]
  );
}
