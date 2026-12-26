import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useCreateBackup } from "@/hooks/use-backups";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { BackupContents } from "@/types/backups";
import { ContentsFields } from "./contents-fields";

/** Mount it to open it. */
export function CreateDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation(["backups", "common"]);
  const { showError } = useSnackbar();
  const create = useCreateBackup();
  const titleId = useId();
  const [contents, setContents] = useState<BackupContents>({ include_music: false, include_recordings: false });

  const handleCreate = () =>
    create.mutate(contents, {
      onSuccess: onClose,
      onError: (error) => reportHttpError(showError, error, "Failed to start a backup"),
    });

  return (
    <Dialog open onClose={onClose} aria-labelledby={titleId} fullWidth maxWidth="xs">
      <DialogTitle id={titleId}>{t("create_title")}</DialogTitle>
      <DialogContent>
        <DialogContentText sx={{ mb: 1 }}>{t("create_always")}</DialogContentText>
        <ContentsFields
          value={contents}
          onChange={(change) => setContents((previous) => ({ ...previous, ...change }))}
        />
      </DialogContent>
      <DialogActions sx={{ px: 3, pb: 2 }}>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" onClick={handleCreate} disabled={create.isPending}>
          {t("create_confirm")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
