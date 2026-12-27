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
  available: boolean;
}

export interface Broadcast {
  id: string;
  streamer_id: string | null;
  streamer_name: string;
  started_at: string;
  ended_at: string | null;
  recording: Recording | null;
}

export interface PaginatedBroadcasts {
  broadcasts: Broadcast[];
  total: number;
  page: number;
  per_page: number;
}
