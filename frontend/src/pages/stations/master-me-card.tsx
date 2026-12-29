import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import FormLabel from "@mui/material/FormLabel";
import MenuItem from "@mui/material/MenuItem";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useMasterMeCatalog, useSaveMasterMe, useStationMasterMe } from "@/hooks/use-master-me";
import { serverMessage } from "@/lib/is-http-error";
import { changeSetting, sameSettings } from "@/lib/master-me";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Station } from "@/types";
import type { MasterMeCatalog, MasterMeScope, MasterMeSettings, StationMasterMe } from "@/types/master-me";
import { MasterMeModules } from "./master-me-modules";
import { ParameterSlider } from "./parameter-slider";
import { TabCard } from "./tab-card";

const PRESETS = ["music_general", "speech_general", "ebu_r128", "apple_podcasts", "youtube"] as const;
const SCOPES: MasterMeScope[] = ["unmeasured", "all"];

/** What there is a text for. Later versions of the server may have more. */
const knownPreset = (id: string) => PRESETS.find((preset) => preset === id);

function State({ status, onRetry, retrying }: { status: StationMasterMe; onRetry: () => void; retrying: boolean }) {
  const { t, i18n } = useTranslation("master-me");
  const { state, levels } = status;
  const isWaiting = state === "running" && !status.is_heard;
  const colors = { off: "action.disabled", running: isWaiting ? "info.main" : "success.main", bypassed: "error.main" };
  const number = (value: number) => value.toLocaleString(i18n.language, { minimumFractionDigits: 1 });
  return (
    <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
      <Box sx={{ width: 8, height: 8, borderRadius: "50%", flexShrink: 0, bgcolor: colors[state] }} aria-hidden />
      <Typography variant="body2">{t(isWaiting ? "state_waiting" : `state_${state}`)}</Typography>
      {levels && !isWaiting && (
        <Typography variant="body2" color="text.secondary">
          {t("levels", {
            input: number(levels.input),
            output: number(levels.output),
            gain: `${levels.gain > 0 ? "+" : ""}${number(levels.gain)}`,
          })}
        </Typography>
      )}
      {status.error && (
        <>
          <Typography variant="body2" color="error">
            {status.error.startsWith("too_slow:") ? t("error_too_slow") : status.error}
          </Typography>
          <Button size="small" onClick={onRetry} disabled={retrying}>
            {t("retry")}
          </Button>
        </>
      )}
    </Box>
  );
}

