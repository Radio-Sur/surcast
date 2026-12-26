import ContentCopy from "@mui/icons-material/ContentCopy";
import Download from "@mui/icons-material/Download";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { QRCodeSVG } from "qrcode.react";
import { type ReactNode, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { CopyButton } from "@/components/copy-button";
import { isAppCode, TwoFactorCodeField } from "@/components/two-factor-code-field";
import { useAuth } from "@/hooks/use-auth";
import {
  useDisableTwoFactor,
  useEnableTwoFactor,
  useRenewRecoveryCodes,
  useSetupTwoFactor,
} from "@/hooks/use-two-factor";
import { ErrorCode } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { saveBlob } from "@/lib/save-blob";
import { useSnackbar } from "@/providers/snackbar-provider";

/** The message for the field that `code` belongs to. */
function fieldError(error: unknown, code: ErrorCode): string | undefined {
  const info = error ? isHttpError(error) : null;
  return info?.code === code ? info.message : undefined;
}

/** Reports what is not shown at a field, and empties the field of a wrong code. */
function useHandleError(clearCode: () => void) {
  const { t } = useTranslation("two-factor");
  const { showError } = useSnackbar();
  return (error: unknown, entered: string) => {
    const { code } = isHttpError(error);
    if (code === ErrorCode.TWO_FACTOR_INVALID && isAppCode(entered)) clearCode();
    if (code !== ErrorCode.PASSWORD_WRONG && code !== ErrorCode.TWO_FACTOR_INVALID) {
      reportHttpError(showError, error, t("failed"));
    }
  };
}

function FormDialog({
  title,
  submitLabel,
  destructive = false,
  pending = false,
  canSubmit = true,
  onSubmit,
  onClose,
  children,
}: {
  title: string;
  submitLabel: string;
  destructive?: boolean;
  pending?: boolean;
  canSubmit?: boolean;
  onSubmit: () => void;
  /** Without it the dialog can only be left by submitting. */
  onClose?: () => void;
  children: ReactNode;
}) {
  const { t } = useTranslation("common");
  const titleId = useId();
  return (
    <Dialog
      open
      onClose={(_, reason) => {
        if (reason !== "backdropClick" && !pending) onClose?.();
      }}
      maxWidth="xs"
      fullWidth
      aria-labelledby={titleId}
      slotProps={{ paper: { sx: { borderRadius: 3 } } }}
    >
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (!pending && canSubmit) onSubmit();
        }}
      >
        <DialogTitle id={titleId}>{title}</DialogTitle>
        <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2.5, pt: "8px !important" }}>
          {children}
        </DialogContent>
        <DialogActions sx={{ px: 3, pt: 2, pb: 3 }}>
          {onClose && (
            <Button disabled={pending} onClick={onClose}>
              {t("cancel")}
            </Button>
          )}
          <Button
            type="submit"
            variant="contained"
            color={destructive ? "error" : "primary"}
            loading={pending}
            disabled={!canSubmit}
          >
            {submitLabel}
          </Button>
        </DialogActions>
      </form>
    </Dialog>
  );
}

function PasswordField({
  value,
  onChange,
  error,
}: {
  value: string;
  onChange: (value: string) => void;
  error?: string;
}) {
  const { t } = useTranslation("two-factor");
  const { user } = useAuth();
  return (
    <>
      {/* Tells password managers which account the password belongs to. */}
      <input hidden readOnly name="username" autoComplete="username" value={user?.username ?? ""} />
      <TextField
        required
        fullWidth
        autoFocus
        type="password"
        label={t("password")}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        autoComplete="current-password"
        error={!!error}
        helperText={error}
      />
    </>
  );
}

/** Shows new recovery codes for the only time. The dialog stays open until they are saved. */
function RecoveryCodeList({
  codes,
  saved,
  onSavedChange,
}: {
  codes: string[];
  saved: boolean;
  onSavedChange: (saved: boolean) => void;
}) {
  const { t } = useTranslation(["two-factor", "common"]);
  const { user } = useAuth();
  const { showSnackbar } = useSnackbar();

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(codes.join("\n"));
      showSnackbar(t("codes_copied"), "success");
    } catch {
      // Browsers offer the clipboard only over HTTPS.
      showSnackbar(t("codes_copy_failed"), "error");
    }
  };

  const download = () => {
    const heading = t("codes_file_heading", { name: user?.username, address: window.location.host });
    const text = `${heading}\n${t("codes_file_help")}\n\n${codes.join("\n")}\n`;
    saveBlob(new Blob([text], { type: "text/plain;charset=utf-8" }), "surcast-recovery-codes.txt");
  };

  return (
    <>
      <Typography variant="body2">{t("codes_help")}</Typography>
      <Box
        component="ul"
        aria-label={t("codes_title")}
        sx={{
          m: 0,
          p: 2,
          listStyle: "none",
          display: "grid",
          gridTemplateColumns: { xs: "1fr", sm: "1fr 1fr" },
          gap: 1,
          borderRadius: 2,
          bgcolor: "action.hover",
          fontFamily: "monospace",
          textAlign: "center",
        }}
      >
        {codes.map((code) => (
          <li key={code}>{code}</li>
        ))}
      </Box>
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1.5 }}>
        <Button variant="outlined" startIcon={<ContentCopy />} onClick={copy}>
          {t("common:copy")}
        </Button>
        <Button variant="outlined" startIcon={<Download />} onClick={download}>
          {t("codes_download")}
        </Button>
      </Box>
      <Alert severity="warning">{t("codes_once")}</Alert>
      <FormControlLabel
        control={<Checkbox checked={saved} onChange={(e) => onSavedChange(e.target.checked)} />}
        label={t("codes_saved")}
      />
    </>
  );
}

