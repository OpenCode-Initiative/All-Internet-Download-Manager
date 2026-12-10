// In-memory state copied to storage.session, since the service worker can be
// stopped at any time. Only `pending` goes to disk, without URLs or incognito
// downloads, to resolve paused downloads if the browser closes.

export interface MediaItem {
  url: string;
  type: "hls" | "dash" | "file";
  kind: "video" | "audio";
  name: string;
  mime: string;
  size?: number;
  /** Video height (720 for 720p), when the manifest provides it. */
  height?: number;
  page?: string;
  withOrigin: boolean;
}

export interface Pending {
  /** ID of the request to the app. */
  id: string;
  download: number;
  /** Recognizes the download if the browser changes its ID on reopening. */
  fingerprint: string;
  incognito: boolean;
  /** Used `Authorization`, which is not stored: the request cannot be redone. */
  authorized: boolean;
  time: number;
}

/** Alt on click: the download of that link stays in the browser. */
export interface Skip {
  /** The tab of the click and the tabs it opened. */
  tabs: number[];
  /** Missing when the click was not on a link. */
  url?: string;
  until: number;
}

const EMPTY = {
  /** Paused downloads waiting for the app. */
  pending: [] as Pending[],
  /** Downloads already evaluated, which must not be captured again. */
  handled: [] as number[],
  /** Recent POST responses: URL and time. */
  posts: [] as [string, number][],
  media: {} as Record<number, MediaItem[]>,
  skips: [] as Skip[],
  /** Tab and URL, and the ID of the request not yet confirmed. */
  requestIds: [] as [string, string][],
  lastError: "",
};
type State = typeof EMPTY;

export const state: State = structuredClone(EMPTY);
let loading: Promise<void> | undefined;

/** Must be awaited before any use of `state`. */
export function ready(): Promise<void> {
  return (loading ??= load());
}

async function load(): Promise<void> {
  const saved = await chrome.storage.session.get(Object.keys(EMPTY));
  // Without a session copy, the browser has just started.
  Object.assign(state, "pending" in saved ? {} : await chrome.storage.local.get("pending"), saved);
}

export async function save(...keys: (keyof State)[]): Promise<void> {
  await chrome.storage.session.set(Object.fromEntries(keys.map((key) => [key, state[key]])));
  if (keys.includes("pending")) {
    await chrome.storage.local.set({ pending: state.pending.filter((item) => !item.incognito) });
  }
}

/** Simulates a service worker restart in tests. */
export function resetForTest(): void {
  Object.assign(state, structuredClone(EMPTY));
  loading = undefined;
}
