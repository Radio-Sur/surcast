import type { BlockPosition, QueueBlock, RuleSettings } from "./blocks";

export type JinglePlaybackOrder = "shuffle" | "random" | "sequential";

export interface Jingle {
  id: string;
  set_id: string;
  name: string;
  enabled: boolean;
  position: number;
  file_size: number;
  mime_type: string;
  duration_ms: number;
  /** LUFS. */
  loudness: number | null;
  last_queued_at: string | null;
  created_at: string;
}

export interface JingleSet {
  id: string;
  station_id: string;
  name: string;
  playback_order: JinglePlaybackOrder;
  /** Whether listeners see the names of its jingles. */
  show_title: boolean;
  /** By position. */
  jingles: Jingle[];
  created_at: string;
  updated_at: string;
}

export type SaveJingleSet = Pick<JingleSet, "name" | "playback_order" | "show_title">;

export type UpdateJingle = Partial<Pick<Jingle, "name" | "enabled" | "set_id">>;

export interface JingleUploadResult {
  jingles: Jingle[];
  errors: { file_name: string; code: string }[];
}

export interface JingleRule extends RuleSettings {
  id: string;
  station_id: string;
  set_id: string;
  created_at: string;
  updated_at: string;
}

export type SaveJingleRule = Omit<JingleRule, "id" | "station_id" | "created_at" | "updated_at">;

/** A set gives its next jingle. */
export type QueueJingleRequest = BlockPosition & ({ jingle_id: string } | { set_id: string });

/** Jingle part of a queue item (`kind: "jingle"`). */
export interface QueueJingle extends QueueBlock {
  jingle_id: string;
  set_id: string;
  set_name: string;
}
