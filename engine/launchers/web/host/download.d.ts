export class DownloadError extends Error {
  status: number;
  constructor(message: string, status?: number);
}
export function download<T>(url: string | URL, read: (r: Response) => Promise<T>, options?: {
  signal?: AbortSignal;
  credentials?: RequestCredentials;
  onRetry?: (retry: number, cause: Error) => void;
}): Promise<T>;
