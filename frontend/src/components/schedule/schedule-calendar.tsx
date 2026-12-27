import { Box, Paper, Tooltip, Typography } from "@mui/material";
import { useTranslation } from "react-i18next";
import { formatDate } from "@/lib/format-date-time";
import { holidaysOn } from "@/lib/holidays";
import type { ScheduleEvent } from "@/types";
import type { Holiday } from "@/types/calendar";
import { COLUMN_HEIGHT, eventLabel, HOUR_HEIGHT, HOURS, occurrenceOn, timeToMinutes } from "./schedule-utils";

function EventBlock({ event, skipped, onClick }: { event: ScheduleEvent; skipped: boolean; onClick: () => void }) {
  const { t } = useTranslation();
  const startMinutes = timeToMinutes(event.start_time);
  const rawEndMinutes = timeToMinutes(event.end_time);
  const endMinutes = rawEndMinutes <= startMinutes ? rawEndMinutes + 1440 : rawEndMinutes;
  const top = (startMinutes / 60) * HOUR_HEIGHT;
  const height = Math.max(((endMinutes - startMinutes) / 60) * HOUR_HEIGHT, 12);
  const label = eventLabel(t, event);

  return (
    <Tooltip
      title={
        <Box>
          <Typography variant="body2">{label}</Typography>
          <Typography variant="body2">
            {event.start_time} – {event.end_time}
          </Typography>
          {event.start_mode !== "queue" && (
            <Typography variant="body2">{t(`schedule:start_mode_short_${event.start_mode}`)}</Typography>
          )}
          {event.recurrence_type !== "none" && (
            <Typography variant="body2">{t(`schedule:recurrence_${event.recurrence_type}`)}</Typography>
          )}
          {event.holiday_rule !== "any" && (
            <Typography variant="body2">{t(`calendar:summary_${event.holiday_rule}`)}</Typography>
          )}
          {rawEndMinutes <= startMinutes && <Typography variant="body2">{t("common:continues_next_day")}</Typography>}
        </Box>
      }
      arrow
    >
      <Box
        onClick={(e) => {
          e.stopPropagation();
          onClick();
        }}
        sx={{
          position: "absolute",
          top,
          left: 1,
          right: 1,
          height,
          bgcolor: skipped ? "action.disabledBackground" : "primary.main",
          color: skipped ? "text.secondary" : "primary.contrastText",
          borderRadius: 0.5,
          px: 0.5,
          py: 0.25,
          cursor: "pointer",
          fontSize: "0.65rem",
          lineHeight: 1.2,
          overflow: "hidden",
          "&:hover": { opacity: 0.85 },
          zIndex: 1,
        }}
      >
        <Box component="span" sx={{ textDecoration: skipped ? "line-through" : undefined }}>
          {label}
        </Box>
        {skipped && (
          <Typography variant="caption" sx={{ fontSize: "0.55rem", display: "block", lineHeight: 1.2 }}>
            {t("calendar:skipped")}
          </Typography>
        )}
        {event.start_mode !== "queue" && (
          <Typography variant="caption" sx={{ fontSize: "0.55rem", opacity: 0.9, display: "block", lineHeight: 1.2 }}>
            {t(`schedule:start_mode_short_${event.start_mode}`)}
          </Typography>
        )}
        {rawEndMinutes <= startMinutes && (
          <Typography variant="caption" sx={{ fontSize: "0.55rem", opacity: 0.9, display: "block" }}>
            {t("common:continues_next_day")}
          </Typography>
        )}
        {event.recurrence_type !== "none" && (
          <Typography variant="caption" sx={{ fontSize: "0.55rem", opacity: 0.8, display: "block" }}>
            {t(`schedule:recurrence_${event.recurrence_type}`)}
          </Typography>
        )}
      </Box>
    </Tooltip>
  );
}

function TodayIndicators({
  queueEndEstimate,
  queueEndMinutes,
}: {
  queueEndEstimate: string | null | undefined;
  queueEndMinutes: number | null;
}) {
  const { t } = useTranslation();
  const now = new Date();
  const nowMinutes = now.getHours() * 60 + now.getMinutes();
  const nowTop = (nowMinutes / 60) * HOUR_HEIGHT;
  const queueEndMin = queueEndMinutes != null ? queueEndMinutes - (queueEndMinutes >= 1440 ? 1440 : 0) : null;
  const queueEndTop = queueEndMin != null ? (queueEndMin / 60) * HOUR_HEIGHT : null;

  return (
    <>
      <Box
        sx={{
          position: "absolute",
          top: nowTop,
          left: 0,
          right: 0,
          height: 2,
          bgcolor: "error.main",
          zIndex: 2,
          display: "flex",
          alignItems: "center",
        }}
      >
        <Typography
          variant="caption"
          sx={{
            fontSize: "0.55rem",
            color: "error.main",
            fontWeight: 700,
            bgcolor: "background.paper",
            px: 0.25,
            lineHeight: 1,
          }}
        >
          {t("schedule:calendar_now")}
        </Typography>
      </Box>
      {queueEndMin != null && queueEndMin > nowMinutes && (
        <Box
          sx={{
            position: "absolute",
            top: queueEndTop,
            left: 0,
            right: 0,
            height: 2,
            borderTop: "2px dashed",
            borderColor: "info.main",
            zIndex: 2,
            display: "flex",
            alignItems: "center",
          }}
        >
          <Typography
            variant="caption"
            sx={{
              fontSize: "0.55rem",
              color: "info.main",
              fontWeight: 700,
              bgcolor: "background.paper",
              px: 0.25,
              lineHeight: 1,
            }}
          >
            {t("schedule:calendar_queue_ends", { time: queueEndEstimate })}
          </Typography>
        </Box>
      )}
    </>
  );
}

