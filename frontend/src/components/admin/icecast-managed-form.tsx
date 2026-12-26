import Box from "@mui/material/Box";
import TextField from "@mui/material/TextField";
import { useTranslation } from "react-i18next";
import { PasswordField } from "./password-field";

const MAX_LISTENERS = 100_000;

export function isMaxListenersValid(value: string) {
  return /^\d+$/.test(value) && Number(value) >= 1 && Number(value) <= MAX_LISTENERS;
}

export function IcecastManagedForm({
  port,
  sourcePassword,
  adminUser,
  adminPassword,
  maxListeners,
  onPortChange,
  onSourcePasswordChange,
  onAdminUserChange,
  onAdminPasswordChange,
  onMaxListenersChange,
  disabled = false,
}: {
  port: number;
  sourcePassword: string;
  adminUser: string;
  adminPassword: string;
  maxListeners: string;
  onPortChange: (v: number) => void;
  onSourcePasswordChange: (v: string) => void;
  onAdminUserChange: (v: string) => void;
  onAdminPasswordChange: (v: string) => void;
  onMaxListenersChange: (v: string) => void;
  disabled?: boolean;
}) {
  const { t } = useTranslation("settings");
  const maxListenersValid = isMaxListenersValid(maxListeners);
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2, maxWidth: 400 }}>
      <TextField
        label={t("icecast_port")}
        disabled={disabled}
        type="number"
        value={port}
        onChange={(e) => onPortChange(Number(e.target.value))}
        size="small"
      />
      <PasswordField
        disabled={disabled}
        label={t("icecast_source_password")}
        value={sourcePassword}
        onChange={onSourcePasswordChange}
      />
      <TextField
        label={t("icecast_admin_user")}
        disabled={disabled}
        value={adminUser}
        onChange={(e) => onAdminUserChange(e.target.value)}
        size="small"
      />
      <PasswordField
        disabled={disabled}
        label={t("icecast_admin_password")}
        value={adminPassword}
        onChange={onAdminPasswordChange}
      />
      <TextField
        label={t("icecast_max_listeners")}
        disabled={disabled}
        type="number"
        value={maxListeners}
        onChange={(e) => onMaxListenersChange(e.target.value)}
        error={!maxListenersValid}
        helperText={t(maxListenersValid ? "icecast_max_listeners_help" : "icecast_max_listeners_invalid")}
        slotProps={{ htmlInput: { min: 1, max: MAX_LISTENERS } }}
        size="small"
      />
    </Box>
  );
}
