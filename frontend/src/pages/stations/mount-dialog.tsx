import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useMountFormats, useSaveMount } from "@/hooks/use-mounts";
import { closest } from "@/lib/audio-format";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Mount, SaveMount } from "@/types/mounts";
import { FormatFields } from "./format-fields";

const NEW_MOUNT: SaveMount = {
  path: "",
  name: "",
  format: "mp3",
  bitrate_kbps: 128,
  sample_rate: 44100,
  channels: 2,
  enabled: true,
  is_default: false,
  is_public: false,
};

function toForm(mount: Mount | null): SaveMount {
  if (!mount) return NEW_MOUNT;
  const { path, name, format, bitrate_kbps, sample_rate, channels, enabled, is_default, is_public } = mount;
  return { path, name, format, bitrate_kbps, sample_rate, channels, enabled, is_default, is_public };
}

export function MountDialog({
  stationId,
  mount,
  onClose,
}: {
  stationId: string;
  /** `null` creates a new mount. */
  mount: Mount | null;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const { data: formats, isError, error } = useMountFormats(stationId);
  const saveMount = useSaveMount(stationId);
  const [form, setForm] = useState(() => toForm(mount));

  const change = (patch: Partial<SaveMount>) => setForm((prev) => ({ ...prev, ...patch }));

  const path = form.path.trim().replace(/^\/+|\/+$/g, "");
  const option = formats?.find((o) => o.format === form.format);

  const handleSave = () => {
    const data = { ...form, path: `/${path}`, name: form.name.trim() };
    saveMount.mutate(mount ? { id: mount.id, data } : { data }, {
      onSuccess: () => {
        showSnackbar(t("mounts:saved"), "success");
        onClose();
      },
      onError: (err) => reportHttpError(showError, err, "Failed to save the mount"),
    });
  };

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>{mount ? t("mounts:edit") : t("mounts:add")}</DialogTitle>
      <DialogContent>
        {isError ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : !formats || !option ? (
          <Skeleton variant="rounded" height={320} />
        ) : (
          <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
            <TextField
              size="small"
              required
              label={t("mounts:path")}
              value={form.path}
              onChange={(e) => change({ path: e.target.value })}
              error={form.path !== "" && path === ""}
              helperText={form.path !== "" && path === "" ? t("mounts:path_invalid") : t("mounts:path_hint")}
              slotProps={{ htmlInput: { maxLength: 254 } }}
            />
            <TextField
              size="small"
              label={t("mounts:name")}
              value={form.name}
              onChange={(e) => change({ name: e.target.value })}
              slotProps={{ htmlInput: { maxLength: 255 } }}
            />
            <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
              <FormatFields
                options={formats}
                format={form.format}
                bitrate={form.bitrate_kbps}
                onChange={(format, bitrate_kbps) => {
                  const rates = formats.find((o) => o.format === format)?.sample_rates ?? [];
                  change({ format, bitrate_kbps, sample_rate: closest(rates, form.sample_rate) });
                }}
              />
            </Box>
            {!option.supports_metadata && <Alert severity="info">{t("mounts:no_titles_hint")}</Alert>}
            <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
              <TextField
                select
                fullWidth
                size="small"
                label={t("mounts:sample_rate")}
                value={form.sample_rate}
                onChange={(e) => change({ sample_rate: Number(e.target.value) })}
              >
                {option.sample_rates.map((rate) => (
                  <MenuItem key={rate} value={rate}>
                    {t("mounts:sample_rate_value", { value: (rate / 1000).toLocaleString(i18n.language) })}
                  </MenuItem>
                ))}
              </TextField>
              <TextField
                select
                fullWidth
                size="small"
                label={t("mounts:channels")}
                value={form.channels}
                onChange={(e) => change({ channels: Number(e.target.value) as SaveMount["channels"] })}
              >
                {([1, 2] as const).map((channels) => (
                  <MenuItem key={channels} value={channels}>
                    {t(`mounts:channels_${channels}`)}
                  </MenuItem>
                ))}
              </TextField>
            </Box>
            <Box>
              <FormControlLabel
                control={
                  <Switch
                    checked={form.is_default}
                    disabled={mount?.is_default}
                    // The default mount is always enabled.
                    onChange={(e) =>
                      change(e.target.checked ? { is_default: true, enabled: true } : { is_default: false })
                    }
                  />
                }
                label={t("mounts:is_default")}
              />
              <FormHelperText sx={{ mt: 0 }}>
                {mount?.is_default ? t("mounts:is_default_locked") : t("mounts:is_default_hint")}
              </FormHelperText>
              <FormControlLabel
                sx={{ display: "flex" }}
                control={
                  <Switch
                    checked={form.enabled}
                    disabled={form.is_default}
                    onChange={(e) => change({ enabled: e.target.checked })}
                  />
                }
                label={t("mounts:enabled")}
              />
              <FormControlLabel
                control={<Switch checked={form.is_public} onChange={(e) => change({ is_public: e.target.checked })} />}
                label={t("mounts:is_public")}
              />
            </Box>
            {mount?.status && <FormHelperText>{t("mounts:restart_hint")}</FormHelperText>}
          </Box>
        )}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!option || path === "" || saveMount.isPending} onClick={handleSave}>
          {saveMount.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
