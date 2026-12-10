import { isEmbedded, tabStoreId } from "./context.ts";
import { t } from "./i18n.ts";
import { forgetIds, sendSource } from "./request-ids.ts";
import { linksToPage } from "./link-probe.ts";
import { isHttp } from "./rules.ts";
import { setError } from "./status.ts";

const MENUS = [
  ["link", "menuLink"],
  ["image", "menuImage"],
  ["video", "menuVideo"],
  ["audio", "menuAudio"],
  ["selection", "menuSelection"],
  ["page", "menuPage"],
  ["images", "menuImages"],
] as const;

export async function createMenus(): Promise<void> {
  await chrome.contextMenus.removeAll();
  for (const [id, key] of MENUS) {
    chrome.contextMenus.create({
      id,
      title: t(key),
      contexts: [id === "images" ? "page" : id],
      documentUrlPatterns: ["http://*/*", "https://*/*"],
    });
  }
}

export function batchPage(tabId: number, selection = false): string {
  return chrome.runtime.getURL(`batch.html?tab=${tabId}${selection ? "&selection=1" : ""}`);
}

export function imagesPage(tabId: number): string {
  return chrome.runtime.getURL(`images.html?tab=${tabId}`);
}

export async function menuClicked(
  info: chrome.contextMenus.OnClickData,
  tab: chrome.tabs.Tab | undefined,
): Promise<void> {
  const id = info.menuItemId;
  if (id === "images") {
    if (tab?.id === undefined) return;
    await chrome.tabs.create({ url: imagesPage(tab.id), openerTabId: tab.id });
    return;
  }
  if (id === "selection" || id === "page") {
    if (tab?.id === undefined) return;
    await chrome.tabs.create({ url: batchPage(tab.id, id === "selection"), openerTabId: tab.id });
    return;
  }
  const url = id === "link" ? info.linkUrl : info.srcUrl;
  if (!isHttp(url)) {
    await setError(
      id === "video" || id === "audio"
        ? t("menuNoMediaUrl")
        : t("menuOnlyHttp"),
    );
    return;
  }
  const tabId = tab?.id ?? -1;
  // Link to a page (e.g. "Download" on app stores): open the page, which starts
  // the real download; browser download capture then sends it to AIDM.
  if (id === "link" && (await linksToPage(url))) {
    await chrome.tabs.create({ url, ...(tab?.id !== undefined ? { openerTabId: tab.id } : {}) });
    return;
  }
  const result = await sendSource(tabId, {
    url,
    // The link may point to any kind of file.
    kind: isEmbedded(id) ? id : undefined,
    page: info.frameUrl ?? info.pageUrl,
    topPage: isEmbedded(id) ? tab?.url : undefined,
    title: tab?.title,
    storeId: await tabStoreId(tab?.id),
  });
  if (result.status === "ok") return;
  // `download` would leave the incognito context, so in that case it only warns.
  const returned =
    !tab?.incognito &&
    (await chrome.downloads.download({ url }).then(
      () => true,
      () => false,
    ));
  if (returned) await forgetIds(tabId, [url]);
  await setError(t(returned ? "menuSentToBrowser" : "menuDownloadFailed", result.message));
}
