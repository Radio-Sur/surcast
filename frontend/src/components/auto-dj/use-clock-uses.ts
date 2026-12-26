import { useTranslation } from "react-i18next";
import { useAutoFill } from "@/hooks/use-auto-fill";
import { useScheduleEvents } from "@/hooks/use-schedule-events";
import { useSchedules } from "@/hooks/use-schedules";
import { DAY_KEYS } from "@/pages/stations/use-rule-summary";

/** Returns a function naming everything that plays a clock. */
export function useClockUses(stationId: string) {
  const { t } = useTranslation();
  const { data: config } = useAutoFill(stationId);
  const { data: schedules } = useSchedules(stationId);
  const { data: events } = useScheduleEvents(stationId);

  return (clockId: string): string[] => [
    ...(config?.clock_id === clockId ? [t("auto-dj:title")] : []),
    ...(schedules ?? [])
      .filter((schedule) => schedule.clock_id === clockId)
      .map(({ day_of_week, start_time, end_time }) =>
        t("schedule:event_info", {
          date: t(`schedule:day_${DAY_KEYS[day_of_week]}`),
          start: start_time,
          end: end_time,
        }),
      ),
    ...(events ?? [])
      .filter((event) => event.clock_id === clockId)
      .map(
        (event) =>
          event.title ||
          t("schedule:event_info", { date: event.start_date, start: event.start_time, end: event.end_time }),
      ),
  ];
}
