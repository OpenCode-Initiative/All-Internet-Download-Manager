import { expect, test } from "bun:test";
import { isWebPage } from "../src/link-probe.ts";

test("page vs file", () => {
  expect(isWebPage("text/html; charset=utf-8", null)).toBe(true);
  expect(isWebPage("text/html", 'attachment; filename="a.html"')).toBe(false);
  expect(isWebPage("application/vnd.android.package-archive", null)).toBe(false);
  expect(isWebPage(null, null)).toBe(false);
});
