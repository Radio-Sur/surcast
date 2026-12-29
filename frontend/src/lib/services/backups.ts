import { httpClient } from "@/lib/api";
import type { HttpClient } from "@/lib/http-client";
import { acceptedFileName, type FileUpload, uploadFile } from "@/lib/upload-file";
import type { Backup, BackupContents, BackupSettings, BackupStatus } from "@/types/backups";

export function createBackupsService(client: HttpClient) {
  return {
    status: () => client.get<BackupStatus>("/admin/backups"),
    saveSettings: (settings: BackupSettings) => client.put<BackupSettings>("/admin/backups/settings", settings),
    create: (contents: BackupContents) => client.post<void>("/admin/backups", contents),
    remove: (fileName: string) => client.delete(`/admin/backups/${encodeURIComponent(fileName)}`),
    /** The id of `last_restore` once the server is back. */
    restore: (fileName: string) =>
      client.post<{ id: string }>(`/admin/backups/${encodeURIComponent(fileName)}/restore`),
    upload: (upload: FileUpload) =>
      uploadFile<Backup>("/admin/backups/upload", uploadName(upload.file.name), "application/zip", upload),
  };
}

export const backupsService = createBackupsService(httpClient);

export function uploadName(name: string) {
  return acceptedFileName(name.replace(/\.zip$/i, ""), ".zip", "backup");
}

/** Address for links, which cannot send headers. */
export function backupUrl(fileName: string, token: string | null) {
  return `/api/admin/backups/${encodeURIComponent(fileName)}?${new URLSearchParams({ token: token ?? "" })}`;
}
