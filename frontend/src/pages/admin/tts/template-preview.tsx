import Headphones from "@mui/icons-material/Headphones";
import Subject from "@mui/icons-material/Subject";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { TtsPreview } from "@/types/tts";
import { MonoBlock } from "./mono-block";
import { PROVIDER_NAMES } from "./providers";

function PreviewResult({ result, synthesized }: { result: TtsPreview; synthesized: boolean }) {
  const { t } = useTranslation("tts");
  return (
    <Box aria-live="polite" sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      {result.error && (
        <Alert severity="error" sx={{ "& .MuiAlert-message": { flex: 1, minWidth: 0 } }}>
          <Typography variant="body2" sx={{ mb: 1 }}>
            {t("preview_error")}
          </Typography>
          <MonoBlock>{result.error}</MonoBlock>
        </Alert>
      )}
      {result.text && (
        <Box>
          <Typography variant="subtitle2">{t("preview_result")}</Typography>
          <Typography sx={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{result.text}</Typography>
        </Box>
      )}
      {result.text === "" && <Alert severity="info">{t("preview_empty")}</Alert>}
      {result.failures.length > 0 && (
        <Alert severity="warning" sx={{ "& .MuiAlert-message": { flex: 1, minWidth: 0 } }}>
          <Typography variant="body2">{t("preview_failures")}</Typography>
          {result.failures.map((failure) => (
            <Box key={failure.provider} sx={{ mt: 1 }}>
              <Typography variant="body2" sx={{ fontWeight: 600 }}>
                {PROVIDER_NAMES[failure.provider]}
              </Typography>
              <MonoBlock>{failure.message}</MonoBlock>
            </Box>
          ))}
        </Alert>
      )}
      {synthesized && result.text && !result.audio && !result.error && (
        <Alert severity="error">{t("preview_no_audio")}</Alert>
      )}
      {result.audio && (
        <Box>
          {/* biome-ignore lint/a11y/useMediaCaption: the spoken text is shown right above the player */}
          <audio controls autoPlay src={result.audio} aria-label={t("preview_player")} style={{ width: "100%" }} />
          {result.provider && (
            <Typography variant="caption" color="text.secondary">
              {t("preview_provider", { provider: PROVIDER_NAMES[result.provider] })}
            </Typography>
          )}
        </Box>
      )}
    </Box>
  );
}

export function TemplatePreview({
  result,
  synthesize,
  pending,
  disabled,
  onRun,
}: {
  result: TtsPreview | undefined;
  /** Whether the last run also asked for audio. */
  synthesize: boolean;
  pending: boolean;
  disabled: boolean;
  onRun: (synthesize: boolean) => void;
}) {
  const { t } = useTranslation("tts");
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box>
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t("preview_title")}
        </Typography>
        <Typography variant="body2" color="text.secondary">
          {t("preview_help")}
        </Typography>
      </Box>
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
        <Button variant="outlined" startIcon={<Subject />} disabled={disabled || pending} onClick={() => onRun(false)}>
          {pending && !synthesize ? t("preview_text_pending") : t("preview_text")}
        </Button>
        <Button
          variant="outlined"
          startIcon={<Headphones />}
          disabled={disabled || pending}
          onClick={() => onRun(true)}
        >
          {pending && synthesize ? t("preview_listen_pending") : t("preview_listen")}
        </Button>
      </Box>
      {result && <PreviewResult result={result} synthesized={synthesize} />}
    </Box>
  );
}
