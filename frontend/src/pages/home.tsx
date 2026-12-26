import WavingHand from "@mui/icons-material/WavingHandOutlined";
import Button from "@mui/material/Button";
import Paper from "@mui/material/Paper";
import Typography from "@mui/material/Typography";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useAuth } from "@/hooks/use-auth";
import { usePermissions } from "@/hooks/use-permissions";
import { GLOBAL_PERMISSIONS } from "@/lib/permissions";
import { CURRENT_USER_KEY } from "@/lib/session";
import { DashboardPage } from "@/pages/dashboard";

function WithoutRole() {
  const { t } = useTranslation("auth");
  const { user } = useAuth();
  const queryClient = useQueryClient();
  return (
    <Paper variant="outlined" sx={{ py: 8, px: 3, textAlign: "center", borderRadius: 3 }}>
      <WavingHand sx={{ fontSize: 48, mb: 1, color: "primary.main" }} />
      <Typography variant="h5" component="h1" gutterBottom>
        {t("without_role_title", { name: user?.display_name || user?.username })}
      </Typography>
      <Typography color="text.secondary" sx={{ maxWidth: 520, mx: "auto", mb: 3 }}>
        {t("without_role_text")}
      </Typography>
      <Button variant="outlined" onClick={() => queryClient.invalidateQueries({ queryKey: CURRENT_USER_KEY })}>
        {t("without_role_check")}
      </Button>
    </Paper>
  );
}

export function HomePage() {
  const { can } = usePermissions();
  const hasAccess = can("station.view") || GLOBAL_PERMISSIONS.some((permission) => can(permission));
  return hasAccess ? <DashboardPage /> : <WithoutRole />;
}
