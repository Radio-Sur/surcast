import type { TFunction } from "i18next";

export function formatListeningTime(t: TFunction<"stats">, seconds: number): string {
  if (seconds < 60) return t("time_seconds", { seconds: Math.round(seconds) });
  const minutes = Math.round(seconds / 60);
  return minutes < 60
    ? t("time_minutes", { minutes })
    : t("time_hours", { hours: Math.floor(minutes / 60), minutes: minutes % 60 });
}

/** The start of a local calendar day (`YYYY-MM-DD`), `offset` days later. */
export function dayStart(day: string, offset = 0): string {
  const [year, month, date] = day.split("-").map(Number);
  return new Date(year, month - 1, date + offset).toISOString();
}
