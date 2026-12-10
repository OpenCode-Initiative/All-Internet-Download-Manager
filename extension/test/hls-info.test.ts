import { expect, test } from "bun:test";
import { bestVariant, mediaDuration, parseMaster } from "../src/hls-info.ts";
import { mediaTags } from "../src/format.ts";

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
