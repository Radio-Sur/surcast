import Box from "@mui/material/Box";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import { PasswordField } from "./password-field";

export function IcecastExternalForm({
  externalUrl,
  sourcePassword,
  adminPassword,
  acceptAnyCertificate,
  onExternalUrlChange,
  onSourcePasswordChange,
  onAdminPasswordChange,
  onAcceptAnyCertificateChange,
  disabled = false,
}: {
  externalUrl: string;
  sourcePassword: string;
  adminPassword: string;
  acceptAnyCertificate: boolean;
  onExternalUrlChange: (v: string) => void;
  onSourcePasswordChange: (v: string) => void;
  onAdminPasswordChange: (v: string) => void;
  onAcceptAnyCertificateChange: (v: boolean) => void;
  disabled?: boolean;
}) {
  const { t } = useTranslation("settings");
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2, maxWidth: 400 }}>
      <TextField
        label={t("icecast_external_url")}
        disabled={disabled}
        placeholder={t("external_url_placeholder")}
        value={externalUrl}
        onChange={(e) => onExternalUrlChange(e.target.value)}
        size="small"
      />
      <PasswordField
        disabled={disabled}
        label={t("icecast_source_password")}
        value={sourcePassword}
        onChange={onSourcePasswordChange}
      />
      <PasswordField
        disabled={disabled}
        label={t("icecast_admin_password")}
        value={adminPassword}
        onChange={onAdminPasswordChange}
      />
      <Box>
        <FormControlLabel
          control={
            <Switch
              disabled={disabled}
              checked={acceptAnyCertificate}
              onChange={(e) => onAcceptAnyCertificateChange(e.target.checked)}
              slotProps={{ input: { "aria-describedby": "accept-any-certificate-help" } }}
            />
          }
          label={t("icecast_accept_any_certificate")}
        />
        <FormHelperText id="accept-any-certificate-help" sx={{ mt: 0 }}>
          {t("icecast_accept_any_certificate_help")}
        </FormHelperText>
      </Box>
    </Box>
  );
}
