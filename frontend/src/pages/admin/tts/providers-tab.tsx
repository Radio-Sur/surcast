import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  arrayMove,
  SortableContext,
  sortableKeyboardCoordinates,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import Save from "@mui/icons-material/Save";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Skeleton from "@mui/material/Skeleton";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveTtsSettings, useTtsSettings } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { SaveTtsProvider, SaveTtsSettings, TtsProvider, TtsSettings } from "@/types/tts";
import { LoadError } from "./load-error";
import { ProviderCard, type ProviderDraft } from "./provider-card";

interface Draft {
  retention: string;
  timeout: string;
  providers: ProviderDraft[];
}

function toDraft(settings: TtsSettings): Draft {
  return {
    retention: String(settings.retention_hours),
    timeout: String(settings.script_timeout_seconds),
    providers: settings.providers.map((provider) => ({
      ...provider,
      keyAction: provider.has_api_key ? "keep" : "replace",
      apiKey: "",
    })),
  };
}

function toRequest(draft: Draft): SaveTtsSettings {
  return {
    retention_hours: Number(draft.retention),
    script_timeout_seconds: Number(draft.timeout),
    providers: draft.providers.map(({ provider, enabled, voice, model, keyAction, apiKey }) => {
      const request: SaveTtsProvider = { provider, enabled, voice: voice.trim(), model: model.trim() };
      if (keyAction === "remove") request.api_key = "";
      else if (keyAction === "replace" && apiKey.trim()) request.api_key = apiKey.trim();
      return request;
    }),
  };
}

function ProvidersForm({ settings }: { settings: TtsSettings }) {
  const { t } = useTranslation(["tts", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const save = useSaveTtsSettings();
  const [draft, setDraft] = useState(() => toDraft(settings));
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const request = toRequest(draft);
  const dirty = JSON.stringify(request) !== JSON.stringify(toRequest(toDraft(settings)));
  const retentionValid = /^\d{1,6}$/.test(draft.retention);
  const timeoutValid =
    /^\d+$/.test(draft.timeout) && request.script_timeout_seconds >= 1 && request.script_timeout_seconds <= 300;

  const move = (from: number, to: number) =>
    setDraft((previous) => ({ ...previous, providers: arrayMove(previous.providers, from, to) }));

  const updateProvider = (provider: TtsProvider, changes: Partial<ProviderDraft>) =>
    setDraft((previous) => ({
      ...previous,
      providers: previous.providers.map((item) => (item.provider === provider ? { ...item, ...changes } : item)),
    }));

  const handleDragEnd = ({ active, over }: DragEndEvent) => {
    if (!over || active.id === over.id) return;
    const indexOf = (id: unknown) => draft.providers.findIndex((item) => item.provider === id);
    move(indexOf(active.id), indexOf(over.id));
  };

  const handleSave = () =>
    save.mutate(request, {
      onSuccess: (saved) => {
        setDraft(toDraft(saved));
        showSnackbar(t("settings_saved"), "success");
      },
      onError: (error) => reportHttpError(showError, error, "Failed to save TTS settings"),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 900 }}>
      <Typography variant="body2" color="text.secondary">
        {t("providers_intro")}
      </Typography>
      {draft.providers.every((provider) => !provider.enabled) && (
        <Alert severity="warning">{t("providers_none_enabled")}</Alert>
      )}
      <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={handleDragEnd}>
        <SortableContext items={draft.providers.map((item) => item.provider)} strategy={verticalListSortingStrategy}>
          <Box
            component="ol"
            aria-label={t("providers_order")}
            sx={{ listStyle: "none", m: 0, p: 0, display: "flex", flexDirection: "column", gap: 2 }}
          >
            {draft.providers.map((item, index) => (
              <ProviderCard
                key={item.provider}
                draft={item}
                position={index + 1}
                isLast={index === draft.providers.length - 1}
                onChange={(changes) => updateProvider(item.provider, changes)}
                onMove={(offset) => move(index, index + offset)}
              />
            ))}
          </Box>
        </SortableContext>
      </DndContext>

      <Card variant="outlined" sx={{ borderRadius: 3 }}>
        <CardContent sx={{ display: "flex", flexDirection: "column", gap: 2, p: 2, "&:last-child": { pb: 2 } }}>
          <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
            {t("settings_title")}
          </Typography>
          <Box sx={{ display: "grid", gap: 2, gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(2, 1fr)" } }}>
            <TextField
              size="small"
              type="number"
              label={t("retention_hours")}
              value={draft.retention}
              onChange={(e) => setDraft({ ...draft, retention: e.target.value })}
              error={!retentionValid}
              helperText={t(retentionValid ? "retention_help" : "retention_invalid")}
              slotProps={{ htmlInput: { min: 0, max: 999999 } }}
            />
            <TextField
              size="small"
              type="number"
              label={t("script_timeout")}
              value={draft.timeout}
              onChange={(e) => setDraft({ ...draft, timeout: e.target.value })}
              error={!timeoutValid}
              helperText={t(timeoutValid ? "script_timeout_help" : "script_timeout_invalid")}
              slotProps={{ htmlInput: { min: 1, max: 300 } }}
            />
          </Box>
        </CardContent>
      </Card>

      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 2 }}>
        <Button
          variant="contained"
          startIcon={<Save />}
          onClick={handleSave}
          disabled={!dirty || !retentionValid || !timeoutValid || save.isPending}
        >
          {save.isPending ? t("common:saving") : t("common:save")}
        </Button>
        {dirty && (
          <>
            <Button onClick={() => setDraft(toDraft(settings))} disabled={save.isPending}>
              {t("discard")}
            </Button>
            <Typography variant="body2" color="text.secondary" role="status">
              {t("settings_dirty")}
            </Typography>
          </>
        )}
      </Box>
    </Box>
  );
}

export function ProvidersTab() {
  const { data, error, refetch } = useTtsSettings();
  if (data) return <ProvidersForm settings={data} />;
  return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />;
}
