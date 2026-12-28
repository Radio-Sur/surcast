import { useTranslation } from "react-i18next";
import { usePeriodText } from "@/hooks/use-period-text";
import type { Playlist } from "@/types";
import type { RuleSettings } from "@/types/blocks";
import { HOURLY } from "./rule-form";

export const DAY_KEYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] as const;

/** `06:00:00` → `6:00` */
const shortTime = (time: string) => time.slice(0, 5).replace(/^0/, "");

const lowerFirst = (text: string) => text.charAt(0).toLowerCase() + text.slice(1);

/** Returns a function naming weekdays; empty for every day. */
export function useDaysText() {
  const { t } = useTranslation(["tts-rules", "schedule"]);
  return (days: number[]) => {
    if (days.length === 0 || days.length === 7) return "";
    const weekend = days.filter((day) => day >= 5).length;
    if (weekend === 0 && days.length === 5) return t("summary_weekdays");
    if (weekend === 2 && days.length === 2) return t("summary_weekend");
    const names = [...days].sort((a, b) => a - b).map((day) => t(`schedule:day_${DAY_KEYS[day]}`));
    return t("summary_days", { days: names.join(", ") });
  };
}

/** Returns a function describing when and where a rule plays, in one sentence. */
export function useRuleSummary(playlists: Playlist[]) {
  const { t, i18n } = useTranslation(["tts-rules", "schedule", "calendar"]);
  const list = new Intl.ListFormat(i18n.language, { type: "conjunction" });
  const describeDays = useDaysText();
  const describePeriod = usePeriodText();

  const describeClock = ({ trigger, times, every_minutes, mode }: RuleSettings) => {
    const ending = t(`summary_clock_${mode}`);
    if (trigger === "interval") {
      const every =
        every_minutes % 60 === 0
          ? t("summary_every_hours", { count: every_minutes / 60 })
          : t("summary_every_minutes", { count: every_minutes });
      return `${every}, ${ending}`;
    }
    const shown = new Set(times.map((time) => time.slice(0, 5)));
    const hourly = shown.size === HOURLY.length && HOURLY.every((time) => shown.has(time));
    const at = hourly ? t("summary_hourly") : t("summary_schedule", { times: list.format(times.map(shortTime)) });
    return `${at}, ${ending}`;
  };

  const describeTrigger = (rule: RuleSettings) => {
    const { trigger, placement } = rule;
    if (trigger === "schedule" || trigger === "interval") return describeClock(rule);
    const overBlock = rule.mode === "overlay" && rule.overlay_target === "block";
    const kinds = { insert: "summary", overlay: "summary_over", bridge: "summary_bridge" } as const;
    const kind = kinds[overBlock ? "insert" : rule.mode];

    const playlist = playlists.find((p) => p.id === rule.playlist_id)?.name ?? "…";
    let place: string;
    if (trigger !== "song") {
      place = t(`${kind}_${trigger}_${placement}`, { playlist });
    } else {
      place =
        rule.every_n > 1
          ? t(`${kind}_song_${placement}_nth`, { count: rule.every_n, ordinal: true })
          : t(`${kind}_song_${placement}`);
      if (rule.playlist_id) place += ` ${t("summary_from_playlist", { playlist })}`;
    }
    return overBlock ? t("summary_over_block", { place: lowerFirst(place) }) : place;
  };

  return (rule: RuleSettings) => {
    const conditions = (["title", "artist", "album"] as const)
      .filter((field) => rule[`match_${field}`])
      .map((field) => t(`summary_match_${field}`, { value: rule[`match_${field}`] }));
    const window =
      rule.window_start && rule.window_end ? `${shortTime(rule.window_start)}-${shortTime(rule.window_end)}` : "";
    return [
      describeTrigger(rule),
      conditions.length > 0 && t("summary_match", { conditions: list.format(conditions) }),
      [describeDays(rule.days), window].filter(Boolean).join(" "),
      rule.holiday_rule !== "any" && t(`calendar:summary_${rule.holiday_rule}`),
      describePeriod(rule),
      rule.keep_in_recordings && t("summary_keep_in_recordings"),
    ]
      .filter(Boolean)
      .join(", ");
  };
}
