import { containerColor, formatSize } from "./format.ts";
import { t } from "./i18n.ts";
/** Required element of the extension page's own HTML. */
export function byId<E extends HTMLElement>(id: string): E {
  return document.getElementById(id) as E;
}

/** Creates an element with text only, never HTML. */
export function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  text = "",
  className = "",
): HTMLElementTagNameMap[K] {
  const created = document.createElement(tag);
  created.textContent = text;
  created.className = className;
  return created;
}

/**
 * Badges of a download option, the same on every screen: "~size" and colored
 * tags (format, quality). Order: size, then tags.
 */
export function chips(size: number | undefined, tags: readonly string[]): HTMLElement[] {
  const nodes: HTMLElement[] = [];
  if (size) {
    const label = element("span", `~${formatSize(size)}`, "size");
    label.title = t("approxSize");
    nodes.push(label);
  }
  for (const value of tags) {
    const tag = element("span", value, "tag");
    tag.style.background = containerColor(value);
    nodes.push(tag);
  }
  return nodes;
}
