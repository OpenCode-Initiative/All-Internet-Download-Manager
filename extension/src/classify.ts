// Classification by kind. Pure logic.
import { t } from "./i18n.ts";

export const KINDS = [
  "video",
  "audio",
  "image",
  "document",
  "archive",
  "program",
  "other",
] as const;
export type Kind = (typeof KINDS)[number];

const KIND_KEYS: Record<Kind, string> = {
  video: "kindVideo",
  audio: "kindAudio",
  image: "kindImage",
  document: "kindDocument",
  archive: "kindArchive",
  program: "kindProgram",
  other: "kindOther",
};

/** Localized name of a kind. */
export function kindLabel(kind: Kind): string {
  return t(KIND_KEYS[kind]);
}

const EXTENSIONS: Record<Exclude<Kind, "other">, string> = {
  video: "mp4 m4v mkv webm avi mov wmv flv mpg mpeg ogv 3gp m2ts m3u8 mpd",
  audio: "mp3 m4a aac flac wav ogg oga opus wma aiff mid midi",
  image: "jpg jpeg png gif webp avif bmp svg ico tif tiff heic jxl psd",
  document:
    "pdf doc docx xls xlsx ppt pptx odt ods odp rtf txt csv epub mobi azw3 djvu md tex ps",
  archive: "zip rar 7z tar gz tgz bz2 tbz2 xz txz zst lz lzma cab iso img dmg",
  program: "exe msi msix msixbundle appx apk deb rpm appimage pkg jar flatpak snap run bat",
};

const BY_EXTENSION = new Map<string, Kind>(
  Object.entries(EXTENSIONS).flatMap(([kind, list]) =>
    list.split(" ").map((extension) => [extension, kind as Kind] as const),
  ),
);

