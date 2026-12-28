/** How long data is kept, in days. 0 keeps it forever. */
export interface SystemSettings {
  play_history_days: number;
  listener_stats_days: number;
  recordings_days: number;
  audit_log_days: number;
  log_days: number;
}

export interface StorageUsage {
  play_history: { rows: number; bytes: number };
  listener_stats: { rows: number; bytes: number };
  recordings: { files: number; bytes: number };
  audit_log: { rows: number; bytes: number };
  logs: { files: number; bytes: number };
}

export type HistoryKind = "song" | "tts" | "jingle" | "ad" | "live";

export interface HistoryEntry {
  id: number;
  kind: HistoryKind;
  song_id: string | null;
  broadcast_id: string | null;
  title: string;
  artist: string;
  artists: string[];
  album: string;
  playlist_name: string;
  started_at: string;
  ended_at: string | null;
  listeners_start: number;
  listeners_end: number | null;
}

export interface PaginatedHistory {
  entries: HistoryEntry[];
  total: number;
  page: number;
  per_page: number;
}

/** RFC 3339 instants: `from` is included, `to` is not. */
export interface HistoryPeriod {
  from?: string;
  to?: string;
}

export interface HistoryQuery extends HistoryPeriod {
  page: number;
  per_page: number;
  kind?: HistoryKind;
  q?: string;
}

export interface TopReport {
  songs: {
    song_id: string | null;
    title: string;
    artist: string;
    artists: string[];
    plays: number;
    avg_listeners: number;
    /** Average change of the listener count while the song played. */
    avg_change: number;
  }[];
  /** A song counts for each of its artists. */
  artists: { artist: string; plays: number }[];
}

export interface ListenersReport {
  unique: number;
  sessions: number;
  avg_seconds: number;
  peak: number;
  players: { name: string; sessions: number }[];
  mounts: { mount_id: string | null; path: string; sessions: number }[];
}
