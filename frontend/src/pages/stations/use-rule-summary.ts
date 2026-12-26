import { useTranslation } from "react-i18next";
import type { Playlist } from "@/types";
import type { TtsRule } from "@/types/tts";
import { HOURLY } from "./tts-rule-form";

export const DAY_KEYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"] as const;

/** `06:00:00` → `6:00` */
const shortTime = (time: string) => time.slice(0, 5).replace(/^0/, "");

/** Returns a function describing a rule in one sentence. */
export function useRuleSummary(playlists: Playlist[]) {
  const { t, i18n } = useTranslation();
  const list = new Intl.ListFormat(i18n.language, { type: "conjunction" });

  const describeTrigger = (rule: TtsRule) => {
    const { trigger, placement } = rule;
    const playlist = playlists.find((p) => p.id === rule.playlist_id)?.name ?? "…";
    if (trigger === "schedule") {
      const times = new Set(rule.times.map((time) => time.slice(0, 5)));
      if (times.size === HOURLY.length && HOURLY.every((time) => times.has(time))) {
        return t("tts-rules:summary_hourly");
      }
      return t("tts-rules:summary_schedule", { times: list.format(rule.times.map(shortTime)) });
    }
    if (trigger !== "song") return t(`tts-rules:summary_${trigger}_${placement}`, { playlist });

    const songs =
      rule.every_n > 1
        ? t(`tts-rules:summary_song_${placement}_nth`, { count: rule.every_n, ordinal: true })
        : t(`tts-rules:summary_song_${placement}`);
    return rule.playlist_id ? `${songs} ${t("tts-rules:summary_from_playlist", { playlist })}` : songs;
  };

  const describeDays = (days: number[]) => {
    if (days.length === 0 || days.length === 7) return "";
    const weekend = days.filter((day) => day >= 5).length;
    if (weekend === 0 && days.length === 5) return t("tts-rules:summary_weekdays");
    if (weekend === 2 && days.length === 2) return t("tts-rules:summary_weekend");
    const names = [...days].sort((a, b) => a - b).map((day) => t(`schedule:day_${DAY_KEYS[day]}`));
    return t("tts-rules:summary_days", { days: names.join(", ") });
  };

  return (rule: TtsRule) => {
    const conditions = (["title", "artist", "album"] as const)
      .filter((field) => rule[`match_${field}`])
      .map((field) => t(`tts-rules:summary_match_${field}`, { value: rule[`match_${field}`] }));
    const window =
      rule.window_start && rule.window_end ? `${shortTime(rule.window_start)}-${shortTime(rule.window_end)}` : "";
    return [
      describeTrigger(rule),
      conditions.length > 0 && t("tts-rules:summary_match", { conditions: list.format(conditions) }),
      [describeDays(rule.days), window].filter(Boolean).join(" "),
    ]
      .filter(Boolean)
      .join(", ");
  };
}
