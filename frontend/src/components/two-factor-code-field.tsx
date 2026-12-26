import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";

const DIGITS = 6;

/** A wrong one is quicker to type again than to correct, unlike a recovery code. */
export function isAppCode(code: string): boolean {
  return code.length === DIGITS;
}

/** Takes the six digits from the authenticator app or, `withRecovery`, one of the recovery codes. */
export function TwoFactorCodeField({
  value,
  onChange,
  onComplete,
  withRecovery = false,
  error,
  pending = false,
  autoFocus = false,
}: {
  value: string;
  onChange: (value: string) => void;
  /** Called when the last digit is in, so that nobody has to look for a button. */
  onComplete?: (code: string) => void;
  withRecovery?: boolean;
  error?: string;
  pending?: boolean;
  autoFocus?: boolean;
}) {
  const { t } = useTranslation("two-factor");
  const [recovery, setRecovery] = useState(false);
  const [switched, setSwitched] = useState(false);

  const enterDigits = (text: string) => {
    // Cut here instead of by `maxLength`, which would cut a pasted "123 456" too early.
    const digits = text.replace(/\D/g, "").slice(0, DIGITS);
    if (digits === value) return;
    onChange(digits);
    if (digits.length === DIGITS) onComplete?.(digits);
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 1, width: "100%" }}>
      {recovery ? (
        <TextField
          key="recovery"
          required
          fullWidth
          autoFocus
          label={t("recovery_code")}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          autoComplete="off"
          error={!!error}
          helperText={error ?? t("recovery_code_help")}
          slotProps={{ htmlInput: { autoCapitalize: "none", spellCheck: false, readOnly: pending } }}
        />
      ) : (
        <TextField
          key="app"
          required
          fullWidth
          autoFocus={autoFocus || switched}
          label={t("code")}
          value={value}
          onChange={(e) => enterDigits(e.target.value)}
          autoComplete="one-time-code"
          error={!!error}
          helperText={error ?? t("code_help")}
          slotProps={{ htmlInput: { inputMode: "numeric", pattern: `[0-9]{${DIGITS}}`, readOnly: pending } }}
        />
      )}
      {withRecovery && (
        <Button
          size="small"
          disabled={pending}
          onClick={() => {
            setRecovery(!recovery);
            setSwitched(true);
            onChange("");
          }}
        >
          {t(recovery ? "use_app" : "use_recovery")}
        </Button>
      )}
    </Box>
  );
}
