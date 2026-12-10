import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "bun:test";
import ids from "../ids.json" with { type: "json" };
import { classify, dispositionName, isSegment, manifestKind, titleFileName } from "../src/classify.ts";
import { inPartition, referrerFor } from "../src/context.ts";
import { containerColor } from "../src/format.ts";
import { collectPage, filterItems, largestSource, pageItems } from "../src/page-items.ts";
import { videoPage } from "../src/page-video.ts";
import { shouldCapture } from "../src/rules.ts";
import { DEFAULTS, matchesDomain, parseDomains, parseExtensions, videoKey } from "../src/settings.ts";
import { download } from "./fake-chrome.ts";

test("classifies by type, name and URL", () => {
  const url = "https://a.test/file";
  assert.equal(classify({ url, mime: "video/mp4; codecs=x" }), "video");
  assert.equal(classify({ url, mime: "audio/mpeg" }), "audio");
  assert.equal(classify({ url: `${url}.jpg?x=1` }), "image");
  assert.equal(classify({ url, mime: "application/pdf" }), "document");
  assert.equal(classify({ url: `${url}.docx`, mime: "application/zip" }), "document");
  assert.equal(classify({ url: `${url}.apk`, mime: "application/zip" }), "program");
  assert.equal(classify({ url, mime: "application/zip" }), "archive");
  assert.equal(
    classify({ url, mime: "application/octet-stream", disposition: 'attachment; filename="a.EXE"' }),
    "program",
  );
  assert.equal(classify({ url, mime: "application/octet-stream" }), "other");
});

test("reads the Content-Disposition name without accepting paths", () => {
  assert.equal(
    dispositionName("attachment; filename=x.txt; filename*=UTF-8''a%C3%A7%C3%A3o.pdf"),
    "ação.pdf",
  );
  assert.equal(dispositionName('attachment; filename="a;b.zip"'), "a;b.zip");
  assert.equal(dispositionName('attachment; filename="../../x.exe"'), "x.exe");
  assert.equal(dispositionName("attachment; filename*=UTF-8''%ZZ; filename=b.txt"), "b.txt");
  assert.equal(dispositionName("inline"), undefined);
});

test("recognizes manifests and segments", () => {
  assert.equal(manifestKind({ url: "https://a.test/i.m3u8?t=1" }), "hls");
  assert.equal(manifestKind({ url: "https://a.test/x", mime: "application/dash+xml" }), "dash");
  assert.equal(manifestKind({ url: "https://a.test/i.m3u8", mime: "text/html" }), undefined);
  assert.ok(isSegment("https://a.test/1.ts"));
  assert.ok(isSegment("https://a.test/1.m4s?x"));
  assert.ok(!isSegment("https://a.test/film.mp4"));
});

test("parses domains and extensions from the options", () => {
  assert.deepEqual(parseExtensions("*.ZIP, .rar;zip"), ["zip", "rar"]);
  assert.deepEqual(parseDomains("*.A.test\nhttps://b.test/x a.test"), ["a.test", "b.test"]);
  assert.ok(matchesDomain("https://x.a.test/", ["a.test"]));
  assert.ok(!matchesDomain("https://xa.test/", ["a.test"]));
});

test("decides what to capture", () => {
  const capture = (item = {}, settings = {}, post = false) =>
    shouldCapture(download(item), { ...DEFAULTS, ...settings }, post);
  assert.ok(capture());
  assert.ok(capture({ totalBytes: -1, fileSize: -1 }));
  assert.ok(!capture({}, { enabled: false }));
  assert.ok(!capture({}, {}, true));
  assert.ok(!capture({ finalUrl: "blob:https://a.test/1" }));
  assert.ok(!capture({ finalUrl: "data:text/plain,a" }));
  assert.ok(!capture({ byExtensionId: "aidm" }));
  assert.ok(!capture({ totalBytes: 10, fileSize: 10 }));
  assert.ok(!capture({ incognito: true }));
  assert.ok(capture({ incognito: true }, { incognito: true }));
  assert.ok(!capture({}, { excludedExtensions: ["zip"] }));
  assert.ok(!capture({}, { excludedDomains: ["site.test"] }));
  assert.ok(!capture({}, { kinds: { ...DEFAULTS.kinds, archive: false } }));
});

test("computes the referrer like the browser", () => {
  assert.equal(referrerFor("https://a.test/p?q#h", "https://a.test/f"), "https://a.test/p?q");
  assert.equal(referrerFor("https://a.test/p", "https://b.test/f"), "https://a.test/");
  assert.equal(referrerFor("https://a.test/p", "http://a.test/f"), undefined);
});

test("picks the largest srcset image", () => {
  assert.equal(largestSource("a.jpg 320w, b.jpg 1280w, c.jpg 640w"), "b.jpg");
  assert.equal(largestSource("a.jpg, b.jpg 2x"), "b.jpg");
  assert.equal(largestSource("/w_1,h_2/a.jpg 1x, /w_3,h_4/b.jpg 3x"), "/w_3,h_4/b.jpg");
  assert.equal(largestSource(""), undefined);
});

