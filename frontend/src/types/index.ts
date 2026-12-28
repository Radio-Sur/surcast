import type { CurrentUser } from "./accounts";
import type { AutoDjMode, StartMode } from "./auto-dj";
import type { DateLimits, Validity } from "./calendar";
import type { EmergencyStatus } from "./emergency";
import type { QueueJingle } from "./jingles";
import type { LiveStatus } from "./live";
import type { AudioFormat } from "./mounts";
import type { QueueTts } from "./tts";

export interface Station {
  id: string;
  name: string;
  description: string;
  slug: string;
  /** Path of the default mount, e.g. `/radio.mp3`. */
  default_mount: string | null;
  current_song_index: number;
  prebuffer_bytes: number;
  played_limit: number;
  default_fade_ms: number;
  transition_mode: "crossfade" | "autocue" | "off";
  autocue_fade_max_ms: number;
  /** Whether it broadcasts, or should: also while it is paused or has nothing to play. */
  is_started: boolean;
  /** Whether songs, speech and jingles are brought to `loudness_target`. */
  loudness_enabled: boolean;
  /** LUFS, -30 to -8. */
  loudness_target: number;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface AuthResponse {
  access_token: string;
  refresh_token: string;
  user: CurrentUser;
}

/** `text`: split from the credit automatically, `tags`: from the tags of the file. */
export type ArtistsSource = "text" | "tags" | "manual";

export interface Song extends Validity {
  id: string;
  title: string;
  /** The credit as written. */
  artist: string;
  /** Everybody in the credit, the main artist first. */
  artists: string[];
  artists_source: ArtistsSource;
  album: string;
  duration: number;
  file_size: number;
  mime_type: string;
  has_cover: boolean;
  uploaded_by: string | null;
  /** `api` for panel/API uploads, `directory` for files dropped straight into the music folder. */
  origin: string;
  /** Relative path inside the music folder (original filename kept). */
  file_path: string;
  /** Set when the file is gone from disk; the row and its history stay. */
  missing_since: string | null;
  created_at: string;
  updated_at: string;
  station_ids: string[];
}

/** `artists` makes the list a manual one; an empty one is split automatically again. */
export type UpdateSong = Partial<Pick<Song, "title" | "artist" | "artists" | "album" | "duration" | keyof Validity>>;

export type UploadJobStatusValue = "processing" | "done" | "error";

export interface DuplicateSong {
  song_id: string;
  title: string;
  artist: string;
  file_path: string;
}

/** A file that was not imported, with the song that has its audio. */
export interface RefusedUpload extends DuplicateSong {
  /** Which file of the request it is or was in, from 0. */
  file_index: number;
  /** Its path in the ZIP archive, `null` for other files. */
  zip_entry: string | null;
}

export interface UploadJobStatus {
  error_code?: string | null;
  id: string;
  status: UploadJobStatusValue;
  total: number;
  processed: number;
  failed: number;
  skipped: number;
  current_file: string | null;
  error: string | null;
  song_ids: string[];
  duplicates: RefusedUpload[];
}

export interface UploadSongResult {
  created: boolean;
  song: Song;
  duplicate: DuplicateSong | null;
}

export interface ScanReport {
  throttled: boolean;
  scanned_files: number;
  added: number;
  renamed: number;
  reimported: number;
  marked_missing: number;
  restored: number;
  skipped_duplicates: number;
  backfilled: number;
}

export interface StationSong extends Validity {
  id: string;
  song_id: string;
  title: string;
  artist: string;
  artists: string[];
  album: string;
  duration: number;
  has_cover: boolean;
  mime_type: string;
}

export interface PaginatedSongs {
  songs: Song[];
  total: number;
  page: number;
  per_page: number;
}

/** Somebody in the list of at least one song. The name is empty for songs without an artist. */
export interface ArtistEntry {
  name: string;
  album_count: number;
  song_count: number;
}

export interface PaginatedArtists {
  artists: ArtistEntry[];
  total: number;
  page: number;
  per_page: number;
}

/** Names that are never split, besides the well-known ones the server knows. */
export interface ArtistNames {
  names: string[];
}

export interface SavedArtistNames extends ArtistNames {
  /** Songs whose list of artists is another one now. */
  changed_songs: number;
}

export interface AlbumSelector {
  artist: string;
  album: string;
}

export interface SongSelections {
  songIds: string[];
  artistNames: string[];
  albumSelectors: AlbumSelector[];
}

export interface QueueItem {
  id: string;
  station_id: string;
  kind: "song" | "tts" | "jingle";
  /** `null` for TTS blocks and jingles. */
  song_id: string | null;
  position: number;
  title: string;
  artist: string;
  artists: string[];
  album: string;
  duration: number;
  has_cover: boolean;
  mime_type: string;
  origin_playlist_id: string | null;
  playlist_name: string | null;
  is_auto_dj: boolean;
  tts: QueueTts | null;
  jingle: QueueJingle | null;
}

export interface PlaylistGroup {
  kind: "playlist_group";
  playlist_id: string;
  playlist_name: string;
  songs: QueueItem[];
  total_duration: number;
  current_song_index?: number;
}

export function isPlaylistGroup(item: QueueItem | PlaylistGroup): item is PlaylistGroup {
  return (item as PlaylistGroup).kind === "playlist_group";
}

/** `chart` ("Lista przebojów") forces playback in playlist order. */
export type PlaylistMode = "standard" | "chart";

/** What is kept of each run of a playlist. */
export interface PlaylistRecording {
  record: boolean;
  /** Without jingles, speech and ads. */
  record_clean: boolean;
  record_format: AudioFormat;
  record_bitrate_kbps: number;
  /** Whether the songs played are listed. Works without a recording, too. */
  tracklist: boolean;
}

export interface SavePlaylist extends Partial<PlaylistRecording> {
  name: string;
  description?: string;
  mode?: PlaylistMode;
}

export interface Playlist extends PlaylistRecording {
  id: string;
  mode: PlaylistMode;
  name: string;
  description: string;
  slug: string;
  song_count: number;
  total_duration_seconds: number;
  created_by: string;
  created_at: string;
  updated_at: string;
}

/** Something that plays a playlist, or waits for it. */
export interface PlaylistUse {
  kind: "schedule" | "schedule_event" | "auto_dj" | "clock" | "emergency" | "rotation" | "tts_rule" | "jingle_rule";
  /** Empty for what has no name. */
  name: string;
  /** Of a weekly schedule, 0 = Monday. */
  day_of_week: number | null;
  station_id: string;
  station_name: string;
  /** Whether it is deleted together with the playlist. Everything else stays without it. */
  deleted: boolean;
}

export interface PlaylistUsage {
  uses: PlaylistUse[];
  /** More stations that use it, which the account may not see. */
  hidden_stations: number;
}

export interface PlaylistSong extends Validity {
  id: string;
  file_name: string;
  playlist_id: string;
  song_id: string;
  position: number;
  title: string;
  artist: string;
  artists: string[];
  album: string;
  duration: number;
  has_cover: boolean;
  mime_type: string;
}

export interface PaginatedPlaylistSongs {
  songs: PlaylistSong[];
  total: number;
  page: number;
  per_page: number;
}

export interface PaginatedStationSongs {
  songs: StationSong[];
  total: number;
  page: number;
  per_page: number;
}

export interface StreamStatus {
  playing: boolean;
  /** The current queue row; `null` while nothing is current. */
  queue_item_id: string | null;
  song_index: number;
  total: number;
  elapsed: number;
  title: string;
  artist: string;
  artists: string[];
  duration: number;
  /** Set while a DJ is on air instead of the queue. */
  live: LiveStatus | null;
  /** Playback has failed and is being started again by itself. */
  recovering: boolean;
  /** Set while the queue delivers nothing and this is heard instead. */
  emergency: EmergencyStatus | null;
}

export type ListenerRange = "24h" | "7d" | "30d";

export interface LiveListeners {
  station_id: string;
  listeners: number;
  /** Different listeners among the connections. */
  unique?: number;
  updated_at: string | null;
  online: boolean;
}

export interface ListenersHistoryPoint {
  time: string;
  listeners: number;
  /** `null` for samples from before listeners were told apart. */
  unique: number | null;
}

export interface ListenersHourStat {
  hour: number;
  avg_listeners: number;
}

export interface ListenersWeekdayStat {
  weekday: number;
  avg_listeners: number;
}

export interface ListenersStationRow {
  station_id: string;
  name: string;
  /** Connections. */
  listeners: number;
  unique: number;
  updated_at: string | null;
  online: boolean;
}

export interface ListenersOverview {
  range: ListenerRange;
  /** Connections to all listed stations. */
  total_now: number;
  unique_now: number;
  stations: ListenersStationRow[];
  by_hour: ListenersHourStat[];
  by_weekday: ListenersWeekdayStat[];
  series: ListenersHistoryPoint[];
}

export type ScheduleSourceType = "playlist" | "station_library" | "global_library" | "weighted_playlists" | "clock";

/** What a schedule or an event plays, and how it begins. */
export interface SlotProgram {
  source_type: ScheduleSourceType;
  playlist_id: string | null;
  clock_id: string | null;
  start_mode: StartMode;
  /** `null`: a playlist in its own order. */
  auto_dj_mode: AutoDjMode | null;
  auto_dj_avoid_repeat: boolean | null;
  auto_dj_min_gap: number | null;
  auto_dj_songs_ahead: number | null;
}

export interface ScheduleEntry extends SlotProgram, DateLimits {
  id: string;
  station_id: string;
  day_of_week: number;
  start_time: string;
  end_time: string;
  playlist_name: string | null;
  clock_name: string | null;
}

export interface CreateScheduleRequest extends Partial<SlotProgram>, Partial<DateLimits> {
  day_of_week: number;
  start_time: string;
  end_time: string;
}

export type RecurrenceType = "none" | "daily" | "every_n_days" | "weekly" | "biweekly" | "monthly" | "custom_days";

export interface ScheduleEvent extends SlotProgram, DateLimits {
  id: string;
  station_id: string;
  title: string | null;
  start_date: string;
  start_time: string;
  end_time: string;
  playlist_name: string | null;
  clock_name: string | null;
  recurrence_type: RecurrenceType;
  recurrence_interval: number | null;
  recurrence_days: number[] | null;
  recurrence_end_date: string | null;
  recurrence_count: number | null;
  created_at: string;
}

export interface CreateScheduleEventRequest extends Partial<SlotProgram>, Partial<DateLimits> {
  title?: string | null;
  start_date: string;
  start_time: string;
  end_time: string;
  recurrence_type?: RecurrenceType;
  recurrence_interval?: number | null;
  recurrence_days?: number[] | null;
  recurrence_end_date?: string | null;
  recurrence_count?: number | null;
}

export interface AutoFillPlaylistEntry {
  id: string;
  playlist_id: string;
  playlist_name: string;
  weight: number;
}

export interface AutoFillSettings {
  enabled: boolean;
  mode: AutoDjMode;
  source_type: ScheduleSourceType;
  source_playlist_id: string | null;
  clock_id: string | null;
  avoid_artist_repeat: boolean;
  min_song_gap: number;
  songs_ahead: number;
  /** Minutes before the same song, artist or album is on air again; 0 = off. */
  song_separation_minutes: number;
  artist_separation_minutes: number;
  album_separation_minutes: number;
}

export interface AutoFillConfig extends AutoFillSettings {
  station_id: string;
  source_playlist_name: string | null;
  clock_name: string | null;
  weighted_playlists: AutoFillPlaylistEntry[];
}

export type FileSortKey = "name" | "size" | "modified" | "type";
export type SortOrder = "asc" | "desc";

/** Song metadata attached to a file in the library browser. */
export interface FileSongRef {
  id: string;
  title: string;
  artist: string;
  album: string;
  duration: number;
  has_cover: boolean;
  origin: string;
  missing_since: string | null;
}

export interface FolderEntry {
  name: string;
  path: string;
  /** Song ids with distinct embedded covers found below this folder (max 4). */
  covers: string[];
}

export interface FileEntry {
  name: string;
  path: string;
  size: number;
  /** Unix milliseconds, null when unavailable. */
  modified_at: number | null;
  is_audio: boolean;
  song: FileSongRef | null;
}

export interface DirectoryListing {
  path: string;
  parent: string | null;
  folders: FolderEntry[];
  files: FileEntry[];
}

export interface SongTagPair {
  key: string;
  value: string;
}

export interface TrackDetails {
  container: string | null;
  duration_ms: number | null;
  bitrate_kbps: number | null;
  sample_rate_hz: number | null;
  channels: number | null;
  bit_depth: number | null;
  has_cover: boolean;
  tags: SongTagPair[];
}

export interface SongDetails extends Song {
  extension: string | null;
  track: TrackDetails | null;
}
