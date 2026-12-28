import Box from "@mui/material/Box";
import FormHelperText from "@mui/material/FormHelperText";
import Typography from "@mui/material/Typography";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import { SwitchField } from "@/components/switch-field";
import { useRecordingFormats } from "@/hooks/use-mounts";
import { FormatFields } from "@/pages/stations/format-fields";
import type { PlaylistRecording } from "@/types";

export const NO_RECORDING: PlaylistRecording = {
  record: false,
  record_clean: false,
  record_format: "mp3",
  record_bitrate_kbps: 192,
  tracklist: false,
};

/**
 * The settings if they differ from the saved ones. Sending them takes a
 * permission that renaming the playlist does not.
 */
export function changedRecording(value: PlaylistRecording, saved: PlaylistRecording) {
  const fields = Object.keys(NO_RECORDING) as (keyof PlaylistRecording)[];
  return fields.some((field) => value[field] !== saved[field]) ? value : undefined;
}

interface FieldsProps {
  value: PlaylistRecording;
  /** The account may see the settings, but not change them. */
  readOnly?: boolean;
  onChange: (value: PlaylistRecording) => void;
}

function FileFormat({ value, readOnly, onChange }: FieldsProps) {
  const { data: formats } = useRecordingFormats();
  if (!formats) return null;
  return (
    <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
      <FormatFields
        options={formats}
        format={value.record_format}
        bitrate={value.record_bitrate_kbps}
        disabled={readOnly}
        onChange={(record_format, record_bitrate_kbps) => onChange({ ...value, record_format, record_bitrate_kbps })}
      />
    </Box>
  );
}

/** What is kept when the playlist has been on air. */
export function PlaylistRecordingFields({ value, readOnly, onChange }: FieldsProps) {
  const { t } = useTranslation("shows");
  const titleId = useId();
  const reasonId = useId();

  return (
    <Box
      role="group"
      aria-labelledby={titleId}
      aria-describedby={readOnly ? reasonId : undefined}
      sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}
    >
      <Box>
        <Typography id={titleId} variant="subtitle2">
          {t("recording_group")}
        </Typography>
        {readOnly && (
          <FormHelperText id={reasonId} sx={{ mt: 0 }}>
            {t("recording_read_only")}
          </FormHelperText>
        )}
      </Box>
      <SwitchField
        label={t("record")}
        hint={t("record_hint")}
        checked={value.record}
        disabled={readOnly}
        onChange={(record) => onChange({ ...value, record })}
      />
      {value.record && (
        <>
          <SwitchField
            label={t("clean")}
            hint={t("clean_hint")}
            checked={value.record_clean}
            disabled={readOnly}
            onChange={(record_clean) => onChange({ ...value, record_clean })}
          />
          <FileFormat value={value} readOnly={readOnly} onChange={onChange} />
        </>
      )}
      <SwitchField
        label={t("songs")}
        hint={t("songs_hint")}
        checked={value.tracklist}
        disabled={readOnly}
        onChange={(tracklist) => onChange({ ...value, tracklist })}
      />
    </Box>
  );
}
