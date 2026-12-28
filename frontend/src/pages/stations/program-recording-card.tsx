import GraphicEq from "@mui/icons-material/GraphicEq";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import TablePagination from "@mui/material/TablePagination";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { useAuth } from "@/hooks/use-auth";
import { useMountFormats } from "@/hooks/use-mounts";
import {
  useDeleteProgramRecording,
  useProgramRecording,
  useProgramRecordings,
  useSaveProgramRecording,
} from "@/hooks/use-program-recording";
import { FORMAT_NAMES, isLossless } from "@/lib/audio-format";
import { formatBytes } from "@/lib/format-bytes";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { programRecordingUrl } from "@/lib/services/program-recording";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { ProgramRecording, ProgramRecordingSettings, ProgramRecordingStatus } from "@/types/program-recording";
import { FormatFields } from "./format-fields";
import {
  bytesPerDay,
  isChanged,
  LIMITS,
  parseLimit,
  SEGMENT_MINUTES,
  toForm,
  toRequest,
} from "./program-recording-form";
import { RecordingRow } from "./recording-row";
import { TabCard } from "./tab-card";

const PER_PAGE = 20;

const STATE_COLORS: Record<ProgramRecordingStatus["state"], string> = {
  off: "action.disabled",
  stopped: "action.disabled",
  starting: "warning.main",
  recording: "success.main",
  failed: "error.main",
};

function State({ status }: { status: ProgramRecordingStatus }) {
  const { t } = useTranslation("program-recording");
  const describeError = (error: string) =>
    error.startsWith("low_space: ")
      ? t("error_low_space")
      : t("error_failed", { detail: error.replace(/^failed: /, "") });
  return (
    <Box>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
        <Box
          sx={{ width: 8, height: 8, borderRadius: "50%", flexShrink: 0, bgcolor: STATE_COLORS[status.state] }}
          aria-hidden
        />
        <Typography variant="body2">{t(`state_${status.state}`)}</Typography>
        <Typography variant="body2" color="text.secondary">
          {t("used", { size: formatBytes(status.used_bytes) })}
        </Typography>
      </Box>
      {status.error && (
        <Alert severity="error" sx={{ mt: 1 }}>
          {describeError(status.error)}
        </Alert>
      )}
    </Box>
  );
}

