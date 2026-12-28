import type { BlockPosition, QueueBlock, RuleSettings } from "./blocks";
import type { Validity } from "./calendar";

export type JinglePlaybackOrder = "shuffle" | "random" | "sequential";

export interface Jingle extends Validity {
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
  /** Whether its jingles stay in recordings of shows made without jingles and speech. */
  keep_in_recordings: boolean;
  /** By position. */
  jingles: Jingle[];
  created_at: string;
  updated_at: string;
}

export type SaveJingleSet = Pick<JingleSet, "name" | "playback_order" | "show_title" | "keep_in_recordings">;

export type UpdateJingle = Partial<Pick<Jingle, "name" | "enabled" | "set_id" | keyof Validity>>;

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

/** A button of the jingle deck. */
export type DeckJingle = Pick<Jingle, "id" | "name" | "duration_ms">;

export interface DeckSet {
  id: string;
  name: string;
  jingles: DeckJingle[];
}

/** A set gives its next jingle. */
export type QueueJingleRequest = BlockPosition & ({ jingle_id: string } | { set_id: string });

/** Jingle part of a queue item (`kind: "jingle"`). */
export interface QueueJingle extends QueueBlock {
  jingle_id: string;
  set_id: string;
  /** The name of the campaign for a spot. */
  set_name: string;
  /** Set for spots. */
  campaign: { id: string; advertiser: string } | null;
}
