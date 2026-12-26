import Box from "@mui/material/Box";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { Playlist } from "@/types";
import type { AutoDjMode } from "@/types/auto-dj";

const MODES: AutoDjMode[] = ["shuffle", "random", "oldest", "sequential", "reverse"];

/** Playback order of a source, each choice explained in one sentence. */
export function OrderSelect<T extends AutoDjMode | null>({
  value,
  playlist,
  canInherit = false,
  disabled,
  onChange,
}: {
  value: T;
  /** The playlist to be played, if any: charts have a fixed order. */
  playlist?: Playlist;
  /** Offers the playlist's own order, which is `null`. */
  canInherit?: null extends T ? boolean : false;
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
  const { t } = useTranslation("auto-dj");
  if (playlist?.mode === "chart") {
    return (
      <Typography variant="body2" color="text.secondary">
        {t("order_chart")}
      </Typography>
    );
  }

  const options = canInherit ? (["inherit", ...MODES] as const) : MODES;
  const selected = value ?? (canInherit ? "inherit" : "random");
  return (
    <TextField
      select
      fullWidth
      size="small"
      label={t("order")}
      value={selected}
      disabled={disabled}
      onChange={(e) => onChange((e.target.value === "inherit" ? null : e.target.value) as T)}
      helperText={t(`order_${selected}_hint`)}
      slotProps={{ select: { renderValue: () => t(`order_${selected}`) } }}
    >
      {options.map((option) => (
        <MenuItem key={option} value={option}>
          <Box sx={{ whiteSpace: "normal" }}>
            <Typography variant="body2">{t(`order_${option}`)}</Typography>
            <Typography variant="caption" color="text.secondary" component="div">
              {t(`order_${option}_hint`)}
            </Typography>
          </Box>
        </MenuItem>
      ))}
    </TextField>
  );
}
