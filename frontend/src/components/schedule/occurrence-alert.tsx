import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import { useTranslation } from "react-i18next";
import { displayDate } from "@/lib/format-date-time";

/** Skips one date of an event or a weekly slot, or brings it back. */
export function OccurrenceAlert({
  excludedDates,
  date,
  pending,
  onChange,
}: {
  excludedDates: string[];
  /** `YYYY-MM-DD` */
  date: string;
  pending: boolean;
  onChange: (excludedDates: string[]) => void;
}) {
  const { t, i18n } = useTranslation("calendar");
  const skipped = excludedDates.includes(date);

  return (
    <Alert
      severity="info"
      action={
        <Button
          color="inherit"
          size="small"
          disabled={pending}
          onClick={() =>
            onChange(skipped ? excludedDates.filter((excluded) => excluded !== date) : [...excludedDates, date].sort())
          }
        >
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
