import type { Placement, PlaySettings, RuleTrigger } from "@/types/blocks";

/** Limit of the offset and of both leads. */
export const MAX_OFFSET_SECONDS = 60;
export const MIN_DUCK_DB = -40;

/** Dialog state of how a clip plays; the offset and the leads are the raw input, in seconds. */
export interface PlaybackForm {
  mode: PlaySettings["mode"];
  placement: Placement;
  overlay_offset: string;
  duck: boolean;
  duck_db: number;
  overlay_target: PlaySettings["overlay_target"];
  lead_in: string;
  lead_out: string;
  keep_in_recordings: boolean;
}

/** What a clip belongs to: the song of a rule, a chosen queue row, or nothing but the moment. */
export type PlaybackAnchor = RuleTrigger | "item" | "now";

export const DEFAULT_PLAYBACK: PlaybackForm = {
  mode: "insert",
  placement: "before",
  overlay_offset: "1",
  duck: true,
  duck_db: -12,
  overlay_target: "song",
  lead_in: "5",
  lead_out: "10",
  keep_in_recordings: false,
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
  switch (form.mode) {
    case "insert":
      return true;
    case "overlay":
      return songAnchor(anchor) === null || isOffsetValid(form.overlay_offset);
    case "bridge":
      return isOffsetValid(form.lead_in) && isOffsetValid(form.lead_out);
  }
}

/** Fields that are not shown may hold anything the user left behind. */
export function formToPlayback(form: PlaybackForm): PlaySettings {
  const milliseconds = (field: "overlay_offset" | "lead_in" | "lead_out") =>
    Math.round(Number(isOffsetValid(form[field]) ? form[field] : DEFAULT_PLAYBACK[field]) * 1000);
  return {
    mode: form.mode,
    overlay_offset_ms: milliseconds("overlay_offset"),
    duck: form.duck,
    duck_db: form.duck_db,
    overlay_target: form.overlay_target,
    lead_in_ms: milliseconds("lead_in"),
    lead_out_ms: milliseconds("lead_out"),
    keep_in_recordings: form.keep_in_recordings,
  };
}
