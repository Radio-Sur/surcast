import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveAdBreak } from "@/hooks/use-campaigns";
import { useJingleSets } from "@/hooks/use-jingles";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AdBreak } from "@/types/campaigns";
import { DaysField, TimesField } from "./rule-conditions";
import { isBetween, MAX_EVERY_MINUTES, toInput, toTime } from "./rule-form";
import { TtsTemplateSelect } from "./tts-template-select";

const MIN_SECONDS = 5;
const MAX_SECONDS = 3600;

/** Dialog state: raw input values, "" for no jingle or speech. */
interface AdBreakForm {
  name: string;
  when: "interval" | "times";
  times: string[];
  every_minutes: string;
  days: number[];
  max_seconds: string;
  opening: string;
  opening_speech: string;
  closing_speech: string;
  closing: string;
}

function toForm(adBreak: AdBreak | null): AdBreakForm {
  return {
    name: adBreak?.name ?? "",
    when: adBreak && adBreak.every_minutes === null ? "times" : "interval",
    times: adBreak?.times.map(toInput) ?? [],
    every_minutes: String(adBreak?.every_minutes ?? 30),
    days: adBreak?.days ?? [],
    max_seconds: String(adBreak?.max_seconds ?? 120),
    opening: adBreak?.opening_set_id ?? "",
    opening_speech: adBreak?.opening_template_id ?? "",
    closing_speech: adBreak?.closing_template_id ?? "",
    closing: adBreak?.closing_set_id ?? "",
  };
}

export function AdBreakDialog({
  stationId,
  adBreak,
  onClose,
}: {
  stationId: string;
  /** `null` creates a new break. */
  adBreak: AdBreak | null;
  onClose: () => void;
}) {
  const { t } = useTranslation(["campaigns", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const { data: sets } = useJingleSets(stationId);
  const save = useSaveAdBreak(stationId);
  const [form, setForm] = useState(() => toForm(adBreak));
  const change = (patch: Partial<AdBreakForm>) => setForm((previous) => ({ ...previous, ...patch }));

  const interval = form.when === "interval";
  const minutesValid = isBetween(form.every_minutes, 1, MAX_EVERY_MINUTES);
  const secondsValid = isBetween(form.max_seconds, MIN_SECONDS, MAX_SECONDS);
  const valid = secondsValid && (interval ? minutesValid : form.times.length > 0);

  const handleSave = () =>
    save.mutate(
      {
        id: adBreak?.id,
        data: {
          name: form.name.trim(),
          enabled: adBreak?.enabled ?? true,
          times: interval ? [] : form.times.map(toTime),
          every_minutes: interval ? Number(form.every_minutes) : null,
          days: form.days,
          max_seconds: Number(form.max_seconds),
          opening_set_id: form.opening || null,
          opening_template_id: form.opening_speech || null,
          closing_template_id: form.closing_speech || null,
          closing_set_id: form.closing || null,
        },
      },
      {
        onSuccess: onClose,
        onError: (err) => reportHttpError(showError, err, "Failed to save the ad break"),
      },
    );

  const renderJingle = (field: "opening" | "closing") =>
    !!sets?.length && (
      <TextField
        select
        size="small"
        label={t(field)}
        value={form[field]}
        onChange={(e) => change({ [field]: e.target.value })}
        helperText={form[field] ? t("jingle_hint") : undefined}
        slotProps={{ inputLabel: { shrink: true }, select: { displayEmpty: true } }}
      >
        <MenuItem value="">{t("jingle_none")}</MenuItem>
        {sets.map((set) => (
          <MenuItem key={set.id} value={set.id}>
            {set.name}
          </MenuItem>
        ))}
      </TextField>
    );
  const renderSpeech = (field: "opening_speech" | "closing_speech") => (
    <TtsTemplateSelect
      stationId={stationId}
      value={form[field]}
      onChange={(templateId) => change({ [field]: templateId })}
      optional={{ label: t(field), none: t("speech_none"), hint: t("speech_hint") }}
    />
  );

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(adBreak ? "break_edit" : "break_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            size="small"
            label={t("break_name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            select
            size="small"
            label={t("break_when")}
            value={form.when}
            onChange={(e) => change({ when: e.target.value as AdBreakForm["when"] })}
          >
            <MenuItem value="interval">{t("break_interval")}</MenuItem>
            <MenuItem value="times">{t("break_times")}</MenuItem>
          </TextField>
          {interval ? (
            <TextField
              type="number"
              size="small"
              label={t("every_minutes")}
              value={form.every_minutes}
              onChange={(e) => change({ every_minutes: e.target.value })}
              error={!minutesValid}
              helperText={
                minutesValid ? t("every_minutes_hint") : t("number_range", { min: 1, max: MAX_EVERY_MINUTES })
              }
              slotProps={{ htmlInput: { min: 1, max: MAX_EVERY_MINUTES } }}
            />
          ) : (
            <TimesField times={form.times} hint={t("times_hint")} onChange={(times) => change({ times })} />
          )}
          <DaysField days={form.days} onChange={(days) => change({ days })} />
          <TextField
            type="number"
            size="small"
            label={t("max_seconds")}
            value={form.max_seconds}
            onChange={(e) => change({ max_seconds: e.target.value })}
            error={!secondsValid}
            helperText={
              secondsValid ? t("max_seconds_hint") : t("number_range", { min: MIN_SECONDS, max: MAX_SECONDS })
            }
            slotProps={{ htmlInput: { min: MIN_SECONDS, max: MAX_SECONDS } }}
          />
          {/* As they are heard, the spots between the two speeches. */}
          {renderJingle("opening")}
          {renderSpeech("opening_speech")}
          {renderSpeech("closing_speech")}
          {renderJingle("closing")}
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!valid || save.isPending} onClick={handleSave}>
          {t(save.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
