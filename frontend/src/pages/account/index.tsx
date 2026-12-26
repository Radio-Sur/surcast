import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";
import { PageHeader } from "@/components/page-header";
import { useChangePassword, useSignOutEverywhere, useUpdateAccount } from "@/hooks/use-account";
import { useAuth } from "@/hooks/use-auth";
import { ErrorCode } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { CurrentUser } from "@/types/accounts";
import { ApiTokensSection } from "./api-tokens-section";
import { TwoFactorSection } from "./two-factor-section";

function Section({
  title,
  help,
  onSubmit,
  children,
}: {
  title: string;
  help?: string;
  onSubmit: () => void;
  children: ReactNode;
}) {
  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent
        component="form"
        onSubmit={(event: React.FormEvent) => {
          event.preventDefault();
          onSubmit();
        }}
        sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2.5, p: { xs: 2, sm: 3 } }}
      >
        <div>
          <Typography variant="h6" component="h2">
            {title}
          </Typography>
          {help && (
            <Typography variant="body2" color="text.secondary">
              {help}
            </Typography>
          )}
        </div>
        {children}
      </CardContent>
    </Card>
  );
}

function ProfileSection({ user }: { user: CurrentUser }) {
  const { t } = useTranslation(["auth", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const update = useUpdateAccount();
  const [displayName, setDisplayName] = useState(user.display_name);

  const save = () =>
    update.mutate(
      { display_name: displayName.trim() },
      {
        onSuccess: () => showSnackbar(t("account_saved"), "success"),
        onError: (error) => reportHttpError(showError, error, t("account_save_failed")),
      },
    );

  return (
    <Section title={t("account_profile")} onSubmit={save}>
      <TextField
        fullWidth
        label={t("account_display_name")}
        value={displayName}
        onChange={(e) => setDisplayName(e.target.value)}
        autoComplete="name"
        helperText={t("account_display_name_help", { username: user.username })}
        slotProps={{ htmlInput: { maxLength: 255 } }}
      />
      <Button
        type="submit"
        variant="contained"
        loading={update.isPending}
        disabled={displayName.trim() === user.display_name}
      >
        {t("common:save")}
      </Button>
    </Section>
  );
}

function PasswordSection({ user }: { user: CurrentUser }) {
  const { t } = useTranslation("auth");
  const { showSnackbar, showError } = useSnackbar();
  const change = useChangePassword();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [repeated, setRepeated] = useState("");
  const failure = isHttpError(change.error);
  const wrongPassword = change.isError && failure.code === ErrorCode.PASSWORD_WRONG;
  const mismatch = repeated !== "" && repeated !== next;

  const save = () =>
    change.mutate(
      { current_password: current, new_password: next },
      {
        onSuccess: () => {
          setCurrent("");
          setNext("");
          setRepeated("");
          showSnackbar(t("account_password_changed"), "success");
        },
        onError: (error) => {
          // This one is shown at the field.
          if (isHttpError(error).code !== ErrorCode.PASSWORD_WRONG) {
            reportHttpError(showError, error, t("account_password_failed"));
          }
        },
      },
    );

  return (
    <Section title={t("account_password")} help={t("account_password_help")} onSubmit={save}>
      {/* Tells password managers which account the new password belongs to. */}
      <input hidden readOnly name="username" autoComplete="username" value={user.username} />
      <TextField
        required
        fullWidth
        type="password"
        label={t("account_password_current")}
        value={current}
        onChange={(e) => {
          setCurrent(e.target.value);
          if (change.isError) change.reset();
        }}
        autoComplete="current-password"
        error={wrongPassword}
        helperText={wrongPassword ? failure.message : undefined}
      />
      <TextField
        required
        fullWidth
        type="password"
        label={t("account_password_new")}
        value={next}
        onChange={(e) => setNext(e.target.value)}
        autoComplete="new-password"
        helperText={t("account_password_new_help")}
        slotProps={{ htmlInput: { minLength: 8, maxLength: 72 } }}
      />
      <TextField
        required
        fullWidth
        type="password"
        label={t("account_password_repeat")}
        value={repeated}
        onChange={(e) => setRepeated(e.target.value)}
        autoComplete="new-password"
        error={mismatch}
        helperText={mismatch ? t("account_password_mismatch") : undefined}
      />
      <Button
        type="submit"
        variant="contained"
        loading={change.isPending}
        disabled={!current || !next || next !== repeated}
      >
        {t("account_password_change")}
      </Button>
    </Section>
  );
}

function SessionsSection() {
  const { t } = useTranslation("auth");
  const { showError } = useSnackbar();
  const signOut = useSignOutEverywhere();
  const [confirming, setConfirming] = useState(false);

  return (
    <Section title={t("account_sessions")} help={t("account_sessions_help")} onSubmit={() => setConfirming(true)}>
      <Button type="submit" variant="outlined" color="error">
        {t("account_sessions_button")}
      </Button>
      {confirming && (
        <ConfirmDialog
          title={t("account_sessions_confirm_title")}
          message={t("account_sessions_confirm")}
          confirmLabel={t("account_sessions_button")}
          pending={signOut.isPending}
          onConfirm={() =>
            signOut.mutate(undefined, {
              onError: (error) => reportHttpError(showError, error, t("account_sessions_failed")),
            })
          }
          onClose={() => setConfirming(false)}
        />
      )}
    </Section>
  );
}

export function AccountPage() {
  const { t } = useTranslation("auth");
  const { user } = useAuth();
  if (!user) return null;

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 640 }}>
      <PageHeader title={t("account_title")} subtitle={t("account_subtitle")} />
      <ProfileSection user={user} />
      <PasswordSection user={user} />
      <TwoFactorSection />
      <ApiTokensSection />
      <SessionsSection />
    </Box>
  );
}
