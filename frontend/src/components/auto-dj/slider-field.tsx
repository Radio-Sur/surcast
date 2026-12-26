import Box from "@mui/material/Box";
import Slider from "@mui/material/Slider";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";

/** Reports the value once the slider is let go, not on every step. */
export function SliderField({
  label,
  hint,
  value,
  min,
  max,
  disabled,
  onChange,
}: {
  label: (value: number) => string;
  hint?: string;
  value: number;
  min: number;
  max: number;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  const id = useId();
  const [moving, setMoving] = useState<number | null>(null);
  const shown = moving ?? value;
  return (
    <Box>
      <Typography id={id} variant="body2">
        {label(shown)}
      </Typography>
      {hint && (
        <Typography variant="caption" component="div" color="text.secondary">
          {hint}
        </Typography>
      )}
      <Box sx={{ px: 1 }}>
        <Slider
          size="small"
          aria-labelledby={id}
          value={shown}
          min={min}
          max={max}
          disabled={disabled}
          onChange={(_, next) => setMoving(next as number)}
          onChangeCommitted={(_, next) => {
            setMoving(null);
            onChange(next as number);
          }}
        />
      </Box>
    </Box>
  );
}
