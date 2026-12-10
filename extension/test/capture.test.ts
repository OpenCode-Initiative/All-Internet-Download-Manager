import assert from "node:assert/strict";
import { afterEach, beforeEach, setSystemTime, test } from "bun:test";
import {
  captureDownload,
  recoverPending,
  skipNext,
  trackPost,
  trackTab,
} from "../src/capture.ts";
import { forgetRequestsForTest, REQUEST_TTL, trackRequest } from "../src/requests.ts";
import { resetForTest, state } from "../src/state.ts";
import { download, install, sentIds } from "./fake-chrome.ts";

let fake: ReturnType<typeof install>;
beforeEach(() => void (fake = install()));

async function run(change = {}) {
  const item = download(change);
  fake.items.set(item.id, { ...item });
  await captureDownload(item);
}

test("cancels and erases only after confirmation", async () => {
  await run();
  assert.deepEqual(fake.calls, ["pause", "send", "cancel", "erase"]);
  assert.deepEqual(fake.requests[0], {
    type: "addDownload",
    id: sentIds(fake.requests)[0],
    url: "https://cdn.test/setup.zip",
    kind: "archive",
    userAgent: navigator.userAgent,
    referrer: "https://site.test/page",
    cookies: "b=2; a=1",
    fileName: "setup.zip",
  });
  assert.deepEqual(fake.cookieQueries, [
    { url: "https://cdn.test/setup.zip", partitionKey: {} },
  ]);
  assert.deepEqual(state.pending, []);
});

test("resumes in the browser if the app refuses or the host crashes", async () => {
  fake.reply = () => ({ status: "error", message: "disk full" });
  await run();
  assert.deepEqual(fake.calls, ["pause", "send", "resume"]);
  assert.match(state.lastError, /disk full/);
  assert.equal(fake.badges["all"], "!");
  fake.calls = [];
  fake.reply = () => undefined;
  await run({ id: 2 });
  assert.deepEqual(fake.calls, ["pause", "send", "resume"]);
  assert.equal(fake.items.get(2)!.paused, false);
});

test("downloads again in the browser if it cannot resume, without a loop", async () => {
  fake.reply = () => undefined;
  fake.resumeFails = true;
  await run();
  assert.deepEqual(fake.calls.slice(2), ["resume", "download https://cdn.test/setup.zip"]);
  fake.calls = [];
  await run({ id: 2, byExtensionId: "aidm" });
  assert.deepEqual(fake.calls, []);
});

test("does not send if pausing fails or site access is missing", async () => {
  fake.pauseFails = true;
  await run();
  assert.deepEqual(fake.calls, ["pause"]);
  assert.deepEqual(state.pending, []);
  fake.calls = [];
  fake.access = false;
  await run({ id: 2 });
  assert.deepEqual(fake.calls, []);
});

test("does not evaluate the same download twice", async () => {
  await run();
  fake.calls = [];
  await run();
  assert.deepEqual(fake.calls, []);
});

const FINAL = "https://cdn.test/setup.zip";
/** Tab request, with its redirects, up to the download URL. */
function navigate(tabId: number, urls: string[], authorization?: string, requestId = "1") {
  for (const url of urls) {
    trackRequest({
      requestId,
      url,
      tabId,
      type: "main_frame",
      requestHeaders: authorization ? [{ name: "Authorization", value: authorization }] : [],
    });
  }
}

test("Alt applies only to the clicked link, once, even with redirects", async () => {
  await skipNext(7, "https://site.test/link#x", "https://site.test/page");
  await run({ finalUrl: "https://cdn.test/other.zip" });
  assert.equal(fake.calls.at(-1), "erase");
  fake.calls = [];
  navigate(7, ["https://site.test/link", FINAL]);
  await run({ id: 2, url: FINAL });
  assert.deepEqual(fake.calls, []);
  await run({ id: 3, url: FINAL });
  assert.equal(fake.calls.at(-1), "erase");
});

test("Alt does not apply to another tab, except the one the link opened", async () => {
  await chrome.storage.local.set({ settings: { incognito: true } });
  await skipNext(7, FINAL);
  navigate(8, [FINAL]);
  await run({ incognito: true });
  assert.equal(fake.calls.at(-1), "erase");
  fake.calls = [];
  await trackTab(8, 7);
  await run({ id: 2, incognito: true });
  assert.deepEqual(fake.calls, []);
});

test("Alt on a button applies to the next download in the tab", async () => {
  await skipNext(7, "https://site.test/page#", "https://site.test/page");
  await run();
  assert.equal(fake.calls.at(-1), "erase");
  fake.calls = [];
  navigate(7, [FINAL]);
  await run({ id: 2 });
  assert.deepEqual(fake.calls, []);
});

afterEach(() => setSystemTime());

async function sentHeaders(id: number) {
  await run({ id });
  const request = fake.requests.at(-1);
  assert.ok(request?.type === "addDownload");
  return request.headers;
}

