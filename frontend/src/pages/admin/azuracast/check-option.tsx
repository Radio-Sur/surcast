import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import FormControlLabel from "@mui/material/FormControlLabel";
import Typography from "@mui/material/Typography";
import { useId } from "react";

/** What stands next to a checkbox or a radio button. The part with the `id` describes it, the label is its name. */
export function OptionLabel({
  id,
  label,
  hint,
  chips = [],
}: {
  id: string;
  label: string;
  hint?: string;
  chips?: string[];
}) {
  return (
    <Box component="span" sx={{ display: "block", py: 1, overflowWrap: "anywhere" }}>
      {label}
      <Box component="span" id={id} sx={{ display: "block" }}>
        {chips.map((chip) => (
          <Chip key={chip} component="span" size="small" variant="outlined" label={chip} sx={{ mr: 0.5, my: 0.25 }} />
        ))}
        {hint && (
          <Typography component="span" variant="body2" color="text.secondary" sx={{ display: "block" }}>
            {hint}
          </Typography>
        )}
      </Box>
    </Box>
  );
}

export function CheckOption({
  label,
  hint,
  chips,
  checked,
  disabled = false,
  onChange,
}: {
  label: string;
  hint: string;
  chips?: string[];
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  const hintId = useId();
  return (
    <FormControlLabel
      sx={{ alignItems: "flex-start", mr: 0 }}
      disabled={disabled}
      control={
        <Checkbox
          checked={checked}
          onChange={(e) => onChange(e.target.checked)}
          slotProps={{ input: { "aria-label": label, "aria-describedby": hintId } }}
        />
      }
      label={<OptionLabel id={hintId} label={label} hint={hint} chips={chips} />}
    />
  );
}
