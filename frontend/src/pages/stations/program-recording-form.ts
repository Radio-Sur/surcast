import type { ProgramRecordingSettings } from "@/types/program-recording";

export const SEGMENT_MINUTES = [15, 30, 60, 120, 180];

/** The highest values the server accepts. */
export const LIMITS = { keep_days: 36_500, max_gb: 1_000_000 };

/** What FLAC makes of common programs. It depends on the audio. */
const LOSSLESS_KBPS = 900;

export function bytesPerDay(bitrateKbps: number, lossless: boolean) {
  return ((lossless ? LOSSLESS_KBPS : bitrateKbps) * 1000 * 24 * 60 * 60) / 8;
}

/** The limits as they are typed. */
export interface ProgramRecordingForm extends Omit<ProgramRecordingSettings, "keep_days" | "max_gb"> {
  keep_days: string;
  max_gb: string;
}

export function parseLimit(text: string, max: number) {
  const value = Number(text);
  return text.trim() !== "" && Number.isInteger(value) && value >= 0 && value <= max ? value : null;
}

export function toForm(settings: ProgramRecordingSettings): ProgramRecordingForm {
  const { enabled, format, bitrate_kbps, segment_minutes, keep_days, max_gb } = settings;
  return {
    enabled,
    format,
    bitrate_kbps,
    segment_minutes,
    keep_days: String(keep_days),
    max_gb: String(max_gb),
  };
}

/** `null` while a limit is not a usable number. */
export function toRequest(form: ProgramRecordingForm): ProgramRecordingSettings | null {
  const keep_days = parseLimit(form.keep_days, LIMITS.keep_days);
  const max_gb = parseLimit(form.max_gb, LIMITS.max_gb);
  return keep_days === null || max_gb === null ? null : { ...form, keep_days, max_gb };
}

export function isChanged(request: ProgramRecordingSettings, saved: ProgramRecordingSettings) {
  return (Object.keys(request) as (keyof ProgramRecordingSettings)[]).some((key) => request[key] !== saved[key]);
}
