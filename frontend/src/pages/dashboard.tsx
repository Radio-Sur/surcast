import People from "@mui/icons-material/People";
import Radio from "@mui/icons-material/Radio";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Grid from "@mui/material/Grid";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { ErrorDetails } from "@/components/error-details";
import { ListenersOverviewSection } from "@/components/listeners/listeners-overview-section";
import { useAuth } from "@/hooks/use-auth";
import { usePermissions } from "@/hooks/use-permissions";
import { useStations } from "@/hooks/use-stations";
import { isHttpError, serverMessage } from "@/lib/is-http-error";
import { useLiveStation } from "@/providers/live-provider";
import type { CurrentUser } from "@/types/accounts";

function OnAirDot({ stationId }: { stationId: string }) {
  const { t } = useTranslation();
  const { status } = useLiveStation(stationId);
  const onAir = Boolean(status?.playing || status?.live || status?.emergency);
  const label = t(onAir ? "stations:stream_status_on_air" : "stations:stream_status_stopped");
  return (
    <Box
      role="img"
      aria-label={label}
      title={label}
      sx={{ width: 8, height: 8, borderRadius: "50%", bgcolor: onAir ? "success.main" : "action.disabled" }}
    />
  );
}

export function DashboardPage() {
  const { t } = useTranslation();
  const user: CurrentUser | null = useAuth().user;
  const { can } = usePermissions();
  const canCreate = can("stations.create");
  const { data: stations, isLoading, isError, error } = useStations();

  const stats = [
    {
      title: t("dashboard:total_stations"),
      value: isLoading ? t("dashboard:fallback") : (stations?.length ?? 0),
      icon: Radio,
    },
    {
      title: t("dashboard:user_role"),
      value: user ? t(`dashboard:role_${user.role}`) : t("dashboard:fallback"),
      icon: People,
    },
  ];

  if (isError) {
    return (
      <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="error">
          {(() => {
            const info = isHttpError(error);
            const server = serverMessage(error);
            return (
              <ErrorDetails
                title={server ?? "Failed to load stations"}
                details={{ ...info, message: server ?? "Failed to load stations" }}
              />
            );
          })()}
        </Alert>
      </Box>
    );
  }

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <Box>
        <Typography variant="h4">{t("dashboard:welcome", { name: user?.display_name || user?.username })}</Typography>
        <Typography variant="body2" color="text.secondary" sx={{ mt: 0.5 }}>
          {t("dashboard:subtitle")}
        </Typography>
      </Box>

      <Grid container spacing={2}>
        {stats.map((stat) => {
          const Icon = stat.icon;
          return (
            <Grid size={{ xs: 12, sm: 4 }} key={stat.title}>
              <Card sx={{ borderRadius: 3 }}>
                <CardContent sx={{ p: 3 }}>
                  <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", mb: 1 }}>
                    <Typography variant="body2" color="text.secondary" sx={{ fontWeight: 500 }}>
                      {stat.title}
                    </Typography>
                    <Icon sx={{ fontSize: 20, color: "text.secondary" }} />
                  </Box>
                  <Typography variant="h4" sx={{ textTransform: "capitalize" }}>
                    {isLoading ? <Skeleton width={60} /> : stat.value}
                  </Typography>
                </CardContent>
              </Card>
            </Grid>
          );
        })}
      </Grid>

      {stations?.length !== 0 && <ListenersOverviewSection />}

      {isLoading ? (
        <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
          <Skeleton variant="text" width={200} height={32} />
          <Skeleton variant="rounded" height={160} />
        </Box>
      ) : stations && stations.length > 0 ? (
        <Card sx={{ borderRadius: 3 }}>
          <CardContent sx={{ p: 3 }}>
            <Typography variant="h6" sx={{ mb: 2 }}>
              {t("dashboard:recent_stations")}
            </Typography>
            <Box sx={{ display: "flex", flexDirection: "column", gap: 0.5 }}>
              {stations.slice(0, 5).map((station) => (
                <Box
                  key={station.id}
                  sx={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    p: 1.5,
                    borderRadius: 2,
                    "&:hover": { bgcolor: "action.hover" },
                  }}
                >
                  <Box>
                    <Typography variant="body2" sx={{ fontWeight: 600 }}>
                      {station.name}
                    </Typography>
                    <Typography variant="caption" color="text.secondary">
                      {station.description || t("common:no_description")}
                    </Typography>
                  </Box>
                  <OnAirDot stationId={station.id} />
                </Box>
              ))}
            </Box>
          </CardContent>
        </Card>
      ) : (
        <Card sx={{ borderRadius: 3 }}>
          <CardContent sx={{ p: 3 }}>
            <Typography variant="h6" sx={{ mb: 1 }}>
              {t(canCreate ? "dashboard:get_started_title" : "dashboard:no_access_title")}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {t(canCreate ? "dashboard:get_started_text" : "dashboard:no_access_text")}
            </Typography>
          </CardContent>
        </Card>
      )}
    </Box>
  );
}