const DAY_SHORT_KEYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/** What lies on top comes last: events for holidays only take the place of others, skipped ones play nothing. */
function layerOf({ event, state }: { event: ScheduleEvent; state: "on" | "skipped" }) {
  if (state === "skipped") return 0;
  return event.holiday_rule === "only" ? 2 : 1;
}

export function ScheduleCalendar({
  weekDates,
  events = [],
  holidays,
  queueEndEstimate,
  queueEndMinutes,
  onCreateEvent,
  onEditEvent,
}: {
  weekDates: Date[];
  events: ScheduleEvent[] | undefined;
  holidays: Holiday[];
  queueEndEstimate: string | null | undefined;
  queueEndMinutes: number | null;
  onCreateEvent: (dayIndex: number, hour: number) => void;
  /** With the date that was clicked. */
  onEditEvent: (event: ScheduleEvent, date: Date) => void;
}) {
  const { t } = useTranslation();
  return (
    <Paper variant="outlined" sx={{ borderRadius: 2, overflowX: "auto", mb: 3 }}>
      <Box sx={{ minWidth: 820 }}>
        <Box
          sx={{
            display: "grid",
            gridTemplateColumns: "65px repeat(7, 1fr)",
            borderBottom: "1px solid",
            borderColor: "divider",
          }}
        >
          <Box sx={{ borderRight: "1px solid", borderColor: "divider" }} />
          {weekDates.map((date, dayIndex) => {
            const today = date.toDateString() === new Date().toDateString();
            const names = holidaysOn(holidays, formatDate(date))
              .map((holiday) => holiday.name)
              .join(", ");
            return (
              <Box
                key={dayIndex}
                sx={{
                  textAlign: "center",
                  minWidth: 0,
                  py: 0.5,
                  borderLeft: dayIndex > 0 ? "1px solid" : undefined,
                  borderColor: "divider",
                  bgcolor: today ? "primary.main" : undefined,
                  color: today ? "primary.contrastText" : undefined,
                }}
              >
                <Typography variant="caption" sx={{ fontWeight: 600 }}>
                  {t(`schedule:day_${DAY_SHORT_KEYS[dayIndex]}`)}
                </Typography>
                <Typography variant="caption" sx={{ display: "block", fontWeight: 700 }}>
                  {date.getDate()}
                </Typography>
                {names && (
                  <Typography variant="caption" noWrap title={names} sx={{ display: "block", px: 0.5 }}>
                    {names}
                  </Typography>
                )}
              </Box>
            );
          })}
        </Box>

        <Box sx={{ display: "grid", gridTemplateColumns: "65px repeat(7, 1fr)" }}>
          <Box sx={{ borderRight: "1px solid", borderColor: "divider" }}>
            {HOURS.map((hour) => (
              <Box
                key={hour}
                sx={{
                  height: HOUR_HEIGHT,
                  borderBottom: "1px solid",
                  borderColor: "divider",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "center",
                  pr: 0.5,
                }}
              >
                <Typography variant="caption" color="text.secondary" sx={{ fontSize: "0.7rem", lineHeight: 1 }}>
                  {t("schedule:hour_label", { hour: hour.toString().padStart(2, "0") })}
                </Typography>
              </Box>
            ))}
          </Box>
          {weekDates.map((date, dayIndex) => {
            const today = date.toDateString() === new Date().toDateString();
            const dayEvents = events
              .flatMap((event) => {
                const state = occurrenceOn(event, date, holidays);
                return state ? [{ event, state }] : [];
              })
              .sort((a, b) => layerOf(a) - layerOf(b));

            return (
              <Box
                key={dayIndex}
                sx={{
                  borderLeft: dayIndex > 0 ? "1px solid" : undefined,
                  borderColor: "divider",
                  position: "relative",
                  bgcolor: today ? "action.hover" : undefined,
                }}
              >
                <Box
                  sx={{ position: "relative", height: COLUMN_HEIGHT, cursor: "pointer" }}
                  onClick={(e) => {
                    const rect = e.currentTarget.getBoundingClientRect();
                    const y = e.clientY - rect.top;
                    const hour = Math.floor(y / HOUR_HEIGHT);
                    onCreateEvent(dayIndex, hour);
                  }}
                >
                  {HOURS.map((hour) => (
                    <Box
                      key={hour}
                      sx={{
                        height: HOUR_HEIGHT,
                        borderBottom: "1px solid",
                        borderColor: "divider",
                        opacity: 0.5,
                      }}
                    />
                  ))}

                  {today && <TodayIndicators queueEndEstimate={queueEndEstimate} queueEndMinutes={queueEndMinutes} />}
                  {dayEvents.map(({ event, state }) => (
                    <EventBlock
                      key={event.id}
                      event={event}
                      skipped={state === "skipped"}
                      onClick={() => onEditEvent(event, date)}
                    />
                  ))}
                </Box>
              </Box>
            );
          })}
        </Box>
      </Box>
    </Paper>
  );
}
