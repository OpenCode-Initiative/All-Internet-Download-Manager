// Timing logs to investigate delays. They exist only in the debug build
// (AIDM_DEBUG=1 when building the extension) and never include full URLs.
declare const __AIDM_DEBUG__: boolean | undefined;

const ENABLED = typeof __AIDM_DEBUG__ !== "undefined" && __AIDM_DEBUG__;

export function debugLog(event: string, data?: Record<string, unknown>) {
  if (!ENABLED) return;
  // Wall clock time, to match page logs with service worker logs.
  const time = new Date().toISOString().slice(11, 23);
  console.info(`[AID ${time}] ${event}`, data ?? "");
}
