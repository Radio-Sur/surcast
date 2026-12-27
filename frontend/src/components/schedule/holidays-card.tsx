import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useDeleteHoliday, useHolidays, useSaveHoliday } from "@/hooks/use-holidays";
import { displayDate } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { TabCard } from "@/pages/stations/tab-card";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Holiday } from "@/types/calendar";

function HolidayDialog({
  stationId,
  holiday,
  onClose,
}: {
  stationId: string;
  /** `null` creates a new one. */
  holiday: Holiday | null;
  onClose: () => void;
}) {
  const { t } = useTranslation(["calendar", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const save = useSaveHoliday(stationId);
  const [name, setName] = useState(holiday?.name ?? "");
  const [date, setDate] = useState(holiday?.date ?? "");
  const [yearly, setYearly] = useState(holiday?.yearly ?? false);

  const handleSave = () =>
    save.mutate(
      { id: holiday?.id, data: { name: name.trim(), date, yearly } },
      { onSuccess: onClose, onError: (err) => reportHttpError(showError, err, "Failed to save the holiday") },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="xs" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(holiday ? "holiday_edit" : "holiday_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            autoFocus
            required
            size="small"
            label={t("holiday_name")}
            value={name}
            onChange={(e) => setName(e.target.value)}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            required
            type="date"
            size="small"
            label={t("holiday_date")}
            value={date}
            onChange={(e) => setDate(e.target.value)}
            helperText={yearly && date.endsWith("-02-29") ? t("holiday_leap_hint") : undefined}
            slotProps={{ inputLabel: { shrink: true } }}
          />
          <FormControlLabel
            control={<Checkbox checked={yearly} onChange={(e) => setYearly(e.target.checked)} />}
            label={t("holiday_yearly")}
          />
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!name.trim() || !date || save.isPending} onClick={handleSave}>
          {t(save.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

/** The days that schedules, events and rules leave out or are for. */
export function HolidaysCard({ stationId }: { stationId: string }) {
  const { t, i18n } = useTranslation(["calendar", "common"]);
  const { showError } = useSnackbar();
  const { data: holidays, error } = useHolidays(stationId);
  const remove = useDeleteHoliday(stationId);
  const [editing, setEditing] = useState<Holiday | "new" | null>(null);
  const [deleting, setDeleting] = useState<Holiday | null>(null);

  const dateOf = ({ date, yearly }: Holiday) =>
    yearly
      ? t("every_year", { date: displayDate(date, i18n.language, { day: "numeric", month: "long" }) })
      : displayDate(date, i18n.language, { dateStyle: "full" });

  const handleDelete = (holiday: Holiday) =>
    remove.mutate(holiday.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the holiday"),
    });

  return (
    <TabCard
      title={t("holidays_title")}
      hint={t("holidays_hint")}
      action={
        <Button size="small" variant="contained" startIcon={<Add />} onClick={() => setEditing("new")}>
          {t("holiday_add")}
        </Button>
      }
    >
      {!holidays ? (
        error ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={48} />
        )
      ) : holidays.length > 0 ? (
        <Box component="ul" sx={{ listStyle: "none", m: 0, p: 0 }}>
          {holidays.map((holiday) => {
            const { id, name } = holiday;
            return (
              <Box
                key={id}
                component="li"
                aria-label={name}
                sx={{ display: "flex", alignItems: "center", gap: 0.5, py: 0.75, borderTop: 1, borderColor: "divider" }}
              >
                <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere" }}>
                  <Typography variant="body2" sx={{ fontWeight: 600 }}>
                    {name}
                  </Typography>
                  <Typography variant="caption" color="text.secondary">
                    {dateOf(holiday)}
                  </Typography>
                </Box>
                <IconButton
                  size="small"
                  aria-label={t("holiday_edit_named", { name })}
                  onClick={() => setEditing(holiday)}
                >
                  <Edit fontSize="small" />
                </IconButton>
                <IconButton
                  size="small"
                  color="error"
                  aria-label={t("holiday_delete_named", { name })}
                  onClick={() => setDeleting(holiday)}
                >
                  <Delete fontSize="small" />
                </IconButton>
              </Box>
            );
          })}
        </Box>
      ) : (
        <Typography variant="body2" color="text.secondary">
          {t("holidays_empty")}
        </Typography>
      )}

      {editing && (
        <HolidayDialog
          stationId={stationId}
          holiday={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
        />
      )}

      {deleting && (
        <ConfirmDialog
          title={t("holiday_delete_title")}
          message={t("holiday_delete_message", { name: deleting.name })}
          confirmLabel={t(remove.isPending ? "common:deleting" : "common:delete")}
          pending={remove.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </TabCard>
  );
}
