import { api, httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import type { Backup, BackupContents, BackupSettings, BackupStatus } from "@/types/backups";

export interface BackupUpload {
  file: File;
  /** From 0 to 1. */
  onProgress: (fraction: number) => void;
  signal: AbortSignal;
}

export function createBackupsService(client: HttpClient) {
  return {
    status: () => client.get<BackupStatus>("/admin/backups"),
    saveSettings: (settings: BackupSettings) => client.put<BackupSettings>("/admin/backups/settings", settings),
    create: (contents: BackupContents) => client.post<void>("/admin/backups", contents),
    remove: (fileName: string) => client.delete(`/admin/backups/${encodeURIComponent(fileName)}`),
    /** The id of `last_restore` once the server is back. */
    restore: (fileName: string) =>
      client.post<{ id: string }>(`/admin/backups/${encodeURIComponent(fileName)}/restore`),
    upload: ({ file, onProgress, signal }: BackupUpload) =>
      api
        .post<Backup>("/admin/backups/upload", file, {
          params: { file_name: uploadName(file.name) },
          headers: { "Content-Type": "application/zip" },
          signal,
          onUploadProgress: ({ progress }) => onProgress(progress ?? 0),
        })
        .then((response) => response.data),
  };
}

export const backupsService = createBackupsService(httpClient);

/** Browsers rename downloads to `name (1).zip`, which the server refuses. */
export function uploadName(name: string) {
  const base = name.replace(/\.zip$/i, "").replace(/[^A-Za-z0-9._-]+/g, "-");
  const trimmed = base.replace(/^[^A-Za-z0-9]+/, "").replace(/-+$/, "");
  return `${trimmed.slice(0, 96) || "backup"}.zip`;
}

/** Address for links, which cannot send headers. */
export function backupUrl(fileName: string, token: string | null) {
  return `/api/admin/backups/${encodeURIComponent(fileName)}?${new URLSearchParams({ token: token ?? "" })}`;
}
