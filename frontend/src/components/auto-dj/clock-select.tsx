import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import type { Clock } from "@/types/auto-dj";

export function ClockSelect({
  clocks,
  value,
  error,
  disabled,
  onChange,
}: {
  clocks: Clock[] | undefined;
  value: string | null;
  /** Shown while no clock is chosen. */
  error?: string;
  disabled?: boolean;
  onChange: (clockId: string) => void;
}) {
  const { t } = useTranslation("auto-dj");
  const none = clocks?.length === 0;
  const chosen = clocks?.some(({ id }) => id === value) ? value : null;
  return (
    <TextField
      select
      fullWidth
      size="small"
      label={t("clock")}
      value={chosen ?? ""}
      disabled={disabled || !clocks || none}
      onChange={(e) => onChange(e.target.value)}
      helperText={none ? t("clocks_none") : chosen ? undefined : error}
    >
      {clocks?.map(({ id, name }) => (
        <MenuItem key={id} value={id}>
          {name}
        </MenuItem>
      ))}
    </TextField>
  );
}
