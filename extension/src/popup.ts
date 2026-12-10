import { choicePanel } from "./choice-panel.ts";
import { byId, chips, element } from "./dom.ts";
import { mediaDetails, mediaTags } from "./format.ts";
import { batchPage, imagesPage } from "./menus.ts";
import { sendMessage, type Status } from "./messages-types.ts";
import type { ItemResult } from "./native.ts";
import type { PageAnswer } from "./page-video.ts";
import { applyI18n, t } from "./i18n.ts";
import { isHttp } from "./rules.ts";
import {
  loadSettings,
  matchesDomain,
  MAX_HIDDEN_VIDEOS,
  updateSettings,
  videoKey,
} from "./settings.ts";
import type { MediaItem } from "./state.ts";

const ORIGINS = { origins: ["http://*/*", "https://*/*"] };

async function main() {
  applyI18n();
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const tabId = tab?.id ?? -1;
  const settings = await loadSettings();

  const enabled = byId<HTMLInputElement>("enabled");
  enabled.checked = settings.enabled;
  enabled.onchange = () => updateSettings({ enabled: enabled.checked });

  const site = isHttp(tab?.url) ? new URL(tab.url).hostname : undefined;
  const overlay = byId<HTMLInputElement>("overlay");
  const overlayVideo = byId<HTMLInputElement>("overlay-video");
  const video = videoKey(tab?.url);
  const showOverlay = () => {
    overlayVideo.disabled = !overlay.checked || overlay.disabled || !video;
  };
  overlay.disabled = !site || !settings.overlay;
  overlay.checked = settings.overlay && !matchesDomain(tab?.url, settings.overlayExcluded);
  overlayVideo.checked = !!video && !settings.overlayHiddenVideos.includes(video);
  showOverlay();
  overlay.onchange = async () => {
    showOverlay();
    const { overlayExcluded } = await loadSettings();
    // When turned back on, also drop the parent domain that disabled this site.
    const others = overlayExcluded.filter((domain) => !matchesDomain(tab?.url, [domain]));
    await updateSettings({ overlayExcluded: overlay.checked ? others : [...others, site!] });
  };
  overlayVideo.onchange = async () => {
    const { overlayHiddenVideos } = await loadSettings();
    const others = overlayHiddenVideos.filter((key) => key !== video);
    await updateSettings({
      overlayHiddenVideos: overlayVideo.checked ? others : [...others, video!].slice(-MAX_HIDDEN_VIDEOS),
    });
  };

  const access = byId("access");
  access.hidden = await chrome.permissions.contains(ORIGINS);
  byId("grant").onclick = async () => {
    access.hidden = await chrome.permissions.request(ORIGINS);
  };

  const all = byId<HTMLButtonElement>("all");
  all.disabled = !site;
  all.onclick = async () => {
    await chrome.tabs.create({ url: batchPage(tabId), openerTabId: tabId });
    close();
  };
  const images = byId<HTMLButtonElement>("images");
  images.disabled = !site;
  images.onclick = async () => {
    await chrome.tabs.create({ url: imagesPage(tabId), openerTabId: tabId });
    close();
  };
  byId("options").onclick = async () => {
    await chrome.runtime.openOptionsPage();
    close();
  };

  const app = byId("app");
  const open = byId<HTMLButtonElement>("open");
  open.onclick = async () => {
    open.disabled = true;
    app.textContent = t("popupOpening");
    showApp(await sendMessage<ItemResult>({ type: "showApp" }));
    open.disabled = false;
  };

  function showApp(result: ItemResult) {
    app.textContent = result.status === "ok" ? t("popupRunning") : result.message;
    app.className = result.status;
  }

  const status = await sendMessage<Status>({ type: "status", tabId });
  if (status.lastError) {
    byId("error").textContent = status.lastError;
    byId("error").hidden = false;
    await sendMessage({ type: "clearError" });
  }
  let shown = "";
  const showMedia = (media: MediaItem[]) => {
    const key = media.map((item) => item.url).join(" ");
    if (key === shown) return;
    shown = key;
    byId("empty").hidden = media.length > 0;
    byId("media").replaceChildren(...media.toReversed().map(mediaRow));
  };
  showMedia(status.media);
  // The list grows while the video loads: refresh it while the popup is open.
  setInterval(async () => {
    const next = await sendMessage<Status>({ type: "status", tabId }).catch(() => undefined);
    if (next) showMedia(next.media);
  }, 1000);
  showApp(await sendMessage<ItemResult>({ type: "ping" }));

  const qualities = byId<HTMLButtonElement>("qualities");
  const pageNote = byId("page-note");
  qualities.disabled = !site;
  qualities.onclick = async () => {
    qualities.disabled = true;
    pageNote.textContent = t("popupFetching");
    pageNote.className = "";
    const page = await sendMessage<PageAnswer>({ type: "pageFormats", tabId });
    qualities.disabled = false;
    if (page.status !== "ok" || page.formats.length === 0) {
      const reason = page.status === "error" ? page.message : t("noVideoFound");
      pageNote.textContent = `${reason.charAt(0).toUpperCase()}${reason.slice(1)}.`;
      pageNote.className = "error";
      return;
    }
    pageNote.textContent = page.title;
    const picker = byId("picker");
    // "Ask before downloading": the same panel as the button over the video.
    if ((await loadSettings()).askBeforeDownload) {
      pageNote.textContent = "";
      picker.replaceChildren(
        choicePanel(
          page.title,
          page.formats,
          async ({ format, output, subfolder }) => {
            pageNote.textContent = t("sending");
            pageNote.className = "";
            const result = await sendMessage<ItemResult>({ type: "sendPageVideo", tabId, format, output, subfolder });
            pageNote.textContent = result.status === "ok" ? t("sentToAppDot") : result.message;
            pageNote.className = result.status;
            return result.status === "ok";
          },
          () => {
            picker.replaceChildren();
            byId("formats").replaceChildren();
            pageNote.textContent = "";
          },
        ),
      );
      byId("formats").replaceChildren(moreRow());
      return;
    }
    picker.replaceChildren();
    byId("formats").replaceChildren(
      ...page.formats.map((choice) => {
        const row = element("li");
        const info = element("div", "", "info");
        const details = element("small", "");
        const name = element("div", choice.label, "name");
        name.append(...chips(choice.size, choice.container ? [choice.container] : []));
        info.append(name, details);
        const button = element("button", t("download"));
        button.onclick = async () => {
          button.disabled = true;
          details.textContent = t("sending");
          const result = await sendMessage<ItemResult>({ type: "sendPageVideo", tabId, format: choice.format });
          details.textContent = result.status === "ok" ? t("sentToApp") : result.message;
          details.className = result.status;
          button.disabled = result.status === "ok";
        };
        row.append(info, button);
        return row;
      }),
      moreRow(),
    );
  };

  /** Secondary link: the app's "Add" dialog, with queue and destination folder. */
  function moreRow() {
    const row = element("li");
    const info = element("div", "", "info");
    const details = element("small", t("popupQueueFolder"));
    info.append(element("div", t("popupOpenInApp"), "name"), details);
    const button = element("button", t("open"));
    button.onclick = async () => {
      button.disabled = true;
      const result = await sendMessage<ItemResult>({ type: "openInApp", tabId });
      details.textContent = result.status === "ok" ? t("openedInApp") : result.message;
      details.className = result.status;
      button.disabled = false;
    };
    row.append(info, button);
    return row;
  }

  function mediaRow(media: MediaItem) {
    const row = element("li");
    const info = element("div", "", "info");
    const name = element("div", media.name, "name");
    name.title = `${media.url}\n${mediaDetails(media)}`;
    name.append(...chips(media.size, mediaTags(media)));
    // Only for the send result: hidden when empty.
    const details = element("small", "");
    info.append(name, details);
    const button = element("button", t("download"));
    button.onclick = async () => {
      button.disabled = true;
      details.textContent = t("sending");
      const result = await sendMessage<ItemResult>({ type: "sendMedia", tabId, url: media.url });
      details.textContent = result.status === "ok" ? t("sentToApp") : result.message;
      details.className = result.status;
      button.disabled = result.status === "ok";
    };
    row.append(info, button);
    return row;
  }
}

void main();
