import { ready, save, state } from "./state.ts";

/** Stores the error for the popup and marks the icon. Empty text clears it. */
export async function setError(message: string): Promise<void> {
  await ready();
  state.lastError = message;
  await save("lastError");
  await chrome.action.setBadgeBackgroundColor({ color: "#b3261e" });
  await chrome.action.setBadgeText({ text: message ? "!" : "" });
}

export async function showMediaCount(tabId: number): Promise<void> {
  const count = state.media[tabId]?.length ?? 0;
  try {
    if (count) await chrome.action.setBadgeBackgroundColor({ tabId, color: "#0f766e" });
    // null goes back to the global value, which may be the error badge.
    const text = (count ? `${count}` : null) as string;
    await chrome.action.setBadgeText({ tabId, text });
  } catch {
    // The tab was already closed.
  }
}
