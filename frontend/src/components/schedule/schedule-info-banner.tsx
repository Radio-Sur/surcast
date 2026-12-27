import { Box, Skeleton, Typography } from "@mui/material";
import { useTranslation } from "react-i18next";
import { durationBetween, playingTime } from "@/components/queue";
import { programName, timeToMinutes } from "@/components/schedule/schedule-utils";
import { formatDate } from "@/lib/format-date-time";
import { takesPlaceOn } from "@/lib/holidays";
import type { QueueItem, ScheduleEntry } from "@/types";
import type { Holiday } from "@/types/calendar";

const DAY_LONG_KEYS = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

export function ScheduleInfoBanner({
  schedules,
  holidays = [],
  isLoading,
  upcoming,
  nowPlaying,
  elapsed,
}: {
  schedules: ScheduleEntry[] | undefined;
  holidays?: Holiday[];
  isLoading: boolean;
  upcoming: QueueItem[];
  nowPlaying: QueueItem | null;
  elapsed: number;
}) {
  const { t } = useTranslation();
  if (isLoading) return <Skeleton variant="rounded" height={80} sx={{ mb: 2 }} />;
  if (!schedules) return null;
  if (schedules.length === 0) {
    return (
      <Box
        sx={{ mb: 2, border: 1, borderColor: "divider", borderRadius: 2, bgcolor: "background.paper", px: 2, py: 1.25 }}
      >
        <Typography variant="caption" sx={{ fontWeight: 600, color: "text.secondary", letterSpacing: 0.5 }}>
          {t("schedule:banner_no_schedules")}
        </Typography>
        <Typography variant="body2" color="text.secondary">
          {t("schedule:banner_no_schedules_hint")}
        </Typography>
      </Box>
    );
  }

  const now = new Date();
  const dayIndex = (now.getDay() + 6) % 7;
  const currentMinutes = now.getHours() * 60 + now.getMinutes();

  /** Whether an occurrence begins that many days from today. */
  const beginsIn = (s: ScheduleEntry, days: number) => {
    const date = formatDate(new Date(now.getFullYear(), now.getMonth(), now.getDate() + days));
    return (
      s.day_of_week === (dayIndex + days + 7) % 7 &&
      !s.excluded_dates.includes(date) &&
      takesPlaceOn(s.holiday_rule, holidays, date)
    );
  };
  // Those for holidays only come before the rest.
  const byRule = (a: ScheduleEntry, b: ScheduleEntry) =>
    Number(b.holiday_rule === "only") - Number(a.holiday_rule === "only");

  const activeSchedule = schedules
    .filter((s) => {
      const startMinutes = timeToMinutes(s.start_time);
      const endMinutes = timeToMinutes(s.end_time);
      const overnight = endMinutes <= startMinutes;
      if (overnight && currentMinutes < endMinutes && beginsIn(s, -1)) return true;
      return currentMinutes >= startMinutes && (overnight || currentMinutes < endMinutes) && beginsIn(s, 0);
    })
    .sort(byRule)
    .at(0);

  const next = [0, 1, 2, 3, 4, 5, 6]
    .flatMap((days) =>
      schedules
        .filter((s) => s.id !== activeSchedule?.id && beginsIn(s, days))
        .filter((s) => days > 0 || timeToMinutes(s.start_time) > currentMinutes)
        .sort((a, b) => timeToMinutes(a.start_time) - timeToMinutes(b.start_time) || byRule(a, b))
        .map((schedule) => ({ schedule, days })),
    )
    .at(0);
  const nextSchedule = next?.schedule;
  const todaySchedules = schedules.filter((s) => beginsIn(s, 0));

  const upcomingTotalSeconds = playingTime(upcoming);
  const remainingCurrent = nowPlaying ? Math.max(0, nowPlaying.duration - elapsed) : 0;
  const queueEndDate = new Date(Date.now() + (remainingCurrent + upcomingTotalSeconds) * 1000);
  const queueEndHour = queueEndDate.getHours().toString().padStart(2, "0");
  const queueEndMinute = queueEndDate.getMinutes().toString().padStart(2, "0");
  const queueEndMinutesTotal = queueEndDate.getHours() * 60 + queueEndDate.getMinutes();
  const queueEndWrapped = queueEndMinutesTotal < currentMinutes ? queueEndMinutesTotal + 24 * 60 : queueEndMinutesTotal;

  const nextDayDiff = next?.days ?? 0;
  const nextDayName =
    nextSchedule && nextDayDiff > 0 ? t(`schedule:day_${DAY_LONG_KEYS[nextSchedule.day_of_week]}`) : null;

  const queueOverlapsNext =
    nextSchedule?.start_mode === "queue" &&
    ((nextDayDiff === 0 && queueEndWrapped > timeToMinutes(nextSchedule.start_time)) ||
      (nextDayDiff === 1 && queueEndWrapped > 1440 && queueEndMinutesTotal > timeToMinutes(nextSchedule.start_time)));

  return (
    <Box
      sx={{
        mb: 2,
        border: 1,
        borderColor: activeSchedule ? "primary.main" : "divider",
        borderRadius: 2,
        bgcolor: activeSchedule ? "primary.main" : "background.paper",
        color: activeSchedule ? "primary.contrastText" : "text.primary",
        overflow: "hidden",
      }}
    >
      <Box sx={{ px: 2, py: 1.25 }}>
        {activeSchedule ? (
          <>
            <Box sx={{ display: "flex", alignItems: "center", gap: 0.5, mb: 0.25 }}>
              <Box
                sx={{
                  width: 6,
                  height: 6,
                  borderRadius: "50%",
                  bgcolor: "primary.contrastText",
                  flexShrink: 0,
                }}
              />
              <Typography variant="caption" sx={{ opacity: 0.8, fontWeight: 600 }}>
                {t("schedule:banner_now_playing")}
              </Typography>
            </Box>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {programName(t, activeSchedule)}
              {" · "}
              {durationBetween(activeSchedule.start_time, activeSchedule.end_time)}
              {" · "}
              {t("schedule:banner_ends_at", { time: activeSchedule.end_time })}
            </Typography>
            <Typography variant="caption" sx={{ opacity: 0.75 }}>
              {t("schedule:banner_queue_ends", { hour: queueEndHour, minute: queueEndMinute })}
            </Typography>
          </>
        ) : nextSchedule ? (
          <>
            <Typography variant="caption" sx={{ fontWeight: 600, color: "text.secondary", letterSpacing: 0.5 }}>
              {t("schedule:banner_next_scheduled")}
            </Typography>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {programName(t, nextSchedule)}
              {nextDayName ? ` · ${nextDayName}` : ""} {t("schedule:banner_at", { time: nextSchedule.start_time })}
              {" · "}
              {durationBetween(nextSchedule.start_time, nextSchedule.end_time)}
            </Typography>
            {queueOverlapsNext ? (
              <Typography variant="caption" color="warning.main" sx={{ display: "block", mt: 0.25 }}>
                {t("schedule:banner_overlap_warning", { hour: queueEndHour, minute: queueEndMinute })}
              </Typography>
            ) : (
              <Typography variant="caption" color="text.secondary">
                {t("schedule:banner_ends_at", { time: nextSchedule.end_time })}
              </Typography>
            )}
          </>
        ) : todaySchedules.length > 0 ? (
          <Typography variant="body2" color="text.secondary">
            {t("schedule:banner_all_ended")}
          </Typography>
        ) : (
          <Typography variant="body2" color="text.secondary">
            {t("schedule:banner_no_upcoming")}
          </Typography>
        )}
      </Box>
    </Box>
  );
}
