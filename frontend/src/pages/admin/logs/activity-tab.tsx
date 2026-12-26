import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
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
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useAuditLog } from "@/hooks/use-logs";
import { useStations } from "@/hooks/use-stations";
import { useUsers } from "@/hooks/use-users";
import { codeFromStatus, errorMessage } from "@/lib/error-codes";
import { LoadError } from "@/pages/admin/tts/load-error";
import { dayStart } from "@/pages/stations/stats/format";
import type { AuditEntry } from "@/types/logs";
import { actionName } from "./action-name";
import { SelectFilter } from "./select-filter";
import { TextFilter } from "./text-filter";
import { useUrlFilters } from "./use-url-filters";

const PER_PAGE = [25, 50, 100];
const FILTERS = ["q", "user", "station", "from", "to", "page"] as const;
const NO_FILTERS = { q: "", user: "", station: "", from: "", to: "", page: "" };

function Result({ entry }: { entry: AuditEntry }) {
  const { t } = useTranslation("logs");
  const { status, error_code } = entry;
  const [label, color, reason] =
    status === 499
      ? ([t("result_interrupted"), "warning", t("result_interrupted_hint")] as const)
      : status >= 400
        ? ([
            t(status >= 500 ? "result_failed" : "result_refused"),
            status >= 500 ? "error" : "warning",
            errorMessage(error_code, codeFromStatus(status)),
          ] as const)
        : error_code === "TWO_FACTOR_REQUIRED"
          ? ([t("result_code_needed"), "info", ""] as const)
          : ([t("result_done"), "success", ""] as const);
  return (
    <>
      <Chip size="small" variant="outlined" color={color} label={label} />
      {reason && (
        <Typography variant="caption" color="text.secondary" component="div">
          {reason}
        </Typography>
      )}
    </>
  );
}

