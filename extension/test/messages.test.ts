import assert from "node:assert/strict";
import { beforeEach, test } from "bun:test";
import { menuClicked } from "../src/menus.ts";
import { batchGroup, MAX_BATCH } from "../src/messages-types.ts";
import { handleMessage } from "../src/messages.ts";
import type { ItemResult } from "../src/native.ts";
import { trackRequest } from "../src/requests.ts";
import { updateSettings, videoKey } from "../src/settings.ts";
import { state, type MediaItem } from "../src/state.ts";
import { EXTENSION, install, sentIds } from "./fake-chrome.ts";

let fake: ReturnType<typeof install>;
beforeEach(() => void (fake = install()));

const tab = (id = 7) =>
  ({ id, title: "Title", url: "https://site.test/watch", incognito: false }) as chrome.tabs.Tab;
const fromContent = (message: object, id = 7) =>
  handleMessage(message as never, {
    id: "aidm",
    url: "https://frame.test/player",
    tab: tab(id),
  } as chrome.runtime.MessageSender);
const fromPage = (message: object) =>
  handleMessage(message as never, { id: "aidm", url: `${EXTENSION}popup.html` });
const hls: MediaItem = {
  url: "https://cdn.test/index.m3u8",
  type: "hls",
  kind: "video",
  name: "index.m3u8",
  mime: "application/vnd.apple.mpegurl",
  page: "https://site.test",
  withOrigin: true,
};

test("the content script does not choose cookies, headers or page", async () => {
  await fromContent({
    type: "sendElement",
    url: "https://cdn.test/v.mp4",
    cookies: "x=y",
    headers: { Authorization: "z" },
    page: "https://bank.test/",
    referrer: "https://bank.test/",
  });
  assert.deepEqual(fake.requests, [
    {
      type: "addDownload",
      id: sentIds(fake.requests)[0],
      url: "https://cdn.test/v.mp4",
      kind: "video",
      userAgent: navigator.userAgent,
      referrer: "https://frame.test/",
      cookies: "b=2; a=1",
      fileName: "Title.mp4",
      pageTitle: "Title",
    },
  ]);
  assert.deepEqual(fake.cookieQueries, [
    { url: "https://cdn.test/v.mp4", partitionKey: {}, storeId: "0" },
  ]);
});

test("rejects bad senders, types and URLs", async () => {
  const other = { id: "other", url: `${EXTENSION}popup.html` };
  assert.equal(await handleMessage({ type: "showApp" }, other), undefined);
  for (const type of ["showApp", "status", "sendMedia", "sendBatch"]) {
    assert.equal(await fromContent({ type, tabId: 7, url: hls.url, items: [] }), undefined);
  }
  for (const url of ["file:///c:/x", "blob:https://a.test/1", undefined]) {
    assert.equal(((await fromContent({ type: "sendElement", url })) as ItemResult).status, "error");
  }
  assert.deepEqual(fake.requests, []);
});

test("sends only media detected in the same tab", async () => {
  state.media[7] = [hls];
  const stranger = await fromContent({ type: "sendTabMedia", url: hls.url, tabId: 7 }, 8);
  assert.equal((stranger as ItemResult).status, "error");
  assert.deepEqual(fake.requests, []);
  assert.deepEqual(await fromPage({ type: "sendMedia", tabId: 7, url: hls.url }), { status: "ok" });
  assert.deepEqual(fake.requests[0], {
    type: "addMedia",
    id: sentIds(fake.requests)[0],
    url: hls.url,
    kind: "hls",
    userAgent: navigator.userAgent,
    referrer: "https://site.test/",
    cookies: "b=2; a=1",
    headers: { Origin: "https://site.test" },
    // Without a given name, the tab title names the stream (the app replaces .m3u8 with the final extension).
    fileName: "Title.m3u8",
    pageTitle: "Title",
  });
});

test("the button hides on the video or site turned off in the popup", async () => {
  assert.equal(await fromContent({ type: "overlayEnabled" }), true);
  await updateSettings({ overlayHiddenVideos: [videoKey("https://site.test/v/2")!] });
  assert.equal(await fromContent({ type: "overlayEnabled" }), true);
  assert.equal(await fromContent({ type: "overlayEnabled", url: "https://site.test/v/2#t" }), false);
  await updateSettings({ overlayExcluded: ["site.test"] });
  assert.equal(await fromContent({ type: "overlayEnabled" }), false);
  await updateSettings({ overlayExcluded: [], overlayHiddenVideos: [] });
});

