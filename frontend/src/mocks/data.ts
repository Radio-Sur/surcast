import type {
  AutoFillConfig,
  DirectoryListing,
  FileEntry,
  FileSongRef,
  FolderEntry,
  Playlist,
  QueueItem,
  ScheduleEntry,
  ScheduleEvent,
  Song,
  SongDetails,
  Station,
  StationSong,
  StreamStatus,
} from "@/types";
import type { ApiKey } from "@/types/api-keys";
import type { Clock, ClockItem, Rotation } from "@/types/auto-dj";
import type { PlaySettings } from "@/types/blocks";
import type { EmergencyStatus } from "@/types/emergency";
import type { Broadcast, LiveStatus, Streamer, Tracklist } from "@/types/live";
import type { Mount } from "@/types/mounts";
import type { ProgramRecording } from "@/types/program-recording";
import type { Webhook, WebhookDelivery } from "@/types/webhooks";

/** How a block plays unless something else is chosen. */
export const INSERTED: PlaySettings = {
  mode: "insert",
  overlay_offset_ms: 1000,
  duck: true,
  duck_db: -12,
  overlay_target: "song",
  lead_in_ms: 5000,
  lead_out_ms: 10_000,
  keep_in_recordings: false,
};

let nextId = 1;
export function resetIds() {
  nextId = 1;
}
function genId() {
  return String(nextId++);
}

