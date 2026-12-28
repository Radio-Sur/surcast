import Box from "@mui/material/Box";
import { useTranslation } from "react-i18next";
import type { TtsVoices } from "@/types/tts";
import { PROVIDER_NAMES, PROVIDERS } from "./providers";
import { VoiceField } from "./voice-field";

/** The voice of every provider for one text. */
export function VoiceFields({
  language,
  voices,
  onChange,
}: {
  language: string;
  voices: TtsVoices;
  onChange: (voices: TtsVoices) => void;
}) {
  const { t } = useTranslation("tts");
  return (
    <Box sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(3, 1fr)" } }}>
      {PROVIDERS.map((provider) => (
        <VoiceField
          key={provider}
          provider={provider}
          language={language}
          label={t("voice_of", { provider: PROVIDER_NAMES[provider] })}
          value={voices[provider] ?? ""}
          onChange={(voice) => onChange({ ...voices, [provider]: voice })}
        />
      ))}
    </Box>
  );
}
