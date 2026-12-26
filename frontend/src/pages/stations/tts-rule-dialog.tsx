import Alert from "@mui/material/Alert";
import AlertTitle from "@mui/material/AlertTitle";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveTtsRule, useTtsConflicts } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { TtsPlacement, TtsPregenerate, TtsRule, TtsTrigger } from "@/types/tts";
import {
  changeForm,
  chartModeHelps,
  conflictReasons,
  conflictRequest,
  formToRule,
  HOURLY,
  hasPlaylist,
  isBetween,
  isFormValid,
  MAX_EVERY_N,
  MAX_PREGENERATE_SONGS,
  ruleToForm,
  type TtsRuleForm,
  windowError,
} from "./tts-rule-form";
import { TtsTemplateSelect } from "./tts-template-select";
import { DAY_KEYS } from "./use-rule-summary";

const TRIGGERS: TtsTrigger[] = ["song", "playlist_start", "playlist_end", "schedule"];
const PLACEMENTS: TtsPlacement[] = ["before", "after"];
const MAX_TEXT = { htmlInput: { maxLength: 255 } };
const TIME_LABEL = { inputLabel: { shrink: true } };

function TimesField({ times, onChange }: { times: string[]; onChange: (times: string[]) => void }) {
  const { t } = useTranslation();
  const labelId = useId();
  const [draft, setDraft] = useState("");
  const add = (added: string[]) => onChange([...new Set([...times, ...added])].sort());

  return (
    <Box role="group" aria-labelledby={labelId}>
      <Typography id={labelId} variant="body2" color="text.secondary" sx={{ mb: 1 }}>
        {t("tts-rules:times")}
      </Typography>
      {times.length > 0 ? (
        <Box sx={{ display: "flex", flexWrap: "wrap", gap: 0.75, mb: 1.5 }}>
          {times.map((time) => (
            <Chip key={time} label={time} size="small" onDelete={() => onChange(times.filter((x) => x !== time))} />
          ))}
        </Box>
      ) : (
        <FormHelperText sx={{ mt: 0, mb: 1.5 }}>{t("tts-rules:times_required")}</FormHelperText>
      )}
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
        <TextField
          type="time"
          size="small"
          label={t("tts-rules:time_new")}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          slotProps={TIME_LABEL}
        />
        <Button
          disabled={!draft}
          onClick={() => {
            add([draft]);
            setDraft("");
          }}
        >
          {t("tts-rules:time_add")}
        </Button>
        <Button onClick={() => add(HOURLY)}>{t("tts-rules:times_hourly")}</Button>
      </Box>
      <FormHelperText>{t("tts-rules:times_hint")}</FormHelperText>
    </Box>
  );
}

