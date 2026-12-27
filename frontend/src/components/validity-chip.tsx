import Chip from "@mui/material/Chip";
import { useTranslation } from "react-i18next";
import { displayDate } from "@/lib/format-date-time";
import { validityState } from "@/lib/validity";
import type { Validity } from "@/types/calendar";

/** Marks what is expired or not valid yet. Shows nothing for the rest. */
export function ValidityChip({ dates }: { dates: Validity }) {
  const { t, i18n } = useTranslation("calendar");
  const state = validityState(dates);
  if (state === "valid") return null;
  const date = state === "expired" ? dates.valid_until : dates.valid_from;
  return (
    <Chip
      size="small"
      variant="outlined"
      color={state === "expired" ? "warning" : "info"}
      label={t(state)}
      title={t(`${state}_hint`, { date: date && displayDate(date, i18n.language) })}
      sx={{ height: 20, flexShrink: 0 }}
    />
  );
}
