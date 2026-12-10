// "Files and links on this page". Opened only from the popup or the context menu.
import { kindLabel, KINDS, type Kind } from "./classify.ts";
import { byId, element } from "./dom.ts";
import { applyI18n, t } from "./i18n.ts";
import { batchGroup, MAX_BATCH, sendMessage } from "./messages-types.ts";
import type { ItemResult } from "./native.ts";
import { collectPage, filterItems, pageItems, type PageItem } from "./page-items.ts";

applyI18n();

const query = new URLSearchParams(location.search);
const tabId = Number(query.get("tab"));
const selection = query.has("selection");

const message = byId("message");
const search = byId<HTMLInputElement>("search");
const toggle = byId<HTMLInputElement>("toggle");
const submit = byId<HTMLButtonElement>("send");

// "Other" holds mostly plain navigation links.
// Images have their own gallery: here they start hidden.
const visibleKinds = new Set<Kind>(
  KINDS.filter((kind) => selection || (kind !== "other" && kind !== "image")),
);
const selected = new Set<PageItem>();
let items: PageItem[] = [];
let sending = false;
const rows = new Map<PageItem, { row: HTMLElement; box: HTMLInputElement; result: HTMLElement }>();

async function collect() {
  try {
    const frames = await chrome.scripting.executeScript({
      target: { tabId, allFrames: true },
      func: collectPage,
      args: [selection],
    });
    items = pageItems(frames.map((frame) => frame.result));
  } catch {
    message.textContent = t("pageUnreadable");
    return;
  }
  for (const item of items) addRow(item);
  for (const kind of KINDS) addKind(kind);
  update();
  if (items.length === 0) message.textContent = t("batchEmpty");
}

function addRow(item: PageItem) {
  const row = element("li");
  const label = element("label");
  const box = element("input");
  box.type = "checkbox";
  box.onchange = () => {
    if (box.checked) selected.add(item);
    else selected.delete(item);
    update();
  };
  const info = element("div", "", "info");
  info.append(element("div", item.text || item.name, "name"), element("small", item.url, "name"));
  label.append(box, info);
  const result = element("small", kindLabel(item.kind));
  row.append(label, result);
  rows.set(item, { row, box, result });
  byId("items").append(row);
}

function addKind(kind: Kind) {
  const count = items.filter((item) => item.kind === kind).length;
  if (count === 0) return;
  const label = element("label");
  const box = element("input");
  box.type = "checkbox";
  box.checked = visibleKinds.has(kind);
  box.onchange = () => {
    if (box.checked) visibleKinds.add(kind);
    else visibleKinds.delete(kind);
    update();
  };
  label.append(box, `${kindLabel(kind)} (${count})`);
  byId("kinds").append(label);
  if (kind === "image") {
    const link = element("a", t("batchGalleryLink"), "gallery-link");
    link.href = chrome.runtime.getURL(`images.html?tab=${tabId}`);
    byId("kinds").append(link);
  }
}

const visible = () => filterItems(items, visibleKinds, search.value);
/** Only what is checked and visible is sent. */
const chosen = () => visible().filter((item) => selected.has(item));

function update() {
  const shown = new Set(visible());
  for (const [item, { row, box }] of rows) {
    row.hidden = !shown.has(item);
    box.checked = selected.has(item);
    box.disabled = sending;
  }
  const count = chosen().length;
  toggle.checked = count > 0 && count === shown.size;
  toggle.indeterminate = count > 0 && count < shown.size;
  toggle.disabled = sending;
  submit.disabled = sending || count === 0;
  submit.textContent = count ? t("downloadCount", count) : t("download");
  if (!sending) message.textContent = t("batchVisible", [shown.size, items.length]);
}

search.oninput = update;
toggle.onchange = () => {
  for (const item of visible()) {
    if (toggle.checked) selected.add(item);
    else selected.delete(item);
  }
  update();
};

submit.onclick = async () => {
  const queue = chosen();
  sending = true;
  update();
  const title = await chrome.tabs.get(tabId).then((tab) => tab.title ?? "", () => "");
  const group = batchGroup(title || t("batchGroupName"), queue.length);
  let done = 0;
  for (let start = 0; start < queue.length; start += MAX_BATCH) {
    message.textContent = t("sendingProgress", [start + 1, queue.length]);
    const part = queue.slice(start, start + MAX_BATCH);
    const results = await sendMessage<ItemResult[]>({
      type: "sendBatch",
      tabId,
      items: part.map(({ url, kind, page }) => ({ url, kind, page })),
      group,
    }).catch(() => undefined);
    for (const [index, item] of part.entries()) {
      // An internal failure arrives as a single object, not a list.
      const result = Array.isArray(results) ? results[index] : undefined;
      const { result: cell } = rows.get(item)!;
      cell.className = result?.status ?? "error";
      cell.textContent =
        result?.status === "ok" ? t("sentShort") : (result?.message ?? t("internalError"));
      if (result?.status === "ok") {
        done += 1;
        // Failed items stay checked, so they can be retried.
        selected.delete(item);
      }
    }
  }
  sending = false;
  update();
  message.textContent = t("batchDone", [done, queue.length]);
};

void collect();
