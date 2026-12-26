import Chip from "@mui/material/Chip";
import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import FormLabel from "@mui/material/FormLabel";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import type { PlaylistMode } from "@/types";

export function PlaylistModeField({
  value,
  onChange,
}: {
  value: PlaylistMode;
  onChange: (mode: PlaylistMode) => void;
}) {
  const { t } = useTranslation();
  const labelId = useId();
  const hintId = useId();

  return (
    <FormControl>
      <FormLabel id={labelId}>{t("playlists:mode_label")}</FormLabel>
      <RadioGroup
        row
        aria-labelledby={labelId}
        aria-describedby={hintId}
        value={value}
        onChange={(e) => onChange(e.target.value as PlaylistMode)}
      >
        <FormControlLabel value="standard" control={<Radio />} label={t("playlists:mode_standard")} />
        <FormControlLabel value="chart" control={<Radio />} label={t("playlists:mode_chart")} />
      </RadioGroup>
      <FormHelperText id={hintId} sx={{ mx: 0 }}>
        {t("playlists:mode_chart_hint")}
      </FormHelperText>
    </FormControl>
  );
}

export function ChartChip() {
  const { t } = useTranslation();
  return <Chip label={t("playlists:mode_chart")} color="primary" size="small" variant="outlined" />;
}
