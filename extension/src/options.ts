import { kindLabel, KINDS } from "./classify.ts";
import { byId, element } from "./dom.ts";
import { applyI18n, t } from "./i18n.ts";
import { DEFAULTS, loadSettings, parseDomains, parseExtensions, updateSettings } from "./settings.ts";

applyI18n();

const input = (id: string) => byId<HTMLInputElement>(id);
const area = (id: string) => byId<HTMLTextAreaElement>(id);

const kinds = KINDS.map((kind) => {
  const label = element("label");
  const box = element("input");
  box.type = "checkbox";
  label.append(box, kindLabel(kind));
  byId("kinds").append(label);
  return [kind, box] as const;
});

async function show() {
  const settings = await loadSettings();
  input("enabled").checked = settings.enabled;
  input("incognito").checked = settings.incognito;
  input("overlay").checked = settings.overlay;
  input("askBefore").checked = settings.askBeforeDownload;
  input("downloadDirect").checked = !settings.askBeforeDownload;
  input("minSize").valueAsNumber = settings.minSizeKb;
  for (const [kind, box] of kinds) box.checked = settings.kinds[kind];
  area("extensions").value = settings.excludedExtensions.join(" ");
  area("domains").value = settings.excludedDomains.join("\n");
  area("overlayDomains").value = settings.overlayExcluded.join("\n");
}

async function store(change: Parameters<typeof updateSettings>[0], message: string) {
  await updateSettings(change);
  // Show what was actually accepted.
  await show();
  byId("saved").textContent = message;
}

byId("form").addEventListener("submit", (event) => {
  event.preventDefault();
  void store(
    {
      enabled: input("enabled").checked,
      incognito: input("incognito").checked,
      overlay: input("overlay").checked,
      askBeforeDownload: input("askBefore").checked,
      minSizeKb: Math.max(0, input("minSize").valueAsNumber || 0),
      kinds: Object.fromEntries(
        kinds.map(([kind, box]) => [kind, box.checked]),
      ) as typeof DEFAULTS.kinds,
      excludedExtensions: parseExtensions(area("extensions").value),
      excludedDomains: parseDomains(area("domains").value),
      overlayExcluded: parseDomains(area("overlayDomains").value),
    },
    t("optionsSaved"),
  );
});
byId("reset").onclick = () => void store(DEFAULTS, t("optionsRestored"));
void show();
