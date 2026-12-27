import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { HolidayRuleField } from "@/components/holiday-rule-field";
import { ValidityFields } from "@/components/validity-fields";
import type { Playlist } from "@/types";
import type { RuleTrigger } from "@/types/blocks";
import { songAnchor } from "./playback-form";
import { HOURLY, isBetween, MAX_EVERY_MINUTES, MAX_EVERY_N, type RuleForm, windowError } from "./rule-form";
import { DAY_KEYS } from "./use-rule-summary";

const TRIGGERS: RuleTrigger[] = ["song", "playlist_start", "playlist_end", "schedule", "interval"];
const MAX_TEXT = { htmlInput: { maxLength: 255 } };
const TIME_LABEL = { inputLabel: { shrink: true } };

export function TimesField({
  times,
  hint,
  onChange,
}: {
  times: string[];
  hint: string;
  onChange: (times: string[]) => void;
}) {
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
      <FormHelperText>{hint}</FormHelperText>
    </Box>
  );
}

export function DaysField({ days, onChange }: { days: number[]; onChange: (days: number[]) => void }) {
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

/** When a rule works. The same for TTS and jingles. */
export function RuleConditions({
  form,
  playlists,
  onChange,
}: {
  form: RuleForm;
  playlists: Playlist[];
  onChange: (patch: Partial<RuleForm>) => void;
}) {
  const { t } = useTranslation();
  const { trigger } = form;
  const windowProblem = windowError(form);
  const everyValid = isBetween(form.every_n, 1, MAX_EVERY_N);
  const minutesValid = isBetween(form.every_minutes, 1, MAX_EVERY_MINUTES);

  return (
    <>
      <TextField
        select
        size="small"
        label={t("tts-rules:trigger")}
        value={trigger}
        onChange={(e) => onChange({ trigger: e.target.value as RuleTrigger })}
      >
        {TRIGGERS.map((value) => (
          <MenuItem key={value} value={value}>
            {t(`tts-rules:trigger_${value}`)}
          </MenuItem>
        ))}
      </TextField>

      {songAnchor(trigger) && (
        <TextField
          select
          size="small"
          label={t("tts-rules:playlist")}
          required={trigger !== "song"}
          value={form.playlist_id}
          onChange={(e) => onChange({ playlist_id: e.target.value })}
          helperText={trigger !== "song" && !form.playlist_id ? t("tts-rules:playlist_required") : undefined}
          slotProps={trigger === "song" ? { ...TIME_LABEL, select: { displayEmpty: true } } : undefined}
        >
          {trigger === "song" && <MenuItem value="">{t("tts-rules:playlist_any")}</MenuItem>}
          {form.playlist_id && !playlists.some((p) => p.id === form.playlist_id) && (
            <MenuItem value={form.playlist_id}>{t("tts-rules:playlist_unknown")}</MenuItem>
          )}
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
                  onChange={(e) => onChange({ [field]: e.target.value })}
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
            onChange={(e) => onChange({ every_n: e.target.value })}
            error={!everyValid}
            helperText={
              everyValid ? t("tts-rules:every_n_hint") : t("tts-rules:number_range", { min: 1, max: MAX_EVERY_N })
            }
            slotProps={{ htmlInput: { min: 1, max: MAX_EVERY_N } }}
          />
        </>
      )}

      {trigger === "interval" && (
        <TextField
          type="number"
          size="small"
          label={t("tts-rules:every_minutes")}
          value={form.every_minutes}
          onChange={(e) => onChange({ every_minutes: e.target.value })}
          error={!minutesValid}
          helperText={
            minutesValid
              ? t(`tts-rules:every_minutes_hint_${form.mode}`)
              : t("tts-rules:number_range", { min: 1, max: MAX_EVERY_MINUTES })
          }
          slotProps={{ htmlInput: { min: 1, max: MAX_EVERY_MINUTES } }}
        />
      )}

      {trigger === "schedule" && (
        <TimesField
          times={form.times}
          hint={t(`tts-rules:times_hint_${form.mode}`)}
          onChange={(times) => onChange({ times })}
        />
      )}

      <DaysField days={form.days} onChange={(days) => onChange({ days })} />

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
                onChange={(e) => onChange({ [field]: e.target.value })}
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

      <HolidayRuleField value={form.holiday_rule} onChange={(holiday_rule) => onChange({ holiday_rule })} />
      <ValidityFields value={form} onChange={onChange} />
    </>
  );
}
