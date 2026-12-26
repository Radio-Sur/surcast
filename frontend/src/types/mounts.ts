export type AudioFormat = "mp3" | "aac" | "vorbis" | "opus" | "flac";

export interface MountStatus {
  state: "connecting" | "connected" | "retrying";
  since: string;
  error: string | null;
}

export interface SaveMount {
  path: string;
  name: string;
  format: AudioFormat;
  bitrate_kbps: number;
  sample_rate: number;
  channels: 1 | 2;
  enabled: boolean;
  is_default: boolean;
  is_public: boolean;
}

export interface Mount extends SaveMount {
  id: string;
  station_id: string;
  position: number;
  /** `null` while the station is stopped or the mount is disabled. */
  status: MountStatus | null;
  listeners: number | null;
}

export interface FormatOption {
  format: AudioFormat;
  /** Empty for lossless formats. */
  bitrates: number[];
  sample_rates: number[];
  supports_metadata: boolean;
}
