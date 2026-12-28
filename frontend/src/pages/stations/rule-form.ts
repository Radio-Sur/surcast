import { isValidityReversed } from "@/lib/validity";
import type { RuleSettings, RuleTrigger } from "@/types/blocks";
import type { HolidayRule, Validity } from "@/types/calendar";
import { DEFAULT_PLAYBACK, formToPlayback, isPlaybackValid, type PlaybackForm, songAnchor } from "./playback-form";

export const MAX_EVERY_N = 1000;
export const MAX_EVERY_MINUTES = 1440;
export const HOURLY = Array.from({ length: 24 }, (_, hour) => `${String(hour).padStart(2, "0")}:00`);

/** Dialog state shared by TTS and jingle rules: raw input values, times without `:00` seconds, "" for "not set". */
export interface RuleForm extends PlaybackForm, Validity {
  name: string;
  trigger: RuleTrigger;
  playlist_id: string;
  match_title: string;
  match_artist: string;
  match_album: string;
  every_n: string;
  every_minutes: string;
  days: number[];
  times: string[];
  window_start: string;
  window_end: string;
  holiday_rule: HolidayRule;
}

const EMPTY_FORM: RuleForm = {
  ...DEFAULT_PLAYBACK,
  name: "",
  trigger: "song",
  playlist_id: "",
  match_title: "",
  match_artist: "",
  match_album: "",
  every_n: "1",
  every_minutes: "60",
  days: [],
  times: [],
  window_start: "",
  window_end: "",
  holiday_rule: "any",
  valid_from: null,
  valid_until: null,
};

export const toInput = (time: string | null) => time?.replace(/^(\d\d:\d\d):00$/, "$1") ?? "";
export const toTime = (input: string) => (input.length === 5 ? `${input}:00` : input);

export function settingsToForm(rule: RuleSettings | null): RuleForm {
  if (!rule) return EMPTY_FORM;
  return {
    name: rule.name,
    trigger: rule.trigger,
    placement: rule.placement,
    mode: rule.mode,
    overlay_offset: String(rule.overlay_offset_ms / 1000),
    duck: rule.duck,
    duck_db: rule.duck_db,
    overlay_target: rule.overlay_target,
    lead_in: String(rule.lead_in_ms / 1000),
    lead_out: String(rule.lead_out_ms / 1000),
    keep_in_recordings: rule.keep_in_recordings,
    playlist_id: rule.playlist_id ?? "",
    match_title: rule.match_title,
    match_artist: rule.match_artist,
    match_album: rule.match_album,
    every_n: String(rule.every_n),
    every_minutes: String(rule.every_minutes),
    days: rule.days,
    times: rule.times.map(toInput),
    window_start: toInput(rule.window_start),
    window_end: toInput(rule.window_end),
    holiday_rule: rule.holiday_rule,
    valid_from: rule.valid_from,
    valid_until: rule.valid_until,
  };
}

/** Applies an edit and drops choices it makes impossible. */
export function changeRule<F extends RuleForm>(form: F, patch: Partial<F>): F {
  const next = { ...form, ...patch };
  if (patch.trigger) next.placement = patch.trigger === "playlist_end" ? "after" : "before";
  return next;
}

/** Rules that go by the clock have no song to stand beside, so the choice is unused. */
export function placementOf(form: RuleForm) {
  return songAnchor(form.trigger) ? form.placement : "before";
}

export function hasPlaylist(form: RuleForm) {
  return songAnchor(form.trigger) !== null && form.playlist_id !== "";
}

export function isBetween(input: string, min: number, max: number) {
  const value = Number(input);
  return input.trim() !== "" && Number.isInteger(value) && value >= min && value <= max;
}

export function windowError(
  form: Pick<RuleForm, "window_start" | "window_end">,
): "window_incomplete" | "window_same" | null {
  if (!form.window_start !== !form.window_end) return "window_incomplete";
  return form.window_start && form.window_start === form.window_end ? "window_same" : null;
}

export function areSettingsValid(form: RuleForm) {
  if (!isPlaybackValid(form, form.trigger) || isValidityReversed(form)) return false;
  if (form.trigger === "schedule") return form.times.length > 0;
  if (windowError(form)) return false;
  switch (form.trigger) {
    case "song":
      return isBetween(form.every_n, 1, MAX_EVERY_N);
    case "interval":
      return isBetween(form.every_minutes, 1, MAX_EVERY_MINUTES);
    default:
      return form.playlist_id !== "";
  }
}

/** The settings of a valid form. Fields the trigger does not use are reset. */
export function formToSettings(form: RuleForm): Omit<RuleSettings, "enabled"> {
  const song = form.trigger === "song";
  const schedule = form.trigger === "schedule";
  const hasWindow = !schedule && form.window_start !== "";
  return {
    ...formToPlayback(form),
    name: form.name.trim(),
    trigger: form.trigger,
    placement: placementOf(form),
    playlist_id: hasPlaylist(form) ? form.playlist_id : null,
    match_title: song ? form.match_title.trim() : "",
    match_artist: song ? form.match_artist.trim() : "",
    match_album: song ? form.match_album.trim() : "",
    every_n: Number(song ? form.every_n : EMPTY_FORM.every_n),
    every_minutes: Number(form.trigger === "interval" ? form.every_minutes : EMPTY_FORM.every_minutes),
    days: form.days,
    times: schedule ? form.times.map(toTime) : [],
    window_start: hasWindow ? toTime(form.window_start) : null,
    window_end: hasWindow ? toTime(form.window_end) : null,
    holiday_rule: form.holiday_rule,
    valid_from: form.valid_from,
    valid_until: form.valid_until,
  };
}

interface StoredRule {
  id: string;
  station_id: string;
  created_at: string;
  updated_at: string;
}

/** A stored rule as a request, with every field of it, also those this panel does not know. */
export function ruleData<R extends StoredRule>(rule: R): Omit<R, keyof StoredRule> {
  const { id: _id, station_id: _station, created_at: _created, updated_at: _updated, ...data } = rule;
  return data;
}
