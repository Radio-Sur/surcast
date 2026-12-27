import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import { useTranslation } from "react-i18next";
import { useUpdateScheduleEvent } from "@/hooks/use-schedule-events";
import { displayDate } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { ScheduleEvent } from "@/types";

/** Skips one date of an event, or brings it back. */
export function OccurrenceAlert({
  stationId,
  event,
  date,
  onChanged,
}: {
  stationId: string;
  event: ScheduleEvent;
  /** `YYYY-MM-DD` */
  date: string;
  onChanged: () => void;
}) {
  const { t, i18n } = useTranslation("calendar");
  const { showError } = useSnackbar();
  const updateEvent = useUpdateScheduleEvent(stationId);
  const skipped = event.excluded_dates.includes(date);

  const toggle = () =>
    updateEvent.mutate(
      {
        id: event.id,
        data: {
          excluded_dates: skipped
            ? event.excluded_dates.filter((excluded) => excluded !== date)
            : [...event.excluded_dates, date].sort(),
        },
      },
      { onSuccess: onChanged, onError: (err) => reportHttpError(showError, err, "Failed to change the date") },
    );

  return (
    <Alert
      severity="info"
      action={
        <Button color="inherit" size="small" disabled={updateEvent.isPending} onClick={toggle}>
          {t(skipped ? "occurrence_restore" : "occurrence_skip")}
        </Button>
      }
    >
      {t(skipped ? "occurrence_skipped" : "occurrence", {
        date: displayDate(date, i18n.language, { dateStyle: "full" }),
      })}
    </Alert>
  );
}
