import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Slider from "@mui/material/Slider";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useUpdateStation } from "@/hooks/use-stations";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Station } from "@/types";
import { TabCard } from "./tab-card";

/** LUFS, as the server accepts them. */
const TARGET_RANGE = { min: -30, max: -8 };

export function LoudnessCard({ station }: { station: Station }) {
  const { t, i18n } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const updateStation = useUpdateStation();
  const [enabled, setEnabled] = useState(station.loudness_enabled);
  const [target, setTarget] = useState(station.loudness_target);
  const targetLabel = useId();

  const lufs = (value: number) => t("stations:loudness_value", { value: value.toLocaleString(i18n.language) });
  const changed = enabled !== station.loudness_enabled || target !== station.loudness_target;

  const handleSave = () =>
    updateStation.mutate(
      { id: station.id, data: { loudness_enabled: enabled, loudness_target: target } },
      {
        onSuccess: () => showSnackbar(t("stations:loudness_saved"), "success"),
        onError: (err) => reportHttpError(showError, err, "Failed to save the loudness settings"),
      },
    );

  return (
    <TabCard title={t("stations:loudness_title")} hint={t("stations:loudness_hint")}>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}>
        <Box>
          <FormControlLabel
            control={<Switch checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />}
            label={t("stations:loudness_enabled")}
          />
          <FormHelperText sx={{ mt: 0 }}>{t("stations:loudness_enabled_hint")}</FormHelperText>
        </Box>
        {enabled && (
          <Box sx={{ maxWidth: 480 }}>
            <Typography id={targetLabel} gutterBottom>
              {t("stations:loudness_target")}: <strong>{lufs(target)}</strong>
            </Typography>
            {/* The labels of the outer marks reach over the ends. */}
            <Box sx={{ px: 2 }}>
              <Slider
                aria-labelledby={targetLabel}
                getAriaValueText={lufs}
                value={target}
                onChange={(_, value) => setTarget(value as number)}
                {...TARGET_RANGE}
                step={0.5}
                marks={[
                  { value: -23, label: t("stations:loudness_quiet") },
                  { value: -16, label: t("stations:loudness_typical") },
                  { value: -9, label: t("stations:loudness_loud") },
                ]}
              />
            </Box>
            <FormHelperText>{t("stations:loudness_target_hint")}</FormHelperText>
          </Box>
        )}
        <Button
          variant="contained"
          sx={{ alignSelf: "flex-start" }}
          disabled={!changed || updateStation.isPending}
          onClick={handleSave}
        >
          {updateStation.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </Box>
    </TabCard>
  );
}
