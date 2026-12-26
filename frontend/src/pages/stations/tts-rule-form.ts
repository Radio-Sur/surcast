import type { Playlist } from "@/types";
import type { SaveTtsRule, TtsConflictRequest, TtsPregenerate, TtsRule } from "@/types/tts";
import {
  areSettingsValid,
  changeRule,
  formToSettings,
  hasPlaylist,
  isBetween,
  placementOf,
  type RuleForm,
  ruleData,
  settingsToForm,
} from "./rule-form";

export const MAX_PREGENERATE_SONGS = 100;
const DEFAULT_PREGENERATE_SONGS = 5;

export interface TtsRuleForm extends RuleForm {
  template_id: string;
  pregenerate: TtsPregenerate;
  pregenerate_songs: string;
}

export function ruleToForm(rule: TtsRule | null): TtsRuleForm {
  return {
    ...settingsToForm(rule),
    template_id: rule?.template_id ?? "",
    pregenerate: rule?.pregenerate ?? "none",
    pregenerate_songs: String(rule?.pregenerate_songs ?? DEFAULT_PREGENERATE_SONGS),
  };
}

/** Applies an edit and drops choices it makes impossible. */
export function changeForm(form: TtsRuleForm, patch: Partial<TtsRuleForm>): TtsRuleForm {
  const next = changeRule(form, patch);
  if (next.pregenerate === "playlist" && !hasPlaylist(next)) next.pregenerate = "none";
  return next;
}

export function isFormValid(form: TtsRuleForm) {
  if (!form.template_id) return false;
  if (form.pregenerate === "songs_ahead" && !isBetween(form.pregenerate_songs, 1, MAX_PREGENERATE_SONGS)) return false;
  return areSettingsValid(form);
}

/** The request for a valid form of a new rule, or of the one being edited. */
export function formToRule(form: TtsRuleForm, rule: TtsRule | null): SaveTtsRule {
  return {
    enabled: true,
    ...(rule && ruleData(rule)),
    ...formToSettings(form),
    template_id: form.template_id,
    pregenerate: form.pregenerate,
    pregenerate_songs: form.pregenerate === "songs_ahead" ? Number(form.pregenerate_songs) : DEFAULT_PREGENERATE_SONGS,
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
export type ConflictReason = (typeof MARKERS)[number] | "interval" | "clock" | "outside";

/** Groups the reported tags by the reason they cannot be known in advance. */
export function conflictReasons(conflicts: string[], form: TtsRuleForm): [ConflictReason, string[]][] {
  const reasons = new Map<ConflictReason, string[]>();
  const reasonOf = (tag: string): ConflictReason => {
    const root = tag.split(".")[0];
    // The backend reports both triggers that go by the clock as `schedule`.
    if (root === "schedule" && form.trigger === "interval") return "interval";
    const outside =
      (root === "prev" && form.trigger === "playlist_start" && form.placement === "before") ||
      (root === "next" && form.trigger === "playlist_end" && form.placement === "after");
    return outside ? "outside" : (MARKERS.find((marker) => marker === root) ?? "clock");
  };
  for (const tag of conflicts) {
    const reason = reasonOf(tag);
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
