/** Queue rows without a song: speech and jingles. */
export type BlockKind = "tts" | "jingle";

export type RuleTrigger = "song" | "playlist_start" | "playlist_end" | "schedule" | "interval";
export type Placement = "before" | "after";

export interface PlaySettings {
  /** `overlay` plays over what is on air instead of taking a turn. */
  mode: "insert" | "overlay";
  /** After the beginning (`before`) or before the end (`after`) of what it lies over. */
  overlay_offset_ms: number;
  /** -40 to 0: how far the program is turned down underneath. */
  duck_db: number;
  /** `block`: the speech or jingle beside the song, or the song when there is none. */
  overlay_target: "song" | "block";
}

/** What the rules of both kinds have in common. */
export interface RuleSettings extends PlaySettings {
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
}

/** What the queue knows about blocks of both kinds. */
export interface QueueBlock extends PlaySettings {
  /** `null` for blocks added by hand. */
  rule_id: string | null;
  anchor_item_id: string | null;
  placement: Placement;
}

/** Where a block added by hand goes. Without `queue_item_id`: to the end of the queue, or on air at once. */
export interface BlockPosition extends Partial<PlaySettings> {
  queue_item_id?: string;
  placement?: Placement;
}
