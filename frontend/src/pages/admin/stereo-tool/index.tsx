import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import LinearProgress from "@mui/material/LinearProgress";
import Link from "@mui/material/Link";
import Skeleton from "@mui/material/Skeleton";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { type FormEvent, useState } from "react";
import { useTranslation } from "react-i18next";
import { FileButton } from "@/components/file-button";
import { PageHeader } from "@/components/page-header";
import {
  useInstallStereoTool,
  useSaveStereoToolKey,
  useStereoToolSoftware,
  useUninstallStereoTool,
} from "@/hooks/use-stereo-tool";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { stereoToolErrorText } from "@/lib/stereo-tool-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { TabCard } from "@/pages/stations/tab-card";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { StereoToolSoftware } from "@/types/stereo-tool";

const VENDOR_URL = "https://www.thimeo.com/stereo-tool/";
const DOWNLOAD_URL = "https://www.thimeo.com/stereo-tool/download/";

function VendorLink({ href, children }: { href: string; children: string }) {
  return (
    <Link href={href} target="_blank" rel="noopener noreferrer">
      {children}
    </Link>
  );
}

function SoftwareCard({ software }: { software: StereoToolSoftware }) {
  const { t } = useTranslation(["stereo-tool", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const install = useInstallStereoTool();
  const uninstall = useUninstallStereoTool();
  const [removing, setRemoving] = useState(false);

  const handleInstall = (file: File) =>
    install.mutate(file, {
      onSuccess: () => showSnackbar(t("installed_message"), "success"),
      onError: (err) => reportHttpError(showError, err, "Failed to install Stereo Tool"),
    });

  const handleRemove = () =>
    uninstall.mutate(undefined, {
      onSuccess: () => setRemoving(false),
      onError: (err) => reportHttpError(showError, err, "Failed to remove Stereo Tool"),
    });

  return (
    <TabCard title={t("software")}>
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Typography>
          {software.installed ? t("version", { version: software.version ?? "?" }) : t("not_installed")}
        </Typography>
        {software.error && <Alert severity="warning">{stereoToolErrorText(t, software.error)}</Alert>}
        <Typography variant="body2" color="text.secondary">
          {t("upload_hint")} <VendorLink href={DOWNLOAD_URL}>{t("download_link")}</VendorLink>
        </Typography>
        <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
          <FileButton variant="contained" onFile={handleInstall} disabled={install.isPending}>
            {install.isPending ? t("common:uploading") : software.installed ? t("update") : t("upload")}
          </FileButton>
          {software.installed && (
            <Button color="error" onClick={() => setRemoving(true)} disabled={install.isPending}>
              {t("remove")}
            </Button>
          )}
        </Box>
        {install.isPending && <LinearProgress />}
      </Box>
      {removing && (
        <ConfirmDialog
          title={t("remove_title")}
          message={t("remove_message")}
          confirmLabel={t("remove")}
          pending={uninstall.isPending}
          onConfirm={handleRemove}
          onClose={() => setRemoving(false)}
        />
      )}
    </TabCard>
  );
}

function LicenseCard({ hasKey }: { hasKey: boolean }) {
  const { t } = useTranslation(["stereo-tool", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const saveKey = useSaveStereoToolKey();
  const [key, setKey] = useState("");

  const save = (value: string) =>
    saveKey.mutate(value, {
      onSuccess: () => {
        setKey("");
        showSnackbar(value ? t("key_saved") : t("key_removed"), "success");
      },
      onError: (err) => reportHttpError(showError, err, "Failed to save the Stereo Tool licence key"),
    });

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    save(key.trim());
  };

  return (
    <TabCard title={t("license")} hint={t("license_hint")}>
      <Box
        component="form"
        onSubmit={handleSubmit}
        sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2 }}
      >
        <TextField
          size="small"
          type="password"
          label={t("license_key")}
          value={key}
          onChange={(e) => setKey(e.target.value)}
          placeholder={hasKey ? "••••••••" : undefined}
          helperText={hasKey ? t("key_stored") : t("key_absent")}
          slotProps={{ htmlInput: { autoComplete: "off" }, inputLabel: { shrink: true } }}
          sx={{ width: "100%", maxWidth: 480 }}
        />
        <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
          <Button type="submit" variant="contained" disabled={!key.trim() || saveKey.isPending}>
            {saveKey.isPending ? t("common:saving") : t("common:save")}
          </Button>
          {hasKey && (
            <Button color="error" onClick={() => save("")} disabled={saveKey.isPending}>
              {t("key_remove")}
            </Button>
          )}
        </Box>
      </Box>
    </TabCard>
  );
}

export function AdminStereoToolPage() {
  const { t } = useTranslation("stereo-tool");
  const { data: software, isError, error } = useStereoToolSoftware();

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <PageHeader title={t("title")} />
      <Typography color="text.secondary" sx={{ maxWidth: 800 }}>
        {t("about")} <VendorLink href={VENDOR_URL}>{t("vendor_link")}</VendorLink>
      </Typography>
      {software ? (
        <>
          <SoftwareCard software={software} />
          <LicenseCard hasKey={software.has_license_key} />
        </>
      ) : isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={240} />
      )}
    </Box>
  );
}
