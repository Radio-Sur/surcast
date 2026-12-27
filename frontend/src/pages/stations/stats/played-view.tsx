import Download from "@mui/icons-material/Download";
import Search from "@mui/icons-material/Search";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import InputAdornment from "@mui/material/InputAdornment";
import MenuItem from "@mui/material/MenuItem";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TablePagination from "@mui/material/TablePagination";
import TableRow from "@mui/material/TableRow";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { MobileList } from "@/components/mobile-list";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { useExportHistory, useStationHistory } from "@/hooks/use-history";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { reportHttpError } from "@/lib/report-error";
import { saveBlob } from "@/lib/save-blob";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { HistoryEntry, HistoryKind } from "@/types/stats";
import { dayStart } from "./format";
import { ListenerChange } from "./listener-change";

const KINDS: HistoryKind[] = ["song", "tts", "jingle", "ad", "live"];
const NO_FILTERS: Filters = { kind: "", q: "", from: "", to: "" };

interface Filters {
  kind: HistoryKind | "";
  q: string;
  /** Local calendar days, both included. */
  from: string;
  to: string;
}

function EntryListeners({ entry }: { entry: HistoryEntry }) {
  if (entry.listeners_end === null) return entry.listeners_start;
  return (
    <>
      {entry.listeners_start} → {entry.listeners_end}{" "}
      <ListenerChange value={entry.listeners_end - entry.listeners_start} />
    </>
  );
}

