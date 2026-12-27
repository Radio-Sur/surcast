import Box from "@mui/material/Box";
import FormHelperText from "@mui/material/FormHelperText";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import { isValidityReversed } from "@/lib/validity";
import type { Validity } from "@/types/calendar";

/** The first and the last date something may be on air. */
export function ValidityFields({
  value,
  hint,
  onChange,
}: {
  value: Validity;
  hint?: string;
  onChange: (patch: Partial<Validity>) => void;
}) {
  const { t } = useTranslation("calendar");
  const reversed = isValidityReversed(value);
  return (
    <Box>
      <Box sx={{ display: "flex", gap: 2 }}>
        {(["valid_from", "valid_until"] as const).map((field) => (
          <TextField
            key={field}
            fullWidth
            type="date"
            size="small"
            label={t(field)}
            value={value[field] ?? ""}
            onChange={(e) => onChange({ [field]: e.target.value || null })}
            error={reversed}
            slotProps={{ inputLabel: { shrink: true } }}
          />
        ))}
      </Box>
      <FormHelperText error={reversed}>
        {reversed ? t("validity_reversed") : [t("validity_hint"), hint].filter(Boolean).join(" ")}
      </FormHelperText>
    </Box>
  );
}
