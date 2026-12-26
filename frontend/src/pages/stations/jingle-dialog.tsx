import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useUpdateJingle } from "@/hooks/use-jingles";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Jingle, JingleSet } from "@/types/jingles";

/** Renames a jingle or moves it to another set. */
export function JingleDialog({
  stationId,
  sets,
  jingle,
  onClose,
}: {
  stationId: string;
  sets: JingleSet[];
  jingle: Jingle;
  onClose: () => void;
}) {
  const { t } = useTranslation(["jingles", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const updateJingle = useUpdateJingle(stationId);
  const [name, setName] = useState(jingle.name);
  const [setId, setSetId] = useState(jingle.set_id);

  const handleSave = () =>
    updateJingle.mutate(
      { id: jingle.id, data: { name: name.trim(), set_id: setId } },
      {
        onSuccess: onClose,
        onError: (err) => reportHttpError(showError, err, "Failed to save the jingle"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="xs" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t("jingle_edit")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            autoFocus
            required
            size="small"
            label={t("name")}
            value={name}
            onChange={(e) => setName(e.target.value)}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          {sets.length > 1 && (
            <TextField
              select
              size="small"
              label={t("set")}
              value={setId}
              onChange={(e) => setSetId(e.target.value)}
              helperText={setId !== jingle.set_id ? t("jingle_move_hint") : undefined}
            >
              {sets.map((set) => (
                <MenuItem key={set.id} value={set.id}>
                  {set.name}
                </MenuItem>
              ))}
            </TextField>
          )}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!name.trim() || updateJingle.isPending} onClick={handleSave}>
          {t(updateJingle.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