test("the batch returns one result per item, in order", async () => {
  fake.reply = (request) =>
    request.type === "addBatch"
      ? {
          status: "batch",
          results: request.items.map(({ url }) =>
            url.endsWith("b.zip") ? { status: "error", message: "duplicate" } : { status: "ok" },
          ),
        }
      : { status: "ok" };
  const item = (url: string, kind = "archive") => ({ url, kind, page: "https://site.test/p" });
  const results = (await fromPage({
    type: "sendBatch",
    tabId: 7,
    items: [
      item("https://a.test/a.zip"),
      item("javascript:1"),
      item("https://a.test/i.m3u8", "video"),
      item("https://a.test/b.zip"),
      item("https://a.test/c.zip", "virus"),
    ],
  })) as ItemResult[];
  assert.deepEqual(results.map((r) => r.status), ["ok", "error", "ok", "error", "error"]);
  assert.deepEqual(results[3], { status: "error", message: "duplicate" });
  assert.deepEqual(fake.requests.map((r) => r.type), ["addMedia", "addBatch"]);
});

test("splits an oversized batch and rejects excess items", async () => {
  fake.reply = (request) =>
    request.type === "addBatch"
      ? { status: "batch", results: request.items.map(() => ({ status: "ok" })) }
      : undefined;
  const items = (count: number, length: number) =>
    Array.from({ length: count }, (_, i) => ({
      url: `https://a.test/${i}?${"x".repeat(length)}`,
      kind: "other",
      page: "https://a.test/",
    }));
  const results = await fromPage({ type: "sendBatch", tabId: 7, items: items(20, 60_000) });
  assert.equal((results as ItemResult[]).filter((r) => r.status === "ok").length, 20);
  assert.equal(fake.requests.length, 2);
  fake.requests = [];
  await fromPage({ type: "sendBatch", tabId: 7, items: items(MAX_BATCH + 1, 1) });
  assert.deepEqual(fake.requests, []);
});

test("the batch carries the group and the same key in every part", async () => {
  fake.reply = (request) =>
    request.type === "addBatch"
      ? { status: "batch", results: request.items.map(() => ({ status: "ok" })) }
      : undefined;
  const items = (count: number, length: number) =>
    Array.from({ length: count }, (_, i) => ({
      url: `https://a.test/${i}?${"x".repeat(length)}`,
      kind: "other",
      page: "https://a.test/",
    }));
  assert.equal(batchGroup("x", 1), undefined);
  const group = batchGroup(" Chapter\n 5 ", 40)!;
  assert.equal(group.name, "Chapter 5");
  await fromPage({ type: "sendBatch", tabId: 7, items: items(20, 60_000), group });
  await fromPage({ type: "sendBatch", tabId: 7, items: items(2, 1), group });
  assert.equal(fake.requests.length, 3);
  for (const request of fake.requests) {
    assert.ok(request.type === "addBatch");
    assert.equal(request.group, "Chapter 5");
    assert.equal(request.groupKey, group.key);
  }
  fake.requests = [];
  await fromPage({ type: "sendBatch", tabId: 7, items: items(2, 1), group: { name: "a", key: "x" } });
  assert.ok(fake.requests[0]?.type === "addBatch" && fake.requests[0].group === undefined);
});

