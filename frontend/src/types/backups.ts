export interface BackupContents {
  include_music: boolean;
  include_recordings: boolean;
}

export interface BackupSettings extends BackupContents {
  enabled: boolean;
  /** 0 = Monday ... 6 = Sunday; empty = every day. */
  days: number[];
  /** `HH:MM:SS`, local time of the server. */
  time: string;
  /** Of scheduled backups; 0 keeps all. */
  keep_count: number;
}

export interface Backup {
  file_name: string;
  created_at: string;
  bytes: number;
  /** `null` when the file cannot be read as a backup. */
  trigger: "manual" | "schedule" | null;
  app_version: string;
  schema_version: number;
  includes_music: boolean;
  includes_recordings: boolean;
  restorable: boolean;
}

/** The outcome of a backup or a restore. */
export interface BackupRun {
  id: string;
  state: "completed" | "failed";
  file_name: string | null;
  error: string | null;
  error_code: string | null;
  finished_at: string;
}

export interface BackupStatus {
  settings: BackupSettings;
  next_run_at: string | null;
  running: { started_at: string; bytes: number } | null;
  last_run: BackupRun | null;
  last_restore: BackupRun | null;
  free_bytes: number;
  /** Newest first. */
  backups: Backup[];
}
