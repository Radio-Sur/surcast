import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";

/** A choice among named things, or all of them. */
export function SelectFilter({
  label,
  all,
  value,
  options,
  onChange,
}: {
  label: string;
  all: string;
  value: string;
  options: { id: string; name: string }[];
  onChange: (id: string) => void;
}) {
  return (
    <TextField
      select
      size="small"
      label={label}
      // The list may still be loading.
      value={options.some(({ id }) => id === value) ? value : ""}
      onChange={(e) => onChange(e.target.value)}
      slotProps={{ inputLabel: { shrink: true }, select: { displayEmpty: true } }}
    >
      <MenuItem value="">{all}</MenuItem>
      {options.map(({ id, name }) => (
        <MenuItem key={id} value={id}>
          {name}
        </MenuItem>
      ))}
    </TextField>
  );
}