function Entries({ entries }: { entries: HistoryEntry[] }) {
  const { t, i18n } = useTranslation("stats");
  const isMobile = useIsMobile();
  const time = new Intl.DateTimeFormat(i18n.language, { dateStyle: "short", timeStyle: "medium" });
  const startedAt = (entry: HistoryEntry) => time.format(new Date(entry.started_at));
  // DJ software does not always send a title.
  const title = (entry: HistoryEntry) => entry.title || (entry.kind === "live" ? t("live_untitled") : "—");
  const onAir = (entry: HistoryEntry) =>
    entry.ended_at === null && <Chip label={t("on_air")} color="success" size="small" variant="outlined" />;

  if (isMobile) {
    return (
      <MobileList>
        {entries.map((entry) => (
          <Card key={entry.id} variant="outlined">
            <CardContent sx={{ p: 1.5, "&:last-child": { pb: 1.5 } }}>
              <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
                <Typography variant="body2" noWrap sx={{ flex: 1, minWidth: 0, fontWeight: 600 }}>
                  {title(entry)}
                </Typography>
                {onAir(entry)}
              </Box>
              <Typography variant="caption" color="text.secondary" component="div" noWrap>
                {[t(`kind_${entry.kind}`), entry.artist, entry.playlist_name].filter(Boolean).join(" · ")}
              </Typography>
              <Box sx={{ display: "flex", justifyContent: "space-between", gap: 1 }}>
                <Typography variant="caption" color="text.secondary">
                  {startedAt(entry)}
                </Typography>
                <Typography variant="caption" color="text.secondary">
                  {t("col_listeners")}: <EntryListeners entry={entry} />
                </Typography>
              </Box>
            </CardContent>
          </Card>
        ))}
      </MobileList>
    );
  }

  const headSx = { fontWeight: 600 };
  return (
    <TableContainer component={Paper} variant="outlined" sx={{ borderRadius: 3 }}>
      <Table size="small">
        <TableHead>
          <TableRow>
            <TableCell sx={headSx}>{t("col_time")}</TableCell>
            <TableCell sx={headSx}>{t("col_kind")}</TableCell>
            <TableCell sx={headSx}>{t("col_title")}</TableCell>
            <TableCell sx={headSx}>{t("col_artist")}</TableCell>
            <TableCell sx={headSx}>{t("col_playlist")}</TableCell>
            <TableCell sx={headSx} align="right">
              {t("col_listeners")}
            </TableCell>
          </TableRow>
        </TableHead>
        <TableBody>
          {entries.map((entry) => (
            <TableRow key={entry.id} hover>
              <TableCell sx={{ whiteSpace: "nowrap" }}>{startedAt(entry)}</TableCell>
              <TableCell>{t(`kind_${entry.kind}`)}</TableCell>
              <TableCell sx={{ fontWeight: 500 }}>
                {title(entry)} {onAir(entry)}
              </TableCell>
              <TableCell>{entry.artist || "—"}</TableCell>
              <TableCell>{entry.playlist_name || "—"}</TableCell>
              <TableCell align="right" sx={{ whiteSpace: "nowrap" }}>
                <EntryListeners entry={entry} />
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

export function PlayedView({ stationId }: { stationId: string }) {
  const { t } = useTranslation("stats");
  const { showError } = useSnackbar();
  const isMobile = useIsMobile();
  const [filters, setFilters] = useState(NO_FILTERS);
  const [page, setPage] = useState(0);
  const [perPage, setPerPage] = useState(50);
  const q = useDebouncedValue(filters.q.trim(), 300);

  const { kind, from, to } = filters;
  const datesValid = !from || !to || from <= to;
  const period = {
    from: from ? dayStart(from) : undefined,
    // The API leaves the end out, so the last day ends where the next one starts.
    to: to ? dayStart(to, 1) : undefined,
  };
  const { data, error, refetch, isPlaceholderData } = useStationHistory(
    stationId,
    datesValid ? { page: page + 1, per_page: perPage, kind: kind || undefined, q, ...period } : null,
  );
  const exportHistory = useExportHistory(stationId);

  const change = (changes: Partial<Filters>) => {
    setFilters((previous) => ({ ...previous, ...changes }));
    setPage(0);
  };

  const handleExport = () =>
    exportHistory.mutate(period, {
      onSuccess: (file) => saveBlob(file, `${["play-history", from, to].filter(Boolean).join("_")}.csv`),
      onError: (err) => reportHttpError(showError, err, "Failed to export the play history"),
    });

  const dateField = (name: "from" | "to") => (
    <TextField
      size="small"
      type="date"
      label={t(`filter_${name}`)}
      value={filters[name]}
      onChange={(e) => change({ [name]: e.target.value })}
      error={name === "to" && !datesValid}
      helperText={name === "to" && !datesValid ? t("filter_dates_invalid") : undefined}
      slotProps={{ inputLabel: { shrink: true } }}
      sx={{ colorScheme: (theme) => theme.palette.mode }}
    />
  );

  return (
    <>
      <Box
        sx={{
          display: "grid",
          gap: 1.5,
          alignItems: "start",
          gridTemplateColumns: {
            xs: "repeat(2, minmax(0, 1fr))",
            lg: "minmax(0, 2fr) repeat(3, minmax(0, 1fr)) auto",
          },
        }}
      >
        <TextField
          size="small"
          label={t("filter_search")}
          value={filters.q}
          onChange={(e) => change({ q: e.target.value })}
          slotProps={{
            input: {
              startAdornment: (
                <InputAdornment position="start">
                  <Search fontSize="small" />
                </InputAdornment>
              ),
            },
          }}
          sx={{ gridColumn: { xs: "1 / -1", sm: "auto" } }}
        />
        <TextField
          select
          size="small"
          label={t("col_kind")}
          value={kind}
          onChange={(e) => change({ kind: e.target.value as Filters["kind"] })}
          slotProps={{ inputLabel: { shrink: true }, select: { displayEmpty: true } }}
          sx={{ gridColumn: { xs: "1 / -1", sm: "auto" } }}
        >
          <MenuItem value="">{t("kind_all")}</MenuItem>
          {KINDS.map((name) => (
            <MenuItem key={name} value={name}>
              {t(`kind_${name}`)}
            </MenuItem>
          ))}
        </TextField>
        {dateField("from")}
        {dateField("to")}
        <Button
          variant="outlined"
          startIcon={<Download />}
          onClick={handleExport}
          disabled={!datesValid || exportHistory.isPending}
          sx={{ gridColumn: { xs: "1 / -1", lg: "auto" }, justifySelf: "start", height: 40 }}
        >
          {t(exportHistory.isPending ? "exporting" : "export")}
        </Button>
      </Box>
      {(kind || q) && (
        <Typography variant="caption" color="text.secondary">
          {t("export_hint")}
        </Typography>
      )}

      {!data ? (
        error ? (
          <LoadError error={error} onRetry={refetch} />
        ) : (
          datesValid && <Skeleton variant="rounded" height={300} />
        )
      ) : data.total === 0 ? (
        <Typography color="text.secondary" sx={{ py: 4, textAlign: "center" }}>
          {t(kind || q || from || to ? "played_no_match" : "played_empty")}
        </Typography>
      ) : (
        <Box sx={{ opacity: isPlaceholderData ? 0.6 : 1 }}>
          <Entries entries={data.entries} />
          <TablePagination
            component="div"
            count={data.total}
            page={page}
            onPageChange={(_, next) => setPage(next)}
            rowsPerPage={perPage}
            onRowsPerPageChange={(e) => {
              setPerPage(Number(e.target.value));
              setPage(0);
            }}
            rowsPerPageOptions={isMobile ? [] : [25, 50, 100]}
            labelRowsPerPage={t("rows_per_page")}
            labelDisplayedRows={(rows) => t("displayed_rows", { from: rows.from, to: rows.to, total: rows.count })}
            getItemAriaLabel={(type) => t(type === "next" ? "page_next" : "page_previous")}
          />
        </Box>
      )}
    </>
  );
}
