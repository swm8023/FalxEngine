// Only used for replayable reads. Keep the body reader inside the attempt:
// fetch() can resolve with HTTP 200 before the relay drops the connection.
export class DownloadError extends Error {
  constructor(message, status = 0) { super(message); this.status = status; }
}

function delay(ms, signal) {
  return new Promise((resolve, reject) => {
    const cancel = () => { clearTimeout(timer); reject(signal.reason); };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", cancel);
      resolve();
    }, ms);
    signal?.addEventListener("abort", cancel, { once: true });
  });
}

export async function download(url, read, { signal, credentials = "same-origin", onRetry } = {}) {
  for (let attempt = 0; ; attempt++) {
    signal?.throwIfAborted();
    try {
      const response = await fetch(url, { signal, credentials, cache: "no-store" });
      if (!response.ok) {
        const detail = await response.text().catch(() => "");
        if (response.status === 422 && response.headers.get("content-type")?.includes("application/json")) {
          throw new DownloadError(detail, response.status);
        }
        throw new DownloadError(`HTTP ${response.status} ${detail.slice(0, 1024)}`.trim(), response.status);
      }
      return await read(response);
    } catch (error) {
      signal?.throwIfAborted();
      const transient = error instanceof TypeError ||
        (error instanceof DownloadError && [0, 408, 429, 500, 502, 503, 504].includes(error.status));
      if (!transient || attempt >= 3) throw error;
      onRetry?.(attempt + 1, error);
      await delay(500 * 2 ** attempt, signal);
    }
  }
}
