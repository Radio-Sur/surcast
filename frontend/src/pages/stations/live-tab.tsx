import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import FormControlLabel from "@mui/material/FormControlLabel";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { CopyButton } from "@/components/copy-button";
import { useLiveSettings, useSaveLiveSettings } from "@/hooks/use-live";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { LiveSettings, LiveStatus } from "@/types/live";
import { LiveSettingsCard } from "./live-settings-card";
import { StreamersCard } from "./streamers-card";
import { TabCard } from "./tab-card";

function ConnectionCard({ connection }: { connection: LiveSettings["connection"] }) {
  const { t } = useTranslation("live");
  const details = [
    // DJ software connects to the server the panel runs on.
    { label: t("host"), value: window.location.hostname },
    { label: t("port"), value: String(connection.port) },
    { label: t("mount"), value: connection.mount },
  ];

  return (
    <TabCard title={t("connection_title")} hint={t("connection_hint")}>
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1.5, mb: 3 }}>
        {details.map(({ label, value }) => (
          <Box
            key={label}
            role="group"
            aria-label={label}
            sx={{
              display: "flex",
              alignItems: "center",
              gap: 1,
              minWidth: 0,
              border: 1,
              borderColor: "divider",
              borderRadius: 2,
              pl: 1.5,
              pr: 0.5,
              py: 0.5,
            }}
          >
            <Box sx={{ minWidth: 0 }}>
              <Typography variant="caption" color="text.secondary" component="div">
                {label}
              </Typography>
              <Typography variant="body2" sx={{ fontFamily: "monospace", wordBreak: "break-all" }}>
                {value}
              </Typography>
            </Box>
            <CopyButton text={value} />
          </Box>
        ))}
      </Box>
      {/* Product names. */}
      <Typography variant="subtitle2">BUTT</Typography>
      <Typography variant="body2" color="text.secondary" sx={{ mb: 1.5 }}>
        {t("howto_butt")}
      </Typography>
      <Typography variant="subtitle2">Mixxx</Typography>
      <Typography variant="body2" color="text.secondary">
        {t("howto_mixxx")}
      </Typography>
    </TabCard>
  );
}

export function LiveTab({ stationId, live }: { stationId: string; live: LiveStatus | null }) {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const { data: settings, isError, error } = useLiveSettings(stationId);
  const saveSettings = useSaveLiveSettings(stationId);

  if (!settings) {
    return isError ? (
      <Alert severity="error">{serverMessage(error)}</Alert>
    ) : (
      <Skeleton variant="rounded" height={300} />
    );
  }

  const setEnabled = (enabled: boolean) => {
    const { connection: _connection, ...saved } = settings;
    saveSettings.mutate(
      { ...saved, enabled },
      { onError: (err) => reportHttpError(showError, err, "Failed to switch live input") },
    );
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <TabCard title={t("live:title")}>
        <FormControlLabel
          control={
            <Switch
              checked={saveSettings.isPending ? saveSettings.variables.enabled : settings.enabled}
              disabled={saveSettings.isPending}
              onChange={(e) => setEnabled(e.target.checked)}
            />
          }
          label={t("live:enable")}
        />
        <Typography variant="body2" color="text.secondary">
          {t("live:enable_hint")}
        </Typography>
      </TabCard>
      <ConnectionCard connection={settings.connection} />
      <StreamersCard stationId={stationId} onAirId={live?.streamer_id ?? null} />
      <LiveSettingsCard stationId={stationId} settings={settings} />
    </Box>
  );
}
