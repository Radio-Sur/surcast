import { Warning } from "@mui/icons-material";
import Lock from "@mui/icons-material/Lock";
import { Alert, Box, Button, Chip, Dialog, DialogActions, DialogContent, DialogTitle, TextField } from "@mui/material";
import { useTranslation } from "react-i18next";
import { HolidayRuleField } from "@/components/holiday-rule-field";
import { usePermissions } from "@/hooks/use-permissions";
import { useUpdateScheduleEvent } from "@/hooks/use-schedule-events";
import { formatDate } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { RecurrencePicker } from "@/pages/stations/recurrence-picker";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist, ScheduleEvent } from "@/types";
import { OccurrenceAlert } from "./occurrence-alert";
import { eventLabel, fmtDuration } from "./schedule-utils";
import { SlotProgramFields } from "./slot-program-fields";
import { useScheduleEventForm } from "./use-schedule-event-form";

export function ScheduleEventDialog({
  open,
  editingEvent,
  occurrenceDate,
  stationId,
  playlists,
  events,
  queueEndEstimate,
  defaultDate,
  defaultStartTime,
  onClose,
  onDelete,
}: {
  open: boolean;
  editingEvent: ScheduleEvent | null;
  /** The date it was opened on in the calendar, `YYYY-MM-DD`. */
  occurrenceDate?: string;
  stationId: string;
  playlists: Playlist[];
  events: ScheduleEvent[] | undefined;
  queueEndEstimate?: string | null;
  defaultDate?: string;
  defaultStartTime?: string;
  onClose: () => void;
  onDelete: (event: ScheduleEvent) => void;
}) {
  const { t } = useTranslation();
  // The backend keeps holidays closed for demo accounts.
  const { isDemo } = usePermissions();
  const { showError } = useSnackbar();
  const updateEvent = useUpdateScheduleEvent(stationId);

  const {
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
    createPending,
    updatePending,
  } = useScheduleEventForm({
    open,
    editingEvent,
    stationId,
    playlists,
    events,
    queueEndEstimate,
    defaultDate,
    defaultStartTime,
    onClose,
    onDelete,
  });

  const handleSaveWrapper = async () => {
    await handleSave();
  };

  const canSkip =
    editingEvent &&
    occurrenceDate &&
    occurrenceDate >= formatDate(new Date()) &&
    (editingEvent.recurrence_type !== "none" || editingEvent.excluded_dates.includes(occurrenceDate));

  return (
    <Dialog open={open} onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>{editingEvent ? t("schedule:dialog_edit_title") : t("schedule:dialog_new_title")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          {canSkip && (
            <OccurrenceAlert
              excludedDates={editingEvent.excluded_dates}
              date={occurrenceDate}
              pending={updateEvent.isPending}
              onChange={(excluded_dates) =>
                updateEvent.mutate(
                  { id: editingEvent.id, data: { excluded_dates } },
                  {
                    onSuccess: onClose,
                    onError: (err) => reportHttpError(showError, err, "Failed to change the date"),
                  },
                )
              }
            />
          )}
          {isPastEvent && (
            <Alert severity="info" icon={<Lock fontSize="small" />}>
              {t("schedule:dialog_past_alert")}
            </Alert>
          )}
          {isActiveEvent && <Alert severity="info">{t("schedule:dialog_active_alert")}</Alert>}

          {endTimeAutoCalc && selectedPlaylist && (
            <Alert severity="warning">{t("schedule:dialog_auto_calc_alert")}</Alert>
          )}

          {startsLate && (
            <Alert severity="info" icon={<Warning fontSize="small" />}>
              {t("schedule:dialog_queue_end", { time: queueEndEstimate })}
            </Alert>
          )}
          {conflictInfo && !isReadOnly && (
            <Alert severity="info" icon={<Warning fontSize="small" />}>
              {conflictInfo.adjStart
                ? t("schedule:dialog_conflict_adjust", {
                    label: eventLabel(t, conflictInfo.conflict),
                    start: conflictInfo.conflict.start_time,
                    end: conflictInfo.conflict.end_time,
                    adjStart: conflictInfo.adjStart,
                    adjEnd: conflictInfo.adjEnd,
                  })
                : t("schedule:dialog_conflict_blocked", {
                    label: eventLabel(t, conflictInfo.conflict),
                  })}
            </Alert>
          )}

          <TextField
            label={t("schedule:dialog_title_optional")}
            size="small"
            value={form.title || ""}
            onChange={(e) => setForm({ ...form, title: e.target.value || null })}
            disabled={isReadOnly}
          />
          <TextField
            label={t("schedule:dialog_date")}
            type="date"
            size="small"
            value={form.start_date}
            onChange={(e) => setForm({ ...form, start_date: e.target.value })}
            slotProps={{ inputLabel: { shrink: true } }}
            disabled={isReadOnly}
          />
          <Box sx={{ display: "flex", gap: 2 }}>
            <TextField
              label={t("schedule:dialog_start")}
              type="time"
              size="small"
              value={form.start_time}
              onChange={(e) => setForm({ ...form, start_time: e.target.value })}
              slotProps={{ inputLabel: { shrink: true } }}
              sx={{ flex: 1 }}
              disabled={isReadOnly}
            />
            <TextField
              label={t("schedule:dialog_end")}
              type="time"
              size="small"
              value={form.end_time}
              onChange={(e) => setForm({ ...form, end_time: e.target.value })}
              slotProps={{
                inputLabel: { shrink: true },
                input: endTimeAutoCalc
                  ? {
                      readOnly: true,
                      startAdornment: <Lock sx={{ fontSize: 14, mr: 0.5, color: "text.disabled" }} />,
                    }
                  : undefined,
              }}
              sx={{ flex: 1 }}
              disabled={isReadOnly || endTimeAutoCalc}
              helperText={
                endTimeAutoCalc && selectedPlaylist
                  ? t("schedule:dialog_auto_calc_helper", {
                      duration: fmtDuration(selectedPlaylist.total_duration_seconds),
                    })
                  : undefined
              }
            />
          </Box>
          {formOvernight && !endTimeAutoCalc && (
            <Chip
              label={t("schedule:dialog_overnight_chip")}
              size="small"
              color="warning"
              sx={{ alignSelf: "flex-start" }}
            />
          )}

          <SlotProgramFields
            stationId={stationId}
            playlists={playlists}
            program={form}
            saved={editingEvent}
            startTime={form.start_time}
            readOnly={isReadOnly}
            onChange={(changed) => setForm({ ...form, ...changed })}
          />

          <RecurrencePicker
            value={form.recurrence_type}
            interval={form.recurrence_interval}
            days={form.recurrence_days}
            endDate={form.recurrence_end_date}
            count={form.recurrence_count}
            onChange={(field, val) => setForm({ ...form, [field]: val })}
          />

          {!isDemo && (
            <HolidayRuleField
              value={form.holiday_rule}
              hint={form.holiday_rule === "only" ? t("calendar:holiday_rule_only_hint") : undefined}
              disabled={isReadOnly}
              onChange={(holiday_rule) => setForm({ ...form, holiday_rule })}
            />
          )}

          {isAddingToPast && (
            <Alert severity="warning" icon={<Warning fontSize="small" />}>
              {t("schedule:dialog_past_add_warning")}
            </Alert>
          )}

          {error && (
            <Alert severity="error" onClose={() => setError(null)}>
              {error}
            </Alert>
          )}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        {editingEvent && (
          <Button color="error" onClick={() => onDelete(editingEvent)}>
            {t("common:delete")}
          </Button>
        )}
        <Button
          variant="contained"
          onClick={handleSaveWrapper}
          disabled={isReadOnly || isAddingToPast || createPending || updatePending}
        >
          {createPending || updatePending
            ? t("common:saving")
            : editingEvent
              ? t("schedule:dialog_update")
              : t("schedule:dialog_create")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
