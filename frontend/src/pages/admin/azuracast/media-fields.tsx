import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import FormControlLabel from "@mui/material/FormControlLabel";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import Typography from "@mui/material/Typography";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import type { AzuracastStation } from "@/types/azuracast";
import { CheckList } from "./check-list";
import { OptionLabel } from "./check-option";
import { MEDIA_MODES, type MediaMode, mediaAmount, type StationChoice } from "./selection";
import { useAmountText } from "./use-amount-text";

/** Which music files of a station to import. */
export function MediaFields({
  station,
  choice,
  disabled,
  onChange,
}: {
  station: AzuracastStation;
  choice: StationChoice;
  disabled: boolean;
  onChange: (change: Partial<StationChoice>) => void;
}) {
  const { t } = useTranslation("azuracast-selection");
  const amountText = useAmountText();
  const id = useId();
  const { songs, files, folders } = station.media;

  const hint = (mode: MediaMode) => {
    if (mode === "none") return t("media_none_hint");
    if (files === 0) return undefined;
    if (mode === "folders" && choice.folders.size === 0) return t("media_folders_empty");
    const amount = amountText(mediaAmount(station, { ...choice, media: mode }));
    return mode === "all" && files < songs ? `${amount}. ${t("media_missing", { count: songs - files })}` : amount;
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
      <Typography id={`${id}-title`} variant="subtitle2" color="text.secondary">
        {t("media_title")}
      </Typography>
      {files === 0 && songs > 0 && <Alert severity="info">{t("media_not_in_backup")}</Alert>}
      <RadioGroup
        aria-labelledby={`${id}-title`}
        value={choice.media}
        onChange={(e) => onChange({ media: e.target.value as MediaMode })}
      >
        {MEDIA_MODES.map((mode) => (
          <FormControlLabel
            key={mode}
            value={mode}
            sx={{ alignItems: "flex-start", mr: 0 }}
            disabled={disabled || (files === 0 && mode !== "none")}
            control={
              <Radio slotProps={{ input: { "aria-label": t(`media_${mode}`), "aria-describedby": `${id}-${mode}` } }} />
            }
            label={<OptionLabel id={`${id}-${mode}`} label={t(`media_${mode}`)} hint={hint(mode)} />}
          />
        ))}
      </RadioGroup>
      {choice.media === "folders" && (
        <CheckList
          title={t("folders_title")}
          items={folders.map(({ path, songs, bytes }) => ({
            key: path,
            label: path || t("folder_none"),
            hint: amountText({ songs, bytes, exact: true }),
          }))}
          chosen={choice.folders}
          disabled={disabled}
          onChange={(chosen) => onChange({ folders: chosen })}
        />
      )}
      {files > 0 && station.playlists.some(({ kind }) => kind === "jingles") && (
        <Typography variant="body2" color="text.secondary">
          {t("media_jingles_hint")}
        </Typography>
      )}
    </Box>
  );
}