test("sends Authorization only from the request to this URL", async () => {
  setSystemTime(1_000_000);
  const saved: Promise<object>[] = [];
  fake.reply = () => {
    const keys = ["pending", "handled", "skips", "requestIds", "media"];
    saved.push(chrome.storage.session.get(keys), chrome.storage.local.get(keys));
    return { status: "ok" };
  };
  navigate(7, [FINAL], "Basic x");
  assert.deepEqual(await sentHeaders(1), { Authorization: "Basic x" });
  assert.doesNotMatch(JSON.stringify(await Promise.all(saved)), /Basic x/);
  setSystemTime(1_000_000 + REQUEST_TTL);
  assert.equal(await sentHeaders(2), undefined);
  // The credential stayed on the origin before the redirect.
  navigate(7, ["https://site.test/get"], "Basic x");
  navigate(7, [FINAL]);
  assert.equal(await sentHeaders(3), undefined);
});

test("does not mix different credentials or incognito ones", async () => {
  navigate(8, [FINAL], "Basic a");
  assert.equal(await sentHeaders(1), undefined);
  navigate(7, [FINAL], "Basic x", "2");
  assert.deepEqual(await sentHeaders(2), { Authorization: "Basic x" });
  navigate(7, [FINAL], "Basic y", "3");
  assert.equal(await sentHeaders(3), undefined);
});

test("ignores POST responses", async () => {
  await trackPost("POST", "https://cdn.test/setup.zip", 200);
  await run();
  assert.deepEqual(fake.calls, []);
  await trackPost("GET", "https://cdn.test/setup.zip", 200);
  await run({ id: 2 });
  assert.equal(fake.calls.at(-1), "erase");
});

test("uses the incognito cookie store", async () => {
  await chrome.storage.local.set({ settings: { incognito: true } });
  await run({ incognito: true });
  assert.deepEqual(fake.cookieQueries, [
    { url: "https://cdn.test/setup.zip", partitionKey: {}, storeId: "1" },
  ]);
});

/** Stops the extension with the request delivered and no reply. */
async function interrupted(change = {}) {
  const item = download(change);
  fake.items.set(item.id, { ...item });
  const { session, local } = chrome.storage;
  const originals = [session.set, local.set] as const;
  fake.reply = () => {
    // Nothing else is saved from the send onward.
    session.set = local.set = async () => {};
    return undefined;
  };
  await captureDownload(item);
  [session.set, local.set] = originals;
  fake.items.get(item.id)!.paused = true;
  fake.calls = [];
  fake.reply = () => ({ status: "ok" });
  resetForTest();
  forgetRequestsForTest();
}

/** The session area comes back empty. */
function reopenBrowser() {
  const data: Record<string, unknown> = {};
  Object.assign(chrome.storage.session, {
    get: async () => structuredClone(data),
    set: async (values: object) => void Object.assign(data, structuredClone(values)),
  });
}

test("after a service worker restart, resends with the same ID", async () => {
  await interrupted();
  await recoverPending();
  assert.deepEqual(fake.calls, ["send", "cancel", "erase"]);
  const [first, second] = sentIds(fake.requests);
  assert.equal(first, second);
  assert.deepEqual(await chrome.storage.local.get("pending"), { pending: [] });
});

test("after reopening the browser, finds the download even with another ID", async () => {
  await interrupted();
  reopenBrowser();
  const item = fake.items.get(1)!;
  fake.items.clear();
  fake.items.set(1, download({ startTime: "2026-01-02T00:00:00.000Z", paused: true }));
  // Firefox's shape for a paused download.
  fake.items.set(9, { ...item, id: 9, state: "interrupted", error: "USER_CANCELED" });
  await recoverPending();
  assert.deepEqual([...fake.items.keys()], [1]);
  const [first, second] = sentIds(fake.requests);
  assert.equal(first, second);
});

test("after reopening the browser without the app, resumes the download", async () => {
  await interrupted();
  reopenBrowser();
  fake.reply = () => undefined;
  await recoverPending();
  assert.deepEqual(fake.calls, ["send", "resume"]);
  assert.equal(fake.items.get(1)!.paused, false);
  assert.deepEqual(state.pending, []);
});

test("waits for the browser to load the download list", async () => {
  await interrupted();
  reopenBrowser();
  const item = fake.items.get(1)!;
  fake.items.clear();
  await recoverPending();
  assert.deepEqual(fake.calls, []);
  fake.items.set(1, item);
  resetForTest();
  await recoverPending();
  assert.equal(fake.calls.at(-1), "erase");
});

test("does not resend what the user resumed or what relied on Authorization", async () => {
  await interrupted();
  fake.items.get(1)!.paused = false;
  await recoverPending();
  assert.deepEqual(fake.calls, []);
  navigate(7, [FINAL], "Basic x");
  await interrupted({ id: 2 });
  await recoverPending();
  assert.deepEqual(fake.calls, ["resume"]);
});

test("does not write incognito downloads or URLs to disk", async () => {
  await chrome.storage.local.set({ settings: { incognito: true } });
  await interrupted({ incognito: true });
  assert.deepEqual(await chrome.storage.local.get("pending"), { pending: [] });
  await interrupted({ id: 2 });
  const { pending } = await chrome.storage.local.get("pending");
  assert.equal((pending as unknown[]).length, 1);
  assert.doesNotMatch(JSON.stringify(pending), /test|setup/);
});
