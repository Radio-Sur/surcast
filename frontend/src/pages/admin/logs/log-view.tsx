import Refresh from "@mui/icons-material/Refresh";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import FormControlLabel from "@mui/material/FormControlLabel";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useLogDays, useLogDetail, useReloadLogs, useSetLogDetail } from "@/hooks/use-logs";
import { useStations } from "@/hooks/use-stations";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { LogQuery, LogSource } from "@/types/logs";
import { DownloadMenu } from "./download-menu";
import { LogList } from "./log-list";
import { LEVEL_COLORS } from "./log-row";
import { SelectFilter } from "./select-filter";
import { TextFilter } from "./text-filter";
import { useUrlFilters } from "./use-url-filters";

const LEVELS = ["debug", "info", "warn", "error"] as const;
type LevelName = (typeof LEVELS)[number];
const DEFAULT_LEVEL: LevelName = "info";

const FILTERS = ["level", "q", "target", "station", "from", "to", "live", "source"] as const;
const NO_FILTERS = { level: "", q: "", target: "", station: "", from: "", to: "" };

/** A local date and time from the address as an instant. */
function toInstant(local: string) {
  const time = new Date(local);
  return Number.isNaN(time.getTime()) ? undefined : time.toISOString();
}

function DetailSwitch({ onDetailed }: { onDetailed: () => void }) {
  const { t } = useTranslation("logs");
  const { showError } = useSnackbar();
  const { data } = useLogDetail();
  const setDetail = useSetLogDetail();
  return (
    <Tooltip title={t("detailed_hint")} describeChild>
      <FormControlLabel
        control={
          <Switch
            size="small"
            checked={data?.level === "debug"}
            disabled={!data || setDetail.isPending}
            onChange={(e) =>
              setDetail.mutate(
                { level: e.target.checked ? "debug" : "default" },
                {
                  // Otherwise the details would be recorded but not shown.
                  onSuccess: (saved) => saved.level === "debug" && onDetailed(),
                  onError: (error) => reportHttpError(showError, error, "Failed to change the log level"),
                },
              )
            }
          />
        }
        label={t("detailed")}
      />
    </Tooltip>
  );
}

/** The log of the program itself or one of the two logs of Icecast. */
export function LogView({ kind }: { kind: "program" | "icecast" }) {
  const { t } = useTranslation("logs");
  const [filters, change] = useUrlFilters(FILTERS);
  const { data: stations } = useStations();
  const { data: days } = useLogDays();
  const reload = useReloadLogs();

  const source: LogSource =
    kind === "program" ? "app" : filters.source === "icecast_access" ? "icecast_access" : "icecast_error";
  const level = LEVELS.find((name) => name === filters.level) ?? DEFAULT_LEVEL;
  const { from, to } = filters;
  const datesValid = !from || !to || from < to;
  const query: LogQuery | null = datesValid
    ? {
        source,
        // The lowest level needs no filter.
        level: level === "debug" ? undefined : level,
        q: filters.q || undefined,
        target: filters.target || undefined,
        station_id: filters.station || undefined,
        from: toInstant(from),
        to: toInstant(to),
      }
    : null;
  const filtered = Object.keys(NO_FILTERS).some((name) => filters[name as keyof typeof NO_FILTERS]);
  const live = filters.live !== "0" && !to;
  const stationNames = useMemo(() => new Map(stations?.map(({ id, name }) => [id, name])), [stations]);

  const timeField = (name: "from" | "to") => (
    <TextField
      size="small"
      type="datetime-local"
      label={t(name)}
      value={filters[name]}
      onChange={(e) => change({ [name]: e.target.value })}
      error={name === "to" && !datesValid}
      helperText={name === "to" && !datesValid ? t("dates_invalid") : undefined}
      slotProps={{ inputLabel: { shrink: true } }}
      sx={{ colorScheme: (theme) => theme.palette.mode }}
    />
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      {days?.disk_error && <Alert severity="warning">{t("disk_error")}</Alert>}
      {kind === "icecast" && (
        <Box sx={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 1 }}>
          {(["icecast_error", "icecast_access"] as const).map((name) => (
            <Button
              key={name}
              size="small"
              variant={source === name ? "contained" : "outlined"}
              aria-pressed={source === name}
              onClick={() => change({ source: name === "icecast_access" ? name : "" })}
            >
              {t(`source_${name}`)}
            </Button>
          ))}
          <Typography variant="body2" color="text.secondary">
            {t("icecast_hint")}
          </Typography>
        </Box>
      )}

      <Box
        sx={{
          display: "grid",
          gap: 1.5,
          alignItems: "start",
          gridTemplateColumns: {
            xs: "minmax(0, 1fr)",
            sm: "repeat(2, minmax(0, 1fr))",
            lg: "minmax(0, 2fr) repeat(4, minmax(0, 1fr))",
          },
        }}
      >
        <TextFilter label={t("search")} value={filters.q} onChange={(q) => change({ q })} />
        {kind === "program" && (
          <>
            <TextFilter label={t("target")} value={filters.target} onChange={(target) => change({ target })} />
            <SelectFilter
              label={t("station")}
              all={t("all_stations")}
              value={filters.station}
              options={stations ?? []}
              onChange={(station) => change({ station })}
            />
          </>
        )}
        {timeField("from")}
        {timeField("to")}
      </Box>

      <Box sx={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 1 }}>
        <Box role="group" aria-label={t("level")} sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
          {LEVELS.map((name) => (
            <Chip
              key={name}
              label={t(`level_${name}`)}
              color={LEVEL_COLORS[name]}
              variant={level === name ? "filled" : "outlined"}
              aria-pressed={level === name}
              onClick={() => change({ level: name === DEFAULT_LEVEL ? "" : name })}
            />
          ))}
        </Box>
        {filtered && (
          <Button size="small" onClick={() => change(NO_FILTERS)}>
            {t("filters_clear")}
          </Button>
        )}
        <Box sx={{ flex: { md: 1 } }} />
        {kind === "program" && <DetailSwitch onDetailed={() => change({ level: "debug" })} />}
        <Tooltip title={to ? t("live_not_with_end") : ""} describeChild>
          <FormControlLabel
            control={
              <Switch
                size="small"
                checked={live}
                disabled={!!to}
                onChange={(e) => change({ live: e.target.checked ? "" : "0" })}
              />
            }
            label={t("live")}
          />
        </Tooltip>
        {!live && query && (
          <Button size="small" variant="outlined" startIcon={<Refresh />} onClick={() => reload(query)}>
            {t("refresh")}
          </Button>
        )}
        <DownloadMenu source={source} />
      </Box>

      <LogList
        // Every other question gets a list of its own.
        key={JSON.stringify(query)}
        query={query}
        live={live}
        filtered={filtered}
        stationNames={stationNames}
      />
    </Box>
  );
}
