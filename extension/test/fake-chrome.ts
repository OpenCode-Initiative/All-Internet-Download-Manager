// Fake `chrome` API, with only what the extension uses.
import assert from "node:assert/strict";
import type { Request, Response } from "../src/native.ts";
import { forgetRequestsForTest } from "../src/requests.ts";
import type { DownloadItem } from "../src/rules.ts";
import { resetForTest } from "../src/state.ts";

export const EXTENSION = "chrome-extension://aidm/";

export function download(change: Partial<DownloadItem> = {}): DownloadItem {
  return {
    id: 1,
    url: "https://site.test/get",
    finalUrl: "https://cdn.test/setup.zip",
    referrer: "https://site.test/page",
    filename: "setup.zip",
    mime: "application/zip",
    startTime: "2026-01-01T00:00:00.000Z",
    state: "in_progress",
    paused: false,
    incognito: false,
    totalBytes: 50_000_000,
    fileSize: 50_000_000,
    ...change,
  } as DownloadItem;
}

function storage() {
  const data: Record<string, unknown> = {};
  return {
    get: async (keys: string | string[]) =>
      structuredClone(
        Object.fromEntries([keys].flat().filter((k) => k in data).map((k) => [k, data[k]])),
      ),
    set: async (values: object) => void Object.assign(data, structuredClone(values)),
  };
}

export function install() {
  resetForTest();
  forgetRequestsForTest();
  const fake = {
    /** Order of the calls that change downloads and of the sends to the host. */
    calls: [] as string[],
    requests: [] as Request[],
    cookieQueries: [] as object[],
    tabsCreated: [] as string[],
    badges: {} as Record<string, string | null>,
    items: new Map<number, DownloadItem>(),
    partitioned: [] as object[],
    access: true,
    pauseFails: false,
    resumeFails: false,
    reply: (_request: Request): Response | undefined => ({ status: "ok" }),
  };
  const act = (name: string, change: Partial<DownloadItem>, fails = () => false) =>
    async (id: number) => {
      fake.calls.push(name);
      const item = fake.items.get(id);
      if (!item || fails()) throw new Error(name);
      Object.assign(item, change);
    };
  const chromeFake = {
    runtime: {
      id: "aidm",
      getURL: (path: string) => EXTENSION + path,
      connectNative: () => {
        let onMessage: (message: unknown) => void;
        let onDisconnect: (port: object) => void;
        return {
          onMessage: { addListener: (f: typeof onMessage) => (onMessage = f) },
          onDisconnect: { addListener: (f: typeof onDisconnect) => (onDisconnect = f) },
          disconnect() {},
          postMessage(request: Request) {
            fake.calls.push("send");
            fake.requests.push(structuredClone(request));
            const response = fake.reply(request);
            queueMicrotask(() => (response ? onMessage(response) : onDisconnect({})));
          },
        };
      },
    },
    storage: { session: storage(), local: storage() },
    permissions: { contains: async () => fake.access },
    action: {
      setBadgeBackgroundColor: async () => {},
      setBadgeText: async ({ tabId, text }: { tabId?: number; text: string | null }) =>
        void (fake.badges[tabId ?? "all"] = text),
    },
    cookies: {
      getAll: async (query: object) => {
        fake.cookieQueries.push(query);
        return [
          { name: "a", value: "1", path: "/" },
          { name: "b", value: "2", path: "/deep" },
          { name: "bad", value: "x\r\ny", path: "/" },
          ...fake.partitioned,
        ];
      },
      getAllCookieStores: async () => [
        { id: "0", tabIds: [7] },
        { id: "1", tabIds: [8] },
      ],
    },
    tabs: {
      get: async (id: number) => ({ id, title: "Title", url: "https://site.test/watch" }),
      create: async ({ url }: { url: string }) => void fake.tabsCreated.push(url),
    },
    downloads: {
      onDeterminingFilename: {},
      pause: act("pause", { paused: true }, () => fake.pauseFails),
      resume: act("resume", { paused: false }, () => fake.resumeFails),
      cancel: act("cancel", { state: "interrupted" }),
      erase: async ({ id }: { id: number }) => {
        fake.calls.push("erase");
        fake.items.delete(id);
      },
      search: async ({ id }: { id?: number }) =>
        [...fake.items.values()].filter((item) => id === undefined || item.id === id),
      download: async ({ url }: { url: string }) => fake.calls.push(`download ${url}`),
    },
  };
  (globalThis as { chrome: unknown }).chrome = chromeFake;
  return fake;
}

/** IDs sent, in order, already checked as UUIDs. */
export function sentIds(requests: Request[]): string[] {
  const ids = requests.flatMap((request) =>
    request.type === "addBatch"
      ? request.items.map(({ id }) => id)
      : request.type === "addDownload" || request.type === "addMedia"
        ? [request.id]
        : [],
  );
  for (const id of ids) assert.match(id, /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/);
  return ids;
}
