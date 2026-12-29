import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import MenuItem from "@mui/material/MenuItem";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocalStorage } from "@/hooks/use-local-storage";
import { useMasterMeCatalog, useSaveMasterMe, useStationMasterMe } from "@/hooks/use-master-me";
import { STORAGE_KEYS } from "@/lib/constants";
import { serverMessage } from "@/lib/is-http-error";
import { changeSetting, sameSettings } from "@/lib/master-me";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Station } from "@/types";
import type { MasterMeCatalog, MasterMeSettings, StationMasterMe } from "@/types/master-me";
import { MasterMeModules } from "./master-me-modules";
import { ParameterSlider } from "./parameter-slider";
import { TabCard } from "./tab-card";

const PRESETS = ["music_general", "speech_general", "ebu_r128", "apple_podcasts", "youtube"] as const;
/** As in the plugin: a preset does everything, or every step is shown with its meters. */
const MODES = ["easy", "expert"] as const;
type Mode = (typeof MODES)[number];

/** What there is a text for. Later versions of the server may have more. */
const knownPreset = (id: string) => PRESETS.find((preset) => preset === id);

function State({ status, onRetry, retrying }: { status: StationMasterMe; onRetry: () => void; retrying: boolean }) {
  const { t, i18n } = useTranslation("master-me");
  const { state, levels } = status;
  const colors = { off: "action.disabled", running: "success.main", bypassed: "error.main" };
  const number = (value: number) => value.toLocaleString(i18n.language, { minimumFractionDigits: 1 });
  return (
    <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
      <Box sx={{ width: 8, height: 8, borderRadius: "50%", flexShrink: 0, bgcolor: colors[state] }} aria-hidden />
      <Typography variant="body2">{t(`state_${state}`)}</Typography>
      {levels && (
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
  isExpert,
}: {
  station: Station;
  status: StationMasterMe;
  catalog: MasterMeCatalog;
  isExpert: boolean;
}) {
  const { t, i18n } = useTranslation(["master-me", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const save = useSaveMasterMe(station.id);
  const saved: MasterMeSettings = {
    enabled: status.enabled,
    preset: status.preset,
    settings: status.settings,
  };
  const [form, setForm] = useState(saved);
  const change = (changes: Partial<MasterMeSettings>) => setForm((form) => ({ ...form, ...changes }));
  // Stereo Tool turns it off.
  const [wasEnabled, setWasEnabled] = useState(status.enabled);
  if (wasEnabled !== status.enabled) {
    setWasEnabled(status.enabled);
    change({ enabled: status.enabled });
  }

  const presetValues = (preset: string) =>
    (catalog.presets.find(({ id }) => id === preset) ?? catalog.presets[0]).values;
  const preset = presetValues(form.preset);
  const changeValue = (name: string, value: number) =>
    setForm((form) => ({ ...form, settings: changeSetting(form.settings, preset, name, value) }));
  const target = catalog.parameters.find(({ name }) => name === "target");
  // Even loudness sets the target, so it is no change that anybody hears.
  const changes = Object.keys(form.settings).filter((name) => name !== "target" || !station.loudness_enabled).length;
  const isChanged =
    form.enabled !== saved.enabled || form.preset !== saved.preset || !sameSettings(form.settings, saved.settings);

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
                unit="LUFS"
                value={form.settings.target ?? preset.target}
                preset={preset.target}
                onChange={(value) => changeValue("target", value)}
              />
            )
          )}
        </Box>
      </Box>

      {(isExpert || changes > 0) && (
        <Box>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 2 }}>
            {isExpert ? (
              <Typography variant="subtitle1" component="h3">
                {t("modules")}
              </Typography>
            ) : (
              <Typography variant="body2">{t("changed_by_expert", { count: changes })}</Typography>
            )}
            {changes > 0 && (
              <Button size="small" onClick={() => change({ settings: {} })}>
                {t("reset")}
              </Button>
            )}
          </Box>
          {isExpert && (
            <>
              <Typography variant="body2" color="text.secondary" sx={{ mb: 1 }}>
                {t("modules_hint")}
              </Typography>
              <MasterMeModules
                catalog={catalog}
                preset={preset}
                settings={form.settings}
                onChange={changeValue}
                playing={{
                  values: { ...presetValues(status.preset), ...status.settings },
                  activity: status.levels && status.meters && { levels: status.levels, meters: status.meters },
                }}
              />
            </>
          )}
        </Box>
      )}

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
  const [mode, setMode] = useLocalStorage<Mode>(STORAGE_KEYS.MASTER_ME_MODE, "easy");
  const isExpert = mode === "expert";
  const status = useStationMasterMe(station.id, isExpert);
  const catalog = useMasterMeCatalog();
  const error = status.error ?? catalog.error;

  return (
    <TabCard
      title={t("title")}
      hint={t("hint")}
      action={
        <ToggleButtonGroup
          exclusive
          size="small"
          value={isExpert ? "expert" : "easy"}
          onChange={(_, mode: Mode | null) => mode && setMode(mode)}
          aria-label={t("mode")}
        >
          {MODES.map((mode) => (
            <ToggleButton key={mode} value={mode}>
              {t(`mode_${mode}`)}
            </ToggleButton>
          ))}
        </ToggleButtonGroup>
      }
    >
      {status.data && catalog.data ? (
        <MasterMeForm station={station} status={status.data} catalog={catalog.data} isExpert={isExpert} />
      ) : error ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={240} />
      )}
    </TabCard>
  );
}
