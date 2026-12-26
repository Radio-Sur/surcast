import PlayArrow from "@mui/icons-material/PlayArrow";
import Refresh from "@mui/icons-material/Refresh";
import Save from "@mui/icons-material/Save";
import Stop from "@mui/icons-material/Stop";
import WifiTethering from "@mui/icons-material/WifiTethering";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import InputLabel from "@mui/material/InputLabel";
import MenuItem from "@mui/material/MenuItem";
import Select from "@mui/material/Select";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Navigate } from "react-router-dom";
import { IcecastExternalForm } from "@/components/admin/icecast-external-form";
import { IcecastManagedForm, isMaxListenersValid } from "@/components/admin/icecast-managed-form";
import { ErrorDetails } from "@/components/error-details";
import { useAuth } from "@/hooks/use-auth";
import {
  useIcecastStatus,
  useStartIcecast,
  useStopIcecast,
  useTestIcecast,
  useUpdateIcecast,
} from "@/hooks/use-icecast";
import { usePermissions } from "@/hooks/use-permissions";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";

export function AdminIcecastPage() {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const { user } = useAuth();
  const { isDemo, can } = usePermissions();
  const allowed = isDemo || can("system.settings");
  const { data, isLoading, isError, error, refetch } = useIcecastStatus(
    user ? `${user.id}:${user.role}` : "pending",
    allowed,
  );
  const updateMutation = useUpdateIcecast();
  const startMutation = useStartIcecast();
  const stopMutation = useStopIcecast();
  const testMutation = useTestIcecast();

  const [mode, setMode] = useState("managed");
  const [enabled, setEnabled] = useState(false);
  const [port, setPort] = useState(8000);
  const [sourcePassword, setSourcePassword] = useState("");
  const [adminUser, setAdminUser] = useState("admin");
  const [adminPassword, setAdminPassword] = useState("");
  const [maxListeners, setMaxListeners] = useState("1000");
  const [externalUrl, setExternalUrl] = useState("");
  const [externalSourcePw, setExternalSourcePw] = useState("");
  const [externalAdminPw, setExternalAdminPw] = useState("");
  const [acceptAnyCertificate, setAcceptAnyCertificate] = useState(false);

  useEffect(() => {
    if (data) {
      setMode(data.settings.mode);
      setEnabled(data.settings.enabled);
      setPort(data.settings.port);
      setSourcePassword(isDemo ? "" : data.settings.source_password);
      setAdminUser(data.settings.admin_user);
      setAdminPassword(isDemo ? "" : data.settings.admin_password);
      setMaxListeners(String(data.settings.max_listeners));
      setExternalUrl(data.settings.external_url ?? "");
      setExternalSourcePw(isDemo ? "" : (data.settings.external_source_pw ?? ""));
      setExternalAdminPw(isDemo ? "" : (data.settings.external_admin_pw ?? ""));
      setAcceptAnyCertificate(data.settings.external_accept_any_certificate);
    }
  }, [data, isDemo]);

  const handleSave = () => {
    if (isDemo) return;
    updateMutation.mutate(
      {
        mode,
        enabled,
        port,
        source_password: sourcePassword,
        admin_user: adminUser,
        admin_password: adminPassword,
        external_url: externalUrl || null,
        external_source_pw: externalSourcePw || null,
        external_admin_pw: externalAdminPw || null,
        external_accept_any_certificate: acceptAnyCertificate,
        // Hidden for an external server, which has its own limit.
        max_listeners: mode === "managed" ? Number(maxListeners) : undefined,
      },
      {
        onError: (err) => {
          reportHttpError(showError, err, "Failed to save Icecast settings");
        },
      },
    );
  };

  if (!user) return null;
  if (!allowed) return <Navigate to="/" replace />;

  if (isLoading) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Skeleton variant="text" width={200} height={40} />
        <Skeleton variant="rounded" height={400} />
      </Box>
    );
  }

  if (isError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(error);
            const server = serverMessage(error);
            return (
              <ErrorDetails
                title={server ?? "Failed to load Icecast status"}
                details={{ ...info, message: server ?? "Failed to load Icecast status" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  const pending = updateMutation.isPending || startMutation.isPending || stopMutation.isPending;

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <Box>
        <Typography variant="h4">{t("settings:icecast_title")}</Typography>
        <Typography variant="body2" color="text.secondary" sx={{ mt: 0.5 }}>
          {t("settings:icecast_subtitle")}
        </Typography>
      </Box>

      {isDemo && <Alert severity="info">{t("settings:icecast_demo_readonly")}</Alert>}
      {data && (
        <Box sx={{ display: "flex", alignItems: "center", gap: 2, flexWrap: "wrap" }}>
          <Chip
            label={data.running ? t("settings:icecast_running") : t("settings:icecast_stopped")}
            color={data.running ? "success" : "error"}
            variant="outlined"
          />
          <Button disabled={isDemo} size="small" variant="outlined" startIcon={<Refresh />} onClick={() => refetch()}>
            {t("common:refresh")}
          </Button>
        </Box>
      )}

      {updateMutation.isSuccess && (
        <Alert severity="success" onClose={updateMutation.reset}>
          {t("settings:icecast_settings_saved")}
        </Alert>
      )}
      {updateMutation.isError &&
        (() => {
          const info = isHttpError(updateMutation.error);
          return <ErrorDetails title={info.message} details={info} onClose={updateMutation.reset} />;
        })()}
      {startMutation.isSuccess && (
        <Alert severity="success" onClose={startMutation.reset}>
          {t("settings:icecast_started")}
        </Alert>
      )}
      {stopMutation.isSuccess && (
        <Alert severity="info" onClose={stopMutation.reset}>
          {t("settings:icecast_stopped_msg")}
        </Alert>
      )}
      {testMutation.isSuccess && (
        <Alert severity="success" onClose={testMutation.reset}>
          {t("settings:icecast_connection_ok")}
        </Alert>
      )}
      {testMutation.isError &&
        (() => {
          const info = isHttpError(testMutation.error);
          return <ErrorDetails title={info.message} details={info} onClose={testMutation.reset} />;
        })()}

      <Card variant="outlined" sx={{ borderRadius: 3 }}>
        <CardContent
          sx={{
            display: "flex",
            flexDirection: "column",
            gap: 3,
            p: { xs: 2, sm: 4 },
            "&:last-child": { pb: { xs: 2, sm: 4 } },
          }}
        >
          <FormControl size="small" sx={{ maxWidth: 300 }}>
            <InputLabel>{t("settings:icecast_mode")}</InputLabel>
            <Select
              disabled={isDemo}
              value={mode}
              label={t("settings:icecast_mode")}
              onChange={(e) => setMode(e.target.value)}
            >
              <MenuItem value="managed">{t("settings:icecast_mode_managed")}</MenuItem>
              <MenuItem value="external">{t("settings:icecast_mode_external")}</MenuItem>
            </Select>
          </FormControl>

          <FormControlLabel
            control={<Switch disabled={isDemo} checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />}
            label={t("settings:icecast_auto_start")}
          />

          {mode === "managed" ? (
            <IcecastManagedForm
              disabled={isDemo}
              port={port}
              sourcePassword={sourcePassword}
              adminUser={adminUser}
              adminPassword={adminPassword}
              onPortChange={setPort}
              onSourcePasswordChange={setSourcePassword}
              onAdminUserChange={setAdminUser}
              onAdminPasswordChange={setAdminPassword}
              maxListeners={maxListeners}
              onMaxListenersChange={setMaxListeners}
            />
          ) : (
            <IcecastExternalForm
              disabled={isDemo}
              externalUrl={externalUrl}
              sourcePassword={externalSourcePw}
              adminPassword={externalAdminPw}
              acceptAnyCertificate={acceptAnyCertificate}
              onExternalUrlChange={setExternalUrl}
              onSourcePasswordChange={setExternalSourcePw}
              onAdminPasswordChange={setExternalAdminPw}
              onAcceptAnyCertificateChange={setAcceptAnyCertificate}
            />
          )}
        </CardContent>
      </Card>

      <Box sx={{ display: "flex", gap: 2, flexWrap: "wrap" }}>
        <Button
          variant="contained"
          startIcon={<Save />}
          onClick={handleSave}
          disabled={isDemo || pending || (mode === "managed" && !isMaxListenersValid(maxListeners))}
        >
          {pending ? t("common:saving") : t("common:save")}
        </Button>
        {mode === "managed" &&
          (data?.running ? (
            <Button
              variant="outlined"
              color="error"
              startIcon={<Stop />}
              onClick={() =>
                stopMutation.mutate(undefined, {
                  onError: (err) => {
                    reportHttpError(showError, err, "Failed to stop Icecast");
                  },
                })
              }
              disabled={isDemo || pending}
            >
              {t("common:stop")}
            </Button>
          ) : (
            <Button
              variant="outlined"
              color="success"
              startIcon={<PlayArrow />}
              onClick={() =>
                startMutation.mutate(undefined, {
                  onError: (err) => {
                    reportHttpError(showError, err, "Failed to start Icecast");
                  },
                })
              }
              disabled={isDemo || pending}
            >
              {t("common:start")}
            </Button>
          ))}
        {mode === "external" && (
          <Button
            variant="outlined"
            startIcon={<WifiTethering />}
            onClick={() =>
              testMutation.mutate(undefined, {
                onError: (err) => {
                  reportHttpError(showError, err, "Failed to test Icecast connection");
                },
              })
            }
            disabled={isDemo || testMutation.isPending}
          >
            {testMutation.isPending ? t("common:testing") : t("settings:icecast_test_connection")}
          </Button>
        )}
      </Box>
    </Box>
  );
}