function Entries({ entries }: { entries: AuditEntry[] }) {
  const { t, i18n } = useTranslation("logs");
  const isMobile = useIsMobile();
  const formatter = new Intl.DateTimeFormat(i18n.language, { dateStyle: "short", timeStyle: "medium" });
  const time = (entry: AuditEntry) => formatter.format(new Date(entry.created_at));
  const who = (entry: AuditEntry) => entry.username || t("unknown_account");
  const token = ({ token_name, token_prefix }: AuditEntry) =>
    token_name && (token_prefix ? `${token_name} (${token_prefix}…)` : token_name);
  const what = (entry: AuditEntry) => (
    <>
      <Typography variant="body2" sx={{ fontWeight: 600 }} title={`${entry.method} ${entry.path}`}>
        {actionName(t, entry)}
      </Typography>
      {entry.object && (
        <Typography variant="body2" sx={{ overflowWrap: "anywhere" }}>
          {entry.object}
        </Typography>
      )}
    </>
  );

  if (isMobile) {
    return (
      <MobileList>
        {entries.map((entry) => (
          <Card key={entry.id} variant="outlined">
            <CardContent sx={{ p: 1.5, "&:last-child": { pb: 1.5 } }}>
              {what(entry)}
              <Typography variant="body2" color="text.secondary" sx={{ overflowWrap: "anywhere" }}>
                {[who(entry), entry.station_name].filter(Boolean).join(" · ")}
              </Typography>
              <Box sx={{ my: 0.5 }}>
                <Result entry={entry} />
              </Box>
              <Typography variant="caption" color="text.secondary" sx={{ overflowWrap: "anywhere" }}>
                {[time(entry), entry.address, token(entry)].filter(Boolean).join(" · ")}
              </Typography>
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
            <TableCell sx={headSx}>{t("col_who")}</TableCell>
            <TableCell sx={headSx}>{t("col_what")}</TableCell>
            <TableCell sx={headSx}>{t("station")}</TableCell>
            <TableCell sx={headSx}>{t("col_result")}</TableCell>
            <TableCell sx={headSx}>{t("col_address")}</TableCell>
            <TableCell sx={headSx}>{t("col_token")}</TableCell>
          </TableRow>
        </TableHead>
        <TableBody>
          {entries.map((entry) => (
            <TableRow key={entry.id} hover>
              <TableCell sx={{ whiteSpace: "nowrap" }}>{time(entry)}</TableCell>
              <TableCell sx={{ overflowWrap: "anywhere" }}>{who(entry)}</TableCell>
              <TableCell>{what(entry)}</TableCell>
              <TableCell sx={{ overflowWrap: "anywhere" }}>{entry.station_name || "—"}</TableCell>
              <TableCell>
                <Result entry={entry} />
              </TableCell>
              <TableCell sx={{ overflowWrap: "anywhere" }}>{entry.address || "—"}</TableCell>
              <TableCell sx={{ overflowWrap: "anywhere" }}>{token(entry) || "—"}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

export function ActivityTab() {
  const { t } = useTranslation("logs");
  const isMobile = useIsMobile();
  const [filters, change] = useUrlFilters(FILTERS);
  const [perPage, setPerPage] = useState(50);
  const { data: users } = useUsers();
  const { data: stations } = useStations();

  const { q, user, station, from, to } = filters;
  const page = Math.max(1, Number.parseInt(filters.page, 10) || 1);
  const datesValid = !from || !to || from <= to;
  const { data, error, refetch, isPlaceholderData } = useAuditLog(
    datesValid
      ? {
          page,
          per_page: perPage,
          q: q || undefined,
          user_id: user || undefined,
          station_id: station || undefined,
          from: from ? dayStart(from) : undefined,
          // The API leaves the end out, so the last day ends where the next one starts.
          to: to ? dayStart(to, 1) : undefined,
        }
      : null,
  );
  const filtered = !!(q || user || station || from || to);
  const filter = (changes: Partial<typeof NO_FILTERS>) => change({ ...changes, page: "" });

  const dateField = (name: "from" | "to") => (
    <TextField
      size="small"
      type="date"
      label={t(name)}
      value={filters[name]}
      onChange={(e) => filter({ [name]: e.target.value })}
      error={name === "to" && !datesValid}
      helperText={name === "to" && !datesValid ? t("dates_invalid") : undefined}
      slotProps={{ inputLabel: { shrink: true } }}
      sx={{ colorScheme: (theme) => theme.palette.mode }}
    />
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box
        sx={{
          display: "grid",
          gap: 1.5,
          alignItems: "start",
          gridTemplateColumns: {
            xs: "minmax(0, 1fr)",
            sm: "repeat(2, minmax(0, 1fr))",
            lg: "minmax(0, 2fr) repeat(4, minmax(0, 1fr)) auto",
          },
        }}
      >
        <TextFilter label={t("search")} value={q} onChange={(value) => filter({ q: value })} />
        <SelectFilter
          label={t("account")}
          all={t("all_accounts")}
          value={user}
          options={users?.map(({ id, username }) => ({ id, name: username })) ?? []}
          onChange={(value) => filter({ user: value })}
        />
        <SelectFilter
          label={t("station")}
          all={t("all_stations")}
          value={station}
          options={stations ?? []}
          onChange={(value) => filter({ station: value })}
        />
        {dateField("from")}
        {dateField("to")}
        {filtered && (
          <Button sx={{ height: 40, justifySelf: "start" }} onClick={() => change(NO_FILTERS)}>
            {t("filters_clear")}
          </Button>
        )}
      </Box>

      {!data ? (
        error ? (
          <LoadError error={error} onRetry={refetch} />
        ) : (
          datesValid && <Skeleton variant="rounded" height={400} />
        )
      ) : data.total === 0 ? (
        <Typography color="text.secondary" sx={{ py: 4, textAlign: "center" }}>
          {t(filtered ? "no_match" : "activity_empty")}
        </Typography>
      ) : (
        <Box sx={{ opacity: isPlaceholderData ? 0.6 : 1 }}>
          <Entries entries={data.entries} />
          <TablePagination
            component="div"
            count={data.total}
            // A page from the address may be behind the last one.
            page={Math.min(page - 1, Math.ceil(data.total / data.per_page) - 1)}
            onPageChange={(_, next) => change({ page: next > 0 ? String(next + 1) : "" })}
            rowsPerPage={perPage}
            onRowsPerPageChange={(e) => {
              setPerPage(Number(e.target.value));
              change({ page: "" });
            }}
            rowsPerPageOptions={isMobile ? [] : PER_PAGE}
            labelRowsPerPage={t("rows_per_page")}
            labelDisplayedRows={(rows) => t("displayed_rows", { from: rows.from, to: rows.to, total: rows.count })}
            getItemAriaLabel={(type) => t(type === "next" ? "page_next" : "page_previous")}
          />
        </Box>
      )}
    </Box>
  );
}
