import Checkbox from "@mui/material/Checkbox";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormGroup from "@mui/material/FormGroup";
import FormHelperText from "@mui/material/FormHelperText";
import { useTranslation } from "react-i18next";
import type { BackupContents } from "@/types/backups";

/** What a backup contains beyond the parts that are always included. */
export function ContentsFields({
  value,
  onChange,
}: {
  value: BackupContents;
  onChange: (change: Partial<BackupContents>) => void;
}) {
  const { t } = useTranslation("backups");
  return (
    <FormGroup>
      <FormControlLabel
        control={
          <Checkbox checked={value.include_music} onChange={(e) => onChange({ include_music: e.target.checked })} />
        }
        label={t("include_music")}
      />
      <FormHelperText sx={{ mt: 0, ml: 4 }}>{t("include_music_hint")}</FormHelperText>
      <FormControlLabel
        control={
          <Checkbox
            checked={value.include_recordings}
            onChange={(e) => onChange({ include_recordings: e.target.checked })}
          />
        }
        label={t("include_recordings")}
      />
    </FormGroup>
  );
}
