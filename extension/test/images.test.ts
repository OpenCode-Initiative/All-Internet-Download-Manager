import { describe, expect, test } from "bun:test";
import { cleanSubfolder } from "../src/classify.ts";
import { filterImages, pageItems, sequenceNames, type ImageFilter } from "../src/page-items.ts";

const base: ImageFilter = {
  minWidth: 0, maxWidth: 0, minHeight: 0, maxHeight: 0, text: "", type: "", onlyLinks: false, hideErrors: false,
};
const page = "https://site.test/cap-1";
const items = pageItems([
  {
    page,
    base: page,
    items: [
      { tag: "image", url: "https://cdn.test/01.jpg", width: 800, height: 3000 },
      { tag: "image", url: "https://cdn.test/logo.png", width: 40, height: 40 },
      { tag: "image", url: "https://cdn.test/02.webp" },
      { tag: "image", srcset: "https://cdn.test/a-1x.jpg 1x, https://cdn.test/a-2x.jpg 2x" },
      { tag: "link", url: "https://cdn.test/full.jpeg" },
      { tag: "image", url: "https://cdn.test/01.jpg" },
      { tag: "link", url: "https://site.test/cap-2" },
      { tag: "image", url: "data:image/gif;base64,R0lGOD" },
    ],
  },
]).filter((item) => item.kind === "image");

describe("image gallery", () => {
  test("collects in order, without duplicates, with the largest srcset", () => {
    expect(items.map((i) => i.name)).toEqual(["01.jpg", "logo.png", "02.webp", "a-2x.jpg", "full.jpeg"]);
    expect(items[0]).toMatchObject({ width: 800, height: 3000 });
    expect(items[4]!.linked).toBe(true);
    expect(items[0]!.linked).toBeUndefined();
  });

  test("size, type, link and error filters", () => {
    const names = (f: Partial<ImageFilter>, failed?: Set<string>) =>
      filterImages(items, { ...base, ...f }, failed).map((i) => i.name);
    // Unknown size stays visible.
    expect(names({ minWidth: 100 })).toEqual(["01.jpg", "02.webp", "a-2x.jpg", "full.jpeg"]);
    expect(names({ maxHeight: 100 })).toEqual(["logo.png", "02.webp", "a-2x.jpg", "full.jpeg"]);
    expect(names({ type: "jpg" })).toEqual(["01.jpg", "a-2x.jpg", "full.jpeg"]);
    expect(names({ onlyLinks: true })).toEqual(["full.jpeg"]);
    expect(names({ hideErrors: true }, new Set(["https://cdn.test/02.webp"]))).not.toContain("02.webp");
    expect(names({ text: "LOGO" })).toEqual(["logo.png"]);
  });

  test("sequential names", () => {
    expect(sequenceNames(items.slice(0, 3))).toEqual(["001.jpg", "002.png", "003.webp"]);
    expect(sequenceNames([{ name: "x.jpg" }], "Cap/1 ")).toEqual(["Cap 1 001.jpg"]);
    expect(sequenceNames([{ name: "sem-extensao" }])).toEqual(["sem-extensao"]);
  });

  test("safe subfolder", () => {
    expect(cleanSubfolder("Manhwa: Chapter 5 | Site")).toBe("Manhwa- Chapter 5 Site");
    expect(cleanSubfolder("../../etc")).toBe("etc");
    expect(cleanSubfolder("/a\\b/c/d")).toBe("a/b/c");
    expect(cleanSubfolder("  ...  ")).toBe("");
  });
});
