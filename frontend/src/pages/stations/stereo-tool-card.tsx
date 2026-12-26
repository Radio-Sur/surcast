import Delete from "@mui/icons-material/Delete";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import IconButton from "@mui/material/IconButton";
import Link from "@mui/material/Link";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { Link as RouterLink } from "react-router-dom";
import { FileButton } from "@/components/file-button";
import { useAuth } from "@/hooks/use-auth";
import {
  useEnableStereoTool,
  useRemoveStereoToolPreset,
  useStationStereoTool,
  useUploadStereoToolPreset,
} from "@/hooks/use-stereo-tool";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { stereoToolErrorText } from "@/lib/stereo-tool-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { StationStereoTool } from "@/types/stereo-tool";
import { TabCard } from "./tab-card";

const STATE_COLORS: Record<StationStereoTool["state"], string> = {
  off: "action.disabled",
  starting: "warning.main",
  running: "success.main",
  bypassed: "error.main",
};

function NotInstalled() {
  const { t } = useTranslation("stereo-tool");
  const { user } = useAuth();
  return (
    <Alert severity="info">
      {user?.role === "admin" ? (
        <Link component={RouterLink} to="/admin/stereo-tool">
          {t("install_first")}
        </Link>
      ) : (
        t("ask_administrator")
      )}
    </Alert>
  );
}

function State({ status, onRetry, retrying }: { status: StationStereoTool; onRetry: () => void; retrying: boolean }) {
  const { t, i18n } = useTranslation("stereo-tool");
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
        <Box
          sx={{ width: 8, height: 8, borderRadius: "50%", flexShrink: 0, bgcolor: STATE_COLORS[status.state] }}
          aria-hidden
        />
        <Typography variant="body2">{t(`state_${status.state}`)}</Typography>
        {status.delay_ms !== null && (
          <Typography variant="body2" color="text.secondary">
            {t("delay", { seconds: (status.delay_ms / 1000).toLocaleString(i18n.language) })}
          </Typography>
        )}
      </Box>
      {status.error && (
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Typography variant="body2" color="error">
            {stereoToolErrorText(t, status.error)}
          </Typography>
          <Button size="small" onClick={onRetry} disabled={retrying}>
            {t("retry")}
          </Button>
        </Box>
      )}
    </Box>
  );
}

export function StereoToolCard({ stationId }: { stationId: string }) {
  const { t } = useTranslation(["stereo-tool", "common"]);
  const { showError } = useSnackbar();
  const { data: status, isError, error } = useStationStereoTool(stationId);
  const enable = useEnableStereoTool(stationId);
  const uploadPreset = useUploadStereoToolPreset(stationId);
  const removePreset = useRemoveStereoToolPreset(stationId);

  const handleEnable = (enabled: boolean) =>
    enable.mutate(enabled, {
      onError: (err) => reportHttpError(showError, err, "Failed to save the Stereo Tool settings"),
    });
  const handleUpload = (file: File) =>
    uploadPreset.mutate(file, {
      onError: (err) => reportHttpError(showError, err, "Failed to upload the Stereo Tool preset"),
    });
  const handleRemove = () =>
    removePreset.mutate(undefined, {
      onError: (err) => reportHttpError(showError, err, "Failed to remove the Stereo Tool preset"),
    });

  const renderSettings = (status: StationStereoTool) => (
    <Box sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2 }}>
      {!status.installed && <NotInstalled />}
      <FormControlLabel
        control={
          <Switch
            checked={status.enabled}
            // Can still be turned off after the program was removed.
            disabled={enable.isPending || (!status.installed && !status.enabled)}
            onChange={(e) => handleEnable(e.target.checked)}
          />
        }
        label={t("enabled")}
      />
      {status.enabled && status.installed && (
        <State status={status} onRetry={() => handleEnable(true)} retrying={enable.isPending} />
      )}
      <Box>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Typography sx={{ overflowWrap: "anywhere" }}>
            {status.preset_name ? t("preset", { name: status.preset_name }) : t("preset_none")}
          </Typography>
          {status.preset_name && (
            <Tooltip title={t("preset_remove")}>
              <span>
                <IconButton
                  size="small"
                  aria-label={t("preset_remove")}
                  disabled={removePreset.isPending}
                  onClick={handleRemove}
                >
                  <Delete fontSize="small" />
                </IconButton>
              </span>
            </Tooltip>
          )}
        </Box>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 1 }}>
          {t("preset_hint")}
        </Typography>
        <FileButton accept=".sts" variant="outlined" onFile={handleUpload} disabled={uploadPreset.isPending}>
          {uploadPreset.isPending ? t("common:uploading") : t("preset_upload")}
        </FileButton>
      </Box>
    </Box>
  );

  return (
    <TabCard title={t("title")} hint={t("card_hint")}>
      {status ? (
        renderSettings(status)
      ) : isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={120} />
      )}
    </TabCard>
  );
}
