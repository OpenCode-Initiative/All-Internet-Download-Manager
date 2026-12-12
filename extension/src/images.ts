// "Images on this page": gallery with filters, opened from the popup or the menu.
import { cleanSubfolder } from "./classify.ts";
import { byId, element } from "./dom.ts";
import { applyI18n, t } from "./i18n.ts";
import { batchGroup, MAX_BATCH, sendMessage } from "./messages-types.ts";
import type { ItemResult } from "./native.ts";
import {
  collectPage,
  filterImages,
  imageType,
  itemFileName,
  pageItems,
  sequenceNames,
  typeFromMime,
  type ImageFilter,
  type PageItem,
} from "./page-items.ts";

applyI18n();

const tabId = Number(new URLSearchParams(location.search).get("tab"));

const message = byId("message");
const search = byId<HTMLInputElement>("search");
const toggle = byId<HTMLInputElement>("toggle");
const submit = byId<HTMLButtonElement>("send");
const grid = byId("grid");
const subfolder = byId<HTMLInputElement>("subfolder");
const sequence = byId<HTMLInputElement>("sequence");
const prefix = byId<HTMLInputElement>("prefix");
const preview = byId("preview");
const columns = byId<HTMLInputElement>("columns");
const number = (id: string) => Math.max(0, Number(byId<HTMLInputElement>(id).value) || 0);

let items: PageItem[] = [];
const selected = new Set<PageItem>();
const failed = new Set<string>();
const cells = new Map<PageItem, { cell: HTMLElement; box: HTMLInputElement; size: HTMLElement; result: HTMLElement }>();
let sending = false;

function filter(): ImageFilter {
  return {
    minWidth: number("min-width"),
    maxWidth: number("max-width"),
    minHeight: number("min-height"),
    maxHeight: number("max-height"),
    text: search.value,
    type: byId<HTMLSelectElement>("type").value,
    onlyLinks: byId<HTMLInputElement>("only-links").checked,
    hideErrors: byId<HTMLInputElement>("hide-errors").checked,
  };
}

async function collect() {
  message.textContent = t("readingPage");
  const old = new Set(selected.size ? [...selected].map((item) => item.url) : []);
  try {
    const frames = await chrome.scripting.executeScript({
      target: { tabId, allFrames: true },
      func: collectPage,
      args: [false],
    });
    items = pageItems(frames.map((frame) => frame.result)).filter((item) => item.kind === "image");
    const tab = await chrome.tabs.get(tabId);
    if (!subfolder.value) subfolder.value = cleanSubfolder(tab.title ?? "");
  } catch {
    message.textContent = t("pageUnreadable");
    return;
  }
  cells.clear();
  selected.clear();
  grid.replaceChildren();
  for (const item of items) {
    addCell(item);
    // A new read keeps the choices; the first one checks everything.
    if (old.size === 0 || old.has(item.url)) selected.add(item);
  }
  update();
  if (items.length === 0) message.textContent = t("imagesEmpty");
  void detectTypes(items);
}

/** URLs without extension checked at most, and how many at a time. */
const MAX_DETECT = 300;
const DETECT_AT_ONCE = 4;

/**
 * Images whose URL has no extension: the type comes from the response headers,
 * so that the type filter, the numbering and the saved name know it.
 */
async function detectTypes(list: PageItem[]) {
  const queue = list.filter((item) => !imageType(item) && /^https?:/.test(item.url)).slice(0, MAX_DETECT);
  const worker = async () => {
    for (let item = queue.shift(); item; item = queue.shift()) {
      const type = await responseType(item.url);
      if (type && items.includes(item)) {
        item.type = type;
        update();
      }
    }
  };
  await Promise.all(Array.from({ length: DETECT_AT_ONCE }, worker));
}

async function responseType(url: string): Promise<string | undefined> {
  const ask = async (init: RequestInit) => {
    const response = await fetch(url, {
      credentials: "include",
      referrerPolicy: "no-referrer",
      signal: AbortSignal.timeout(8000),
      ...init,
    });
    void response.body?.cancel();
    return response.ok ? typeFromMime(response.headers.get("content-type")) : undefined;
  };
  // Some servers refuse HEAD: then only the first byte.
  return (
    (await ask({ method: "HEAD" }).catch(() => undefined)) ??
    (await ask({ headers: { Range: "bytes=0-0" } }).catch(() => undefined))
  );
}

