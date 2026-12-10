// "Before downloading" panel for a page video, the same on the button over the
// video and in the popup: Video/Audio, quality, output format and subfolder. The
// same fields as the app's "Add" dialog, without opening its window.
import { AUDIO_OUTPUTS, OUTPUT_HINTS, splitFormats, VIDEO_OUTPUTS } from "./choices.ts";
import { chips, element } from "./dom.ts";
import { t } from "./i18n.ts";
import type { PageFormat } from "./native.ts";

export interface PanelChoice {
  format: string;
  output: string;
  subfolder: string;
}

type Side = "video" | "audio";

/**
 * `onSend` returns whether the request was accepted: on failure, "Download" is enabled again.
 * Only real user clicks count (the panel may live inside a web page).
 */
export function choicePanel(
  title: string,
  formats: readonly PageFormat[],
  onSend: (choice: PanelChoice) => Promise<boolean>,
  onCancel: () => void,
): HTMLElement {
  const root = element("div", "", "picker");
  const sides = splitFormats(formats);
  let side: Side = sides.video.length > 0 ? "video" : "audio";
  let format = "";
  let output = "auto";

  const heading = element("h3", title);
  heading.title = title;
  const switcher = group("seg", t("panelDownloadAs"));
  const sideButtons = {
    video: optionButton(t("kindVideo"), sides.video.length === 0),
    audio: optionButton(t("kindAudio"), sides.audio.length === 0),
  };
  switcher.append(sideButtons.video, sideButtons.audio);
  const qualities = group("qualities", t("panelQuality"));
  const outputs = group("outputs", t("panelOutput"));
  const hint = element("p", "", "hint");
  const folderLabel = element("label", t("panelSubfolder"), "folder");
  const folder = element("input");
  folder.type = "text";
  folder.maxLength = 200;
  folder.spellcheck = false;
  folder.placeholder = t("panelSubfolderExample");
  folder.title = t("panelSubfolderTitle");
  folderLabel.append(folder);
  const actions = element("div", "", "actions");
  const send = element("button", t("download"), "primary");
  send.type = "button";
  const cancel = element("button", t("cancel"));
  cancel.type = "button";
  actions.append(send, cancel);
  root.append(
    heading,
    switcher,
    element("div", t("panelQuality"), "section"),
    qualities,
    element("div", t("panelOutput"), "section"),
    outputs,
    hint,
    folderLabel,
    actions,
  );

  const mark = (buttons: Iterable<HTMLElement>, chosen: HTMLElement) => {
    for (const button of buttons) {
      button.classList.toggle("on", button === chosen);
      button.setAttribute("aria-checked", String(button === chosen));
    }
  };
  const pickOutput = (value: string, button: HTMLElement) => {
    output = value;
    mark(outputs.children as Iterable<HTMLElement>, button);
    hint.textContent = OUTPUT_HINTS[`${side}:${value}`] ?? "";
  };
  const pickSide = (next: Side) => {
    side = next;
    mark(Object.values(sideButtons), sideButtons[next]);
    const shown = sides[next];
    qualities.replaceChildren(
      ...shown.map((choice) => {
        const button = optionButton("", false, "choice");
        button.append(
          element("span", choice.label, "label"),
          ...chips(choice.size, choice.container ? [choice.container] : []),
        );
        onClick(button, () => {
          format = choice.format;
          mark(qualities.children as Iterable<HTMLElement>, button);
        });
        return button;
      }),
    );
    const first = qualities.firstElementChild as HTMLElement | null;
    format = shown[0]?.format ?? "";
    if (first) mark(qualities.children as Iterable<HTMLElement>, first);
    outputs.replaceChildren(
      ...(next === "audio" ? AUDIO_OUTPUTS : VIDEO_OUTPUTS).map(([value, label]) => {
        const button = optionButton(label);
        onClick(button, () => pickOutput(value, button));
        return button;
      }),
    );
    pickOutput("auto", outputs.firstElementChild as HTMLElement);
  };
  onClick(sideButtons.video, () => pickSide("video"));
  onClick(sideButtons.audio, () => pickSide("audio"));
  pickSide(side);

  const submit = async () => {
    if (!format || send.disabled) return;
    send.disabled = true;
    const sent = await onSend({ format, output, subfolder: folder.value });
    send.disabled = sent;
  };
  onClick(send, () => void submit());
  onClick(cancel, onCancel);
  folder.addEventListener("keydown", (event) => {
    if (event.isTrusted && event.key === "Enter") void submit();
  });
  // Keys typed in the subfolder do not trigger page shortcuts (YouTube: "f", "k"...).
  for (const type of ["keydown", "keyup", "keypress"]) {
    root.addEventListener(type, (event) => event.stopPropagation());
  }
  return root;
}

function group(className: string, label: string): HTMLDivElement {
  const box = element("div", "", className);
  box.setAttribute("role", "radiogroup");
  box.setAttribute("aria-label", label);
  return box;
}

function optionButton(text: string, disabled = false, className = ""): HTMLButtonElement {
  const button = element("button", text, className);
  button.type = "button";
  button.disabled = disabled;
  button.setAttribute("role", "radio");
  return button;
}

function onClick(button: HTMLButtonElement, action: () => void) {
  button.addEventListener("click", (event) => {
    if (event.isTrusted) action();
  });
}
