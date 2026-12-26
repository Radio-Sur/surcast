import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import FormLabel from "@mui/material/FormLabel";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import type { StartMode } from "@/types/auto-dj";

const START_MODES: StartMode[] = ["queue", "next", "exact"];

/** How an event takes over from what is playing, and what that means for the queue. */
export function StartModeField({
  value,
  startTime,
  readOnly,
  onChange,
}: {
  value: StartMode;
  startTime: string;
  readOnly: boolean;
  onChange: (value: StartMode) => void;
}) {
  const { t } = useTranslation("schedule");
  const labelId = useId();
  return (
    <FormControl disabled={readOnly}>
      <FormLabel id={labelId} sx={{ fontSize: "0.85rem" }}>
        {t("start_mode")}
      </FormLabel>
      <RadioGroup aria-labelledby={labelId} value={value} onChange={(e) => onChange(e.target.value as StartMode)}>
        {START_MODES.map((mode) => (
          <FormControlLabel key={mode} value={mode} control={<Radio size="small" />} label={t(`start_mode_${mode}`)} />
        ))}
      </RadioGroup>
      <FormHelperText sx={{ mx: 0 }}>
        {t(`start_mode_${value}_hint`, { time: startTime })} {value !== "queue" && t("start_mode_takeover")}
      </FormHelperText>
    </FormControl>
  );
}
