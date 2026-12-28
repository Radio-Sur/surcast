import type { AudioFormat } from "./mounts";

export interface LiveStatus {
  broadcast_id: string;
  streamer_id: string;
  streamer_name: string;
  /** Sent by the DJ's software; empty when it sends none. */
  title: string;
  started_at: string;
}

export interface SaveLiveSettings {
  enabled: boolean;
  buffer_ms: number;
  transition_before: boolean;
  transition_before_ms: number;
  transition_after: boolean;
  transition_after_ms: number;
  record: boolean;
  record_format: AudioFormat;
  record_bitrate_kbps: number;
  /** DJs may play jingles from the DJ page while they are on air. */
  dj_jingles: boolean;
}

export interface LiveSettings extends SaveLiveSettings {
  connection: { port: number; mount: string };
}

export interface StreamerScheduleItem {
  /** 0 = Monday. */
  day_of_week: number;
  start_time: string;
  end_time: string;
}

export interface SaveStreamer {
  username: string;
  password?: string;
  display_name: string;
  comments: string;
  is_active: boolean;
  enforce_schedule: boolean;
  schedule: StreamerScheduleItem[];
  /** Recordings of their shows leave jingles out. */
  record_clean: boolean;
  /** Whether the titles their software sends are listed. */
  tracklist: boolean;
}

export interface Streamer extends Omit<SaveStreamer, "password"> {
  id: string;
  last_broadcast_at: string | null;
  created_at: string;
}

export interface Recording {
  format: AudioFormat;
  bytes: number;
  error: string | null;
  /** The error is that the server stopped. What was saved until then is `available`. */
  interrupted: boolean;
  available: boolean;
  /** `null` while it is running, or when it is unknown. */
  duration_ms: number | null;
}

/** A DJ on air, or a run of a playlist. */
export type ShowKind = "live" | "playlist";

export interface Broadcast {
  id: string;
  kind: ShowKind;
  streamer_id: string | null;
  /** Name of the DJ or of the playlist. */
  streamer_name: string;
  playlist_id: string | null;
  started_at: string;
  ended_at: string | null;
  recording: Recording | null;
  recording_clean: boolean;
  /** `null` when no track list is kept. */
  track_count: number | null;
}

export interface PaginatedBroadcasts {
  broadcasts: Broadcast[];
  total: number;
  page: number;
  per_page: number;
}

export interface TracklistTrack {
  title: string;
  /** The credit as written. */
  artist: string;
  artists: string[];
  album: string;
  duration_ms: number | null;
  cover: string | null;
  song_id: string | null;
}

export interface TracklistMoment {
  at: string;
  /** `null` while the song is on air. */
  until: string | null;
  /** Place in the recording. */
  offset_ms: number | null;
  end_offset_ms: number | null;
  /** Key in `tracks`. */
  track: string;
}

/** What was played in a show, and when. */
export interface Tracklist {
  format: "surcast-tracklist";
  version: number;
  station: { id: string; name: string; slug: string };
  show: {
    id: string;
    kind: ShowKind;
    name: string;
    started_at: string;
    ended_at: string | null;
    recording: { format: AudioFormat; duration_ms: number | null; clean: boolean } | null;
  };
  tracks: Record<string, TracklistTrack>;
  timeline: TracklistMoment[];
}
