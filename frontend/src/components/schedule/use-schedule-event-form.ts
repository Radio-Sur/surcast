import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useCreateScheduleEvent, useUpdateScheduleEvent } from "@/hooks/use-schedule-events";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist, RecurrenceType, ScheduleEvent, SlotProgram } from "@/types";
import type { HolidayRule } from "@/types/calendar";
import {
  computeConflictInfo,
  isActiveEvent as computeIsActiveEvent,
  isAddingToPast as computeIsAddingToPast,
  isPastEvent as computeIsPastEvent,
  minutesToTime,
  queueRunsPast,
  timeToMinutes,
} from "./schedule-utils";
import { DEFAULT_PROGRAM, programError, programOf, programPayload } from "./slot-program";

interface FormState extends SlotProgram {
  start_date: string;
  start_time: string;
  end_time: string;
  recurrence_type: RecurrenceType;
  recurrence_interval: number | null;
  recurrence_days: number[] | null;
  recurrence_end_date: string | null;
  recurrence_count: number | null;
  holiday_rule: HolidayRule;
  title: string | null;
}

const defaultFormState: FormState = {
  ...DEFAULT_PROGRAM,
  start_date: "",
  start_time: "09:00",
  end_time: "10:00",
  recurrence_type: "none",
  recurrence_interval: null,
  recurrence_days: null,
  recurrence_end_date: null,
  recurrence_count: null,
  holiday_rule: "any",
  title: null,
};

interface UseScheduleEventFormProps {
  open: boolean;
  editingEvent: ScheduleEvent | null;
  stationId: string;
  playlists: Playlist[];
  events: ScheduleEvent[] | undefined;
  queueEndEstimate?: string | null;
  defaultDate?: string;
  defaultStartTime?: string;
  onClose: () => void;
  onDelete: (event: ScheduleEvent) => void;
}

export function useScheduleEventForm({
  open,
  editingEvent,
  stationId,
  playlists,
  events,
  queueEndEstimate,
  defaultDate,
  defaultStartTime,
  onClose,
}: UseScheduleEventFormProps) {
  const [form, setForm] = useState<FormState>({ ...defaultFormState });
  const [error, setError] = useState<string | null>(null);
  const { showError } = useSnackbar();
  const { t } = useTranslation();
  const createEvent = useCreateScheduleEvent(stationId);
  const updateEvent = useUpdateScheduleEvent(stationId);

  useEffect(() => {
    if (!open) return;
    if (editingEvent) {
      setForm({
        ...programOf(editingEvent),
        start_date: editingEvent.start_date,
        start_time: editingEvent.start_time,
        end_time: editingEvent.end_time,
        recurrence_type: editingEvent.recurrence_type,
        recurrence_interval: editingEvent.recurrence_interval,
        recurrence_days: editingEvent.recurrence_days,
        recurrence_end_date: editingEvent.recurrence_end_date,
        recurrence_count: editingEvent.recurrence_count,
        holiday_rule: editingEvent.holiday_rule,
        title: editingEvent.title,
      });
    } else {
      setForm({
        ...defaultFormState,
        start_date: defaultDate || "",
        start_time: defaultStartTime || "09:00",
        end_time: (() => {
          if (!defaultStartTime) return "10:00";
          const [h] = defaultStartTime.split(":").map(Number);
          return `${((h + 1) % 24).toString().padStart(2, "0")}:00`;
        })(),
      });
    }
    setError(null);
  }, [open, editingEvent, defaultDate, defaultStartTime]);

  const selectedPlaylist = useMemo(
    () => playlists.find((p) => p.id === form.playlist_id),
    [playlists, form.playlist_id],
  );

  const isChart = form.source_type === "playlist" && selectedPlaylist?.mode === "chart";
  // After a chart AutoDJ plays until the end of the event, whatever its order.
  const endTimeAutoCalc = form.source_type === "playlist" && !form.auto_dj_mode && !isChart;
  const formOvernight = timeToMinutes(form.end_time) <= timeToMinutes(form.start_time);

  useEffect(() => {
    if (endTimeAutoCalc && selectedPlaylist) {
      const startMinutes = timeToMinutes(form.start_time);
      const durMinutes = Math.ceil(selectedPlaylist.total_duration_seconds / 60);
      setForm((prev) => ({ ...prev, end_time: minutesToTime(startMinutes + durMinutes) }));
    }
  }, [endTimeAutoCalc, selectedPlaylist, form.start_time]);

  const isPastEvent = editingEvent ? computeIsPastEvent(editingEvent) : false;
  const isActiveEvent = editingEvent ? computeIsActiveEvent(editingEvent) : false;
  const isReadOnly = isPastEvent || isActiveEvent;
  const isAddingToPast = computeIsAddingToPast(form.start_date, form.start_time, editingEvent);

  const startsLate =
    form.start_mode === "queue" && !isReadOnly && queueRunsPast(queueEndEstimate, form.start_date, form.start_time);
  const conflictInfo = isReadOnly ? null : computeConflictInfo(events, form, editingEvent);

  const handleSave = useCallback(async () => {
    setError(null);
    if (!form.start_date || !form.start_time || !form.end_time) {
      setError(t("schedule:dialog_validation_required"));
      return;
    }

    if (form.end_time === form.start_time) {
      setError(t("schedule:dialog_validation_end_time"));
      return;
    }

    const problem = programError(form);
    if (problem) {
      setError(t(`schedule:${problem}`));
      return;
    }

    if (conflictInfo && !conflictInfo.adjStart) {
      setError(t("schedule:dialog_validation_no_slot"));
      return;
    }

    const payload = {
      ...programPayload(form),
      start_date: form.start_date,
      start_time: conflictInfo?.adjStart ?? form.start_time,
      end_time: conflictInfo?.adjEnd ?? form.end_time,
      recurrence_type: form.recurrence_type,
      recurrence_interval: form.recurrence_interval,
      recurrence_days: form.recurrence_days,
      recurrence_end_date: form.recurrence_end_date,
      recurrence_count: form.recurrence_count,
      holiday_rule: form.holiday_rule,
      title: form.title || null,
    };

    try {
      if (editingEvent) {
        await updateEvent.mutateAsync({ id: editingEvent.id, data: payload });
      } else {
        await createEvent.mutateAsync(payload);
      }
      onClose();
    } catch (err: unknown) {
      reportHttpError(showError, err, "Failed to save the event");
    }
  }, [form, editingEvent, conflictInfo, t, updateEvent, createEvent, onClose, showError]);

  return {
    form,
    setForm,
    error,
    setError,
    selectedPlaylist,
    endTimeAutoCalc,
    formOvernight,
    isPastEvent,
    isActiveEvent,
    isReadOnly,
    isAddingToPast,
    startsLate,
    conflictInfo,
    handleSave,
    createPending: createEvent.isPending,
    updatePending: updateEvent.isPending,
  };
}
