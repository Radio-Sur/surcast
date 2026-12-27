import { formatDate } from "@/lib/format-date-time";
import type { Validity } from "@/types/calendar";

export type ValidityState = "valid" | "upcoming" | "expired";

/** `date` is `YYYY-MM-DD`. */
export function validityState({ valid_from, valid_until }: Validity, date = formatDate(new Date())): ValidityState {
  if (valid_until && date > valid_until) return "expired";
  return valid_from && date < valid_from ? "upcoming" : "valid";
}

/** Whether the period ends before it begins. */
export function isValidityReversed({ valid_from, valid_until }: Validity) {
  return !!valid_from && !!valid_until && valid_until < valid_from;
}
