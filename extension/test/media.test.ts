import assert from "node:assert/strict";
import { beforeEach, test } from "bun:test";
import { forgetTab, MAX_PER_TAB, trackMedia, type HeadersDetails } from "../src/media.ts";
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
