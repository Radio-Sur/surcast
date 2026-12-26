import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import LinearProgress from "@mui/material/LinearProgress";
import Typography from "@mui/material/Typography";
import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useRestoreBackup, useRestoreResult } from "@/hooks/use-backups";
import { formatDateTime } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Backup, BackupRun } from "@/types/backups";

/** Explains what is replaced and asks for an explicit confirmation. Mount it to open it. */
export function RestoreDialog({
  backup,
  onRequested,
  onClose,
}: {
  backup: Backup;
  /** The server is about to restart. */
  onRequested: (id: string) => void;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation(["backups", "common"]);
  const { showError } = useSnackbar();
  const restore = useRestoreBackup();
  const titleId = useId();
  const [understood, setUnderstood] = useState(false);

  const handleRestore = () =>
    restore.mutate(backup.file_name, {
      onSuccess: ({ id }) => onRequested(id),
      onError: (error) => reportHttpError(showError, error, "Failed to restore the backup"),
    });

  const consequences = [
    t("restore_data"),
    t("restore_files_all"),
    !backup.includes_music && t("restore_no_music"),
    t("restore_offline"),
    t("restore_accounts"),
  ].filter((text) => text !== false);

  return (
    <Dialog open onClose={restore.isPending ? undefined : onClose} aria-labelledby={titleId}>
      <DialogTitle id={titleId}>
        {t("restore_title", { date: formatDateTime(backup.created_at, i18n.language) })}
      </DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Box component="ul" sx={{ m: 0, pl: 3, display: "flex", flexDirection: "column", gap: 1 }}>
          {consequences.map((text) => (
            <Typography component="li" key={text}>
              {text}
            </Typography>
          ))}
        </Box>
        <Typography color="text.secondary">{t("restore_tip")}</Typography>
        <FormControlLabel
          control={<Checkbox checked={understood} onChange={(e) => setUnderstood(e.target.checked)} />}
          label={t("restore_understood")}
        />
        {restore.isPending && (
          <Box role="status">
            <Typography variant="body2" sx={{ mb: 1 }}>
              {t("restore_starting")}
            </Typography>
            <LinearProgress />
          </Box>
        )}
      </DialogContent>
      <DialogActions sx={{ px: 3, pb: 2 }}>
        <Button onClick={onClose} disabled={restore.isPending}>
          {t("common:cancel")}
        </Button>
        <Button onClick={handleRestore} variant="contained" color="error" disabled={!understood || restore.isPending}>
          {t("restore_confirm")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

/** Covers the page until the server is back and says how the restore went. */
export function RestoreProgress({ id, onDone }: { id: string; onDone: (result: BackupRun) => void }) {
  const { t } = useTranslation("backups");
  const titleId = useId();
  const result = useRestoreResult(id);

  useEffect(() => {
    if (result) onDone(result);
  }, [result, onDone]);

  return (
    <Dialog open aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t("waiting_title")}</DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <LinearProgress />
        <Typography>{t("waiting_message")}</Typography>
        <Typography variant="body2" color="text.secondary">
          {t("waiting_help")}
        </Typography>
      </DialogContent>
    </Dialog>
  );
}
