import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import CircularProgress from "@mui/material/CircularProgress";
import Divider from "@mui/material/Divider";
import { useTheme } from "@mui/material/styles";
import Typography from "@mui/material/Typography";
import { BarChart } from "@mui/x-charts/BarChart";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useListenersOverview } from "@/hooks/use-listeners";
import { LoadError } from "@/pages/admin/tts/load-error";
import type { ListenerRange } from "@/types";
import { ListenersChart } from "./listeners-chart";
import { RangeToggle } from "./range-toggle";

const WEEKDAYS = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

export function ListenersOverviewSection() {
  const { t, i18n } = useTranslation();
  const theme = useTheme();
  const chartColor = theme.palette.primary.main;
  const [range, setRange] = useState<ListenerRange>("7d");
  const { data, error, refetch } = useListenersOverview(range);

  const hours = (data?.by_hour ?? []).map((h) => ({
    hour: `${String(h.hour).padStart(2, "0")}:00`,
    avg_listeners: h.avg_listeners,
  }));

  const weekdays = (data?.by_weekday ?? []).map((w) => ({
    weekday: t(`common:weekday_${WEEKDAYS[w.weekday - 1] ?? ""}`),
    avg_listeners: w.avg_listeners,
  }));

  return (
    <Card sx={{ borderRadius: 3 }}>
      <CardContent sx={{ p: { xs: 2, sm: 3 } }}>
        <Box
          sx={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            mb: 2,
            flexWrap: "wrap",
            gap: 1.5,
          }}
        >
          <Typography variant="h6">{t("dashboard:listeners_title")}</Typography>
          <RangeToggle value={range} onChange={setRange} />
        </Box>

        {!data ? (
          error ? (
            <LoadError error={error} onRetry={refetch} />
          ) : (
            <Box sx={{ display: "flex", justifyContent: "center", py: 6 }}>
              <CircularProgress />
            </Box>
          )
        ) : (
          <>
            <Box component="dl" sx={{ display: "flex", flexWrap: "wrap", columnGap: 5, rowGap: 1.5, m: 0 }}>
              {[
                { label: t("dashboard:connections_now"), value: data.total_now },
                { label: t("dashboard:unique_now"), value: data.unique_now },
              ].map(({ label, value }) => (
                <div key={label}>
                  <Typography component="dt" variant="body2" color="text.secondary" sx={{ fontWeight: 500 }}>
                    {label}
                  </Typography>
                  <Typography component="dd" variant="h4" sx={{ m: 0 }}>
                    {value.toLocaleString(i18n.language)}
                  </Typography>
                </div>
              ))}
            </Box>
            <Typography variant="caption" color="text.secondary" component="p" sx={{ mt: 0.5, mb: 2 }}>
              {t("dashboard:unique_hint")}
            </Typography>

            <ListenersChart points={data.series} height={240} />

            <Typography variant="caption" color="text.secondary" component="p">
              {t("dashboard:listeners_avg_hint")}
            </Typography>
            <Box sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", md: "1fr 1fr" }, gap: 3, mt: 1 }}>
              <Box>
                <Typography variant="body2" color="text.secondary" sx={{ fontWeight: 500, mb: 1 }}>
                  {t("dashboard:listeners_by_hour")}
                </Typography>
                {hours.length > 0 ? (
                  <BarChart
                    height={200}
                    dataset={hours}
                    xAxis={[{ dataKey: "hour", scaleType: "band", tickLabelStyle: { fontSize: 10 } }]}
                    series={[
                      {
                        dataKey: "avg_listeners",
                        label: t("stats:connections_label"),
                        valueFormatter: (v) => `${Math.round((v as number) ?? 0)}`,
                        color: chartColor,
                      },
                    ]}
                    margin={{ top: 10, right: 10, bottom: 30, left: 40 }}
                  />
                ) : (
                  <Typography color="text.secondary">{t("stations:listeners_empty")}</Typography>
                )}
              </Box>

              <Box>
                <Typography variant="body2" color="text.secondary" sx={{ fontWeight: 500, mb: 1 }}>
                  {t("dashboard:listeners_by_weekday")}
                </Typography>
                {weekdays.length > 0 ? (
                  <BarChart
                    height={200}
                    dataset={weekdays}
                    xAxis={[{ dataKey: "weekday", scaleType: "band", tickLabelStyle: { fontSize: 10 } }]}
                    series={[
                      {
                        dataKey: "avg_listeners",
                        label: t("stats:connections_label"),
                        valueFormatter: (v) => `${Math.round((v as number) ?? 0)}`,
                        color: chartColor,
                      },
                    ]}
                    margin={{ top: 10, right: 10, bottom: 30, left: 40 }}
                  />
                ) : (
                  <Typography color="text.secondary">{t("stations:listeners_empty")}</Typography>
                )}
              </Box>
            </Box>

            {data.stations.length > 0 && (
              <>
                <Divider sx={{ my: 3 }} />
                <Typography variant="body2" color="text.secondary" sx={{ fontWeight: 500, mb: 1 }}>
                  {t("dashboard:listeners_per_station")}
                </Typography>
                <Box sx={{ display: "flex", flexDirection: "column", gap: 0.5 }}>
                  {data.stations.map((station) => (
                    <Box
                      key={station.station_id}
                      sx={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 2,
                        p: 1,
                        borderRadius: 1,
                        "&:hover": { bgcolor: "action.hover" },
                      }}
                    >
                      <Typography variant="body2" noWrap sx={{ fontWeight: 500 }}>
                        {station.name}
                      </Typography>
                      {station.online ? (
                        <Box sx={{ flexShrink: 0, textAlign: "right" }}>
                          <Typography variant="body2">
                            {t("dashboard:connections", { count: station.listeners })}
                          </Typography>
                          <Typography variant="caption" color="text.secondary" component="div">
                            {t("dashboard:unique", { count: station.unique })}
                          </Typography>
                        </Box>
                      ) : (
                        <Typography variant="body2" color="text.disabled" sx={{ flexShrink: 0 }}>
                          {t("dashboard:offline")}
                        </Typography>
                      )}
                    </Box>
                  ))}
                </Box>
              </>
            )}
          </>
        )}
      </CardContent>
    </Card>
  );
}
