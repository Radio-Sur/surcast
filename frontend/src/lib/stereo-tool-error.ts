import type { TFunction } from "i18next";

const CODES = ["missing", "license_key", "start", "ended", "stalled", "too_slow", "output"] as const;

/** Errors arrive as `code: detail`. */
export function stereoToolErrorText(t: TFunction<"stereo-tool">, error: string) {
  const separator = error.indexOf(": ");
  const code = CODES.find((c) => c === error.slice(0, separator));
  return code ? t(`error_${code}`, { detail: error.slice(separator + 2) }) : error;
}
