import type { LiveSettings, SaveLiveSettings } from "@/types/live";

/** Allowed lengths, in seconds. */
export const BUFFER_RANGE = { min: 0.2, max: 30 };
export const TRANSITION_RANGE = { min: 0.5, max: 30 };

/** Lengths as typed, in seconds. The switch for live input is saved on its own. */
export interface LiveSettingsForm
  extends Omit<SaveLiveSettings, "enabled" | "buffer_ms" | "transition_before_ms" | "transition_after_ms"> {
  buffer: string;
  before: string;
  after: string;
}

export function toForm(settings: LiveSettings): LiveSettingsForm {
  const { transition_before, transition_after, record, record_format, record_bitrate_kbps, dj_jingles } = settings;
  return {
    transition_before,
    transition_after,
    record,
    record_format,
    record_bitrate_kbps,
    dj_jingles,
    buffer: String(settings.buffer_ms / 1000),
    before: String(settings.transition_before_ms / 1000),
    after: String(settings.transition_after_ms / 1000),
  };
}

/** `null` when the input is not a number of seconds within the range. */
export function parseSeconds(input: string, { min, max }: { min: number; max: number }) {
  const value = Number(input);
  return input.trim() !== "" && value >= min && value <= max ? value : null;
}

/** The request, or `null` when a length in use is wrong. Unused lengths keep their saved value. */
export function toRequest(form: LiveSettingsForm, saved: LiveSettings): SaveLiveSettings | null {
  const { buffer: _buffer, before: _before, after: _after, ...rest } = form;
  const buffer = parseSeconds(form.buffer, BUFFER_RANGE);
  const before = form.transition_before ? parseSeconds(form.before, TRANSITION_RANGE) : null;
  const after = form.transition_after ? parseSeconds(form.after, TRANSITION_RANGE) : null;
  if (buffer === null) return null;
  if ((form.transition_before && before === null) || (form.transition_after && after === null)) return null;
  return {
    ...rest,
    enabled: saved.enabled,
    buffer_ms: Math.round(buffer * 1000),
    transition_before_ms: before === null ? saved.transition_before_ms : Math.round(before * 1000),
    transition_after_ms: after === null ? saved.transition_after_ms : Math.round(after * 1000),
  };
}

export function isChanged(request: SaveLiveSettings, saved: LiveSettings) {
  return (Object.keys(request) as (keyof SaveLiveSettings)[]).some((key) => request[key] !== saved[key]);
}
