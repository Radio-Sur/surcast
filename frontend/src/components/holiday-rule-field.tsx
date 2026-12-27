import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import type { HolidayRule } from "@/types/calendar";

const HOLIDAY_RULES: HolidayRule[] = ["any", "skip", "only"];

export function HolidayRuleField({
  value,
  hint,
  disabled,
  onChange,
}: {
  value: HolidayRule;
  hint?: string;
  disabled?: boolean;
  onChange: (value: HolidayRule) => void;
}) {
  const { t } = useTranslation("calendar");
  return (
    <TextField
      select
      size="small"
      label={t("holiday_rule")}
      value={value}
      onChange={(e) => onChange(e.target.value as HolidayRule)}
      helperText={hint}
      disabled={disabled}
    >
      {HOLIDAY_RULES.map((rule) => (
        <MenuItem key={rule} value={rule}>
          {t(`holiday_rule_${rule}`)}
        </MenuItem>
      ))}
    </TextField>
  );
}
