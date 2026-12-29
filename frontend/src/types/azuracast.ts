/** Import of backups of AzuraCast. The backend describes each field in `azuracast/models.rs`. */

export interface AzuracastArchive {
  file_name: string;
  bytes: number;
  modified_at: string;
  state: "reading" | "ready" | "unusable";
  error: string | null;
  error_code: string | null;
}

export interface AzuracastProgress {
  id: string;
  file_name: string;
  started_at: string;
  /** In `statistics` the stations are there already and stay, whatever happens. */
  phase: "reading" | "files" | "saving" | "statistics";
  /** Bytes while files are unpacked, otherwise rows. */
  done: number;
  /** 0 while it is not known. */
  total: number;
  /** The file that is being unpacked. */
  current: string | null;
  cancelling: boolean;
}

export interface AzuracastCounts {
  songs: number;
  /** Songs that were in the library already. */
  known_songs: number;
  playlists: number;
  jingles: number;
  /** Schedules, events, rotations, clocks and rules. */
  program: number;
  mounts: number;
  streamers: number;
  recordings: number;
  webhooks: number;
  accounts: number;
  roles: number;
  history: number;
  listeners: number;
}

export const AZURACAST_NOTICES = [
  "media_missing",
  "media_remote_storage",
  "media_unusable",
  "manual_cue_points",
  "covers_failed",
  "jingles_unplayable",
  "recordings_missing",
  "recordings_expired",
  "playlist_remote",
  "playlist_requests",
  "playlist_advanced",
  "playlist_disabled",
  "playlist_interrupts",
  "playlist_merged",
  "group_order",
  "group_nested",
  "group_unused",
  "group_member_times",
  "orders_mixed",
  "jingle_weight",
  "schedule_overlap",
  "schedule_expired",
  "schedule_dates_dropped",
  "schedule_loop_once",
  "schedule_timezone",
  "station_renamed",
  "mount_changed",
  "mount_intros",
  "remote_relays",
  "hls_streams",
  "podcasts",
  "sftp_users",
  "requests",
  "custom_config",
  "audio_processing",
  "mastering_live",
  "fallback_file",
  "branding",
  "streamer_password",
  "webhook_unsupported",
  "webhook_message",
  "webhook_basic_auth",
  "webhook_invalid",
  "account_exists",
  "account_password",
  "two_factor_dropped",
  "role_renamed",
  "role_reduced",
  "api_keys",
  "passkeys",
  "custom_fields",
  "history_expired",
  "listeners_expired",
  "statistics_incomplete",
  "lastfm_key",
] as const;

export type AzuracastNoticeCode = (typeof AZURACAST_NOTICES)[number];

/** Something that could not be taken over as it was. */
export interface AzuracastNotice {
  code: AzuracastNoticeCode;
  /** Name of the station it is about; `null` for the server. */
  station: string | null;
  name: string | null;
  count: number | null;
}

/** The outcome of an import. */
export interface AzuracastReport {
  id: string;
  file_name: string;
  state: "completed" | "failed" | "cancelled";
  error: string | null;
  error_code: string | null;
  started_at: string;
  finished_at: string;
  counts: AzuracastCounts;
  stations: { id: string; name: string }[];
  notices: AzuracastNotice[];
}

export interface AzuracastStatus {
  /** Archives may also be put here by hand. */
  directory: string;
  free_bytes: number;
  /** Newest first. */
  archives: AzuracastArchive[];
  running: AzuracastProgress | null;
  last_import: AzuracastReport | null;
}

export interface AzuracastFolder {
  /** Empty for songs that are in no folder. */
  path: string;
  songs: number;
  bytes: number;
}

export interface AzuracastPlaylist {
  id: number;
  name: string;
  /** `remote` and `requests` cannot be imported. */
  kind: "songs" | "jingles" | "group" | "remote" | "requests";
  enabled: boolean;
  /** Whether it has times of its own. */
  scheduled: boolean;
  /** Songs, or the playlists of a group. */
  items: number;
}

export interface AzuracastStation {
  id: number;
  name: string;
  short_name: string;
  timezone: string;
  mounts: number;
  media: {
    songs: number;
    /** Songs whose file is in the archive. Backups can be made without media. */
    files: number;
    bytes: number;
    folders: AzuracastFolder[];
  };
  playlists: AzuracastPlaylist[];
  streamers: number;
  /** Recordings whose file is in the archive. */
  recordings: number;
  recordings_bytes: number;
  webhooks: number;
  history: number;
}

/** What an archive contains, as far as Surcast can take it over. */
export interface AzuracastContents {
  accounts: number;
  roles: number;
  stations: AzuracastStation[];
}

export type AzuracastMediaChoice =
  | { mode: "none" }
  | { mode: "all" }
  /** Songs in the chosen playlists only. */
  | { mode: "playlists" }
  | { mode: "folders"; folders: string[] };

export interface AzuracastStationSelection {
  id: number;
  media: AzuracastMediaChoice;
  /** Files of jingles come with their playlist whatever `media` says. */
  playlists: number[];
  /** AutoDJ, transitions and live shows. */
  settings: boolean;
  streamers: boolean;
  recordings: boolean;
  webhooks: boolean;
  /** Play history and listener statistics. */
  history: boolean;
}

export interface AzuracastSelection {
  accounts: boolean;
  /** Replaces the public address, the retention and the schedule of backups. */
  settings: boolean;
  stations: AzuracastStationSelection[];
}
