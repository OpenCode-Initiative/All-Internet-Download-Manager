// "Download link": finds out whether the link is a page (HTML) rather than a file.
// Sites such as app stores serve a page that starts the download from a script;
// downloading the link directly would save only that page.

/** A web page, not a file: HTML without an attachment disposition. */
export function isWebPage(type: string | null, disposition: string | null): boolean {
  if (disposition && /attachment/i.test(disposition)) return false;
  const mime = (type ?? "").split(";")[0]!.trim().toLowerCase();
  return mime === "text/html" || mime === "application/xhtml+xml";
}

/** Checks the link headers. When in doubt (error, timeout), treats it as a file. */
export async function linksToPage(url: string): Promise<boolean> {
  const look = async (method: "HEAD" | "GET") => {
    const control = new AbortController();
    const timer = setTimeout(() => control.abort(), 6000);
    try {
      const response = await fetch(url, { method, credentials: "include", signal: control.signal });
      return response;
    } finally {
      clearTimeout(timer);
      // GET: only the headers matter, the body is discarded.
      if (method === "GET") control.abort();
    }
  };
  try {
    let response = await look("HEAD");
    if (response.status === 405 || response.status === 501) response = await look("GET");
    if (!response.ok) return false;
    return isWebPage(response.headers.get("content-type"), response.headers.get("content-disposition"));
  } catch {
    return false;
  }
}
