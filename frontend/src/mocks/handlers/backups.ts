import { HttpResponse, http } from "msw";
import type { Backup, BackupContents, BackupSettings, BackupStatus } from "@/types/backups";

const initialStatus: BackupStatus = {
  settings: {
    enabled: false,
    days: [],
    time: "04:00:00",
    keep_count: 7,
    include_music: false,
    include_recordings: false,
  },
  next_run_at: null,
  running: null,
  last_run: null,
  last_restore: null,
  free_bytes: 50 * 1024 ** 3,
  backups: [],
};

let status = initialStatus;

export function resetBackupsState() {
  status = initialStatus;
}

export function seedBackups(changes: Partial<BackupStatus>) {
  status = { ...status, ...changes };
}

export function fakeBackup(overrides: Partial<Backup> = {}): Backup {
  return {
    file_name: "surcast-2026-03-02_04-00-00.zip",
    created_at: "2026-03-02T03:00:00Z",
    bytes: 5 * 1024 ** 2,
    trigger: "schedule",
    app_version: "0.0.1",
    schema_version: 15,
    includes_music: false,
    includes_recordings: false,
    restorable: true,
    ...overrides,
  };
}

const notFound = () => HttpResponse.json({ code: "BACKUP_NOT_FOUND", error: "not found" }, { status: 404 });

export const backupsHandlers = [
  http.get("/api/admin/backups", () => HttpResponse.json(status)),

  http.put("/api/admin/backups/settings", async ({ request }) => {
    const settings = (await request.json()) as BackupSettings;
    seedBackups({ settings, next_run_at: settings.enabled ? "2026-03-03T03:00:00Z" : null });
    return HttpResponse.json(settings);
  }),

  http.post("/api/admin/backups", async ({ request }) => {
    const contents = (await request.json()) as BackupContents;
    if (status.running) return HttpResponse.json({ code: "BACKUP_RUNNING", error: "running" }, { status: 409 });
    const backup = fakeBackup({
      file_name: "surcast-new.zip",
      trigger: "manual",
      includes_music: contents.include_music,
      includes_recordings: contents.include_recordings,
    });
    seedBackups({ backups: [backup, ...status.backups] });
    return new HttpResponse(null, { status: 202 });
  }),

  http.post("/api/admin/backups/upload", ({ request }) => {
    const backup = fakeBackup({ file_name: new URL(request.url).searchParams.get("file_name") ?? "" });
    seedBackups({ backups: [backup, ...status.backups] });
    return HttpResponse.json(backup, { status: 201 });
  }),

  http.delete("/api/admin/backups/:name", ({ params }) => {
    if (!status.backups.some((backup) => backup.file_name === params.name)) return notFound();
    seedBackups({ backups: status.backups.filter((backup) => backup.file_name !== params.name) });
    return new HttpResponse(null, { status: 204 });
  }),

  http.post("/api/admin/backups/:name/restore", ({ params }) =>
    status.backups.some((backup) => backup.file_name === params.name)
      ? HttpResponse.json({ id: "restore-1" }, { status: 202 })
      : notFound(),
  ),
];
