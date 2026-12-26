/** The order songs are chosen in from a source. */
export type AutoDjMode = "random" | "shuffle" | "oldest" | "sequential" | "reverse";

/** When a schedule slot takes over: after the queue, after the current song, or at its start time. */
export type StartMode = "queue" | "next" | "exact";

export type ClockSource = "playlist" | "station_library" | "global_library" | "jingle_set";

export interface ClockItem {
  id: string;
  source_type: ClockSource;
  playlist_id: string | null;
  playlist_name: string | null;
  jingle_set_id: string | null;
  jingle_set_name: string | null;
  /** Songs or jingles taken before the clock moves on. */
  count: number;
  mode: AutoDjMode;
}

export type SaveClockItem = Omit<ClockItem, "id" | "playlist_name" | "jingle_set_name">;

/** A repeating sequence of sources. */
export interface Clock {
  id: string;
  station_id: string;
  name: string;
  items: ClockItem[];
  created_at: string;
  updated_at: string;
}

export interface SaveClock {
  name: string;
  items: SaveClockItem[];
}

export type RotationPace = "songs" | "minutes" | "hourly";

/** Songs of a playlist mixed in at a fixed pace. */
export interface Rotation {
  id: string;
  station_id: string;
  playlist_id: string;
  playlist_name: string;
  name: string;
  enabled: boolean;
  position: number;
  pace: RotationPace;
  /** Songs or minutes, depending on `pace`. */
  every: number;
  /** For `hourly`. */
  minute_of_hour: number;
  mode: AutoDjMode;
  /** 0 = Monday; empty = every day. */
  days: number[];
  window_start: string | null;
  window_end: string | null;
  created_at: string;
  updated_at: string;
}

export type SaveRotation = Omit<
  Rotation,
  "id" | "station_id" | "playlist_name" | "position" | "created_at" | "updated_at"
>;