function DaysField({ days, onChange }: { days: number[]; onChange: (days: number[]) => void }) {
  const { t } = useTranslation();
  const labelId = useId();
  return (
    <Box>
      <Typography id={labelId} variant="body2" color="text.secondary" sx={{ mb: 1 }}>
        {t("tts-rules:days")}
      </Typography>
      <ToggleButtonGroup
        size="small"
        fullWidth
        value={days}
        onChange={(_, value: number[]) => onChange([...value].sort((a, b) => a - b))}
        aria-labelledby={labelId}
      >
        {DAY_KEYS.map((key, day) => (
          <ToggleButton key={key} value={day} sx={{ px: 0.5, textTransform: "none" }}>
            {t(`schedule:day_${key}`)}
          </ToggleButton>
        ))}
      </ToggleButtonGroup>
      <FormHelperText>{t("tts-rules:days_hint")}</FormHelperText>
    </Box>
  );
}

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

  const { trigger } = form;
  const playlist = playlists.find((p) => p.id === form.playlist_id);
  const reasons = conflictReasons(conflictCheck.data?.conflicts ?? [], form);
  const windowProblem = windowError(form);
  const everyValid = isBetween(form.every_n, 1, MAX_EVERY_N);
  const aheadValid = isBetween(form.pregenerate_songs, 1, MAX_PREGENERATE_SONGS);
  const pregenerateModes: TtsPregenerate[] = [
    "none",
    "songs_ahead",
    ...(hasPlaylist(form) ? ["playlist" as const] : []),
  ];

  const handleSave = () =>
    saveRule.mutate(
      { id: rule?.id, data: formToRule(form, rule?.enabled ?? true) },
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
          <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
            <TextField
              select
              fullWidth
              size="small"
              label={t("tts-rules:trigger")}
              value={trigger}
              onChange={(e) => change({ trigger: e.target.value as TtsTrigger })}
            >
              {TRIGGERS.map((value) => (
                <MenuItem key={value} value={value}>
                  {t(`tts-rules:trigger_${value}`)}
                </MenuItem>
              ))}
            </TextField>
            {trigger !== "schedule" && (
              <TextField
                select
                fullWidth
                size="small"
                label={t("tts-rules:placement")}
                value={form.placement}
                onChange={(e) => change({ placement: e.target.value as TtsPlacement })}
              >
                {PLACEMENTS.map((value) => (
                  <MenuItem key={value} value={value}>
                    {t(`tts-rules:placement_${trigger}_${value}`)}
                  </MenuItem>
                ))}
              </TextField>
            )}
          </Box>

          {trigger !== "schedule" && (
            <TextField
              select
              size="small"
              label={t("tts-rules:playlist")}
              required={trigger !== "song"}
              value={playlist ? form.playlist_id : ""}
              onChange={(e) => change({ playlist_id: e.target.value })}
              helperText={trigger !== "song" && !form.playlist_id ? t("tts-rules:playlist_required") : undefined}
              slotProps={trigger === "song" ? { ...TIME_LABEL, select: { displayEmpty: true } } : undefined}
            >
              {trigger === "song" && <MenuItem value="">{t("tts-rules:playlist_any")}</MenuItem>}
              {playlists.map((p) => (
                <MenuItem key={p.id} value={p.id}>
                  {p.name}
                </MenuItem>
              ))}
            </TextField>
          )}

          {trigger === "song" && (
            <>
              <Box>
                <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
                  {(["match_title", "match_artist", "match_album"] as const).map((field) => (
                    <TextField
                      key={field}
                      fullWidth
                      size="small"
                      label={t(`tts-rules:${field}`)}
                      value={form[field]}
                      onChange={(e) => change({ [field]: e.target.value })}
                      slotProps={MAX_TEXT}
                    />
                  ))}
                </Box>
                <FormHelperText>{t("tts-rules:match_hint")}</FormHelperText>
              </Box>
              <TextField
                type="number"
                size="small"
                label={t("tts-rules:every_n")}
                value={form.every_n}
                onChange={(e) => change({ every_n: e.target.value })}
                error={!everyValid}
                helperText={
                  everyValid ? t("tts-rules:every_n_hint") : t("tts-rules:number_range", { min: 1, max: MAX_EVERY_N })
                }
                slotProps={{ htmlInput: { min: 1, max: MAX_EVERY_N } }}
              />
            </>
          )}

          {trigger === "schedule" && <TimesField times={form.times} onChange={(times) => change({ times })} />}

          <DaysField days={form.days} onChange={(days) => change({ days })} />

          {trigger !== "schedule" && (
            <Box>
              <Box sx={{ display: "flex", gap: 2 }}>
                {(["window_start", "window_end"] as const).map((field) => (
                  <TextField
                    key={field}
                    fullWidth
                    type="time"
                    size="small"
                    label={t(`tts-rules:${field}`)}
                    value={form[field]}
                    onChange={(e) => change({ [field]: e.target.value })}
                    error={!!windowProblem}
                    slotProps={TIME_LABEL}
                  />
                ))}
              </Box>
              <FormHelperText error={!!windowProblem}>
                {t(
                  `tts-rules:${windowProblem ?? (form.window_start > form.window_end ? "window_overnight" : "window_hint")}`,
                )}
              </FormHelperText>
            </Box>
          )}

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
