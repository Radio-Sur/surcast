import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveLiveSettings } from "@/hooks/use-live";
import { useMountFormats } from "@/hooks/use-mounts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { LiveSettings } from "@/types/live";
import { FormatFields } from "./format-fields";
import {
  BUFFER_RANGE,
  isChanged,
  type LiveSettingsForm,
  parseSeconds,
  TRANSITION_RANGE,
  toForm,
  toRequest,
} from "./live-settings-form";
import { TabCard } from "./tab-card";

function SecondsField({
  label,
  value,
  range,
  onChange,
}: {
  label: string;
  value: string;
  range: { min: number; max: number };
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation("live");
  const valid = parseSeconds(value, range) !== null;
  return (
    <TextField
      type="number"
      size="small"
      label={label}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      error={!valid}
      helperText={valid ? undefined : t("seconds_range", range)}
      slotProps={{ htmlInput: { ...range, step: 0.1 } }}
      sx={{ width: { xs: "100%", sm: 200 } }}
    />
  );
}

function Option({
  label,
  hint,
  checked,
  onChange,
  children,
}: {
  label: string;
  hint: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  children?: ReactNode;
}) {
  return (
    <Box>
      <FormControlLabel
        control={<Switch checked={checked} onChange={(e) => onChange(e.target.checked)} />}
        label={label}
      />
      <FormHelperText sx={{ mt: 0, mb: checked && children ? 1.5 : 0 }}>{hint}</FormHelperText>
      {checked && children}
    </Box>
  );
}

export function LiveSettingsCard({ stationId, settings }: { stationId: string; settings: LiveSettings }) {
  const { t, i18n } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const { data: formats } = useMountFormats(stationId);
  const saveSettings = useSaveLiveSettings(stationId);
  const [form, setForm] = useState(() => toForm(settings));

  const change = (patch: Partial<LiveSettingsForm>) => setForm((prev) => ({ ...prev, ...patch }));
  const request = toRequest(form, settings);
  const delay = request && (request.buffer_ms + (request.transition_before ? request.transition_before_ms : 0)) / 1000;

  const handleSave = () => {
    if (!request) return;
    saveSettings.mutate(request, {
      onSuccess: () => showSnackbar(t("live:settings_saved"), "success"),
      onError: (err) => reportHttpError(showError, err, "Failed to save the live settings"),
    });
  };

  return (
    <TabCard title={t("live:settings_title")}>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}>
        <Box>
          <SecondsField
            label={t("live:buffer")}
            value={form.buffer}
            range={BUFFER_RANGE}
            onChange={(buffer) => change({ buffer })}
          />
          <FormHelperText>{t("live:buffer_hint")}</FormHelperText>
        </Box>
        <Option
          label={t("live:transition_before")}
          hint={t("live:transition_before_hint")}
          checked={form.transition_before}
          onChange={(transition_before) => change({ transition_before })}
        >
          <SecondsField
            label={t("live:transition_seconds")}
            value={form.before}
            range={TRANSITION_RANGE}
            onChange={(before) => change({ before })}
          />
        </Option>
        <Option
          label={t("live:transition_after")}
          hint={t("live:transition_after_hint")}
          checked={form.transition_after}
          onChange={(transition_after) => change({ transition_after })}
        >
          <SecondsField
            label={t("live:transition_seconds")}
            value={form.after}
            range={TRANSITION_RANGE}
            onChange={(after) => change({ after })}
          />
        </Option>
        {delay !== null && (
          <Typography variant="body2" color="text.secondary">
            {t("live:delay", { seconds: delay.toLocaleString(i18n.language) })}
          </Typography>
        )}
        <Option
          label={t("live:record")}
          hint={t("live:record_hint")}
          checked={form.record}
          onChange={(record) => change({ record })}
        >
          {formats && (
            <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2, maxWidth: 480 }}>
              <FormatFields
                options={formats}
                format={form.record_format}
                bitrate={form.record_bitrate_kbps}
                onChange={(record_format, record_bitrate_kbps) => change({ record_format, record_bitrate_kbps })}
              />
            </Box>
          )}
        </Option>
        <Option
          label={t("live:dj_jingles")}
          hint={t("live:dj_jingles_hint")}
          checked={form.dj_jingles}
          onChange={(dj_jingles) => change({ dj_jingles })}
        />
        <Button
          variant="contained"
          sx={{ alignSelf: "flex-start" }}
          disabled={!request || !isChanged(request, settings) || saveSettings.isPending}
          onClick={handleSave}
        >
          {saveSettings.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </Box>
    </TabCard>
  );
}
