// Listeners are registered synchronously, so the browser can wake the service
// worker with any of them.
import { captureDownload, recoverPending, trackPost, trackTab } from "./capture.ts";
import { t } from "./i18n.ts";
import { forgetTab, trackMedia } from "./media.ts";
import { createMenus, menuClicked } from "./menus.ts";
import { handleMessage } from "./messages.ts";
import { trackRequest } from "./requests.ts";

const log = (error: unknown) => console.error(error);

void recoverPending().catch(log);
// Makes the browser load this file on startup, which already calls `recoverPending`.
chrome.runtime.onStartup.addListener(() => {});

// The type says the event always exists, but Firefox lacks it.
const determining = chrome.downloads.onDeterminingFilename as
  | typeof chrome.downloads.onDeterminingFilename
  | undefined;
if (determining) {
  // Holding the suggestion avoids the "Save as" dialog for a download that will leave.
  determining.addListener((item, suggest) => {
    void captureDownload(item)
      .catch(log)
      .finally(() => {
        try {
          suggest();
        } catch {
          // The download was already canceled.
        }
      });
    return true;
  });
} else {
  chrome.downloads.onCreated.addListener((item) => void captureDownload(item).catch(log));
}

const FILTER: chrome.webRequest.RequestFilter = {
  urls: ["http://*/*", "https://*/*"],
  types: ["main_frame", "sub_frame", "media", "xmlhttprequest", "object", "other"],
};
chrome.webRequest.onSendHeaders.addListener(trackRequest, FILTER, ["requestHeaders"]);
chrome.webRequest.onHeadersReceived.addListener(
  (details) => {
    if (details.type === "main_frame" || details.type === "sub_frame") {
      void trackPost(details.method, details.url, details.statusCode).catch(log);
    }
    void trackMedia(details).catch(log);
    return undefined;
  },
  FILTER,
  ["responseHeaders"],
);

chrome.tabs.onCreated.addListener((tab) => void trackTab(tab.id, tab.openerTabId).catch(log));
chrome.tabs.onRemoved.addListener((tabId) => void forgetTab(tabId).catch(log));
chrome.runtime.onInstalled.addListener(() => void createMenus().catch(log));
chrome.contextMenus.onClicked.addListener((info, tab) => void menuClicked(info, tab).catch(log));

chrome.runtime.onMessage.addListener((message, sender, respond) => {
  handleMessage(message, sender).then(respond, (error) => {
    log(error);
    respond({ status: "error", message: t("internalError") });
  });
  return true;
});
