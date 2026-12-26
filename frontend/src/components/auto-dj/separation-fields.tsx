import Box from "@mui/material/Box";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { AutoFillSettings } from "@/types";

const HOUR = 60;
const DAY = 24 * HOUR;

/** Minutes offered for each rule; 0 switches it off. */
const PRESETS = {
  song: [HOUR, 2 * HOUR, 3 * HOUR, 4 * HOUR, 6 * HOUR, 12 * HOUR, DAY, 2 * DAY, 7 * DAY],
  artist: [15, 30, 45, HOUR, 90, 2 * HOUR, 3 * HOUR, 6 * HOUR],
  album: [30, HOUR, 90, 2 * HOUR, 3 * HOUR, 6 * HOUR, DAY],
};
const RULES = ["song", "artist", "album"] as const;

/** `90` → "90 minutes", `120` → "2 hours" */
function formatMinutes(minutes: number, language: string) {
  const [value, unit] =
    minutes % DAY === 0
      ? [minutes / DAY, "day"]
      : minutes % HOUR === 0
        ? [minutes / HOUR, "hour"]
        : [minutes, "minute"];
  return new Intl.NumberFormat(language, { style: "unit", unit, unitDisplay: "long" }).format(value);
}

export function SeparationFields({
  config,
  onChange,
}: {
  config: AutoFillSettings;
  onChange: (settings: Partial<AutoFillSettings>) => void;
}) {
  const { t, i18n } = useTranslation("auto-dj");
  return (
    <Box>
      <Typography variant="subtitle1">{t("separation_title")}</Typography>
      <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
        {t("separation_hint")}
      </Typography>
      <Box sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(3, 1fr)" } }}>
        {RULES.map((rule) => {
          const field = `${rule}_separation_minutes` as const;
          const value = config[field];
          // Anything else can be set through the API.
          const choices = [...new Set([0, ...PRESETS[rule], value])].sort((a, b) => a - b);
          return (
            <TextField
              key={rule}
              select
              size="small"
              label={t(`separation_${rule}`)}
              value={value}
              onChange={(e) => onChange({ [field]: Number(e.target.value) })}
            >
              {choices.map((minutes) => (
                <MenuItem key={minutes} value={minutes}>
                  {minutes === 0 ? t("separation_off") : formatMinutes(minutes, i18n.language)}
                </MenuItem>
              ))}
            </TextField>
          );
        })}
      </Box>
      <Typography variant="body2" color="text.secondary" sx={{ mt: 1 }}>
        {t("separation_relaxed")}
      </Typography>
    </Box>
  );
}
