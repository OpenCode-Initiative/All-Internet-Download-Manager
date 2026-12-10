import assert from "node:assert/strict";
import { beforeEach, test } from "bun:test";
import { bestFormat, cleanChoice, isAudioFormat } from "../src/choices.ts";
import { handleMessage } from "../src/messages.ts";
import type { PageFormat, Request } from "../src/native.ts";
import { DEFAULTS, loadSettings, updateSettings } from "../src/settings.ts";
import { install, sentIds } from "./fake-chrome.ts";

let fake: ReturnType<typeof install>;
beforeEach(() => void (fake = install()));

const FORMATS: PageFormat[] = [
  { label: "Video 1080p", format: "bv*[height=1080]+ba/b[height=1080]", container: "MP4" },
  { label: "Video 720p", format: "bv*[height=720]+ba/b[height=720]", container: "MP4" },
  { label: "Audio only", format: "ba[ext=m4a]/ba", container: "M4A" },
];

test("ask before downloading: the default is to show the options, also in old settings", async () => {
  assert.equal(DEFAULTS.askBeforeDownload, true);
  // Settings saved before the option existed.
  await chrome.storage.local.set({ settings: { enabled: false, overlay: true } });
  const old = await loadSettings();
  assert.equal(old.askBeforeDownload, true);
  assert.equal(old.enabled, false);
  await updateSettings({ askBeforeDownload: false });
  assert.equal((await loadSettings()).askBeforeDownload, false);
});

test("direct download picks the best video, or the audio if that is all there is", () => {
  assert.equal(bestFormat(FORMATS)?.label, "Video 1080p");
  assert.equal(bestFormat(FORMATS.slice(2))?.label, "Audio only");
  assert.equal(bestFormat([]), undefined);
  assert.ok(isAudioFormat("ba[ext=m4a]/ba"));
  assert.ok(!isAudioFormat("bv*+ba/b"));
});

test("output format only from the fixed list and a relative subfolder of up to 3 levels", () => {
  assert.deepEqual(cleanChoice("mkv", " Series / Season 1 "), { output: "mkv", subfolder: "Series/Season 1" });
  assert.deepEqual(cleanChoice("mp3", ""), { output: "mp3" });
  assert.deepEqual(cleanChoice("avi", "../a/./b/c/d"), { subfolder: "a/b/c" });
  assert.deepEqual(cleanChoice("--exec", "C:\\Windows"), { subfolder: "C-/Windows" });
  assert.deepEqual(cleanChoice({ x: 1 }, 7), {});
});

test("the video panel sends quality, output format and subfolder without opening the app", async () => {
  fake.reply = (request: Request) =>
    request.type === "inspectPage" ? { status: "formats", title: "Video", formats: FORMATS } : { status: "ok" };
  const sender = {
    id: "aidm",
    url: "https://site.test/watch",
    tab: { id: 7, title: "Title", url: "https://site.test/watch", incognito: false },
  } as chrome.runtime.MessageSender;
  const result = await handleMessage(
    {
      type: "sendPageVideo",
      format: FORMATS[2]!.format,
      output: "mp3",
      subfolder: "Music/../New",
    },
    sender,
  );
  assert.deepEqual(result, { status: "ok" });
  const sent = fake.requests.filter((request) => request.type === "addMedia");
  assert.deepEqual(sent, [
    {
      type: "addMedia",
      id: sentIds(sent)[0],
      url: "https://site.test/watch",
      kind: "page",
      format: "ba[ext=m4a]/ba",
      chosen: true,
      output: "mp3",
      subfolder: "Music/New",
    },
  ]);

  // Direct download: no output format (the app default applies) and no subfolder.
  await handleMessage({ type: "sendPageVideo", format: FORMATS[0]!.format, output: "avi" }, sender);
  const direct = fake.requests.filter((request) => request.type === "addMedia").at(-1);
  assert.deepEqual(direct, {
    type: "addMedia",
    id: sentIds([direct!])[0],
    url: "https://site.test/watch",
    kind: "page",
    format: FORMATS[0]!.format,
    chosen: true,
  });

  // A quality that was not offered: nothing is sent.
  const before = fake.requests.length;
  const refused = await handleMessage({ type: "sendPageVideo", format: "bv*+ba/b" }, sender);
  assert.equal((refused as { status: string }).status, "error");
  assert.equal(fake.requests.filter((r) => r.type === "addMedia").length, 2);
  assert.ok(fake.requests.length >= before);
});