export function fakeStation(overrides?: Partial<Station>): Station {
  const id = genId();
  return {
    id,
    name: "Test Station",
    description: "A test station",
    slug: `test-station-${id}`,
    default_mount: "/test.mp3",
    current_song_index: 0,
    prebuffer_bytes: 0,
    played_limit: 100,
    default_fade_ms: 2000,
    transition_mode: "crossfade",
    autocue_fade_max_ms: 5000,
    is_started: true,
    loudness_enabled: true,
    loudness_target: -16,
    created_by: "1",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

/** How a credit with one artist is split. */
function onlyArtist(credit = "Test Artist"): string[] {
  return credit ? [credit] : [];
}

export function fakeSong(overrides?: Partial<Song>): Song {
  return {
    id: genId(),
    title: "Test Song",
    artist: "Test Artist",
    artists: onlyArtist(overrides?.artist),
    artists_source: "text",
    album: "Test Album",
    duration: 180,
    file_size: 5000000,
    mime_type: "audio/mpeg",
    has_cover: false,
    uploaded_by: "1",
    origin: "api",
    file_path: "test-song.mp3",
    missing_since: null,
    valid_from: null,
    valid_until: null,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    station_ids: [],
    ...overrides,
  };
}

export function fakeStationSong(overrides?: Partial<StationSong>): StationSong {
  return {
    id: genId(),
    song_id: genId(),
    title: "Test Song",
    artist: "Test Artist",
    artists: onlyArtist(overrides?.artist),
    album: "Test Album",
    duration: 180,
    has_cover: false,
    mime_type: "audio/mpeg",
    valid_from: null,
    valid_until: null,
    ...overrides,
  };
}

export function fakeQueueItem(overrides?: Partial<QueueItem>): QueueItem {
  return {
    id: genId(),
    station_id: "1",
    kind: "song",
    song_id: genId(),
    position: 0,
    title: "Test Song",
    artist: "Test Artist",
    artists: onlyArtist(overrides?.artist),
    album: "Test Album",
    duration: 180,
    has_cover: false,
    mime_type: "audio/mpeg",
    origin_playlist_id: null,
    playlist_name: null,
    is_auto_dj: false,
    tts: null,
    jingle: null,
    ...overrides,
  };
}

export function fakePlaylist(overrides?: Partial<Playlist>): Playlist {
  return {
    id: genId(),
    mode: "standard",
    name: "Test Playlist",
    description: "A test playlist",
    slug: "test-playlist",
    song_count: 0,
    total_duration_seconds: 0,
    record: false,
    record_clean: false,
    record_format: "mp3",
    record_bitrate_kbps: 192,
    tracklist: false,
    created_by: "1",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeApiKey(overrides?: Partial<ApiKey>): ApiKey {
  return {
    id: genId(),
    name: "Test Key",
    key_prefix: "sur_test",
    is_active: true,
    last_used_at: null,
    expires_at: null,
    created_at: "2026-01-01T00:00:00Z",
    scopes: null,
    station_ids: null,
    ...overrides,
  };
}

/** A weekly slot. */
export function fakeScheduleEntry(overrides?: Partial<ScheduleEntry>): ScheduleEntry {
  return {
    id: genId(),
    station_id: "1",
    day_of_week: 0,
    start_time: "09:00",
    end_time: "10:00",
    source_type: "playlist",
    playlist_id: null,
    playlist_name: null,
    clock_id: null,
    clock_name: null,
    start_mode: "queue",
    auto_dj_mode: null,
    auto_dj_avoid_repeat: null,
    auto_dj_min_gap: null,
    auto_dj_songs_ahead: null,
    holiday_rule: "any",
    excluded_dates: [],
    ...overrides,
  };
}

export function fakeScheduleEvent(overrides?: Partial<ScheduleEvent>): ScheduleEvent {
  return {
    id: genId(),
    station_id: "1",
    title: null,
    start_date: "2026-01-01",
    start_time: "09:00",
    end_time: "10:00",
    source_type: "playlist",
    playlist_id: null,
    playlist_name: null,
    clock_id: null,
    clock_name: null,
    start_mode: "queue",
    auto_dj_mode: null,
    auto_dj_avoid_repeat: null,
    auto_dj_min_gap: null,
    auto_dj_songs_ahead: null,
    holiday_rule: "any",
    excluded_dates: [],
    recurrence_type: "none",
    recurrence_interval: null,
    recurrence_days: null,
    recurrence_end_date: null,
    recurrence_count: null,
    created_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeAutoFill(overrides?: Partial<AutoFillConfig>): AutoFillConfig {
  return {
    station_id: "1",
    enabled: true,
    mode: "random",
    source_type: "station_library",
    source_playlist_id: null,
    source_playlist_name: null,
    clock_id: null,
    clock_name: null,
    avoid_artist_repeat: false,
    min_song_gap: 3,
    songs_ahead: 4,
    song_separation_minutes: 0,
    artist_separation_minutes: 0,
    album_separation_minutes: 0,
    weighted_playlists: [],
    ...overrides,
  };
}

export function fakeClockItem(overrides?: Partial<ClockItem>): ClockItem {
  return {
    id: genId(),
    source_type: "station_library",
    playlist_id: null,
    playlist_name: null,
    jingle_set_id: null,
    jingle_set_name: null,
    count: 1,
    mode: "shuffle",
    ...overrides,
  };
}

export function fakeClock(overrides?: Partial<Clock>): Clock {
  return {
    id: genId(),
    station_id: "1",
    name: "Daytime",
    items: [fakeClockItem()],
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeRotation(overrides?: Partial<Rotation>): Rotation {
  return {
    id: genId(),
    station_id: "1",
    playlist_id: "p1",
    playlist_name: "Hits",
    name: "",
    enabled: true,
    position: 0,
    pace: "songs",
    every: 5,
    minute_of_hour: 0,
    mode: "shuffle",
    days: [],
    window_start: null,
    window_end: null,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeStreamStatus(overrides?: Partial<StreamStatus>): StreamStatus {
  return {
    playing: true,
    queue_item_id: null,
    song_index: 0,
    total: 5,
    elapsed: 30,
    title: "Test Song",
    artist: "Test Artist",
    artists: onlyArtist(overrides?.artist),
    duration: 180,
    live: null,
    recovering: false,
    emergency: null,
    ...overrides,
  };
}

export function fakeEmergencyStatus(overrides?: Partial<EmergencyStatus>): EmergencyStatus {
  return {
    song_id: "song-1",
    title: "Test Song",
    artist: "Test Artist",
    artists: onlyArtist(overrides?.artist),
    album: "",
    duration: 180,
    has_cover: false,
    started_at: "2026-01-01T20:00:00Z",
    ...overrides,
  };
}

export function fakeLiveStatus(overrides?: Partial<LiveStatus>): LiveStatus {
  return {
    broadcast_id: "broadcast-1",
    streamer_id: "streamer-1",
    streamer_name: "DJ Nova",
    title: "",
    started_at: "2026-01-01T20:00:00Z",
    ...overrides,
  };
}

/** What the backend reports while a DJ is on air. */
export function fakeLiveStreamStatus(live?: Partial<LiveStatus>, overrides?: Partial<StreamStatus>): StreamStatus {
  const status = fakeLiveStatus(live);
  return fakeStreamStatus({
    title: status.title,
    artist: status.streamer_name,
    artists: [],
    duration: 0,
    live: status,
    ...overrides,
  });
}

export function fakeMount(overrides?: Partial<Mount>): Mount {
  return {
    id: genId(),
    station_id: "1",
    path: "/test.mp3",
    name: "",
    format: "mp3",
    bitrate_kbps: 128,
    sample_rate: 44100,
    channels: 2,
    enabled: true,
    is_default: false,
    is_public: false,
    position: 0,
    status: null,
    listeners: null,
    ...overrides,
  };
}

export function fakeStreamer(overrides?: Partial<Streamer>): Streamer {
  return {
    id: genId(),
    username: "nova",
    display_name: "DJ Nova",
    comments: "",
    is_active: true,
    enforce_schedule: false,
    schedule: [],
    record_clean: true,
    tracklist: false,
    last_broadcast_at: null,
    created_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeBroadcast(overrides?: Partial<Broadcast>): Broadcast {
  return {
    id: genId(),
    kind: "live",
    streamer_id: "streamer-1",
    streamer_name: "DJ Nova",
    playlist_id: null,
    started_at: "2026-01-01T20:00:00Z",
    ended_at: "2026-01-01T21:30:00Z",
    recording: {
      format: "mp3",
      bytes: 5 * 1024 * 1024,
      error: null,
      interrupted: false,
      available: true,
      duration_ms: 5_400_000,
    },
    recording_clean: true,
    track_count: null,
    ...overrides,
  };
}

/** A song played twice and another one in between. */
export function fakeTracklist(overrides?: Partial<Tracklist>): Tracklist {
  const track = { album: "", duration_ms: 180_000, cover: null, song_id: null };
  return {
    format: "surcast-tracklist",
    version: 1,
    station: { id: "1", name: "Test Station", slug: "test-station" },
    show: {
      id: "broadcast-1",
      kind: "playlist",
      name: "Evening",
      started_at: "2026-01-01T20:00:00.000Z",
      ended_at: "2026-01-01T21:30:00.000Z",
      recording: { format: "mp3", duration_ms: 5_400_000, clean: true },
    },
    tracks: {
      "1": { ...track, title: "Turn Me On", artist: "Oliver Heldens / Hi-Lo", artists: ["Oliver Heldens", "Hi-Lo"] },
      "2": { ...track, title: "Second Song", artist: "Test Artist", artists: ["Test Artist"] },
    },
    timeline: [
      {
        at: "2026-01-01T20:00:03.120Z",
        until: "2026-01-01T20:03:03.120Z",
        offset_ms: 3120,
        end_offset_ms: 183_120,
        track: "1",
      },
      {
        at: "2026-01-01T20:03:10.000Z",
        until: "2026-01-01T20:06:10.000Z",
        offset_ms: 183_500,
        end_offset_ms: 363_500,
        track: "2",
      },
      {
        at: "2026-01-01T20:06:10.000Z",
        until: "2026-01-01T20:09:10.000Z",
        offset_ms: 363_500,
        end_offset_ms: 543_500,
        track: "1",
      },
    ],
    ...overrides,
  };
}

export function fakeProgramRecording(overrides?: Partial<ProgramRecording>): ProgramRecording {
  return {
    id: genId(),
    format: "mp3",
    started_at: "2026-01-15T10:00:00Z",
    ended_at: "2026-01-15T11:00:00Z",
    bytes: 55 * 1024 * 1024,
    missing_ms: 0,
    error: null,
    interrupted: false,
    ...overrides,
  };
}

export function fakeFileSongRef(overrides?: Partial<FileSongRef>): FileSongRef {
  return {
    id: genId(),
    title: "Test Song",
    artist: "Test Artist",
    album: "Test Album",
    duration: 180,
    has_cover: false,
    origin: "directory",
    missing_since: null,
    ...overrides,
  };
}

export function fakeFolderEntry(overrides?: Partial<FolderEntry>): FolderEntry {
  const name = overrides?.name ?? "folder";
  return { name, path: overrides?.path ?? name, covers: [], ...overrides };
}

export function fakeFileEntry(overrides?: Partial<FileEntry>): FileEntry {
  const name = overrides?.name ?? "file.mp3";
  return {
    name,
    path: overrides?.path ?? name,
    size: 1024,
    modified_at: 1767225600000,
    is_audio: true,
    song: null,
    ...overrides,
  };
}

export function fakeDirectoryListing(overrides?: Partial<DirectoryListing>): DirectoryListing {
  return {
    path: "",
    parent: null,
    folders: [],
    files: [],
    ...overrides,
  };
}

export function fakeSongDetails(overrides?: Partial<SongDetails>): SongDetails {
  return {
    ...fakeSong(overrides),
    extension: "mp3",
    track: {
      container: "Mpeg",
      duration_ms: 180000,
      bitrate_kbps: 320,
      sample_rate_hz: 44100,
      channels: 2,
      bit_depth: null,
      has_cover: false,
      tags: [{ key: "ARTIST", value: "Test Artist" }],
    },
    ...overrides,
  };
}

export function fakeWebhook(overrides?: Partial<Webhook>): Webhook {
  return {
    id: genId(),
    station_id: "1",
    name: "Test Webhook",
    kind: "discord",
    enabled: true,
    events: ["song.changed"],
    config: { has_url: true },
    message: "",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    last_delivery: null,
    ...overrides,
  } as Webhook;
}

export function fakeWebhookDelivery(overrides?: Partial<WebhookDelivery>): WebhookDelivery {
  return {
    id: Number(genId()),
    event_type: "song.changed",
    state: "delivered",
    attempts: 1,
    response_status: 204,
    error: null,
    created_at: "2026-01-01T10:00:00Z",
    finished_at: "2026-01-01T10:00:01Z",
    ...overrides,
  };
}
