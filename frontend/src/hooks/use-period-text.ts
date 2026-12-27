import { useTranslation } from "react-i18next";
import { displayDate } from "@/lib/format-date-time";
import type { Validity } from "@/types/calendar";

/** Returns a function describing when something may be on air; empty without limits. */
export function usePeriodText() {
  const { t, i18n } = useTranslation("calendar");
  return ({ valid_from, valid_until }: Validity) => {
    const from = valid_from && displayDate(valid_from, i18n.language);
    const until = valid_until && displayDate(valid_until, i18n.language);
    if (from && until) return t("period", { from, until });
    if (from) return t("period_from", { date: from });
    return until ? t("period_until", { date: until }) : "";
  };
}
