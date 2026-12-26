import Save from "@mui/icons-material/Save";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveBackupSettings } from "@/hooks/use-backups";
import { formatDateTime } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { DAY_KEYS } from "@/pages/stations/use-rule-summary";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { BackupSettings } from "@/types/backups";
import { ContentsFields } from "./contents-fields";

const MAX_KEPT = 1000;

interface Draft extends Omit<BackupSettings, "keep_count"> {
  /** As typed. */
  keep_count: string;
}

const toDraft = (settings: BackupSettings): Draft => ({
  ...settings,
  time: settings.time.slice(0, 5),
  keep_count: String(settings.keep_count),
});

export function ScheduleForm({ settings, nextRunAt }: { settings: BackupSettings; nextRunAt: string | null }) {
  const { t, i18n } = useTranslation(["backups", "common", "schedule"]);
  const { showError, showSnackbar } = useSnackbar();
  const save = useSaveBackupSettings();
  const daysId = useId();
  const [draft, setDraft] = useState(() => toDraft(settings));
  const change = (changed: Partial<Draft>) => setDraft((previous) => ({ ...previous, ...changed }));

  const keepValid = /^\d+$/.test(draft.keep_count) && Number(draft.keep_count) <= MAX_KEPT;
  const dirty = JSON.stringify(draft) !== JSON.stringify(toDraft(settings));

  const handleSave = () =>
    save.mutate(
      { ...draft, time: `${draft.time}:00`, keep_count: Number(draft.keep_count) },
      {
        onSuccess: (saved) => {
          setDraft(toDraft(saved));
          showSnackbar(t("schedule_saved"), "success");
        },
        onError: (error) => reportHttpError(showError, error, "Failed to save the backup schedule"),
      },
    );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2 }}>
      <FormControlLabel
        control={<Switch checked={draft.enabled} onChange={(e) => change({ enabled: e.target.checked })} />}
        label={t("schedule_enabled")}
      />
      {draft.enabled && (
        <>
          <Box sx={{ width: "100%", maxWidth: 480 }}>
            <Typography id={daysId} variant="body2" color="text.secondary" sx={{ mb: 1 }}>
              {t("schedule_days")}
            </Typography>
            <ToggleButtonGroup
              size="small"
              fullWidth
              value={draft.days}
              onChange={(_, days: number[]) => change({ days: [...days].sort((a, b) => a - b) })}
              aria-labelledby={daysId}
            >
              {DAY_KEYS.map((key, day) => (
                <ToggleButton key={key} value={day} sx={{ px: 0.5, textTransform: "none" }}>
                  {t(`schedule:day_${key}`)}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
            <FormHelperText>{t("schedule_days_hint")}</FormHelperText>
          </Box>
          <TextField
            type="time"
            size="small"
            label={t("schedule_time")}
            value={draft.time}
            onChange={(e) => change({ time: e.target.value })}
            error={!draft.time}
            helperText={t(draft.time ? "schedule_time_hint" : "schedule_time_required")}
            slotProps={{ inputLabel: { shrink: true } }}
            sx={{ width: "100%", maxWidth: 480 }}
          />
          <TextField
            type="number"
            size="small"
            label={t("schedule_keep")}
            value={draft.keep_count}
            onChange={(e) => change({ keep_count: e.target.value })}
            error={!keepValid}
            helperText={keepValid ? t("schedule_keep_hint") : t("schedule_keep_invalid", { max: MAX_KEPT })}
            slotProps={{ htmlInput: { min: 0, max: MAX_KEPT } }}
            sx={{ width: "100%", maxWidth: 480 }}
          />
          <Box>
            <Typography variant="body2" color="text.secondary">
              {t("schedule_include")}
            </Typography>
            <ContentsFields value={draft} onChange={change} />
          </Box>
        </>
      )}
      {nextRunAt && !dirty && (
        <Typography variant="body2">
          {t("schedule_next", { date: formatDateTime(nextRunAt, i18n.language) })}
        </Typography>
      )}
      <Button
        variant="contained"
        startIcon={<Save />}
        onClick={handleSave}
        disabled={!dirty || !draft.time || !keepValid || save.isPending}
      >
        {t(save.isPending ? "common:saving" : "common:save")}
      </Button>
    </Box>
  );
}
