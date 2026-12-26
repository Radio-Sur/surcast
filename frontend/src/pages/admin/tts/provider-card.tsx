import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import KeyboardArrowDown from "@mui/icons-material/KeyboardArrowDown";
import KeyboardArrowUp from "@mui/icons-material/KeyboardArrowUp";
import Alert from "@mui/material/Alert";
import Autocomplete from "@mui/material/Autocomplete";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import IconButton from "@mui/material/IconButton";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { GripDots } from "@/components/queue";
import type { TtsProviderSettings } from "@/types/tts";
import { PROVIDER_NAMES } from "./providers";
import { VoiceField } from "./voice-field";

const ELEVENLABS_MODELS = ["eleven_multilingual_v2", "eleven_v3", "eleven_flash_v2_5", "eleven_turbo_v2_5"];

export interface ProviderDraft extends TtsProviderSettings {
  /** What saving does with the stored key. */
  keyAction: "keep" | "replace" | "remove";
  apiKey: string;
}

function ApiKeyField({
  draft,
  onChange,
}: {
  draft: ProviderDraft;
  onChange: (changes: Partial<ProviderDraft>) => void;
}) {
  const { t } = useTranslation(["tts", "common"]);

  if (draft.keyAction === "replace") {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 1 }}>
        <TextField
          fullWidth
          size="small"
          type="password"
          label={t("api_key")}
          helperText={t("api_key_help")}
          value={draft.apiKey}
          onChange={(e) => onChange({ apiKey: e.target.value })}
          slotProps={{ htmlInput: { autoComplete: "new-password" } }}
        />
        {draft.has_api_key && (
          <Button size="small" onClick={() => onChange({ keyAction: "keep", apiKey: "" })}>
            {t("api_key_undo")}
          </Button>
        )}
      </Box>
    );
  }

  return (
    <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
      <Typography variant="body2">{t(draft.keyAction === "remove" ? "api_key_removed" : "api_key_stored")}</Typography>
      {draft.keyAction === "remove" ? (
        <Button size="small" onClick={() => onChange({ keyAction: "keep" })}>
          {t("api_key_undo")}
        </Button>
      ) : (
        <>
          <Button size="small" onClick={() => onChange({ keyAction: "replace" })}>
            {t("api_key_replace")}
          </Button>
          <Button size="small" color="error" onClick={() => onChange({ keyAction: "remove" })}>
            {t("api_key_remove")}
          </Button>
        </>
      )}
    </Box>
  );
}

export function ProviderCard({
  draft,
  position,
  isLast,
  onChange,
  onMove,
}: {
  draft: ProviderDraft;
  position: number;
  isLast: boolean;
  onChange: (changes: Partial<ProviderDraft>) => void;
  onMove: (offset: -1 | 1) => void;
}) {
  const { t } = useTranslation(["tts", "common"]);
  const { attributes, listeners, setNodeRef, setActivatorNodeRef, transform, transition, isDragging } = useSortable({
    id: draft.provider,
  });
  const provider = PROVIDER_NAMES[draft.provider];
  const needsKey = draft.provider === "elevenlabs";
  const hasKey = draft.keyAction === "keep" || (draft.keyAction === "replace" && draft.apiKey.trim() !== "");

  return (
    <Card
      ref={setNodeRef}
      component="li"
      variant="outlined"
      style={{
        // `Translate`: the cards differ in height, `Transform` would stretch them.
        transform: CSS.Translate.toString(transform),
        transition,
        opacity: isDragging ? 0.5 : 1,
        zIndex: isDragging ? 10 : undefined,
        position: "relative",
      }}
      sx={{ borderRadius: 3 }}
    >
      <CardContent sx={{ display: "flex", flexDirection: "column", gap: 2, p: 2, "&:last-child": { pb: 2 } }}>
        <Box sx={{ display: "flex", alignItems: "center", gap: { xs: 0.5, sm: 1 } }}>
          <IconButton
            ref={setActivatorNodeRef}
            {...attributes}
            {...listeners}
            aria-label={t("provider_drag", { provider })}
            sx={{ touchAction: "none", cursor: "grab" }}
          >
            <GripDots />
          </IconButton>
          <Typography variant="subtitle1" component="h3" noWrap sx={{ flex: 1, minWidth: 0, fontWeight: 600 }}>
            {position}. {provider}
          </Typography>
          <IconButton aria-label={t("provider_up", { provider })} disabled={position === 1} onClick={() => onMove(-1)}>
            <KeyboardArrowUp />
          </IconButton>
          <IconButton aria-label={t("provider_down", { provider })} disabled={isLast} onClick={() => onMove(1)}>
            <KeyboardArrowDown />
          </IconButton>
          <Switch
            checked={draft.enabled}
            onChange={(e) => onChange({ enabled: e.target.checked })}
            slotProps={{ input: { "aria-label": t("provider_enabled", { provider }) } }}
          />
        </Box>
        <Typography variant="body2" color="text.secondary">
          {t(`provider_${draft.provider}_help`)}
        </Typography>
        <Box sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(2, 1fr)" } }}>
          <VoiceField
            provider={draft.provider}
            label={t("provider_voice")}
            helperText={t(needsKey ? "provider_voice_elevenlabs_help" : "provider_voice_help")}
            value={draft.voice}
            onChange={(voice) => onChange({ voice })}
          />
          {needsKey && (
            <Autocomplete
              freeSolo
              forcePopupIcon
              openText={t("common:open")}
              closeText={t("common:close")}
              size="small"
              options={ELEVENLABS_MODELS}
              value={draft.model || null}
              inputValue={draft.model}
              onInputChange={(_, model) => onChange({ model })}
              renderInput={(params) => <TextField {...params} label={t("provider_model")} />}
            />
          )}
        </Box>
        {needsKey && <ApiKeyField draft={draft} onChange={onChange} />}
        {needsKey && draft.enabled && !hasKey && <Alert severity="warning">{t("api_key_missing")}</Alert>}
      </CardContent>
    </Card>
  );
}