function MasterMeForm({
  station,
  status,
  catalog,
}: {
  station: Station;
  status: StationMasterMe;
  catalog: MasterMeCatalog;
}) {
  const { t, i18n } = useTranslation(["master-me", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const save = useSaveMasterMe(station.id);
  const scopeLabel = useId();
  const saved: MasterMeSettings = {
    enabled: status.enabled,
    preset: status.preset,
    settings: status.settings,
    scope: status.scope,
  };
  const [form, setForm] = useState(saved);
  const change = (changes: Partial<MasterMeSettings>) => setForm((form) => ({ ...form, ...changes }));
  // Stereo Tool turns it off.
  const [wasEnabled, setWasEnabled] = useState(status.enabled);
  if (wasEnabled !== status.enabled) {
    setWasEnabled(status.enabled);
    change({ enabled: status.enabled });
  }

  const preset = (catalog.presets.find(({ id }) => id === form.preset) ?? catalog.presets[0]).values;
  const changeValue = (name: string, value: number) =>
    setForm((form) => ({ ...form, settings: changeSetting(form.settings, preset, name, value) }));
  const target = catalog.parameters.find(({ name }) => name === "target");
  // Even loudness sets the target, so it is no change that anybody hears.
  const changes = Object.keys(form.settings).filter((name) => name !== "target" || !station.loudness_enabled).length;
  const isChanged =
    form.enabled !== saved.enabled ||
    form.preset !== saved.preset ||
    form.scope !== saved.scope ||
    !sameSettings(form.settings, saved.settings);

  const lufs = (value: number) => t("lufs", { value: value.toLocaleString(i18n.language) });
  const presetName = (id: string) => {
    const known = knownPreset(id);
    return known ? t(`preset_${known}`) : id;
  };
  const known = knownPreset(form.preset);

  const submit = (settings: MasterMeSettings) =>
    save.mutate(settings, {
      onSuccess: () => showSnackbar(t("saved"), "success"),
      onError: (err) => reportHttpError(showError, err, "Failed to save the master_me settings"),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}>
      <Box>
        <FormControlLabel
          control={<Switch checked={form.enabled} onChange={(e) => change({ enabled: e.target.checked })} />}
          label={t("enabled")}
        />
        {status.enabled && <State status={status} onRetry={() => submit(saved)} retrying={save.isPending} />}
      </Box>

      <FormControl disabled={!station.loudness_enabled}>
        <FormLabel id={scopeLabel}>{t("scope")}</FormLabel>
        <RadioGroup
          aria-labelledby={scopeLabel}
          value={station.loudness_enabled ? form.scope : "all"}
          onChange={(e) => change({ scope: e.target.value as MasterMeScope })}
        >
          {SCOPES.map((scope) => (
            <Box key={scope}>
              <FormControlLabel value={scope} control={<Radio size="small" />} label={t(`scope_${scope}`)} />
              <FormHelperText sx={{ mt: -0.5, ml: 4 }}>{t(`scope_${scope}_help`)}</FormHelperText>
            </Box>
          ))}
        </RadioGroup>
        {!station.loudness_enabled && <FormHelperText sx={{ ml: 0 }}>{t("scope_fixed")}</FormHelperText>}
      </FormControl>

      <Box sx={{ maxWidth: 480 }}>
        <TextField
          select
          fullWidth
          size="small"
          label={t("preset")}
          value={form.preset}
          onChange={(e) => change({ preset: e.target.value, settings: {} })}
          helperText={known && t(`preset_${known}_help`)}
        >
          {catalog.presets.map(({ id }) => (
            <MenuItem key={id} value={id}>
              {presetName(id)}
            </MenuItem>
          ))}
        </TextField>
        <Box sx={{ mt: 2 }}>
          {station.loudness_enabled ? (
            <Typography variant="body2">{t("target_shared", { value: lufs(station.loudness_target) })}</Typography>
          ) : (
            target && (
              <ParameterSlider
                parameter={target}
                label={t("target")}
                value={form.settings.target ?? preset.target}
                preset={preset.target}
                format={lufs}
                onChange={(value) => changeValue("target", value)}
              />
            )
          )}
        </Box>
      </Box>

      <Box>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 2 }}>
          <Typography variant="subtitle1" component="h3">
            {t("modules")}
          </Typography>
          {changes > 0 && (
            <Button size="small" onClick={() => change({ settings: {} })}>
              {t("reset")}
            </Button>
          )}
        </Box>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 1 }}>
          {t("modules_hint")}
        </Typography>
        <MasterMeModules catalog={catalog} preset={preset} settings={form.settings} onChange={changeValue} />
      </Box>

      <Button
        variant="contained"
        sx={{ alignSelf: "flex-start" }}
        disabled={!isChanged || save.isPending}
        onClick={() => submit(form)}
      >
        {t(save.isPending ? "common:saving" : "common:save")}
      </Button>
    </Box>
  );
}

export function MasterMeCard({ station }: { station: Station }) {
  const { t } = useTranslation("master-me");
  const status = useStationMasterMe(station.id);
  const catalog = useMasterMeCatalog();
  const error = status.error ?? catalog.error;

  return (
    <TabCard title={t("title")} hint={t("hint")}>
      {status.data && catalog.data ? (
        <MasterMeForm station={station} status={status.data} catalog={catalog.data} />
      ) : error ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={240} />
      )}
    </TabCard>
  );
}