function addCell(item: PageItem) {
  const cell = element("li");
  const label = element("label");
  const box = element("input");
  box.type = "checkbox";
  box.onchange = () => {
    if (box.checked) selected.add(item);
    else selected.delete(item);
    update();
  };
  const image = element("img");
  image.loading = "lazy";
  image.decoding = "async";
  image.alt = item.text;
  image.referrerPolicy = "no-referrer";
  image.onload = () => {
    if (!item.width) {
      item.width = image.naturalWidth;
      item.height = image.naturalHeight;
      update();
    }
  };
  image.onerror = () => {
    failed.add(item.url);
    cell.classList.add("failed");
    update();
  };
  image.src = item.url;
  const meta = element("div", "", "meta");
  const size = element("span", "", "size");
  meta.append(element("span", item.name, "name"), size);
  // Quick actions: copy the URL and filter by its domain or folder.
  const actions = element("div", "", "actions");
  const action = (text: string, title: string, run: () => void | Promise<void>) => {
    const button = element("button", text);
    button.type = "button";
    button.title = title;
    button.onclick = (event) => {
      event.preventDefault();
      event.stopPropagation();
      void run();
    };
    actions.append(button);
  };
  const address = new URL(item.url);
  action(t("imagesCopyUrl"), item.url, async () => {
    await navigator.clipboard.writeText(item.url);
    message.textContent = t("imagesCopied");
  });
  action(t("imagesDomain"), t("imagesOnlyFrom", address.hostname), () => setSearch(address.hostname));
  const folder = `${address.origin}${address.pathname.replace(/[^/]*$/, "")}`;
  action(t("imagesFolder"), t("imagesOnlyFrom", folder), () => setSearch(folder));
  const result = element("span", "", "result");
  result.hidden = true;
  label.append(box, image, meta);
  cell.append(label, actions, result);
  cell.title = item.url;
  cells.set(item, { cell, box, size, result });
  grid.append(cell);
}

function setSearch(value: string) {
  search.value = value;
  update();
  search.focus();
}

const visible = () => filterImages(items, filter(), failed);
/** Only what is checked and visible is sent, in page order. */
const chosen = () => visible().filter((item) => selected.has(item));

function names(list: PageItem[]): string[] {
  return sequence.checked ? sequenceNames(list, prefix.value) : list.map(itemFileName);
}

function update() {
  const shown = new Set(visible());
  const showNames = byId<HTMLInputElement>("show-names").checked;
  for (const [item, { cell, box, size }] of cells) {
    cell.hidden = !shown.has(item);
    cell.classList.toggle("selected", selected.has(item));
    box.checked = selected.has(item);
    box.disabled = sending;
    const type = imageType(item).toUpperCase();
    size.textContent = [item.width ? `${item.width}×${item.height}` : "", type].filter(Boolean).join(" · ");
    cell.querySelector<HTMLElement>(".name")!.hidden = !showNames;
  }
  const list = chosen();
  toggle.checked = list.length > 0 && list.length === shown.size;
  toggle.indeterminate = list.length > 0 && list.length < shown.size;
  toggle.disabled = sending;
  submit.disabled = sending || list.length === 0;
  submit.textContent = list.length ? t("downloadCount", list.length) : t("download");
  prefix.disabled = !sequence.checked;
  const folder = cleanSubfolder(subfolder.value);
  const sample = names(list.slice(0, 3));
  preview.textContent = list.length
    ? t("imagesExample", `${folder ? `${folder}/` : ""}${sample.join(", ")}${list.length > 3 ? "..." : ""}`)
    : "";
  if (!sending) message.textContent = t("imagesVisible", [list.length, shown.size, items.length]);
}

for (const id of ["search", "type", "min-width", "max-width", "min-height", "max-height", "subfolder", "prefix"]) {
  byId(id).addEventListener("input", update);
}
for (const id of ["only-links", "hide-errors", "show-names", "sequence"]) {
  byId(id).addEventListener("change", update);
}
columns.oninput = () => grid.style.setProperty("--columns", columns.value);
grid.style.setProperty("--columns", columns.value);
byId("reload").onclick = () => void collect();

toggle.onchange = () => {
  for (const item of visible()) {
    if (toggle.checked) selected.add(item);
    else selected.delete(item);
  }
  update();
};

submit.onclick = async () => {
  const queue = chosen();
  const fileNames = names(queue);
  const folder = cleanSubfolder(subfolder.value);
  sending = true;
  update();
  const title = await chrome.tabs.get(tabId).then((tab) => tab.title ?? "", () => "");
  // Same name as the folder: the group and the folder show the same chapter.
  const group = batchGroup(folder.split("/").pop() || title || t("imagesGroupName"), queue.length);
  let done = 0;
  for (let start = 0; start < queue.length; start += MAX_BATCH) {
    message.textContent = t("sendingProgress", [start + 1, queue.length]);
    const part = queue.slice(start, start + MAX_BATCH);
    const results = await sendMessage<ItemResult[]>({
      type: "sendBatch",
      tabId,
      items: part.map(({ url, page }, index) => ({
        url,
        kind: "image" as const,
        page,
        fileName: fileNames[start + index]!,
        ...(folder ? { subfolder: folder } : {}),
      })),
      group,
    }).catch(() => undefined);
    for (const [index, item] of part.entries()) {
      const result = Array.isArray(results) ? results[index] : undefined;
      const { result: badge } = cells.get(item)!;
      badge.hidden = false;
      badge.className = `result ${result?.status ?? "error"}`;
      badge.textContent = result?.status === "ok" ? t("imagesSent") : t("imagesFailed");
      badge.title = result?.status === "ok" ? "" : (result?.message ?? t("internalError"));
      if (result?.status === "ok") {
        done += 1;
        selected.delete(item);
      }
    }
  }
  sending = false;
  update();
  message.textContent = t("imagesDone", [done, queue.length]);
};

void collect();
