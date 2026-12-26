import type { Placement, PlaySettings, RuleTrigger } from "@/types/blocks";

export const MAX_OFFSET_SECONDS = 60;
export const MIN_DUCK_DB = -40;

/** Dialog state of how a clip plays; the offset is the raw input, in seconds. */
export interface PlaybackForm {
  mode: PlaySettings["mode"];
  placement: Placement;
  overlay_offset: string;
  duck_db: number;
  overlay_target: PlaySettings["overlay_target"];
}

/** What a clip belongs to: the song of a rule, a chosen queue row, or nothing but the moment. */
export type PlaybackAnchor = RuleTrigger | "item" | "now";

export const DEFAULT_PLAYBACK: PlaybackForm = {
  mode: "insert",
  placement: "before",
  overlay_offset: "1",
  duck_db: -12,
  overlay_target: "song",
};

/** `null` when the clip starts at a moment, not beside a song. */
export function songAnchor(anchor: PlaybackAnchor) {
  return anchor === "schedule" || anchor === "interval" || anchor === "now" ? null : anchor;
}

export function isOffsetValid(input: string) {
  const seconds = Number(input);
  return input.trim() !== "" && seconds >= 0 && seconds <= MAX_OFFSET_SECONDS;
}

export function isPlaybackValid(form: PlaybackForm, anchor: PlaybackAnchor) {
  return form.mode === "insert" || songAnchor(anchor) === null || isOffsetValid(form.overlay_offset);
}

/** Fields that are not shown may hold anything the user left behind. */
export function formToPlayback(form: PlaybackForm): PlaySettings {
  const offset = isOffsetValid(form.overlay_offset) ? form.overlay_offset : DEFAULT_PLAYBACK.overlay_offset;
  return {
    mode: form.mode,
    overlay_offset_ms: Math.round(Number(offset) * 1000),
    duck_db: form.duck_db,
    overlay_target: form.overlay_target,
  };
}
