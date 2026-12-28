import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormHelperText from "@mui/material/FormHelperText";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { HolidayRuleField } from "@/components/holiday-rule-field";
import { usePermissions } from "@/hooks/use-permissions";
import { useCreateSchedule, useUpdateSchedule } from "@/hooks/use-schedules";
import { formatDate } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { DAY_KEYS } from "@/pages/stations/use-rule-summary";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist, ScheduleEntry } from "@/types";
import { OccurrenceAlert } from "./occurrence-alert";
import { DAY_LONG_KEYS, eventLabel, timeToMinutes, weeklyConflict } from "./schedule-utils";
import { DEFAULT_PROGRAM, programError, programOf, programPayload } from "./slot-program";
import { SlotProgramFields } from "./slot-program-fields";

/** Mount it to open it. */
export function WeeklySlotDialog({
  stationId,
  playlists,
  schedules,
  slot,
  date,
  onClose,
  onDelete,
}: {
  stationId: string;
  playlists: Playlist[];
  schedules: ScheduleEntry[];
  /** `null` creates one for each chosen day. */
  slot: ScheduleEntry | null;
  /** The date it was opened on in the calendar, `YYYY-MM-DD`. */
  date?: string;
  onClose: () => void;
  onDelete: (slot: ScheduleEntry) => void;
}) {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  // The backend keeps holidays closed for demo accounts.
  const { isDemo } = usePermissions();
  const titleId = useId();
  const daysId = useId();
  const create = useCreateSchedule(stationId);
  const update = useUpdateSchedule(stationId);

  const [days, setDays] = useState<number[]>(slot ? [slot.day_of_week] : []);
  const [hours, setHours] = useState({
    start_time: slot?.start_time ?? "09:00",
    end_time: slot?.end_time ?? "10:00",
    holiday_rule: slot?.holiday_rule ?? "any",
  });
  const [program, setProgram] = useState(slot ? programOf(slot) : DEFAULT_PROGRAM);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const { start_time, end_time, holiday_rule } = hours;
  const conflict = weeklyConflict(schedules, { ...hours, days }, slot);

  const handleSave = async () => {
    const problem =
      days.length === 0
        ? "weekly_days_required"
        : !start_time || !end_time
          ? "weekly_time_required"
          : start_time === end_time
            ? "dialog_validation_end_time"
            : programError(program);
    setError(problem && t(`schedule:${problem}`));
    if (problem) return;

    setSaving(true);
    try {
      const data = { ...hours, ...programPayload(program) };
      if (slot) {
        const day_of_week = days[0];
        const moved = day_of_week !== slot.day_of_week;
        await update.mutateAsync({
          id: slot.id,
          // Skipped dates fall on the former day.
          data: { ...data, day_of_week, ...(moved && { excluded_dates: [] }) },
        });
      } else {
        for (const day_of_week of [...days].sort((a, b) => a - b)) {
          await create.mutateAsync({ ...data, day_of_week });
          // When a later day is refused, saving again must not repeat this one.
          setDays((left) => left.filter((day) => day !== day_of_week));
        }
      }
      onClose();
    } catch (err) {
      reportHttpError(showError, err, "Failed to save the weekly slot");
      setSaving(false);
    }
  };

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(slot ? "schedule:weekly_edit_title" : "schedule:weekly_new_title")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          {slot && date && date >= formatDate(new Date()) && (
            <OccurrenceAlert
              excludedDates={slot.excluded_dates}
              date={date}
              pending={update.isPending}
              onChange={(excluded_dates) =>
                update.mutate(
                  { id: slot.id, data: { excluded_dates } },
                  {
                    onSuccess: onClose,
                    onError: (err) => reportHttpError(showError, err, "Failed to change the date"),
                  },
                )
              }
            />
          )}

          <Box role="group" aria-labelledby={daysId}>
            <Typography id={daysId} variant="body2" color="text.secondary" sx={{ mb: 1 }}>
              {t(slot ? "schedule:weekly_day" : "schedule:weekly_days")}
            </Typography>
            <ToggleButtonGroup
              size="small"
              fullWidth
              value={days}
              onChange={(_, chosen: number[]) => {
                if (!slot) return setDays(chosen);
                // A saved slot has one day: choosing another one moves it.
                const other = chosen.filter((day) => !days.includes(day));
                if (other.length > 0) setDays(other);
              }}
            >
              {DAY_KEYS.map((key, day) => (
                <ToggleButton
                  key={key}
                  value={day}
                  aria-label={t(`schedule:day_${DAY_LONG_KEYS[day]}`)}
                  sx={{ px: 0.5, textTransform: "none" }}
                >
                  {t(`schedule:day_${key}`)}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
            {!slot && <FormHelperText>{t("schedule:weekly_days_hint")}</FormHelperText>}
          </Box>

          <Box sx={{ display: "flex", gap: 2 }}>
            {(["start_time", "end_time"] as const).map((field) => (
              <TextField
                key={field}
                type="time"
                size="small"
                label={t(field === "start_time" ? "schedule:dialog_start" : "schedule:dialog_end")}
                value={hours[field]}
                onChange={(e) => setHours({ ...hours, [field]: e.target.value })}
                slotProps={{ inputLabel: { shrink: true } }}
                sx={{ flex: 1 }}
              />
            ))}
          </Box>
          {start_time && end_time && timeToMinutes(end_time) < timeToMinutes(start_time) && (
            <Chip
              label={t("schedule:dialog_overnight_chip")}
              size="small"
              color="warning"
              sx={{ alignSelf: "flex-start" }}
            />
          )}
          {conflict && (
            <Alert severity="warning">
              {t("schedule:weekly_conflict", {
                label: eventLabel(t, conflict),
                day: t(`schedule:day_${DAY_LONG_KEYS[conflict.day_of_week]}`),
                start: conflict.start_time,
                end: conflict.end_time,
              })}
            </Alert>
          )}

          <SlotProgramFields
            stationId={stationId}
            playlists={playlists}
            program={program}
            saved={slot}
            startTime={start_time}
            onChange={(changed) => setProgram({ ...program, ...changed })}
          />

          {!isDemo && (
            <HolidayRuleField
              value={holiday_rule}
              hint={holiday_rule === "only" ? t("calendar:holiday_rule_only_hint") : undefined}
              onChange={(rule) => setHours({ ...hours, holiday_rule: rule })}
            />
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
        {slot && (
          <Button color="error" onClick={() => onDelete(slot)}>
            {t("common:delete")}
          </Button>
        )}
        <Button variant="contained" onClick={handleSave} disabled={saving || !!conflict}>
          {t(saving ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
