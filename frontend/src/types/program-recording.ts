import type { AudioFormat } from "./mounts";

export interface ProgramRecordingSettings {
  enabled: boolean;
  format: AudioFormat;
  bitrate_kbps: number;
  segment_minutes: number;
  /** 0 = no limit, as for `max_gb`. */
  keep_days: number;
  max_gb: number;
}

export interface ProgramRecordingStatus extends ProgramRecordingSettings {
  /** `stopped`: turned on, but the station is not started. */
  state: "off" | "stopped" | "starting" | "recording" | "failed";
  /** `code: detail`. */
  error: string | null;
  used_bytes: number;
}

export interface ProgramRecording {
  id: string;
  format: AudioFormat;
  started_at: string;
  /** `null` while the file is being written. */
  ended_at: string | null;
  bytes: number;
  missing_ms: number;
  error: string | null;
  /** The error is that the server stopped. What was saved until then is in the file. */
  interrupted: boolean;
}

export interface PaginatedProgramRecordings {
  recordings: ProgramRecording[];
  total: number;
  page: number;
  per_page: number;
}
