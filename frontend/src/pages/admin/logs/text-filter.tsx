import Search from "@mui/icons-material/Search";
import InputAdornment from "@mui/material/InputAdornment";
import TextField from "@mui/material/TextField";
import { useEffect, useState } from "react";
import { useDebouncedValue } from "@/hooks/use-debounced-value";

/** Reports what was typed after a pause, so `value` lags behind the text. */
export function TextFilter({
  label,
  value,
  onChange,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
}) {
  const [text, setText] = useState(value);
  const [reported, setReported] = useState(value);
  const [seen, setSeen] = useState(value);
  const settled = useDebouncedValue(text.trim(), 300);

  if (value !== seen) {
    setSeen(value);
    // Changed by somebody else, e.g. all filters were cleared.
    if (value !== reported) {
      setText(value);
      setReported(value);
    }
  }

  // biome-ignore lint/correctness/useExhaustiveDependencies: only a pause in typing counts, not a new callback
  useEffect(() => {
    if (settled === reported) return;
    setReported(settled);
    onChange(settled);
  }, [settled]);

  return (
    <TextField
      size="small"
      label={label}
      value={text}
      onChange={(e) => setText(e.target.value)}
      slotProps={{
        input: {
          startAdornment: (
            <InputAdornment position="start">
              <Search fontSize="small" />
            </InputAdornment>
          ),
        },
      }}
    />
  );
}
