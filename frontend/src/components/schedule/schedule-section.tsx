import {
  Alert,
  Box,
  Button,
  Dialog,
  DialogActions,
  DialogContent,
  DialogContentText,
  DialogTitle,
} from "@mui/material";
import { useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ErrorDetails } from "@/components/error-details";
import { useHolidays } from "@/hooks/use-holidays";
import { useDeleteScheduleEvent, useScheduleEvents } from "@/hooks/use-schedule-events";
import { formatDate } from "@/lib/format-date-time";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist, ScheduleEvent } from "@/types";
import { ScheduleCalendar } from "./schedule-calendar";
import { ScheduleEventDialog } from "./schedule-event-dialog";
import { ScheduleEventList } from "./schedule-event-list";
import { eventLabel, getWeekStart, timeToMinutes } from "./schedule-utils";
import { WeekNavigation } from "./week-navigation";

export function ScheduleSection({
  stationId,
  playlists,
  queueEndEstimate,
}: {
  stationId: string;
  playlists: Playlist[];
  queueEndEstimate?: string | null;
}) {
  const [weekStart, setWeekStart] = useState(() => getWeekStart(new Date()));
  const weekStartStr = formatDate(weekStart);
  const weekEndDate = new Date(weekStart);
  weekEndDate.setDate(weekEndDate.getDate() + 6);
  const weekEndStr = formatDate(weekEndDate);

  const { data: events, isLoading, isError, error } = useScheduleEvents(stationId, weekStartStr, weekEndStr);
  const { data: holidays = [] } = useHolidays(stationId);

  const [dialogOpen, setDialogOpen] = useState(false);
  const [editingEvent, setEditingEvent] = useState<ScheduleEvent | null>(null);
  /** The date of the event that was opened in the calendar. */
  const [occurrenceDate, setOccurrenceDate] = useState<string>();
  const [deleteConfirm, setDeleteConfirm] = useState<ScheduleEvent | null>(null);
  const [defaultDate, setDefaultDate] = useState<string>("");
  const [defaultStartTime, setDefaultStartTime] = useState<string>("09:00");
  const [dialogKey, setDialogKey] = useState(0);
  const { showError } = useSnackbar();
  const { t, i18n } = useTranslation();

  const deleteEvent = useDeleteScheduleEvent(stationId);

  const weekDates = useMemo(() => {
    return Array.from({ length: 7 }, (_, i) => {
      const d = new Date(weekStart);
      d.setDate(d.getDate() + i);
      return d;
    });
  }, [weekStart]);

  const queueEndMinutes = useMemo(() => {
    if (!queueEndEstimate) return null;
    const now = new Date();
    const currentMinutes = now.getHours() * 60 + now.getMinutes();
    const queueEndMinutesRaw = timeToMinutes(queueEndEstimate);
    return queueEndMinutesRaw < currentMinutes ? queueEndMinutesRaw + 24 * 60 : queueEndMinutesRaw;
  }, [queueEndEstimate]);

  const openCreateDialog = useCallback(
    (dayIdx?: number, hour?: number) => {
      setEditingEvent(null);
      const date = new Date(weekStart);
      if (dayIdx !== undefined) date.setDate(date.getDate() + dayIdx);
      setDefaultDate(formatDate(date));
      setDefaultStartTime(hour !== undefined ? `${hour.toString().padStart(2, "0")}:00` : "09:00");
      setDialogKey((k) => k + 1);
      setDialogOpen(true);
    },
    [weekStart],
  );

  const openEditDialog = useCallback((event: ScheduleEvent, date?: Date) => {
    setEditingEvent(event);
    setOccurrenceDate(date && formatDate(date));
    setDefaultDate(event.start_date);
    setDefaultStartTime(event.start_time);
    setDialogKey((k) => k + 1);
    setDialogOpen(true);
  }, []);

  const handleDelete = useCallback(async () => {
    if (!deleteConfirm) return;
    try {
      await deleteEvent.mutateAsync(deleteConfirm.id);
      setDeleteConfirm(null);
    } catch (err) {
      reportHttpError(showError, err, "Failed to delete event");
    }
  }, [deleteConfirm, deleteEvent, showError]);

  if (isError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(error);
            const server = serverMessage(error);
            return (
              <ErrorDetails
                title={server ?? "Failed to load schedule events"}
                details={{ ...info, message: server ?? "Failed to load schedule events" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  return (
    <Box>
      <WeekNavigation
        weekDates={weekDates}
        onPrevWeek={() => {
          const d = new Date(weekStart);
          d.setDate(d.getDate() - 7);
          setWeekStart(d);
        }}
        onNextWeek={() => {
          const d = new Date(weekStart);
          d.setDate(d.getDate() + 7);
          setWeekStart(d);
        }}
        onToday={() => setWeekStart(getWeekStart(new Date()))}
        onAddEvent={() => openCreateDialog()}
        t={t}
        i18n={i18n}
      />

      <ScheduleCalendar
        weekDates={weekDates}
        events={events}
        queueEndEstimate={queueEndEstimate}
        queueEndMinutes={queueEndMinutes}
        onCreateEvent={openCreateDialog}
        onEditEvent={openEditDialog}
        holidays={holidays}
      />

      <ScheduleEventList
        events={events}
        isLoading={isLoading}
        onEditEvent={(ev) => openEditDialog(ev)}
        onDeleteEvent={(ev) => setDeleteConfirm(ev)}
      />

      <ScheduleEventDialog
        key={dialogKey}
        open={dialogOpen}
        editingEvent={editingEvent}
        occurrenceDate={occurrenceDate}
        stationId={stationId}
        playlists={playlists}
        events={events}
        queueEndEstimate={queueEndEstimate}
        defaultDate={editingEvent ? editingEvent.start_date : defaultDate}
        defaultStartTime={editingEvent ? editingEvent.start_time : defaultStartTime}
        onClose={() => {
          setDialogOpen(false);
          setEditingEvent(null);
        }}
        onDelete={(event) => {
          setDialogOpen(false);
          setDeleteConfirm(event);
        }}
      />

      <Dialog open={!!deleteConfirm} onClose={() => setDeleteConfirm(null)}>
        <DialogTitle>{t("schedule:delete_title")}</DialogTitle>
        <DialogContent>
          <DialogContentText>
            {t("schedule:delete_message", {
              label: deleteConfirm && eventLabel(t, deleteConfirm),
            })}
            {deleteConfirm?.recurrence_type !== "none" && t("schedule:delete_recurring_note")}
          </DialogContentText>
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setDeleteConfirm(null)}>{t("common:cancel")}</Button>
          <Button onClick={handleDelete} color="error" disabled={deleteEvent.isPending}>
            {t("common:delete")}
          </Button>
        </DialogActions>
      </Dialog>
    </Box>
  );
}
