import Computer from "@mui/icons-material/Computer";
import Smartphone from "@mui/icons-material/Smartphone";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useEndSession, useSessions, useSignOutEverywhere } from "@/hooks/use-account";
import { useAuth } from "@/hooks/use-auth";
import { formatAge } from "@/lib/format-age";
import { formatDateTime } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { describeUserAgent } from "@/lib/user-agent";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { LoadError } from "@/pages/users/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AccountSession } from "@/types/accounts";

function SessionItem({ session }: { session: AccountSession }) {
  const { t, i18n } = useTranslation("sessions");
  const { showSnackbar, showError } = useSnackbar();
  const { logout } = useAuth();
  const end = useEndSession();
  const { browser, system, mobile } = describeUserAgent(session.user_agent);
  const device = browser && system ? t("device", { browser, system }) : (browser ?? system ?? t("unknown_device"));
  const Icon = mobile ? Smartphone : Computer;

  const signOut = () => {
    if (session.current) {
      logout();
      return;
    }
    end.mutate(session.id, {
      onSuccess: () => showSnackbar(t("signed_out", { device }), "success"),
      onError: (error) => reportHttpError(showError, error, t("sign_out_failed")),
    });
  };

  return (
    <Box
      component="li"
      sx={{
        display: "flex",
        alignItems: "center",
        flexWrap: "wrap",
        gap: 1.5,
        py: 2,
        borderTop: 1,
        borderColor: "divider",
      }}
    >
      <Icon color="action" />
      <Box sx={{ flex: "1 1 220px", minWidth: 0, overflowWrap: "anywhere" }}>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
          <Typography sx={{ fontWeight: 600 }}>{device}</Typography>
          {session.current && <Chip size="small" color="success" label={t("current")} />}
        </Box>
        <Typography variant="body2" color="text.secondary">
          {[session.address, t("last_used", { age: formatAge(session.last_used_at, i18n.language) })]
            .filter(Boolean)
            .join(" · ")}
        </Typography>
        <Typography variant="caption" color="text.secondary">
          {t("signed_in", { date: formatDateTime(session.created_at, i18n.language) })}
        </Typography>
      </Box>
      <Button
        size="small"
        variant="outlined"
        loading={end.isPending}
        aria-label={t("sign_out_named", { device })}
        onClick={signOut}
      >
        {t("sign_out")}
      </Button>
    </Box>
  );
}

export function SessionsSection() {
  const { t } = useTranslation("sessions");
  const { showError } = useSnackbar();
  const { data: sessions, error, refetch } = useSessions();
  const signOutEverywhere = useSignOutEverywhere();
  const [confirming, setConfirming] = useState(false);

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent
        sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2.5, p: { xs: 2, sm: 3 } }}
      >
        <div>
          <Typography variant="h6" component="h2">
            {t("title")}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {t("help")}
          </Typography>
        </div>
        {sessions ? (
          <Box component="ul" aria-label={t("list")} sx={{ m: 0, p: 0, width: "100%", listStyle: "none" }}>
            {sessions.map((session) => (
              <SessionItem key={session.id} session={session} />
            ))}
          </Box>
        ) : error ? (
          <LoadError error={error} onRetry={refetch} />
        ) : (
          <Skeleton variant="rounded" width="100%" height={80} />
        )}
        <Button variant="outlined" color="error" onClick={() => setConfirming(true)}>
          {t("everywhere")}
        </Button>
        {confirming && (
          <ConfirmDialog
            title={t("everywhere_confirm_title")}
            message={t("everywhere_confirm")}
            confirmLabel={t("everywhere")}
            pending={signOutEverywhere.isPending}
            onConfirm={() =>
              signOutEverywhere.mutate(undefined, {
                onError: (err) => reportHttpError(showError, err, t("everywhere_failed")),
              })
            }
            onClose={() => setConfirming(false)}
          />
        )}
      </CardContent>
    </Card>
  );
}