const BY_MIME: [RegExp, Kind][] = [
  [/mpegurl|dash\+xml/, "video"],
  [/^video\//, "video"],
  [/^(audio\/|application\/ogg)/, "audio"],
  [/^image\//, "image"],
  [/android\.package-archive|msdownload|x-msi|x-msdos|debian\.binary|x-rpm|java-archive/, "program"],
  [/zip|rar|7z-compressed|x-tar|x-xz|bzip|zstd|iso9660|apple-diskimage|ms-cab/, "archive"],
  [/pdf|msword|ms-excel|ms-powerpoint|officedocument|opendocument|rtf|epub|postscript/, "document"],
  [/^text\/(plain|csv|markdown)/, "document"],
];

export interface FileHints {
  url?: string;
  mime?: string | undefined;
  disposition?: string | undefined;
  fileName?: string | undefined;
}

export function classify(hints: FileHints): Kind {
  const mime = mimeType(hints.mime);
  const byMime = BY_MIME.find(([pattern]) => pattern.test(mime))?.[1];
  if (byMime === "video" || byMime === "audio" || byMime === "image") return byMime;
  // A .docx or .apk often arrives as application/zip, so the name comes first.
  for (const name of [dispositionName(hints.disposition), hints.fileName, urlFileName(hints.url)]) {
    const kind = BY_EXTENSION.get(extension(name));
    if (kind) return kind;
  }
  return byMime ?? "other";
}

/** Manifest type, or undefined if it is not one. */
export function manifestKind(hints: FileHints): "hls" | "dash" | undefined {
  const mime = mimeType(hints.mime);
  if (/mpegurl/.test(mime)) return "hls";
  if (mime === "application/dash+xml") return "dash";
  // An HTML error page is not a manifest.
  if (isPage(mime)) return undefined;
  const name = extension(urlFileName(hints.url));
  return name === "m3u8" ? "hls" : name === "mpd" ? "dash" : undefined;
}

/** A piece of a stream, useless on its own. */
export function isSegment(url: string, mime?: string): boolean {
  if (/mp2t|iso\.segment/.test(mimeType(mime))) return true;
  if (/^(ts|m4s|m4f|cmfv|cmfa|cmft)$/.test(extension(urlFileName(url)))) return true;
  const query = new URL(url).searchParams;
  return query.has("range") || query.has("bytestart");
}

export function isPage(mime: string | undefined): boolean {
  return /^(text\/html|application\/xhtml\+xml|multipart\/related)$/.test(mimeType(mime));
}

export function mimeType(value: string | undefined): string {
  return (value ?? "").split(";")[0]!.trim().toLowerCase();
}

/** Extension of an audio or video file (not a playlist or manifest). */
export function isMediaExtension(ext: string): boolean {
  const kind = BY_EXTENSION.get(ext);
  return (kind === "video" || kind === "audio") && ext !== "m3u8" && ext !== "mpd";
}

export function extension(name: string | undefined): string {
  return /\.([a-z0-9]{1,10})$/i.exec(name ?? "")?.[1]?.toLowerCase() ?? "";
}

export function urlFileName(url: string | undefined): string {
  if (!url || !URL.canParse(url)) return "";
  const last = new URL(url).pathname.split("/").pop()!;
  try {
    return baseName(decodeURIComponent(last));
  } catch {
    return last;
  }
}

/** Last component of a path, without control characters. */
export function baseName(path: string): string {
  const name = cleanText(path.split(/[/\\]/).pop()!);
  return name === "." || name === ".." ? "" : name;
}

/**
 * Name from the tab title, with the extension from the URL: players that serve
 * "stream.mkv" or "video.mp4" get the name of what is on screen. Also works for
 * "video.mp4/" (trailing slash) and, with no extension in the URL, for a known
 * video or audio type. Without a title or an extension, the server's name stays.
 */
export function titleFileName(title: string | undefined, url: string, mime?: string): string | undefined {
  const path = URL.canParse(url) ? new URL(url).pathname.replace(/\/+$/, "") : "";
  const extension =
    /\.([a-z0-9]{2,5})$/i.exec(path)?.[1] ?? MIME_EXTENSIONS[mime?.split(";")[0]?.trim().toLowerCase() ?? ""];
  const name = cleanText(title ?? "")
    .replace(/\s*:\s+/g, " - ")
    .replace(/:/g, "-")
    .replace(/[<>"/\\|?*]+/g, " ")
    .replace(/\s+/g, " ")
    .replace(/[. ]+$/, "")
    .slice(0, 180);
  return extension && name ? `${name}.${extension.toLowerCase()}` : undefined;
}

const MIME_EXTENSIONS: Record<string, string> = {
  "video/mp4": "mp4",
  "video/webm": "webm",
  "video/x-matroska": "mkv",
  "video/quicktime": "mov",
  "audio/mpeg": "mp3",
  "audio/mp4": "m4a",
  "audio/ogg": "ogg",
  "audio/webm": "weba",
};

export function cleanText(text: string): string {
  const clean = text.toWellFormed().replace(/\p{Cc}+/gu, " ");
  return [...clean.trim()].slice(0, 250).join("");
}

export function dispositionName(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const encoded = /;\s*filename\*\s*=\s*utf-8'[^']*'([^;\s]+)/i.exec(value)?.[1];
  if (encoded) {
    try {
      return baseName(decodeURIComponent(encoded));
    } catch {
      // Fall through to the plain form.
    }
  }
  const plain = /;\s*filename\s*=\s*(?:"((?:\\.|[^"\\])*)"|([^;\s]+))/i.exec(value);
  const name = plain?.[1]?.replace(/\\(.)/g, "$1") ?? plain?.[2];
  return name === undefined ? undefined : baseName(name);
}

/**
 * Subfolder typed or taken from the title: up to 3 levels separated by "/", no
 * "..", no characters forbidden on Windows. Empty when nothing is left.
 */
export function cleanSubfolder(value: string): string {
  return value
    .split(/[/\\]+/)
    .map((part) =>
      cleanText(part)
        .replace(/:/g, "-")
        .replace(/[<>"|?*]+/g, " ")
        .replace(/\s+/g, " ")
        .replace(/[. ]+$/, "")
        .trim()
        .slice(0, 60),
    )
    .filter((part) => part && part !== "." && part !== "..")
    .slice(0, 3)
    .join("/");
}