test("batch videos and streams go into the same group", async () => {
  fake.reply = (request) =>
    request.type === "addBatch"
      ? { status: "batch", results: request.items.map(() => ({ status: "ok" })) }
      : { status: "ok" };
  const item = (url: string, kind = "archive") => ({ url, kind, page: "https://site.test/p" });
  const group = batchGroup("Lesson 3", 3)!;
  const results = (await fromPage({
    type: "sendBatch",
    tabId: 7,
    items: [item("https://a.test/a.zip"), item("https://a.test/i.m3u8", "video"), item("https://a.test/v.mpd", "video")],
    group,
  })) as ItemResult[];
  assert.deepEqual(results.map((r) => r.status), ["ok", "ok", "ok"]);
  assert.deepEqual(fake.requests.map((r) => r.type), ["addMedia", "addMedia", "addBatch"]);
  for (const request of fake.requests) {
    assert.ok(request.type === "addMedia" || request.type === "addBatch");
    assert.equal(request.group, "Lesson 3");
    assert.equal(request.groupKey, group.key);
  }
  // Without a group (or with an invalid one), the media goes without those fields.
  fake.requests = [];
  await fromPage({ type: "sendBatch", tabId: 7, items: [item("https://a.test/j.m3u8", "video")], group: { name: "a", key: "x" } });
  const [media] = fake.requests;
  assert.ok(media?.type === "addMedia" && !("group" in media) && !("groupKey" in media));
});

test("context menu sends, gives back to the browser and opens the selection", async () => {
  const click = (info: object) =>
    menuClicked({ pageUrl: "https://site.test/p", ...info } as chrome.contextMenus.OnClickData, tab());
  await click({ menuItemId: "image", srcUrl: "https://site.test/pic" });
  const [request] = fake.requests;
  assert.ok(request?.type === "addDownload" && request.kind === "image");
  assert.equal(request.referrer, "https://site.test/p");
  fake.reply = () => undefined;
  fake.calls = [];
  await click({ menuItemId: "link", linkUrl: "https://site.test/f.zip" });
  assert.deepEqual(fake.calls, ["send", "download https://site.test/f.zip"]);
  fake.calls = [];
  await click({ menuItemId: "video", srcUrl: "blob:https://site.test/1" });
  assert.deepEqual(fake.calls, []);
  assert.match(state.lastError, /detected media/);
  await click({ menuItemId: "selection" });
  assert.deepEqual(fake.tabsCreated, [`${EXTENSION}batch.html?tab=7&selection=1`]);
});

test("a retry reuses the ID, and a new request does not", async () => {
  state.media[7] = [hls];
  const send = () => fromPage({ type: "sendMedia", tabId: 7, url: hls.url });
  let saved: Promise<Record<string, unknown>> | undefined;
  fake.reply = () => {
    saved = chrome.storage.session.get("requestIds");
    return undefined;
  };
  await send();
  fake.reply = () => ({ status: "ok" });
  await send();
  await send();
  const [first, second, third] = sentIds(fake.requests);
  assert.deepEqual(await saved, { requestIds: [[`7 ${hls.url}`, first]] });
  assert.equal(first, second);
  assert.notEqual(second, third);
});

test("each batch item has its own ID, reused only for the failed one", async () => {
  const item = (url: string) => ({ url, kind: "archive", page: "https://a.test/" });
  const items = [item("https://a.test/a.zip"), item("https://a.test/b.zip")];
  fake.reply = () => ({
    status: "batch",
    results: [{ status: "ok" }, { status: "error", message: "x" }],
  });
  await fromPage({ type: "sendBatch", tabId: 7, items });
  await fromPage({ type: "sendBatch", tabId: 7, items });
  const [a1, b1, a2, b2] = sentIds(fake.requests);
  assert.notEqual(a1, b1);
  assert.notEqual(a1, a2);
  assert.equal(b1, b2);
});

test("media carries the Authorization from its own tab and only the top-level site partition", async () => {
  const cookie = (name: string, topLevelSite: string) => ({
    name,
    value: "1",
    path: "/",
    partitionKey: { topLevelSite },
  });
  fake.partitioned = [cookie("p", "https://site.test"), cookie("q", "https://other.test")];
  state.media[7] = [hls];
  state.media[8] = [hls];
  trackRequest({
    requestId: "1",
    url: hls.url,
    tabId: 7,
    type: "xmlhttprequest",
    requestHeaders: [{ name: "authorization", value: "Bearer t" }],
  });
  for (const tabId of [7, 8]) await fromPage({ type: "sendMedia", tabId, url: hls.url });
  const [own, other] = fake.requests;
  assert.ok(own?.type === "addMedia" && other?.type === "addMedia");
  assert.deepEqual(own.headers, { Origin: "https://site.test", Authorization: "Bearer t" });
  assert.equal(own.cookies, "b=2; a=1; p=1");
  assert.deepEqual(other.headers, { Origin: "https://site.test" });
});
