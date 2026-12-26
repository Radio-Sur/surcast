import { useTheme } from "@mui/material/styles";
import Typography from "@mui/material/Typography";
import { LineChart, lineClasses } from "@mui/x-charts/LineChart";
import { useTranslation } from "react-i18next";
import type { ListenersHistoryPoint } from "@/types";

/** Connections and unique listeners over time. Old samples have no unique count, so that line starts later. */
export function ListenersChart({ points, height }: { points: ListenersHistoryPoint[]; height: number }) {
  const { t, i18n } = useTranslation();
  const theme = useTheme();

  if (points.length === 0) {
    return (
      <Typography color="text.secondary" sx={{ py: 4 }}>
        {t("stations:listeners_empty")}
      </Typography>
    );
  }

  const time = new Intl.DateTimeFormat(i18n.language, {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
  const dataset = points.map((point) => ({
    time: new Date(point.time).getTime(),
    listeners: point.listeners,
    unique: point.unique,
  }));

  return (
    <LineChart
      height={height}
      sx={{ [`& .${lineClasses.area}`]: { opacity: 0.25 } }}
      dataset={dataset}
      xAxis={[{ dataKey: "time", scaleType: "time", valueFormatter: (value) => time.format(value) }]}
      yAxis={[{ min: 0 }]}
      series={[
        {
          dataKey: "listeners",
          area: true,
          showMark: false,
          label: t("stats:connections_label"),
          color: theme.palette.primary.main,
        },
        ...(points.some((point) => point.unique !== null)
          ? [
              {
                dataKey: "unique",
                showMark: false,
                label: t("stats:unique_label"),
                color: theme.palette.secondary.main,
              },
            ]
          : []),
      ]}
      margin={{ top: 10, right: 20, bottom: 30, left: 45 }}
    />
  );
}
