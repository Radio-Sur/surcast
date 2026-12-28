import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveJingleSet } from "@/hooks/use-jingles";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { JinglePlaybackOrder, JingleSet, SaveJingleSet } from "@/types/jingles";

const ORDERS: JinglePlaybackOrder[] = ["shuffle", "random", "sequential"];

export function JingleSetDialog({
  stationId,
  set,
  onSaved,
  onClose,
}: {
  stationId: string;
  /** `null` creates a new set. */
  set: JingleSet | null;
  onSaved: (set: JingleSet) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation(["jingles", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const keepHintId = useId();
  const saveSet = useSaveJingleSet(stationId);
  const [form, setForm] = useState<SaveJingleSet>({
    name: set?.name ?? "",
    playback_order: set?.playback_order ?? "shuffle",
    show_title: set?.show_title ?? false,
    keep_in_recordings: set?.keep_in_recordings ?? false,
  });
  const change = (patch: Partial<SaveJingleSet>) => setForm((previous) => ({ ...previous, ...patch }));
  const name = form.name.trim();

  const handleSave = () =>
    saveSet.mutate(
      { id: set?.id, data: { ...form, name } },
      {
        onSuccess: onSaved,
        onError: (err) => reportHttpError(showError, err, "Failed to save the jingle set"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="xs" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(set ? "set_edit" : "set_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            autoFocus
            required
            size="small"
            label={t("name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            helperText={t("set_name_hint")}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            select
            size="small"
            label={t("order")}
            value={form.playback_order}
            onChange={(e) => change({ playback_order: e.target.value as JinglePlaybackOrder })}
            helperText={t(`order_${form.playback_order}_hint`)}
          >
            {ORDERS.map((order) => (
              <MenuItem key={order} value={order}>
                {t(`order_${order}`)}
              </MenuItem>
            ))}
          </TextField>
          <Box>
            <FormControlLabel
              control={<Switch checked={form.show_title} onChange={(e) => change({ show_title: e.target.checked })} />}
              label={t("show_title")}
            />
            <FormHelperText>{t(form.show_title ? "show_title_on_hint" : "show_title_off_hint")}</FormHelperText>
          </Box>
          <Box>
            <FormControlLabel
              control={
                <Switch
                  checked={form.keep_in_recordings}
                  onChange={(e) => change({ keep_in_recordings: e.target.checked })}
                  slotProps={{ input: { "aria-describedby": keepHintId } }}
                />
              }
              label={t("keep_in_recordings")}
            />
            <FormHelperText id={keepHintId}>{t("keep_in_recordings_hint")}</FormHelperText>
          </Box>
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!name || saveSet.isPending} onClick={handleSave}>
          {t(saveSet.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
