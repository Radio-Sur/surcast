import Box from "@mui/material/Box";
import LinearProgress from "@mui/material/LinearProgress";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { ListenersChart } from "@/components/listeners/listeners-chart";
import { useStationListenersHistory } from "@/hooks/use-listeners";
import { useListenersReport } from "@/hooks/use-reports";
import { LoadError } from "@/pages/admin/tts/load-error";
import type { ListenerRange } from "@/types";
import type { ListenersReport } from "@/types/stats";
import { formatListeningTime } from "./format";

function Shares({ title, items }: { title: string; items: { key: string; label: string; sessions: number }[] }) {
  const { t } = useTranslation("stats");
  const most = Math.max(...items.map((item) => item.sessions));
  return (
    <Box component="section" sx={{ minWidth: 0 }}>
      <Typography variant="subtitle2" component="h3" sx={{ mb: 1 }}>
        {title}
      </Typography>
      {items.length === 0 ? (
        <Typography variant="body2" color="text.secondary">
          {t("sessions_empty")}
        </Typography>
      ) : (
        <Box component="ul" sx={{ listStyle: "none", m: 0, p: 0, display: "flex", flexDirection: "column", gap: 1.25 }}>
          {items.map((item) => (
            <li key={item.key}>
              <Box sx={{ display: "flex", justifyContent: "space-between", gap: 2 }}>
                <Typography variant="body2" noWrap title={item.label}>
                  {item.label}
                </Typography>
                <Typography variant="body2" color="text.secondary" sx={{ flexShrink: 0 }}>
                  {t("sessions_count", { count: item.sessions })}
                </Typography>
              </Box>
              <LinearProgress
                aria-hidden
                variant="determinate"
                value={(item.sessions / most) * 100}
                sx={{ mt: 0.5, borderRadius: 1 }}
              />
            </li>
          ))}
        </Box>
      )}
    </Box>
  );
}

function Report({ report }: { report: ListenersReport }) {
  const { t, i18n } = useTranslation("stats");
  const number = (value: number) => value.toLocaleString(i18n.language);
  const tiles = [
    { label: t("summary_unique"), value: number(report.unique), hint: t("summary_unique_hint") },
    { label: t("summary_sessions"), value: number(report.sessions), hint: t("summary_sessions_hint") },
    {
      label: t("summary_time"),
      value: report.sessions > 0 ? formatListeningTime(t, report.avg_seconds) : "—",
      hint: t("summary_time_hint"),
    },
    { label: t("summary_peak"), value: number(report.peak), hint: t("summary_peak_hint") },
  ];

  return (
    <>
      <Box
        component="dl"
        sx={{
          m: 0,
          display: "grid",
          gap: 1.5,
          gridTemplateColumns: { xs: "repeat(2, minmax(0, 1fr))", lg: "repeat(4, minmax(0, 1fr))" },
        }}
      >
        {tiles.map((tile) => (
          <Paper key={tile.label} variant="outlined" sx={{ borderRadius: 2, p: { xs: 1.5, sm: 2 } }}>
            <Typography component="dt" variant="body2" color="text.secondary">
              {tile.label}
            </Typography>
            <Typography component="dd" variant="h5" sx={{ m: 0 }}>
              {tile.value}
            </Typography>
            <Typography component="dd" variant="caption" color="text.secondary" sx={{ m: 0 }}>
              {tile.hint}
            </Typography>
          </Paper>
        ))}
      </Box>
      <Box sx={{ display: "grid", gap: 3, gridTemplateColumns: { xs: "minmax(0, 1fr)", md: "repeat(2, 1fr)" } }}>
        <Shares
          title={t("players")}
          items={report.players.map(({ name, sessions }) => ({
            key: name,
            label: name || t("player_unknown"),
            sessions,
          }))}
        />
        <Shares
          title={t("mounts")}
          items={report.mounts.map(({ mount_id, path, sessions }) => ({
            key: mount_id ?? "deleted",
            label: mount_id ? path : t("mount_deleted"),
            sessions,
          }))}
        />
      </Box>
    </>
  );
}

export function ListenersView({
  stationId,
  range,
  showReport,
}: {
  stationId: string;
  range: ListenerRange;
  showReport: boolean;
}) {
  const history = useStationListenersHistory(stationId, range);
  const report = useListenersReport(stationId, range, showReport);

  return (
    <>
      {history.data ? (
        <ListenersChart points={history.data.points} height={320} />
      ) : history.error ? (
        <LoadError error={history.error} onRetry={history.refetch} />
      ) : (
        <Skeleton variant="rounded" height={320} />
      )}
      {showReport &&
        (report.data ? (
          <Report report={report.data} />
        ) : report.error ? (
          <LoadError error={report.error} onRetry={report.refetch} />
        ) : (
          <Skeleton variant="rounded" height={120} />
        ))}
    </>
  );
}
