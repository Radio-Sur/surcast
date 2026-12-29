import { api } from "@/lib/api";

export interface FileUpload {
  file: File;
  /** From 0 to 1. */
  onProgress: (fraction: number) => void;
  signal: AbortSignal;
}

/** Sends a file as the body of a request. `fileName` is its name on the server. */
export function uploadFile<T>(
  url: string,
  fileName: string,
  contentType: string,
  { file, onProgress, signal }: FileUpload,
) {
  return api
    .post<T>(url, file, {
      params: { file_name: fileName },
      headers: { "Content-Type": contentType },
      signal,
      onUploadProgress: ({ progress }) => onProgress(progress ?? 0),
    })
    .then((response) => response.data);
}

/**
 * A name the server accepts: ASCII letters, digits, `.`, `-` and `_`, at most 100 characters. Browsers rename
 * downloads to `name (1).zip`, which it refuses. `base` is the name without its ending.
 */
export function acceptedFileName(base: string, ending: string, fallback: string) {
  const trimmed = base
    .replace(/[^A-Za-z0-9._-]+/g, "-")
    .replace(/^[^A-Za-z0-9]+/, "")
    .replace(/-+$/, "");
  return `${trimmed.slice(0, 100 - ending.length) || fallback}${ending}`;
}
