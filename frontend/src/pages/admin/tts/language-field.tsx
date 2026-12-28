import Autocomplete from "@mui/material/Autocomplete";
import Box from "@mui/material/Box";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";

const LANGUAGES = [
  "pl-PL",
  "en-US",
  "en-GB",
  "cs-CZ",
  "de-DE",
  "es-ES",
  "fr-FR",
  "it-IT",
  "nl-NL",
  "pt-BR",
  "pt-PT",
  "sk-SK",
  "sv-SE",
  "uk-UA",
];

/** Language tag picker. The list is only a help: any tag can be typed. */
export function LanguageField({ value, onChange }: { value: string; onChange: (language: string) => void }) {
  const { t, i18n } = useTranslation(["tts", "common"]);
  const names = useMemo(() => new Intl.DisplayNames([i18n.language], { type: "language" }), [i18n.language]);

  return (
    <Autocomplete
      freeSolo
      forcePopupIcon
      openText={t("common:open")}
      closeText={t("common:close")}
      size="small"
      options={LANGUAGES}
      value={value || null}
      inputValue={value}
      onInputChange={(_, language) => onChange(language)}
      renderOption={({ key, ...props }, language) => (
        <Box component="li" key={key} {...props} sx={{ gap: 1 }}>
          {names.of(language)}
          <Typography variant="caption" color="text.secondary">
            {language}
          </Typography>
        </Box>
      )}
      renderInput={(params) => (
        <TextField {...params} required label={t("template_language")} helperText={t("template_language_help")} />
      )}
    />
  );
}