function LimitField({
  label,
  value,
  max,
  onChange,
}: {
  label: string;
  value: string;
  max: number;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation("program-recording");
  const valid = parseLimit(value, max) !== null;
  return (
    <TextField
      type="number"
      fullWidth
      size="small"
      label={label}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      error={!valid}
      helperText={valid ? undefined : t("limit_invalid", { max })}
      slotProps={{ htmlInput: { min: 0, max, step: 1 } }}
    />
  );
}

function SettingsForm({ stationId, saved }: { stationId: string; saved: ProgramRecordingSettings }) {
  const { t } = useTranslation(["program-recording", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const { data: formats } = useMountFormats(stationId);
  const save = useSaveProgramRecording(stationId);
  const [form, setForm] = useState(() => toForm(saved));
  const request = toRequest(form);

  const change = (patch: Partial<typeof form>) => setForm((prev) => ({ ...prev, ...patch }));

  const handleSave = () => {
    if (!request) return;
    save.mutate(request, {
      onSuccess: () => showSnackbar(t("saved"), "success"),
      onError: (err) => reportHttpError(showError, err, "Failed to save the program recording settings"),
    });
  };

  const lossless = formats !== undefined && isLossless(formats, form.format);
  const size = formatBytes(bytesPerDay(form.bitrate_kbps, lossless));

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}>
      <Box>
        <FormControlLabel
          control={<Switch checked={form.enabled} onChange={(e) => change({ enabled: e.target.checked })} />}
          label={t("enable")}
        />
        <FormHelperText sx={{ mt: 0 }}>{t("rights")}</FormHelperText>
      </Box>
      <Box
        sx={{
          display: "grid",
          gridTemplateColumns: { xs: "1fr", sm: "repeat(2, minmax(0, 1fr))" },
          gap: 2,
          maxWidth: 560,
        }}
      >
        {formats && (
          <FormatFields
            options={formats}
            format={form.format}
            bitrate={form.bitrate_kbps}
            onChange={(format, bitrate_kbps) => change({ format, bitrate_kbps })}
          />
        )}
        <TextField
          select
          fullWidth
          size="small"
          label={t("segment")}
          value={form.segment_minutes}
          onChange={(e) => change({ segment_minutes: Number(e.target.value) })}
          helperText={t("segment_hint")}
          sx={{ gridColumn: "1 / -1" }}
        >
          {SEGMENT_MINUTES.map((minutes) => (
            <MenuItem key={minutes} value={minutes}>
              {minutes < 60 ? t("segment_minutes", { value: minutes }) : t("segment_hours", { value: minutes / 60 })}
            </MenuItem>
          ))}
        </TextField>
        <LimitField
          label={t("keep_days")}
          value={form.keep_days}
          max={LIMITS.keep_days}
          onChange={(keep_days) => change({ keep_days })}
        />
        <LimitField
          label={t("max_gb")}
          value={form.max_gb}
          max={LIMITS.max_gb}
          onChange={(max_gb) => change({ max_gb })}
        />
        <FormHelperText sx={{ gridColumn: "1 / -1", mt: -1 }}>{t("limit_hint")}</FormHelperText>
      </Box>
      <Typography variant="body2" color="text.secondary">
        {lossless ? t("per_day_lossless", { size }) : t("per_day", { size })}
      </Typography>
      <Button
        variant="contained"
        sx={{ alignSelf: "flex-start" }}
        disabled={!request || !isChanged(request, saved) || save.isPending}
        onClick={handleSave}
      >
        {save.isPending ? t("common:saving") : t("common:save")}
      </Button>
    </Box>
  );
}

function ProgramRecordingList({ stationId }: { stationId: string }) {
  const { t, i18n } = useTranslation(["program-recording", "live", "common"]);
  const { token } = useAuth();
  const { showError } = useSnackbar();
  const [page, setPage] = useState(0);
  const [day, setDay] = useState("");
  const [playingId, setPlayingId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<ProgramRecording | null>(null);
  const { data, isError, error } = useProgramRecordings(stationId, {
    page: page + 1,
    per_page: PER_PAGE,
    day: day || undefined,
  });
  const deleteRecording = useDeleteProgramRecording(stationId);

  // Old files disappear on their own, and with them the last page.
  const lastPage = data ? Math.max(0, Math.ceil(data.total / PER_PAGE) - 1) : page;
  if (page > lastPage) setPage(lastPage);

  const showDay = (value: string) => {
    setDay(value);
    setPage(0);
  };

  const handleDelete = ({ id }: ProgramRecording) => {
    if (playingId === id) setPlayingId(null);
    deleteRecording.mutate(id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the program recording"),
    });
  };

  const renderRecording = (recording: ProgramRecording) => {
    const { id, format, started_at, ended_at, bytes, missing_ms } = recording;
    const seconds = ended_at ? Math.round((Date.parse(ended_at) - Date.parse(started_at)) / 1000) : 0;
    const problems = [
      missing_ms > 0 && t("missing", { seconds: (missing_ms / 1000).toLocaleString(i18n.language) }),
      recording.error && !recording.interrupted && t("live:recording_error", { error: recording.error }),
    ];
    return (
      <RecordingRow
        key={id}
        title={formatDateTime(started_at, i18n.language)}
        running={ended_at ? undefined : t("running")}
        details={[ended_at && fmt(seconds), FORMAT_NAMES[format], formatBytes(bytes)]}
        problems={problems.filter((problem): problem is string => Boolean(problem))}
        interrupted={recording.interrupted}
        file={
          ended_at
            ? {
                url: programRecordingUrl(stationId, id, token),
                downloadUrl: programRecordingUrl(stationId, id, token, true),
              }
            : undefined
        }
        playing={playingId === id}
        onPlayingChange={(playing) => setPlayingId(playing ? id : null)}
        onDelete={() => setDeleting(recording)}
      />
    );
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
        <TextField
          type="date"
          size="small"
          label={t("day")}
          value={day}
          onChange={(e) => showDay(e.target.value)}
          slotProps={{ inputLabel: { shrink: true } }}
          sx={{ minWidth: 180 }}
        />
        {day && <Button onClick={() => showDay("")}>{t("day_clear")}</Button>}
      </Box>
      {!data ? (
        isError ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={120} />
        )
      ) : data.total === 0 ? (
        <Box sx={{ py: 4, textAlign: "center", color: "text.secondary" }}>
          <GraphicEq sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{day ? t("empty_day") : t("empty")}</Typography>
        </Box>
      ) : (
        <Box>
          <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
            {data.recordings.map(renderRecording)}
          </Box>
          {data.total > PER_PAGE && (
            <TablePagination
              component="div"
              count={data.total}
              page={page}
              rowsPerPage={PER_PAGE}
              rowsPerPageOptions={[PER_PAGE]}
              onPageChange={(_, next) => setPage(next)}
              labelDisplayedRows={({ from, to, count }) => `${from}–${to} / ${count}`}
            />
          )}
        </Box>
      )}

      {deleting && (
        <ConfirmDialog
          title={t("delete_title")}
          message={t("delete_message", { date: formatDateTime(deleting.started_at, i18n.language) })}
          confirmLabel={deleteRecording.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteRecording.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </Box>
  );
}

/** Continuous recording of everything the station broadcasts. */
export function ProgramRecordingCard({ stationId }: { stationId: string }) {
  const { t } = useTranslation("program-recording");
  const { data: status, isError, error } = useProgramRecording(stationId);
  return (
    <TabCard title={t("title")} hint={t("hint")}>
      {status ? (
        <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
          <State status={status} />
          <SettingsForm stationId={stationId} saved={status} />
          <ProgramRecordingList stationId={stationId} />
        </Box>
      ) : isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={240} />
      )}
    </TabCard>
  );
}
