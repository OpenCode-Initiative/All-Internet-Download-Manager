import assert from "node:assert/strict";
import { beforeEach, test } from "bun:test";
import { forgetTab, MAX_PER_TAB, mayBeManifest, trackMedia, type HeadersDetails } from "../src/media.ts";
import { state } from "../src/state.ts";
import { install } from "./fake-chrome.ts";

let fake: ReturnType<typeof install>;
beforeEach(() => void (fake = install()));

function response(url: string, mime: string, size = 5_000_000, change = {}): HeadersDetails {
  return {
    url,
    tabId: 7,
    type: "media",
    statusCode: 200,
    initiator: "https://site.test",
    responseHeaders: [
      { name: "Content-Type", value: mime },
      { name: "Content-Length", value: `${size}` },
    ],
    ...change,
  } as HeadersDetails;
}
const urls = () => (state.media[7] ?? []).map((media) => media.url);

test("lists manifests and direct files without duplicates", async () => {
  await trackMedia(response("https://a.test/i.m3u8", "application/vnd.apple.mpegurl", 300));
  await trackMedia(response("https://a.test/v.mp4", "video/mp4"));
  await trackMedia(response("https://a.test/v.mp4#t=1", "video/mp4"));
  await trackMedia(response("https://a.test/m.mp3", "audio/mpeg"));
  assert.deepEqual(
    state.media[7]!.map(({ type, kind }) => [type, kind]),
    [["hls", "video"], ["file", "video"], ["file", "audio"]],
  );
  assert.equal(state.media[7]![1]!.size, 5_000_000);
  assert.equal(fake.badges[7], "3");
});

test("ignores segments, tiny items, errors and non-media", async () => {
  await trackMedia(response("https://a.test/1.ts", "video/mp2t"));
  await trackMedia(response("https://a.test/1.m4s", "video/mp4"));
  await trackMedia(response("https://a.test/click.mp3", "audio/mpeg", 2000));
  await trackMedia(response("https://a.test/v.mp4", "video/mp4", 5e6, { statusCode: 404 }));
  await trackMedia(response("https://a.test/x.json", "application/json"));
  await trackMedia(response("https://a.test/v2.mp4", "video/mp4", 5e6, { tabId: -1 }));
  assert.deepEqual(state.media, {});
});

test("limits per tab and clears on navigation or close", async () => {
  for (let i = 0; i < MAX_PER_TAB + 2; i += 1) {
    await trackMedia(response(`https://a.test/${i}.mp4`, "video/mp4"));
  }
  assert.equal(urls().length, MAX_PER_TAB);
  assert.equal(urls()[0], "https://a.test/2.mp4");
  await trackMedia(response("https://a.test/", "text/html", 10, { type: "sub_frame" }));
  assert.equal(urls().length, MAX_PER_TAB);
  await trackMedia(response("https://a.test/", "text/html", 10, { type: "main_frame" }));
  assert.deepEqual(urls(), []);
  assert.equal(fake.badges[7], null);
  await trackMedia(response("https://a.test/v.mp4", "video/mp4"));
  await forgetTab(7);
  assert.deepEqual(state.media, {});
});

test("only an ambiguous GET response may be a manifest", () => {
  const xhr = { type: "xmlhttprequest" };
  assert.equal(mayBeManifest(response("https://a.test/file/abc/", "text/plain", 300, xhr)), true);
  assert.equal(mayBeManifest(response("https://a.test/q/720", "application/octet-stream", 300, xhr)), true);
  assert.equal(mayBeManifest(response("https://a.test/list.txt", "text/plain", 300, xhr)), true);
  assert.equal(mayBeManifest(response("https://a.test/file/abc/", "", 300, { ...xhr, method: "GET" })), true);
  assert.equal(mayBeManifest(response("https://a.test/file/abc/", "text/plain", 300, { ...xhr, method: "POST" })), false);
  assert.equal(mayBeManifest(response("https://a.test/api/x", "application/json", 300, xhr)), false);
  assert.equal(mayBeManifest(response("https://a.test/pic.png", "image/png", 300, xhr)), false);
  assert.equal(mayBeManifest(response("https://a.test/app.js", "text/plain", 300, xhr)), false);
  assert.equal(mayBeManifest(response("https://a.test/file/abc/", "text/plain", 300)), false);
  assert.equal(mayBeManifest(response("https://a.test/big", "text/plain", 5_000_000, xhr)), false);
  assert.equal(mayBeManifest(response("https://a.test/file/abc/", "text/plain", 300, { ...xhr, statusCode: 404 })), false);
});

test("recognizes a manifest by its content and reads it once", async () => {
  const bodies: Record<string, string> = {
    "https://a.test/file/abc/": "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nhttps://a.test/q/abc/360/\n",
    "https://a.test/manifest/xyz": '<?xml version="1.0"?>\n<MPD xmlns="urn:mpeg:dash:schema:mpd:2011"></MPD>',
    "https://a.test/notes/1": "hello world",
  };
  const fetched: string[] = [];
  const original = globalThis.fetch;
  globalThis.fetch = (async (url: string) => {
    fetched.push(url);
    return new Response(bodies[url] ?? "", { status: bodies[url] ? 200 : 404 });
  }) as typeof fetch;
  try {
    const xhr = { type: "xmlhttprequest" };
    await trackMedia(response("https://a.test/file/abc/", "text/plain;charset=UTF-8", 300, xhr));
    await trackMedia(response("https://a.test/file/abc/", "text/plain;charset=UTF-8", 300, xhr));
    await trackMedia(response("https://a.test/manifest/xyz", "application/octet-stream", 300, xhr));
    await trackMedia(response("https://a.test/notes/1", "text/plain", 300, xhr));
    await trackMedia(response("https://a.test/notes/1", "text/plain", 300, xhr));
  } finally {
    globalThis.fetch = original;
  }
  assert.deepEqual(
    state.media[7]!.map(({ url, type, kind }) => [url, type, kind]),
    [
      ["https://a.test/file/abc/", "hls", "video"],
      ["https://a.test/manifest/xyz", "dash", "video"],
    ],
  );
  assert.equal(fetched.filter((url) => url === "https://a.test/notes/1").length, 1);
  assert.equal(fetched.filter((url) => url === "https://a.test/manifest/xyz").length, 1);
});
