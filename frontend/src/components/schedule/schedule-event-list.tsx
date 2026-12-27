import { Delete, Edit } from "@mui/icons-material";
import { Box, IconButton, Paper, Typography } from "@mui/material";
import { useTranslation } from "react-i18next";
import { displayDate, formatDate } from "@/lib/format-date-time";
import type { ScheduleEvent } from "@/types";
import { eventLabel, timeToMinutes } from "./schedule-utils";

export function ScheduleEventList({
  events,
  isLoading,
  onEditEvent,
  onDeleteEvent,
}: {
  events?: ScheduleEvent[];
  isLoading: boolean;
  onEditEvent: (ev: ScheduleEvent) => void;
  onDeleteEvent: (ev: ScheduleEvent) => void;
}) {
  const { t, i18n } = useTranslation();
  const today = formatDate(new Date());

  return (
    <Box sx={{ mb: 3 }}>
      <Typography variant="h6" sx={{ mb: 1 }}>
        {t("schedule:scheduled_events")}
      </Typography>
      {isLoading ? (
        <Typography variant="body2" color="text.secondary">
          {t("common:loading")}
        </Typography>
      ) : events && events.length > 0 ? (
        <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
          {events.map((ev) => {
            const label = eventLabel(t, ev);
            const isOvernight = timeToMinutes(ev.end_time) <= timeToMinutes(ev.start_time);
            const skipped = ev.excluded_dates.filter((date) => date >= today);
            return (
              <Paper
                key={ev.id}
                variant="outlined"
                sx={{ p: 1.5, borderRadius: 2, display: "flex", alignItems: "center", gap: 2 }}
              >
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <Typography variant="body2" sx={{ fontWeight: 600 }}>
                    {label}
                  </Typography>
                  <Typography variant="caption" color="text.secondary">
                    {t("schedule:event_info", { date: ev.start_date, start: ev.start_time, end: ev.end_time })}
                    {ev.recurrence_type !== "none" && ` · ${t(`schedule:recurrence_${ev.recurrence_type}`)}`}
                    {ev.start_mode !== "queue" && ` · ${t(`schedule:start_mode_short_${ev.start_mode}`)}`}
                    {isOvernight && ` · ${t("common:continues_next_day")}`}
                    {ev.holiday_rule !== "any" && ` · ${t(`calendar:summary_${ev.holiday_rule}`)}`}
                    {skipped.length > 0 &&
                      ` · ${t("calendar:skipped_dates", {
                        dates: skipped.map((date) => displayDate(date, i18n.language)).join("; "),
                      })}`}
                  </Typography>
                </Box>
                <IconButton
                  size="small"
                  aria-label={t("auto-dj:edit_named", { name: label })}
                  onClick={() => onEditEvent(ev)}
                >
                  <Edit fontSize="small" />
                </IconButton>
                <IconButton
                  size="small"
                  aria-label={t("auto-dj:delete_named", { name: label })}
                  onClick={() => onDeleteEvent(ev)}
                  color="error"
                >
                  <Delete fontSize="small" />
                </IconButton>
              </Paper>
            );
          })}
        </Box>
      ) : (
        <Typography variant="body2" color="text.secondary">
          {t("schedule:empty_week")}
        </Typography>
      )}
    </Box>
  );
}
