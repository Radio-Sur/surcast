import type { SlotProgram } from "@/types";

export const DEFAULT_PROGRAM: SlotProgram = {
  source_type: "playlist",
  playlist_id: null,
  clock_id: null,
  start_mode: "queue",
  auto_dj_mode: null,
  auto_dj_avoid_repeat: null,
  auto_dj_min_gap: null,
  auto_dj_songs_ahead: null,
};

/** What a schedule or an event plays, without the rest of it. */
export function programOf(slot: SlotProgram): SlotProgram {
  return {
    source_type: slot.source_type,
    playlist_id: slot.playlist_id,
    clock_id: slot.clock_id,
    start_mode: slot.start_mode,
    auto_dj_mode: slot.auto_dj_mode,
    auto_dj_avoid_repeat: slot.auto_dj_avoid_repeat,
    auto_dj_min_gap: slot.auto_dj_min_gap,
    auto_dj_songs_ahead: slot.auto_dj_songs_ahead,
  };
}

/** The program as it is saved, without choices that belong to another source. */
export function programPayload(slot: SlotProgram): SlotProgram {
  return {
    ...programOf(slot),
    playlist_id: slot.source_type === "playlist" ? slot.playlist_id : null,
    clock_id: slot.source_type === "clock" ? slot.clock_id : null,
    // The items of a clock have an order each.
    auto_dj_mode: slot.source_type === "clock" ? null : slot.auto_dj_mode,
  };
}

/** The text that says what is missing. */
export function programError({ source_type, playlist_id, clock_id }: SlotProgram) {
  if (source_type === "playlist" && !playlist_id) return "dialog_validation_playlist";
  if (source_type === "clock" && !clock_id) return "dialog_validation_clock";
  return null;
}
