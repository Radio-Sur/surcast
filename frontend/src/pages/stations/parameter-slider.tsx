import Box from "@mui/material/Box";
import InputAdornment from "@mui/material/InputAdornment";
import Slider from "@mui/material/Slider";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { logarithmicValues, nearestIndex, nearestValue } from "@/lib/master-me";
import type { MasterMeParameter } from "@/types/master-me";

/** Sets one parameter of master_me, by hand or exactly. The value of the preset is marked. */
export function ParameterSlider({
  parameter,
  label,
  unit,
  value,
  preset,
  disabled,
  onChange,
}: {
  parameter: MasterMeParameter;
  label: string;
  unit: string;
  value: number;
  preset: number;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  const { i18n } = useTranslation();
  const labelId = useId();
  /** What is being typed, which may be half a number. */
  const [typed, setTyped] = useState<string | null>(null);
  const { min, max, step, is_logarithmic } = parameter;
  // The slider moves along this list, so every step of the arrow keys is another value.
  const values = useMemo(() => (is_logarithmic ? logarithmicValues(parameter) : null), [parameter, is_logarithmic]);
  const place = (value: number) => (values ? nearestIndex(values, value) : value);
  const scale = values ? { min: 0, max: values.length - 1, step: 1 } : { min, max, step };

  const type = (text: string) => {
    setTyped(text);
    const number = Number.parseFloat(text);
    if (Number.isFinite(number)) onChange(nearestValue(parameter, number));
  };

  return (
    <Box sx={{ minWidth: 0 }}>
      <Box sx={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 1 }}>
        <Typography id={labelId} variant="body2" color={disabled ? "text.disabled" : undefined}>
          {label}
        </Typography>
        <TextField
          type="number"
          variant="standard"
          size="small"
          value={typed ?? value}
          onChange={(e) => type(e.target.value)}
          // Shows what the text became.
          onBlur={() => setTyped(null)}
          disabled={disabled}
          sx={{ width: 104, flexShrink: 0 }}
          slotProps={{
            htmlInput: {
              min,
              max,
              step,
              "aria-labelledby": labelId,
              sx: { textAlign: "right", typography: "body2", fontWeight: value === preset ? undefined : 700, py: 0.25 },
            },
            input: {
              // Of one width, so that the numbers stand below each other.
              endAdornment: (
                <InputAdornment position="end" disableTypography sx={{ typography: "caption", minWidth: 28 }}>
                  {unit}
                </InputAdornment>
              ),
            },
          }}
        />
      </Box>
      {/* The handle reaches over the ends. */}
      <Box sx={{ px: 1.25 }}>
        <Slider
          size="small"
          aria-labelledby={labelId}
          getAriaValueText={() => `${value.toLocaleString(i18n.language)} ${unit}`.trim()}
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
