// IDs of user requests. A retry of the same URL in the same tab reuses the ID,
// so the app does not duplicate the download if it already accepted the first one.
import { buildRequest, type Source } from "./context.ts";
import { sendOne, type ItemResult } from "./native.ts";
import { ready, save, state } from "./state.ts";

const MAX_IDS = 500;

const key = (tabId: number, url: string) => `${tabId} ${url}`;

/** Already saved when the function returns. */
export async function requestIds(tabId: number, urls: string[]): Promise<string[]> {
  await ready();
  const ids = new Map(state.requestIds);
  const result = urls.map((url) => {
    const id = ids.get(key(tabId, url)) ?? crypto.randomUUID();
    ids.set(key(tabId, url), id);
    return id;
  });
  state.requestIds = [...ids].slice(-MAX_IDS);
  await save("requestIds");
  return result;
}

/** After confirmation, downloading again is a new request. */
export async function forgetIds(tabId: number, urls: string[]): Promise<void> {
  const done = new Set(urls.map((url) => key(tabId, url)));
  state.requestIds = state.requestIds.filter(([other]) => !done.has(other));
  await save("requestIds");
}

export async function sendSource(tabId: number, source: Source): Promise<ItemResult> {
  const [id] = await requestIds(tabId, [source.url]);
  const result = await sendOne(await buildRequest(id!, source));
  if (result.status === "ok") await forgetIds(tabId, [source.url]);
  return result;
}
