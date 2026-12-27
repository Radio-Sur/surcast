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
import { useDeleteSchedule, useSchedules } from "@/hooks/use-schedules";
import { formatDate } from "@/lib/format-date-time";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist, ScheduleEntry, ScheduleEvent } from "@/types";
import { ScheduleCalendar } from "./schedule-calendar";
import { ScheduleEventDialog } from "./schedule-event-dialog";
import { ScheduleEventList } from "./schedule-event-list";
import { DAY_LONG_KEYS, eventLabel, getWeekStart, timeToMinutes } from "./schedule-utils";
import { WeekNavigation } from "./week-navigation";
import { WeeklySlotDialog } from "./weekly-slot-dialog";
import { WeeklySlots } from "./weekly-slots";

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
  const { data: schedules, error: schedulesError } = useSchedules(stationId);
  const { data: holidays = [] } = useHolidays(stationId);

  const [dialogOpen, setDialogOpen] = useState(false);
  const [editingEvent, setEditingEvent] = useState<ScheduleEvent | null>(null);
  /** The date of the event that was opened in the calendar. */
  const [occurrenceDate, setOccurrenceDate] = useState<string>();
  const [deleteConfirm, setDeleteConfirm] = useState<ScheduleEvent | null>(null);
  const [defaultDate, setDefaultDate] = useState<string>("");
  const [defaultStartTime, setDefaultStartTime] = useState<string>("09:00");
  const [dialogKey, setDialogKey] = useState(0);
  /** The weekly slot in the dialog; without one a new one is made. */
  const [weekly, setWeekly] = useState<{ slot: ScheduleEntry | null; date?: string } | null>(null);
  const [deletingSlot, setDeletingSlot] = useState<ScheduleEntry | null>(null);
  const { showError } = useSnackbar();
  const { t, i18n } = useTranslation();

  const deleteEvent = useDeleteScheduleEvent(stationId);
  const deleteSlot = useDeleteSchedule(stationId);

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
        schedules={schedules}
        queueEndEstimate={queueEndEstimate}
        queueEndMinutes={queueEndMinutes}
        onCreateEvent={openCreateDialog}
        onEditEvent={openEditDialog}
        onEditSchedule={(slot, date) => setWeekly({ slot, date: formatDate(date) })}
        holidays={holidays}
      />

      <ScheduleEventList
        events={events}
        isLoading={isLoading}
        onEditEvent={(ev) => openEditDialog(ev)}
        onDeleteEvent={(ev) => setDeleteConfirm(ev)}
      />

      <WeeklySlots
        schedules={schedules}
        error={schedulesError}
        onAdd={() => setWeekly({ slot: null })}
        onEdit={(slot) => setWeekly({ slot })}
        onDelete={setDeletingSlot}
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

      {weekly && (
        <WeeklySlotDialog
          stationId={stationId}
          playlists={playlists}
          schedules={schedules ?? []}
          slot={weekly.slot}
          date={weekly.date}
          onClose={() => setWeekly(null)}
          onDelete={(slot) => {
            setWeekly(null);
            setDeletingSlot(slot);
          }}
        />
      )}

      {deletingSlot && (
        <ConfirmDialog
          title={t("schedule:weekly_delete_title")}
          message={t("schedule:weekly_delete_message", {
            label: eventLabel(t, deletingSlot),
            day: t(`schedule:day_${DAY_LONG_KEYS[deletingSlot.day_of_week]}`),
            start: deletingSlot.start_time,
            end: deletingSlot.end_time,
          })}
          confirmLabel={t(deleteSlot.isPending ? "common:deleting" : "common:delete")}
          pending={deleteSlot.isPending}
          onConfirm={() =>
            deleteSlot.mutate(deletingSlot.id, {
              onSuccess: () => setDeletingSlot(null),
              onError: (err) => reportHttpError(showError, err, "Failed to delete the weekly slot"),
            })
          }
          onClose={() => setDeletingSlot(null)}
        />
      )}
    </Box>
  );
}
