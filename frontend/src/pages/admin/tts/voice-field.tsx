import Autocomplete, { createFilterOptions } from "@mui/material/Autocomplete";
import Box from "@mui/material/Box";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useTtsVoices } from "@/hooks/use-tts";
import type { TtsProvider, TtsVoice } from "@/types/tts";

const filterOptions = createFilterOptions<TtsVoice>({
  stringify: (voice) => `${voice.name} ${voice.id} ${voice.language}`,
});

/** Voices of the wanted language first, then grouped by language. */
function sortVoices(voices: TtsVoice[], language: string): TtsVoice[] {
  const base = language.split("-")[0].toLowerCase();
  const matches = (voice: TtsVoice) => base !== "" && voice.language.split("-")[0].toLowerCase() === base;
  return [...voices].sort(
    (a, b) =>
      Number(matches(b)) - Number(matches(a)) || a.language.localeCompare(b.language) || a.name.localeCompare(b.name),
  );
}

/** Voice ID picker. The list is only a help: any ID can be typed. */
export function VoiceField({
  provider,
  language = "",
  label,
  helperText,
  value,
  onChange,
}: {
  provider: TtsProvider;
  language?: string;
  label: string;
  helperText?: string;
  value: string;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation(["tts", "common"]);
  const [opened, setOpened] = useState(false);
  const { data, isFetching, isError, refetch } = useTtsVoices(provider, opened);
  const voices = useMemo(() => sortVoices(data ?? [], language), [data, language]);
  const selectedName = voices.find((voice) => voice.id === value)?.name;

  return (
    <Autocomplete
      freeSolo
      forcePopupIcon
      openText={t("common:open")}
      closeText={t("common:close")}
      size="small"
      options={voices}
      filterOptions={filterOptions}
      loading={isFetching}
      loadingText={t("voice_loading")}
      onOpen={() => {
        setOpened(true);
        if (isError) refetch();
      }}
      value={value || null}
      inputValue={value}
      onInputChange={(_, next) => onChange(next)}
      getOptionLabel={(voice) => (typeof voice === "string" ? voice : voice.id)}
      getOptionKey={(voice) => (typeof voice === "string" ? voice : voice.id)}
      isOptionEqualToValue={(voice, selected) => voice.id === (typeof selected === "string" ? selected : selected.id)}
      groupBy={(voice) => voice.language || t("voice_other_languages")}
      renderOption={({ key, ...props }, voice) => (
        <Box component="li" key={key} {...props}>
          <Box sx={{ minWidth: 0 }}>
            <Typography variant="body2">{voice.name}</Typography>
            <Typography variant="caption" color="text.secondary" sx={{ overflowWrap: "anywhere" }}>
              {voice.id}
            </Typography>
          </Box>
        </Box>
      )}
      renderInput={(params) => (
        <TextField
          {...params}
          label={label}
          helperText={isError ? t("voice_load_failed") : (selectedName ?? helperText)}
        />
      )}
    />
  );
}
