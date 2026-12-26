import Alert from "@mui/material/Alert";
import AlertTitle from "@mui/material/AlertTitle";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveTtsRule, useTtsConflicts } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { TtsPregenerate, TtsRule } from "@/types/tts";
import { PlaybackFields } from "./playback-fields";
import { RuleConditions } from "./rule-conditions";
import { hasPlaylist, isBetween } from "./rule-form";
import {
  changeForm,
  chartModeHelps,
  conflictReasons,
  conflictRequest,
  formToRule,
  isFormValid,
  MAX_PREGENERATE_SONGS,
  ruleToForm,
  type TtsRuleForm,
} from "./tts-rule-form";
import { TtsTemplateSelect } from "./tts-template-select";

const MAX_TEXT = { htmlInput: { maxLength: 255 } };

export function TtsRuleDialog({
  stationId,
  playlists,
  rule,
  onClose,
}: {
  stationId: string;
  playlists: Playlist[];
  /** `null` creates a new rule. */
  rule: TtsRule | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const [form, setForm] = useState(() => ruleToForm(rule));
  const saveRule = useSaveTtsRule(stationId);
  const conflictCheck = useTtsConflicts(conflictRequest(form));

  const change = (patch: Partial<TtsRuleForm>) => setForm((prev) => changeForm(prev, patch));

  const playlist = playlists.find((p) => p.id === form.playlist_id);
  const reasons = conflictReasons(conflictCheck.data?.conflicts ?? [], form);
  const aheadValid = isBetween(form.pregenerate_songs, 1, MAX_PREGENERATE_SONGS);
  const pregenerateModes: TtsPregenerate[] = [
    "none",
    "songs_ahead",
    ...(hasPlaylist(form) ? ["playlist" as const] : []),
  ];

  const handleSave = () =>
    saveRule.mutate(
      { id: rule?.id, data: formToRule(form, rule) },
      {
        onSuccess: onClose,
        onError: (err) => reportHttpError(showError, err, "Failed to save the TTS rule"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>{rule ? t("tts-rules:rule_edit") : t("tts-rules:rule_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            size="small"
            label={t("tts-rules:name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            slotProps={MAX_TEXT}
          />
          <TtsTemplateSelect
            stationId={stationId}
            value={form.template_id}
            onChange={(template_id) => change({ template_id })}
          />
          <RuleConditions form={form} playlists={playlists} onChange={change} />
          <PlaybackFields clip="tts" anchor={form.trigger} form={form} onChange={change} />

          <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
            <TextField
              select
              fullWidth
              size="small"
              label={t("tts-rules:pregenerate")}
              value={form.pregenerate}
              onChange={(e) => change({ pregenerate: e.target.value as TtsPregenerate })}
            >
              {pregenerateModes.map((value) => (
                <MenuItem key={value} value={value}>
                  {t(`tts-rules:pregenerate_${value}`)}
                </MenuItem>
              ))}
            </TextField>
            {form.pregenerate === "songs_ahead" && (
              <TextField
                type="number"
                fullWidth
                size="small"
                label={t("tts-rules:pregenerate_songs")}
                value={form.pregenerate_songs}
                onChange={(e) => change({ pregenerate_songs: e.target.value })}
                error={!aheadValid}
                helperText={
                  aheadValid ? undefined : t("tts-rules:number_range", { min: 1, max: MAX_PREGENERATE_SONGS })
                }
                slotProps={{ htmlInput: { min: 1, max: MAX_PREGENERATE_SONGS } }}
              />
            )}
          </Box>

          {reasons.length > 0 && (
            <Alert severity="error">
              <AlertTitle>{t("tts-rules:conflict_title")}</AlertTitle>
              <Box component="ul" sx={{ m: 0, pl: 2.5 }}>
                {reasons.map(([reason, tags]) => (
                  <li key={reason}>{t(`tts-rules:conflict_${reason}`, { tags: tags.join(", ") })}</li>
                ))}
              </Box>
              <Typography variant="body2" sx={{ mt: 1 }}>
                {chartModeHelps(reasons, playlist) && `${t("tts-rules:conflict_chart_hint")} `}
                {t("tts-rules:conflict_solution")}
              </Typography>
            </Alert>
          )}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button
          variant="contained"
          disabled={!isFormValid(form) || conflictCheck.isLoading || reasons.length > 0 || saveRule.isPending}
          onClick={handleSave}
        >
          {saveRule.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
