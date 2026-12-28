import type { HolidayRule, Validity } from "./calendar";

/** Queue rows without a song: speech and jingles. */
export type BlockKind = "tts" | "jingle";

export type RuleTrigger = "song" | "playlist_start" | "playlist_end" | "schedule" | "interval";
export type Placement = "before" | "after";

export interface PlaySettings {
  /**
   * `overlay` plays over what is on air instead of taking a turn, `bridge` over
   * the end of one item and the beginning of the next.
   */
  mode: "insert" | "overlay" | "bridge";
  /** After the beginning (`before`) or before the end (`after`) of what it lies over. */
  overlay_offset_ms: number;
  /** Whether the program is turned down underneath. */
  duck: boolean;
  /** -40 to 0: how far. Kept while `duck` is off. */
  duck_db: number;
  /** `block`: the speech or jingle beside the song, or the song when there is none. */
  overlay_target: "song" | "block";
  /** Of a `bridge`: how long before the end of the first item it starts. */
  lead_in_ms: number;
  /** Of a `bridge`: how long before its end the second item starts, when it is long enough. */
  lead_out_ms: number;
  /** Whether it stays in recordings of shows made without jingles and speech. */
  keep_in_recordings: boolean;
}

/** What the rules of both kinds have in common. */
export interface RuleSettings extends PlaySettings, Validity {
  name: string;
  enabled: boolean;
  trigger: RuleTrigger;
  placement: Placement;
  playlist_id: string | null;
  match_title: string;
  match_artist: string;
  match_album: string;
  every_n: number;
  /** For `interval`. */
  every_minutes: number;
  /** 0 = Monday ... 6 = Sunday; empty = every day. */
  days: number[];
  /** For `schedule`, as `HH:MM:SS`. */
  times: string[];
  window_start: string | null;
  window_end: string | null;
  holiday_rule: HolidayRule;
}

/** What the queue knows about blocks of both kinds. */
export interface QueueBlock extends PlaySettings {
  /** `null` for blocks added by hand. */
  rule_id: string | null;
  anchor_item_id: string | null;
  placement: Placement;
  /** Part of an ad break: a spot, or a jingle or speech around the spots. */
  ad_break: boolean;
}

/** Where a block added by hand goes. Without `queue_item_id`: to the end of the queue, or on air at once. */
export interface BlockPosition extends Partial<PlaySettings> {
  queue_item_id?: string;
  placement?: Placement;
}
