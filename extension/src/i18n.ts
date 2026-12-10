// Localized strings from _locales. Outside the browser (tests), or when a key is
// missing, it falls back to the English messages and then to the key itself.
import english from "../static/_locales/en/messages.json" with { type: "json" };

interface Entry {
  message: string;
  placeholders?: Record<string, { content: string }>;
}

const FALLBACK: Record<string, Entry> = english;

/** Message for `key`, with `$1`, `$2`... replaced by `substitutions`. */
export function t(key: string, substitutions?: string | number | readonly (string | number)[]): string {
  const values = [substitutions ?? []].flat().map(String);
  const getMessage = globalThis.chrome?.i18n?.getMessage;
  if (getMessage) {
    try {
      const text = getMessage(key, values);
      if (text) return text;
    } catch {
      // Falls back below.
    }
  }
  const entry = FALLBACK[key];
  return entry ? format(entry, values) : key;
}

function format(entry: Entry, values: readonly string[]): string {
  const named = entry.message.replace(/\$([A-Za-z0-9_@]+)\$/g, (match, name: string) => {
    const placeholder = Object.entries(entry.placeholders ?? {}).find(
      ([key]) => key.toLowerCase() === name.toLowerCase(),
    );
    return placeholder ? placeholder[1].content : match;
  });
  return named.replace(/\$(\d)|\$\$/g, (_match, index?: string) =>
    index === undefined ? "$" : (values[Number(index) - 1] ?? ""),
  );
}

/**
 * Fills the elements of a page: `data-i18n` sets the text, and `data-i18n-title`,
 * `data-i18n-placeholder` and `data-i18n-aria-label` set those attributes.
 */
export function applyI18n(root: ParentNode = document): void {
  for (const element of root.querySelectorAll<HTMLElement>("[data-i18n]")) {
    element.textContent = t(element.dataset.i18n!);
  }
  for (const attribute of ["title", "placeholder", "aria-label"]) {
    const data = `data-i18n-${attribute}`;
    for (const element of root.querySelectorAll(`[${data}]`)) {
      element.setAttribute(attribute, t(element.getAttribute(data)!));
    }
  }
  if (root === document) {
    const language = uiLanguage();
    if (language) document.documentElement.lang = language;
  }
}

/** Browser UI language (for number formatting), or undefined outside the browser. */
export function uiLanguage(): string | undefined {
  try {
    return globalThis.chrome?.i18n?.getUILanguage?.() || undefined;
  } catch {
    return undefined;
  }
}
