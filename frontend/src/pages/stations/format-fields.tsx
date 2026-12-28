import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import { closest, FORMAT_NAMES, isLossless } from "@/lib/audio-format";
import type { AudioFormat, FormatOption } from "@/types/mounts";

/** Format and, unless it is lossless, bitrate. Keeps the bitrate close when the format changes. */
export function FormatFields({
  options,
  format,
  bitrate,
  disabled = false,
  onChange,
}: {
  options: FormatOption[];
  format: AudioFormat;
  bitrate: number;
  disabled?: boolean;
  onChange: (format: AudioFormat, bitrate: number) => void;
}) {
  const { t } = useTranslation("mounts");
  const bitrates = (value: AudioFormat) => options.find((option) => option.format === value)?.bitrates ?? [];

  return (
    <>
      <TextField
        select
        fullWidth
        size="small"
        label={t("format")}
        value={format}
        disabled={disabled}
        onChange={(e) => {
          const next = e.target.value as AudioFormat;
          onChange(next, closest(bitrates(next), bitrate));
        }}
      >
        {options.map((option) => (
          <MenuItem key={option.format} value={option.format}>
            {FORMAT_NAMES[option.format]}
          </MenuItem>
        ))}
      </TextField>
      {!isLossless(options, format) && (
        <TextField
          select
          fullWidth
          size="small"
          label={t("bitrate")}
          value={bitrate}
          disabled={disabled}
          onChange={(e) => onChange(format, Number(e.target.value))}
        >
          {bitrates(format).map((rate) => (
            <MenuItem key={rate} value={rate}>
              {t("bitrate_value", { rate })}
            </MenuItem>
          ))}
        </TextField>
      )}
    </>
  );
}
