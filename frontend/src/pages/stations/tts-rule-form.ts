import type { Playlist } from "@/types";
import type { SaveTtsRule, TtsConflictRequest, TtsPlacement, TtsPregenerate, TtsRule, TtsTrigger } from "@/types/tts";

export const MAX_EVERY_N = 1000;
export const MAX_PREGENERATE_SONGS = 100;
export const HOURLY = Array.from({ length: 24 }, (_, hour) => `${String(hour).padStart(2, "0")}:00`);

/** Dialog state: raw input values, times as `HH:MM`, "" for "not set". */
export interface TtsRuleForm {
  name: string;
  template_id: string;
  trigger: TtsTrigger;
  placement: TtsPlacement;
  playlist_id: string;
  match_title: string;
  match_artist: string;
  match_album: string;
  every_n: string;
  days: number[];
  times: string[];
  window_start: string;
  window_end: string;
  pregenerate: TtsPregenerate;
  pregenerate_songs: string;
}

const EMPTY_FORM: TtsRuleForm = {
  name: "",
  template_id: "",
  trigger: "song",
  placement: "before",
  playlist_id: "",
  match_title: "",
  match_artist: "",
  match_album: "",
  every_n: "1",
  days: [],
  times: [],
  window_start: "",
  window_end: "",
  pregenerate: "none",
  pregenerate_songs: "5",
};

const toInput = (time: string | null) => time?.slice(0, 5) ?? "";
const toTime = (input: string) => (input ? `${input}:00` : null);

export function ruleToForm(rule: TtsRule | null): TtsRuleForm {
  if (!rule) return EMPTY_FORM;
  return {
    name: rule.name,
    template_id: rule.template_id,
    trigger: rule.trigger,
    placement: rule.placement,
    playlist_id: rule.playlist_id ?? "",
    match_title: rule.match_title,
    match_artist: rule.match_artist,
    match_album: rule.match_album,
    every_n: String(rule.every_n),
    days: rule.days,
    times: rule.times.map(toInput),
    window_start: toInput(rule.window_start),
    window_end: toInput(rule.window_end),
    pregenerate: rule.pregenerate,
    pregenerate_songs: String(rule.pregenerate_songs),
  };
}

/** Applies an edit and drops choices it makes impossible. */
export function changeForm(form: TtsRuleForm, patch: Partial<TtsRuleForm>): TtsRuleForm {
  const next = { ...form, ...patch };
  if (patch.trigger) next.placement = patch.trigger === "playlist_end" ? "after" : "before";
  if (next.pregenerate === "playlist" && !hasPlaylist(next)) next.pregenerate = "none";
  return next;
}

/** Scheduled blocks always follow the item on air, so the choice is unused. */
function placementOf(form: TtsRuleForm): TtsPlacement {
  return form.trigger === "schedule" ? "before" : form.placement;
}

export function hasPlaylist(form: TtsRuleForm) {
  return form.trigger !== "schedule" && form.playlist_id !== "";
}

export function isBetween(input: string, min: number, max: number) {
  const value = Number(input);
  return input.trim() !== "" && Number.isInteger(value) && value >= min && value <= max;
}

export function windowError(form: TtsRuleForm): "window_incomplete" | "window_same" | null {
  if (!form.window_start !== !form.window_end) return "window_incomplete";
  return form.window_start && form.window_start === form.window_end ? "window_same" : null;
}

export function isFormValid(form: TtsRuleForm) {
  if (!form.template_id) return false;
  if (form.pregenerate === "songs_ahead" && !isBetween(form.pregenerate_songs, 1, MAX_PREGENERATE_SONGS)) return false;
  if (form.trigger === "schedule") return form.times.length > 0;
  if (windowError(form)) return false;
  return form.trigger === "song" ? isBetween(form.every_n, 1, MAX_EVERY_N) : form.playlist_id !== "";
}

/** The request for a valid form. Fields the trigger does not use are reset. */
export function formToRule(form: TtsRuleForm, enabled: boolean): SaveTtsRule {
  const song = form.trigger === "song";
  const schedule = form.trigger === "schedule";
  return {
    name: form.name.trim(),
    enabled,
    template_id: form.template_id,
    trigger: form.trigger,
    placement: placementOf(form),
    playlist_id: hasPlaylist(form) ? form.playlist_id : null,
    match_title: song ? form.match_title.trim() : "",
    match_artist: song ? form.match_artist.trim() : "",
    match_album: song ? form.match_album.trim() : "",
    every_n: song ? Number(form.every_n) : 1,
    days: form.days,
    times: schedule ? form.times.map((time) => `${time}:00`) : [],
    window_start: schedule ? null : toTime(form.window_start),
    window_end: schedule ? null : toTime(form.window_end),
    pregenerate: form.pregenerate,
    pregenerate_songs: Number(
      form.pregenerate === "songs_ahead" ? form.pregenerate_songs : EMPTY_FORM.pregenerate_songs,
    ),
  };
}

/** `null` when there is nothing to check: just-in-time audio never conflicts. */
export function conflictRequest(form: TtsRuleForm): TtsConflictRequest | null {
  if (form.pregenerate === "none" || !form.template_id) return null;
  return {
    template_id: form.template_id,
    trigger: form.trigger,
    placement: placementOf(form),
    playlist_id: hasPlaylist(form) ? form.playlist_id : null,
    pregenerate: form.pregenerate,
  };
}

const MARKERS = ["python", "schedule", "playlist", "listeners", "upcoming", "prev", "next"] as const;
export type ConflictReason = (typeof MARKERS)[number] | "clock" | "outside";

/** Groups the reported tags by the reason they cannot be known in advance. */
export function conflictReasons(conflicts: string[], form: TtsRuleForm): [ConflictReason, string[]][] {
  const reasons = new Map<ConflictReason, string[]>();
  for (const tag of conflicts) {
    const root = tag.split(".")[0];
    const outside =
      (root === "prev" && form.trigger === "playlist_start" && form.placement === "before") ||
      (root === "next" && form.trigger === "playlist_end" && form.placement === "after");
    const reason = outside ? "outside" : (MARKERS.find((marker) => marker === root) ?? "clock");
    const tags = reasons.get(reason);
    if (tags) tags.push(tag);
    else reasons.set(reason, [tag]);
  }
  return [...reasons];
}

/** Chart mode fixes the playlist order, which makes neighbours predictable. */
export function chartModeHelps(reasons: [ConflictReason, string[]][], playlist: Playlist | undefined) {
  return playlist?.mode === "standard" && reasons.some(([reason]) => reason === "prev" || reason === "next");
}
