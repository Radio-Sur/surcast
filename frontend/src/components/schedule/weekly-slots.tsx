import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import IconButton from "@mui/material/IconButton";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { displayDate, formatDate } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import type { ScheduleEntry } from "@/types";
import { DAY_LONG_KEYS, eventLabel, timeToMinutes } from "./schedule-utils";

/** What plays at the same time every week. */
export function WeeklySlots({
  schedules,
  error,
  onAdd,
  onEdit,
  onDelete,
}: {
  schedules: ScheduleEntry[] | undefined;
  error: unknown;
  onAdd: () => void;
  onEdit: (slot: ScheduleEntry) => void;
  onDelete: (slot: ScheduleEntry) => void;
}) {
  const { t, i18n } = useTranslation();
  const today = formatDate(new Date());

  return (
    <Box sx={{ mb: 3 }}>
      <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1, flexWrap: "wrap" }}>
        <Typography variant="h6">{t("schedule:weekly_title")}</Typography>
        <Button size="small" variant="contained" startIcon={<Add />} disabled={!schedules} onClick={onAdd}>
          {t("schedule:weekly_add")}
        </Button>
      </Box>
      <Typography variant="body2" color="text.secondary" sx={{ mb: 1 }}>
        {t("schedule:weekly_hint")}
      </Typography>

      {!schedules ? (
        error ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={56} />
        )
      ) : schedules.length > 0 ? (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, listStyle: "none", m: 0, p: 0 }}>
          {schedules.map((slot) => {
            const label = eventLabel(t, slot);
            const day = t(`schedule:day_${DAY_LONG_KEYS[slot.day_of_week]}`);
            const name = `${label}, ${day} ${slot.start_time}`;
            const skipped = slot.excluded_dates.filter((date) => date >= today);
            return (
              <Paper
                key={slot.id}
                component="li"
                aria-label={name}
                variant="outlined"
                sx={{ p: 1.5, borderRadius: 2, display: "flex", alignItems: "center", gap: 2 }}
              >
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <Typography variant="body2" sx={{ fontWeight: 600 }}>
                    {label}
                  </Typography>
                  <Typography variant="caption" color="text.secondary">
                    {t("schedule:event_info", { date: day, start: slot.start_time, end: slot.end_time })}
                    {slot.start_mode !== "queue" && ` · ${t(`schedule:start_mode_short_${slot.start_mode}`)}`}
                    {timeToMinutes(slot.end_time) < timeToMinutes(slot.start_time) &&
                      ` · ${t("common:continues_next_day")}`}
                    {slot.holiday_rule !== "any" && ` · ${t(`calendar:summary_${slot.holiday_rule}`)}`}
                    {skipped.length > 0 &&
                      ` · ${t("calendar:skipped_dates", {
                        dates: skipped.map((date) => displayDate(date, i18n.language)).join("; "),
                      })}`}
                  </Typography>
                </Box>
                <IconButton size="small" aria-label={t("auto-dj:edit_named", { name })} onClick={() => onEdit(slot)}>
                  <Edit fontSize="small" />
                </IconButton>
                <IconButton
                  size="small"
                  color="error"
                  aria-label={t("auto-dj:delete_named", { name })}
                  onClick={() => onDelete(slot)}
                >
                  <Delete fontSize="small" />
                </IconButton>
              </Paper>
            );
          })}
        </Box>
      ) : (
        <Typography variant="body2" color="text.secondary">
          {t("schedule:weekly_empty")}
        </Typography>
      )}
    </Box>
  );
}