test("treats page items as untrusted", () => {
  const items = pageItems([
    null,
    {
      page: "https://a.test/p",
      base: "https://a.test/dir/",
      items: [
        { tag: "link", url: "javascript:alert(1)" },
        { tag: "link", url: "data:text/html,x" },
        { tag: "link", url: "https://a.test/doc.pdf#p2", text: " User \n  manual " },
        { tag: "link", url: "https://a.test/doc.pdf" },
        { tag: "image", srcset: "s.jpg 1x, l.jpg 2x" },
        { tag: "video", url: "https://a.test/stream" },
        { tag: "link", url: "https://a.test/about" },
      ],
    },
  ]);
  assert.deepEqual(
    items.map(({ url, kind }) => [url, kind]),
    [
      ["https://a.test/doc.pdf", "document"],
      ["https://a.test/dir/l.jpg", "image"],
      ["https://a.test/stream", "video"],
      ["https://a.test/about", "other"],
    ],
  );
  assert.equal(items[0]!.text, "User manual");
  const kinds = new Set(["document", "image"] as const);
  assert.equal(filterItems(items, kinds, "").length, 2);
  assert.equal(filterItems(items, kinds, "manual PDF").length, 1);
});

test("the function injected into the tab is self-contained", () => {
  const link = { href: "https://a.test/x.zip", textContent: "x", title: "" };
  const run = new Function(
    "getSelection", "document", "location", "HTMLVideoElement",
    `return (${collectPage.toString()})(false)`,
  );
  const page = run(
    () => null,
    { baseURI: "https://a.test/", querySelectorAll: (s: string) => (s.startsWith("a[") ? [link] : []) },
    { href: "https://a.test/" },
    class {},
  );
  assert.deepEqual(page.items, [{ tag: "link", url: link.href, text: "x" }]);
});

test("partitioned cookies follow the top-level site and frames", () => {
  const key = (topLevelSite: string, hasCrossSiteAncestor?: boolean) => ({
    topLevelSite,
    hasCrossSiteAncestor,
  });
  const url = "https://cdn.test/a";
  const topPage = "https://www.site.test/p";
  assert.ok(inPartition(undefined, { url }));
  assert.ok(inPartition(key("https://site.test", true), { url, topPage }));
  assert.ok(!inPartition(key("https://site.test", false), { url, topPage }));
  assert.ok(!inPartition(key("http://site.test"), { url, topPage }));
  assert.ok(!inPartition(key("https://te.test"), { url, topPage }));
  // On navigation, the destination itself is the top-level site.
  assert.ok(inPartition(key("https://cdn.test", false), { url }));
  assert.ok(!inPartition(key("https://site.test"), { url }));
  const own = { url: "https://api.site.test/a", topPage };
  assert.ok(inPartition(key("https://site.test", false), own));
  assert.ok(inPartition(key("https://site.test", true), { ...own, page: "https://ad.test/" }));
});

test("the Chromium ID matches the key", () => {
  const hash = createHash("sha256").update(Buffer.from(ids.chromiumKey, "base64")).digest("hex");
  const id = hash.slice(0, 32).replace(/./g, (c) => "abcdefghijklmnop"[parseInt(c, 16)]!);
  assert.equal(ids.chromium, id);
});

test("a preview video only applies on the tab's site", () => {
  const tab = "https://www.youtube.com/";
  const video = "https://www.youtube.com/shorts/abc";
  assert.equal(videoPage(tab, undefined), tab);
  assert.equal(videoPage(tab, video), video);
  assert.equal(videoPage(tab, "https://evil.test/shorts/abc"), undefined);
  assert.equal(videoPage(tab, "javascript:alert(1)"), tab);
  assert.equal(videoPage(tab, 42), tab);
});

test("video key ignores tracking, position and www", () => {
  assert.equal(
    videoKey("https://www.youtube.com/watch?v=abc&list=x&t=30#y"),
    videoKey("https://m.youtube.com/watch?v=abc"),
  );
  assert.equal(videoKey("https://youtube.com/shorts/xyz?feature=share"), "youtube.com/shorts/xyz");
  assert.equal(videoKey("chrome://extensions"), undefined);
});

test("the tab title names the player's direct file", () => {
  const url = "https://media.example/Videos/abc/stream.MKV?static=true";
  assert.equal(
    titleFileName("Show - S5:E171 - Episode: the start", url),
    "Show - S5-E171 - Episode - the start.mkv",
  );
  assert.equal(titleFileName("a/b <c>?", "https://x.example/v.mp4"), "a b c.mp4");
  assert.equal(titleFileName("", url), undefined);
  assert.equal(titleFileName("Clip", "https://x.example/play"), undefined);
  assert.equal(titleFileName("Clip", "https://x.example/get_file/1/9.mp4/?t=1"), "Clip.mp4");
  assert.equal(titleFileName("Clip", "https://x.example/play", "video/webm"), "Clip.webm");
});

test("each format has a stable color", () => {
  assert.equal(containerColor("mp4"), containerColor("MP4"));
  assert.notEqual(containerColor("MP4"), containerColor("MKV"));
  assert.equal(containerColor("XYZ"), containerColor("XYZ"));
});
