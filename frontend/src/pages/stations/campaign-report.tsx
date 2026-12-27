import Download from "@mui/icons-material/Download";
import ExpandLess from "@mui/icons-material/ExpandLess";
import ExpandMore from "@mui/icons-material/ExpandMore";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import ButtonBase from "@mui/material/ButtonBase";
import Chip from "@mui/material/Chip";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TablePagination from "@mui/material/TablePagination";
import TableRow from "@mui/material/TableRow";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useAdPlays, useCampaignReport, useExportAdPlays } from "@/hooks/use-campaigns";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { saveBlob } from "@/lib/save-blob";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { CampaignReport, ExportRows, ReportPeriod } from "@/types/campaigns";
import { formatDay, isPeriodValid, lastDays } from "./campaign-form";
import { TabCard } from "./tab-card";

const VIEWS: ExportRows[] = ["days", "plays"];
const PLAYS_PER_PAGE = 25;

function DaysTable({ days }: { days: CampaignReport["days"] }) {
  const { t, i18n } = useTranslation("campaigns");
  const number = new Intl.NumberFormat(i18n.language);
  return (
    <TableContainer>
      <Table size="small">
        <TableHead>
          <TableRow>
            <TableCell>{t("day")}</TableCell>
            <TableCell align="right">{t("planned")}</TableCell>
            <TableCell align="right">{t("aired")}</TableCell>
            <TableCell align="right">{t("missed")}</TableCell>
          </TableRow>
        </TableHead>
        <TableBody>
          {days.map(({ day, planned, aired, missed }) => (
            <TableRow key={day} hover>
              <TableCell>{formatDay(day, i18n.language)}</TableCell>
              <TableCell align="right">{number.format(planned)}</TableCell>
              <TableCell align="right">{number.format(aired)}</TableCell>
              <TableCell align="right" sx={missed > 0 ? { color: "error.main", fontWeight: 600 } : undefined}>
                {number.format(missed)}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

function PlaysTable({
  stationId,
  campaignId,
  period,
}: {
  stationId: string;
  campaignId: string;
  period: ReportPeriod;
}) {
  const { t, i18n } = useTranslation(["campaigns", "stats"]);
  const [page, setPage] = useState(0);
  const { data, error } = useAdPlays(stationId, campaignId, period, { page: page + 1, perPage: PLAYS_PER_PAGE });
  const seconds = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 });

  if (!data) {
    return error ? <Alert severity="error">{serverMessage(error)}</Alert> : <Skeleton variant="rounded" height={120} />;
  }
  if (data.total === 0) {
    return (
      <Typography variant="body2" color="text.secondary">
        {t("plays_empty")}
      </Typography>
    );
  }
  return (
    <Box>
      <TableContainer>
        <Table size="small">
          <TableHead>
            <TableRow>
              <TableCell>{t("time")}</TableCell>
              <TableCell>{t("spot")}</TableCell>
              <TableCell>{t("heard")}</TableCell>
              <TableCell align="right">{t("listeners")}</TableCell>
            </TableRow>
          </TableHead>
          <TableBody>
            {data.plays.map((play) => (
              <TableRow key={play.id} hover>
                <TableCell>{formatDateTime(play.started_at, i18n.language)}</TableCell>
                <TableCell sx={{ overflowWrap: "anywhere" }}>{play.spot_name}</TableCell>
                <TableCell>
                  {t("heard_value", {
                    heard: seconds.format(play.seconds_heard),
                    length: seconds.format(play.duration_ms / 1000),
                  })}{" "}
                  {!play.completed && <Chip size="small" variant="outlined" label={t("not_counted")} />}
                </TableCell>
                <TableCell align="right">{play.listeners}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </TableContainer>
      {data.total > PLAYS_PER_PAGE && (
        <TablePagination
          component="div"
          count={data.total}
          page={page}
          rowsPerPage={PLAYS_PER_PAGE}
          rowsPerPageOptions={[PLAYS_PER_PAGE]}
          onPageChange={(_, next) => setPage(next)}
          labelDisplayedRows={(rows) => t("stats:displayed_rows", { from: rows.from, to: rows.to, total: rows.count })}
          getItemAriaLabel={(type) => t(type === "next" ? "stats:page_next" : "stats:page_previous")}
        />
      )}
    </Box>
  );
}

function ReportRow({
  stationId,
  report,
  period,
  open,
  onToggle,
}: {
  stationId: string;
  report: CampaignReport;
  period: ReportPeriod;
  open: boolean;
  onToggle: () => void;
}) {
  const { t } = useTranslation(["campaigns", "stats"]);
  const { showError } = useSnackbar();
  const contentId = useId();
  const [view, setView] = useState<ExportRows>("days");
  const exportPlays = useExportAdPlays(stationId, report.campaign_id);
  const { campaign_id: campaignId, name, planned, aired, missed } = report;

  const handleExport = () =>
    exportPlays.mutate(
      { period, rows: view },
      {
        onSuccess: (file) => saveBlob(file, `ads_${view}_${period.from}_${period.to}.csv`),
        onError: (err) => reportHttpError(showError, err, "Failed to export the report of a campaign"),
      },
    );

  return (
    <Box component="li" aria-label={name} sx={{ border: 1, borderColor: "divider", borderRadius: 2 }}>
      <ButtonBase
        onClick={onToggle}
        aria-expanded={open}
        aria-controls={open ? contentId : undefined}
        sx={{
          width: "100%",
          justifyContent: "flex-start",
          textAlign: "left",
          gap: 1,
          px: { xs: 1, sm: 2 },
          py: 1.5,
          borderRadius: 2,
        }}
      >
        {open ? <ExpandLess fontSize="small" /> : <ExpandMore fontSize="small" />}
        <Box sx={{ minWidth: 0 }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
            <Typography sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>{name}</Typography>
            {report.deleted && <Chip size="small" variant="outlined" label={t("deleted")} />}
          </Box>
          <Typography variant="body2" sx={{ overflowWrap: "anywhere" }}>
            {report.advertiser}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {t("report_totals", { planned, aired, missed })}
          </Typography>
        </Box>
      </ButtonBase>

      {open && (
        <Box id={contentId} sx={{ px: { xs: 1, sm: 2 }, pb: 2, display: "flex", flexDirection: "column", gap: 1.5 }}>
          <Box sx={{ display: "flex", flexWrap: "wrap", justifyContent: "space-between", gap: 1 }}>
            <ToggleButtonGroup
              exclusive
              size="small"
              value={view}
              aria-label={t("report_view", { name })}
              onChange={(_, value: ExportRows | null) => {
                if (value) setView(value);
              }}
            >
              {VIEWS.map((value) => (
                <ToggleButton key={value} value={value} sx={{ textTransform: "none" }}>
                  {t(`view_${value}`)}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
            <Button
              size="small"
              variant="outlined"
              startIcon={<Download />}
              disabled={exportPlays.isPending}
              onClick={handleExport}
            >
              {t(exportPlays.isPending ? "stats:exporting" : "stats:export")}
            </Button>
          </Box>
          {view === "days" ? (
            <DaysTable days={report.days} />
          ) : (
            // A new period begins on its first page.
            <PlaysTable
              key={`${period.from}_${period.to}`}
              stationId={stationId}
              campaignId={campaignId}
              period={period}
            />
          )}
        </Box>
      )}
    </Box>
  );
}

/** Proof of play: what was planned and what was heard, for each campaign and day. */
export function CampaignReports({ stationId }: { stationId: string }) {
  const { t } = useTranslation("campaigns");
  const [period, setPeriod] = useState(lastDays);
  const [openId, setOpenId] = useState<string | null>(null);
  const valid = isPeriodValid(period);
  const { data: reports, error, refetch, isPlaceholderData } = useCampaignReport(stationId, valid ? period : null);

  return (
    <TabCard title={t("report_title")} hint={t("report_hint")}>
      <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1.5, mb: 2 }}>
        {(["from", "to"] as const).map((field) => (
          <TextField
            key={field}
            type="date"
            size="small"
            label={t(field)}
            value={period[field]}
            onChange={(e) => setPeriod((previous) => ({ ...previous, [field]: e.target.value }))}
            error={!valid}
            slotProps={{ inputLabel: { shrink: true } }}
            sx={{ minWidth: 160, colorScheme: (theme) => theme.palette.mode }}
          />
        ))}
      </Box>
      {!valid ? (
        <Alert severity="warning">{t("period_invalid")}</Alert>
      ) : !reports ? (
        error ? (
          <LoadError error={error} onRetry={refetch} />
        ) : (
          <Skeleton variant="rounded" height={120} />
        )
      ) : reports.length === 0 ? (
        <Typography color="text.secondary" sx={{ py: 4, textAlign: "center" }}>
          {t("report_empty")}
        </Typography>
      ) : (
        <Box
          component="ul"
          sx={{
            display: "flex",
            flexDirection: "column",
            gap: 1,
            m: 0,
            p: 0,
            listStyle: "none",
            opacity: isPlaceholderData ? 0.6 : 1,
          }}
        >
          {reports.map((report) => (
            <ReportRow
              key={report.campaign_id}
              stationId={stationId}
              report={report}
              period={period}
              open={openId === report.campaign_id}
              onToggle={() => setOpenId(openId === report.campaign_id ? null : report.campaign_id)}
            />
          ))}
        </Box>
      )}
    </TabCard>
  );
}
