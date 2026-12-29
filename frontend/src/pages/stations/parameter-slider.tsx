import Box from "@mui/material/Box";
import Slider from "@mui/material/Slider";
import Typography from "@mui/material/Typography";
import { useId, useMemo } from "react";
import { logarithmicValues, nearestIndex } from "@/lib/master-me";
import type { MasterMeParameter } from "@/types/master-me";

/** Sets one parameter of master_me. The value of the preset is marked. */
export function ParameterSlider({
  parameter,
  label,
  value,
  preset,
  format,
  disabled,
  onChange,
}: {
  parameter: MasterMeParameter;
  label: string;
  value: number;
  preset: number;
  format: (value: number) => string;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  const labelId = useId();
  const { min, max, step, is_logarithmic } = parameter;
  // The slider moves along this list, so every step of the arrow keys is another value.
  const values = useMemo(() => (is_logarithmic ? logarithmicValues(parameter) : null), [parameter, is_logarithmic]);
  const place = (value: number) => (values ? nearestIndex(values, value) : value);
  const scale = values ? { min: 0, max: values.length - 1, step: 1 } : { min, max, step };

  return (
    <Box sx={{ minWidth: 0 }}>
      <Box sx={{ display: "flex", justifyContent: "space-between", gap: 1 }}>
        <Typography id={labelId} variant="body2" color={disabled ? "text.disabled" : undefined}>
          {label}
        </Typography>
        <Typography
          variant="body2"
          sx={{ whiteSpace: "nowrap", fontWeight: value === preset ? undefined : 700 }}
          color={disabled ? "text.disabled" : undefined}
        >
          {format(value)}
        </Typography>
      </Box>
      {/* The handle reaches over the ends. */}
      <Box sx={{ px: 1.25 }}>
        <Slider
          size="small"
          aria-labelledby={labelId}
          getAriaValueText={() => format(value)}
          value={place(value)}
          onChange={(_, place) => onChange(values ? values[place as number] : (place as number))}
          marks={[{ value: place(preset) }]}
          disabled={disabled}
          sx={{ "& .MuiSlider-mark": { width: 2, height: 12, bgcolor: "text.secondary", opacity: 1 } }}
          {...scale}
        />
      </Box>
    </Box>
  );
}
