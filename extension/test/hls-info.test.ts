import { expect, test } from "bun:test";
import { bestVariant, describeHls, knownSegment, mediaDuration, parseMaster, variantOfListed } from "../src/hls-info.ts";
import { mediaTags } from "../src/format.ts";
import { t } from "../src/i18n.ts";

const master = `#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
index-v1-a1.m3u8?t=1
#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720
hd/index.m3u8
`;

test("reads the variants and picks the best", () => {
  const variants = parseMaster(master, "https://cdn.test/v/master.m3u8");
  expect(variants).toEqual([
    { url: "https://cdn.test/v/index-v1-a1.m3u8?t=1", bandwidth: 800000, height: 360 },
    { url: "https://cdn.test/v/hd/index.m3u8", bandwidth: 2500000, height: 720 },
  ]);
  expect(bestVariant(variants)?.height).toBe(720);
  expect(parseMaster("#EXTM3U\n#EXTINF:4,\na.ts\n", "https://x.test/")).toEqual([]);
});

test("adds up the duration", () => {
  expect(mediaDuration("#EXTM3U\n#EXTINF:4.5,\na.ts\n#EXTINF:5,\nb.ts\n")).toBe(9.5);
});

test("tags with the quality", () => {
  const item = { url: "https://x.test/m.m3u8", type: "hls", kind: "video", name: "m.m3u8", mime: "", withOrigin: false } as const;
  expect(mediaTags({ ...item, height: 720 })).toEqual(["720p", "MP4"]);
  expect(mediaTags(item)).toEqual(["MP4"]);
});

test("tags a file only with a media extension", () => {
  const file = { url: "https://x.test/get/123", type: "file", kind: "video", name: "Some page.com", mime: "", withOrigin: false } as const;
  expect(mediaTags(file)).toEqual([t("tagFile").toUpperCase()]);
  expect(mediaTags({ ...file, mime: "video/mp4" })).toEqual(["MP4"]);
  expect(mediaTags({ ...file, url: "https://x.test/v/clip.webm?t=1" })).toEqual(["WEBM"]);
  expect(mediaTags({ ...file, name: "clip.mkv", mime: "video/mp4" })).toEqual(["MKV"]);
});

test("variants of a listed master and read segments are the same download", async () => {
  const pages: Record<string, string> = {
    "https://cdn.test/v/master.m3u8": master,
    "https://cdn.test/v/hd/index.m3u8": "#EXTM3U\n#EXTINF:10,\nseg_1.mp4?k=1\n",
  };
  const original = globalThis.fetch;
  globalThis.fetch = (async (url: string) => new Response(pages[url] ?? "", { status: pages[url] ? 200 : 404 })) as typeof fetch;
  try {
    const item = { url: "https://cdn.test/v/master.m3u8", type: "hls", kind: "video", name: "master.m3u8", mime: "", withOrigin: false } as const;
    expect(await describeHls(item)).toEqual({ height: 720, size: 3125000 });
  } finally {
    globalThis.fetch = original;
  }
  const urls = ["https://cdn.test/v/master.m3u8?s=1", "https://cdn.test/v/hd/index.m3u8?s=2"];
  expect(variantOfListed("https://cdn.test/v/hd/index.m3u8?s=2", urls)).toBe(true);
  expect(variantOfListed("https://cdn.test/v/index-v1-a1.m3u8?t=1", urls)).toBe(true);
  expect(variantOfListed("https://cdn.test/v/master.m3u8?s=1", urls)).toBe(false);
  expect(variantOfListed("https://cdn.test/v/hd/index.m3u8", urls.slice(1))).toBe(false);
  expect(variantOfListed("https://other.test/v/index.m3u8", urls)).toBe(false);
  expect(knownSegment("https://cdn.test/v/hd/seg_1.mp4?k=2")).toBe(true);
  expect(knownSegment("https://cdn.test/v/hd/seg_2.mp4")).toBe(false);
});
