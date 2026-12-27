import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useUpdateSpot } from "@/hooks/use-campaigns";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Spot } from "@/types/campaigns";
import { MAX_WEIGHT } from "./campaign-form";
import { isBetween } from "./rule-form";

/** Renames a spot or changes how often it is chosen. */
export function SpotDialog({
  stationId,
  campaignId,
  spot,
  onClose,
}: {
  stationId: string;
  campaignId: string;
  spot: Spot;
  onClose: () => void;
}) {
  const { t } = useTranslation(["campaigns", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const updateSpot = useUpdateSpot(stationId, campaignId);
  const [name, setName] = useState(spot.name);
  const [weight, setWeight] = useState(String(spot.weight));
  const weightValid = isBetween(weight, 1, MAX_WEIGHT);

  const handleSave = () =>
    updateSpot.mutate(
      { id: spot.id, data: { name: name.trim(), weight: Number(weight) } },
      {
        onSuccess: onClose,
        onError: (err) => reportHttpError(showError, err, "Failed to save the spot"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="xs" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t("spot_edit")}</DialogTitle>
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
          <TextField
            type="number"
            size="small"
            label={t("weight")}
            value={weight}
            onChange={(e) => setWeight(e.target.value)}
            error={!weightValid}
            helperText={weightValid ? t("weight_hint") : t("number_range", { min: 1, max: MAX_WEIGHT })}
            slotProps={{ htmlInput: { min: 1, max: MAX_WEIGHT } }}
          />
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button
          variant="contained"
          disabled={!name.trim() || !weightValid || updateSpot.isPending}
          onClick={handleSave}
        >
          {t(updateSpot.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
