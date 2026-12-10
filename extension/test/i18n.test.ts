import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "bun:test";
import { t } from "../src/i18n.ts";

interface Entry {
  message: string;
  description?: string;
  placeholders?: Record<string, { content: string }>;
}

const ROOT = join(import.meta.dir, "..");
const LOCALES = ["en", "pt_BR"] as const;

const messages = Object.fromEntries(
  LOCALES.map((locale) => [
    locale,
    JSON.parse(readFileSync(join(ROOT, "static", "_locales", locale, "messages.json"), "utf8")) as Record<
      string,
      Entry
    >,
  ]),
) as Record<(typeof LOCALES)[number], Record<string, Entry>>;

function sources(folder: string, extension: string): string {
  return readdirSync(join(ROOT, folder))
    .filter((name) => name.endsWith(extension))
    .map((name) => readFileSync(join(ROOT, folder, name), "utf8"))
    .join("\n");
}

const code = sources("src", ".ts");
const pages = sources("static", ".html");
const manifest = readFileSync(join(ROOT, "manifest.mjs"), "utf8");

const all = (text: string, pattern: RegExp) => [...text.matchAll(pattern)].map((match) => match[1]!);

/** Keys the extension asks for by name. */
const requested = new Set([
  ...all(code, /\bt\(\s*"([A-Za-z0-9_]+)"/g),
  ...all(pages, /data-i18n(?:-[a-z-]+)?="([^"]+)"/g),
  ...all(manifest, /__MSG_([A-Za-z0-9_]+)__/g),
]);

test("both locales have the same keys", () => {
  assert.deepEqual(Object.keys(messages.pt_BR).sort(), Object.keys(messages.en).sort());
});

test("every message is filled and keeps the same placeholders", () => {
  for (const [key, entry] of Object.entries(messages.en)) {
    const other = messages.pt_BR[key]!;
    assert.ok(entry.message.trim() && other.message.trim(), key);
    assert.deepEqual(other.placeholders ?? {}, entry.placeholders ?? {}, key);
    const names = (text: string) => all(text, /\$([A-Za-z0-9_]+)\$/g).map((name) => name.toLowerCase()).sort();
    assert.deepEqual(names(other.message), names(entry.message), key);
    for (const name of names(entry.message)) {
      assert.ok(Object.keys(entry.placeholders ?? {}).includes(name), `${key}: ${name}`);
    }
  }
});

test("every key used by the code, pages and manifest exists", () => {
  assert.ok(requested.size > 50);
  for (const key of requested) assert.ok(key in messages.en, key);
});

test("every key is used somewhere", () => {
  const everything = `${code}\n${pages}\n${manifest}`;
  for (const key of Object.keys(messages.en)) {
    assert.ok(everything.includes(`"${key}"`) || everything.includes(`__MSG_${key}__`), key);
  }
});

test("without the browser API, t() falls back to English with substitutions", () => {
  assert.equal(t("sendingProgress", [2, 5]), "Sending 2 of 5...");
  assert.equal(t("downloadCount", 3), "Download 3");
  assert.equal(t("noSuchKey"), "noSuchKey");
});