export function SetupDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation("two-factor");
  const { showSnackbar } = useSnackbar();
  const setup = useSetupTwoFactor();
  const enable = useEnableTwoFactor();
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [saved, setSaved] = useState(false);
  const handleError = useHandleError(() => setCode(""));

  if (enable.data) {
    return (
      <FormDialog
        title={t("codes_title")}
        submitLabel={t("codes_done")}
        canSubmit={saved}
        onSubmit={() => {
          showSnackbar(t("enabled"), "success");
          onClose();
        }}
      >
        <RecoveryCodeList codes={enable.data.recovery_codes} saved={saved} onSavedChange={setSaved} />
      </FormDialog>
    );
  }

  if (!setup.data) {
    return (
      <FormDialog
        title={t("setup_title")}
        submitLabel={t("next")}
        pending={setup.isPending}
        canSubmit={!!password}
        onSubmit={() => setup.mutate(password, { onError: (error) => handleError(error, "") })}
        onClose={onClose}
      >
        <Typography variant="body2">{t("setup_password_help")}</Typography>
        <PasswordField
          value={password}
          onChange={(value) => {
            setPassword(value);
            if (setup.isError) setup.reset();
          }}
          error={fieldError(setup.error, ErrorCode.PASSWORD_WRONG)}
        />
      </FormDialog>
    );
  }

  const { secret, uri } = setup.data;
  const confirm = (entered: string) => enable.mutate(entered, { onError: (error) => handleError(error, entered) });

  return (
    <FormDialog
      title={t("setup_title")}
      submitLabel={t("enable")}
      pending={enable.isPending}
      canSubmit={!!code}
      onSubmit={() => confirm(code)}
      onClose={onClose}
    >
      <Typography variant="body2">{t("setup_scan")}</Typography>
      {/* Apps read dark on light only, whatever the theme. */}
      <Box sx={{ alignSelf: "center", display: "flex", borderRadius: 2, overflow: "hidden", bgcolor: "#fff" }}>
        <QRCodeSVG value={uri} size={208} marginSize={4} title={t("setup_qr")} />
      </Box>
      <Button href={uri} sx={{ alignSelf: "center" }}>
        {t("setup_same_device")}
      </Button>
      <div>
        <Typography variant="body2" color="text.secondary">
          {t("setup_by_hand")}
        </Typography>
        <Box sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
          <Typography component="code" sx={{ fontFamily: "monospace", overflowWrap: "anywhere" }}>
            {secret.match(/.{1,4}/g)?.join(" ")}
          </Typography>
          <CopyButton text={secret} />
        </Box>
      </div>
      <TwoFactorCodeField
        autoFocus
        value={code}
        onChange={(value) => {
          setCode(value);
          if (enable.isError) enable.reset();
        }}
        onComplete={confirm}
        pending={enable.isPending}
        error={fieldError(enable.error, ErrorCode.TWO_FACTOR_INVALID)}
      />
      <Typography variant="body2" color="text.secondary">
        {t("setup_signs_out")}
      </Typography>
    </FormDialog>
  );
}

export function RenewDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation("two-factor");
  const renew = useRenewRecoveryCodes();
  const [code, setCode] = useState("");
  const handleError = useHandleError(() => setCode(""));
  const [saved, setSaved] = useState(false);

  if (renew.data) {
    return (
      <FormDialog title={t("codes_title")} submitLabel={t("codes_done")} canSubmit={saved} onSubmit={onClose}>
        <RecoveryCodeList codes={renew.data.recovery_codes} saved={saved} onSavedChange={setSaved} />
      </FormDialog>
    );
  }

  return (
    <FormDialog
      title={t("renew")}
      submitLabel={t("renew_confirm")}
      pending={renew.isPending}
      canSubmit={!!code}
      onSubmit={() => renew.mutate(code, { onError: (error) => handleError(error, code) })}
      onClose={onClose}
    >
      <Typography variant="body2">{t("renew_help")}</Typography>
      <TwoFactorCodeField
        autoFocus
        withRecovery
        value={code}
        onChange={(value) => {
          setCode(value);
          if (renew.isError) renew.reset();
        }}
        pending={renew.isPending}
        error={fieldError(renew.error, ErrorCode.TWO_FACTOR_INVALID)}
      />
    </FormDialog>
  );
}

export function DisableDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation("two-factor");
  const { showSnackbar } = useSnackbar();
  const disable = useDisableTwoFactor();
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const handleError = useHandleError(() => setCode(""));
  const edited = () => {
    if (disable.isError) disable.reset();
  };

  return (
    <FormDialog
      title={t("disable_title")}
      submitLabel={t("disable")}
      destructive
      pending={disable.isPending}
      canSubmit={!!password && !!code}
      onSubmit={() =>
        disable.mutate(
          { password, code },
          {
            onSuccess: () => {
              showSnackbar(t("disabled"), "success");
              onClose();
            },
            onError: (error) => handleError(error, code),
          },
        )
      }
      onClose={onClose}
    >
      <Typography variant="body2">{t("disable_help")}</Typography>
      <PasswordField
        value={password}
        onChange={(value) => {
          setPassword(value);
          edited();
        }}
        error={fieldError(disable.error, ErrorCode.PASSWORD_WRONG)}
      />
      <TwoFactorCodeField
        withRecovery
        value={code}
        onChange={(value) => {
          setCode(value);
          edited();
        }}
        pending={disable.isPending}
        error={fieldError(disable.error, ErrorCode.TWO_FACTOR_INVALID)}
      />
    </FormDialog>
  );
}
