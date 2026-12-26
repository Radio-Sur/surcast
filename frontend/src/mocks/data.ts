import type {
  ApiKey,
  DirectoryListing,
  FileEntry,
  FileSongRef,
  FolderEntry,
  Playlist,
  QueueItem,
  ScheduleEvent,
  Song,
  SongDetails,
  Station,
  StationSong,
  StreamStatus,
  User,
} from "@/types";

let nextId = 1;
export function resetIds() {
  nextId = 1;
}
function genId() {
  return String(nextId++);
}

export function fakeUser(overrides?: Partial<User>): User {
  return {
    id: genId(),
    username: "admin",
    role: "admin",
    created_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeStation(overrides?: Partial<Station>): Station {
  const id = genId();
  return {
    id,
    name: "Test Station",
    description: "A test station",
    slug: `test-station-${id}`,
    stream_url: `http://localhost:8000/${id}`,
    current_song_index: 0,
    prebuffer_bytes: 0,
    played_limit: 100,
    default_fade_ms: 2000,
    transition_mode: "crossfade",
    autocue_fade_max_ms: 5000,
    created_by: "1",
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

export function fakeSong(overrides?: Partial<Song>): Song {
  return {
    id: genId(),
    title: "Test Song",
    artist: "Test Artist",
    album: "Test Album",
    duration: 180,
    file_size: 5000000,
    mime_type: "audio/mpeg",
    has_cover: false,
    uploaded_by: "1",
    origin: "api",
    file_path: "test-song.mp3",
    missing_since: null,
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
    album: "Test Album",
    duration: 180,
    has_cover: false,
    mime_type: "audio/mpeg",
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
    album: "Test Album",
    duration: 180,
    has_cover: false,
    mime_type: "audio/mpeg",
    origin_playlist_id: null,
    playlist_name: null,
    is_auto_dj: false,
    tts: null,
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
    key_prefix: "sk_test",
    is_active: true,
    last_used_at: null,
    expires_at: null,
    created_at: "2026-01-01T00:00:00Z",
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
    auto_dj_mode: null,
    auto_dj_avoid_repeat: null,
    auto_dj_min_gap: null,
    auto_dj_songs_ahead: null,
    recurrence_type: "none",
    recurrence_interval: null,
    recurrence_days: null,
    recurrence_end_date: null,
    recurrence_count: null,
    created_at: "2026-01-01T00:00:00Z",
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
    duration: 180,
    ...overrides,
  };
}

export function fakeAuthResponse(overrides?: { user?: Partial<User>; access_token?: string; refresh_token?: string }) {
  return {
    access_token: "mock-access-token",
    refresh_token: "mock-refresh-token",
    user: fakeUser(overrides?.user),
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
