import { useTranslation } from "react-i18next";
import { DAY_KEYS } from "@/pages/stations/use-rule-summary";
import type { Rotation } from "@/types/auto-dj";

/** `06:00:00` → `6:00` */
const shortTime = (time: string) => time.slice(0, 5).replace(/^0/, "");

/** Returns a function describing a rotation in one sentence. */
export function useRotationSummary() {
  const { t } = useTranslation(["auto-dj", "schedule"]);

  const describePace = ({ pace, every, minute_of_hour, playlist_name: playlist }: Rotation) => {
    if (pace === "songs") return t("summary_songs", { count: every, playlist });
    if (pace === "minutes") return t("summary_minutes", { count: every, playlist });
    if (minute_of_hour === 0) return t("summary_full_hour", { playlist });
    return t("summary_hourly", { minute: minute_of_hour, playlist });
  };

  const describeDays = (days: number[]) => {
    if (days.length === 0 || days.length === 7) return "";
    const weekend = days.filter((day) => day >= 5).length;
    if (weekend === 0 && days.length === 5) return t("summary_weekdays");
    if (weekend === 2 && days.length === 2) return t("summary_weekend");
    const names = [...days].sort((a, b) => a - b).map((day) => t(`schedule:day_${DAY_KEYS[day]}`));
    return t("summary_days", { days: names.join(", ") });
  };

  return (rotation: Rotation) => {
    const window =
      rotation.window_start && rotation.window_end
        ? `${shortTime(rotation.window_start)}-${shortTime(rotation.window_end)}`
        : "";
    const when = [describeDays(rotation.days), window].filter(Boolean).join(" ");
    return [describePace(rotation), when].filter(Boolean).join(", ");
  };
}
