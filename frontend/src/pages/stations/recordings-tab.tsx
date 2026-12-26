import Close from "@mui/icons-material/Close";
import Delete from "@mui/icons-material/Delete";
import Download from "@mui/icons-material/Download";
import Mic from "@mui/icons-material/Mic";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import MenuItem from "@mui/material/MenuItem";
import Skeleton from "@mui/material/Skeleton";
import TablePagination from "@mui/material/TablePagination";
import TextField from "@mui/material/TextField";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { useAuth } from "@/hooks/use-auth";
import { useBroadcasts, useDeleteRecording } from "@/hooks/use-broadcasts";
import { usePermissions } from "@/hooks/use-permissions";
import { useStreamers } from "@/hooks/use-streamers";
import { FORMAT_NAMES } from "@/lib/audio-format";
import { formatBytes } from "@/lib/format-bytes";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { recordingUrl } from "@/lib/services/live";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Broadcast } from "@/types/live";
import { AudioPlayer } from "./audio-player";
import { TabCard } from "./tab-card";

const PER_PAGE = 20;

export function RecordingsTab({ stationId }: { stationId: string }) {
  const { t, i18n } = useTranslation();
  const { token } = useAuth();
  const { can } = usePermissions();
  const { showError } = useSnackbar();
  const [page, setPage] = useState(0);
  const [streamerId, setStreamerId] = useState("");
  const [playingId, setPlayingId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<Broadcast | null>(null);
  const { data, isError, error } = useBroadcasts(stationId, {
    page: page + 1,
    per_page: PER_PAGE,
    streamer_id: streamerId || undefined,
  });
  // The list of DJs belongs to those who manage them.
  const { data: streamers } = useStreamers(stationId, can("station.streamers", stationId));
  const deleteRecording = useDeleteRecording(stationId);

  const handleDelete = (broadcast: Broadcast) => {
    if (playingId === broadcast.id) setPlayingId(null);
    deleteRecording.mutate(broadcast.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the recording"),
    });
  };

  const describeRecording = ({ ended_at, recording }: Broadcast) => {
    if (!recording) return t("live:recording_none");
    if (ended_at && !recording.available) return recording.error ? null : t("live:recording_missing");
    return [FORMAT_NAMES[recording.format], formatBytes(recording.bytes)].join(" · ");
  };

  const renderBroadcast = (broadcast: Broadcast) => {
    const { id, streamer_name, started_at, ended_at, recording } = broadcast;
    const playing = playingId === id;
    const seconds = ended_at ? Math.round((Date.parse(ended_at) - Date.parse(started_at)) / 1000) : 0;
    const details = [formatDateTime(started_at, i18n.language), ended_at && fmt(seconds), describeRecording(broadcast)];
    return (
      <Box
        component="li"
        key={id}
        sx={{ px: { xs: 1, sm: 2 }, py: 1.25, border: 1, borderColor: "divider", borderRadius: 2 }}
      >
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Box sx={{ flex: "1 1 200px", minWidth: 0, overflowWrap: "anywhere" }}>
            <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
              <Typography variant="body2" sx={{ fontWeight: 600 }}>
                {streamer_name}
              </Typography>
              {!ended_at && <Chip size="small" color="error" label={t("live:in_progress")} />}
            </Box>
            <Typography variant="body2" color="text.secondary">
              {details.filter(Boolean).join(" · ")}
            </Typography>
            {recording?.error && (
              <Typography variant="body2" color="error">
                {t("live:recording_error", { error: recording.error })}
              </Typography>
            )}
          </Box>
          {ended_at && recording?.available && (
            <Box sx={{ display: "flex", ml: "auto" }}>
              <Tooltip title={playing ? t("live:hide_player") : t("live:play")}>
                <IconButton color="primary" onClick={() => setPlayingId(playing ? null : id)}>
                  {playing ? <Close /> : <PlayArrow />}
                </IconButton>
              </Tooltip>
              <Tooltip title={t("live:download")}>
                <IconButton component="a" href={recordingUrl(stationId, id, token, true)} download>
                  <Download />
                </IconButton>
              </Tooltip>
              <Tooltip title={t("live:delete_recording")}>
                <IconButton color="error" onClick={() => setDeleting(broadcast)}>
                  <Delete />
                </IconButton>
              </Tooltip>
            </Box>
          )}
        </Box>
        {playing && (
          <Box sx={{ mt: 1 }}>
            <AudioPlayer url={recordingUrl(stationId, id, token)} failedMessage={t("live:playback_failed")} />
          </Box>
        )}
      </Box>
    );
  };

  return (
    <TabCard
      title={t("live:recordings_title")}
      action={
        streamers &&
        streamers.length > 0 && (
          <TextField
            select
            size="small"
            label={t("live:filter_dj")}
            value={streamerId}
            onChange={(e) => {
              setStreamerId(e.target.value);
              setPage(0);
            }}
            slotProps={{ inputLabel: { shrink: true }, select: { displayEmpty: true } }}
            sx={{ minWidth: 180 }}
          >
            <MenuItem value="">{t("live:filter_all")}</MenuItem>
            {streamers.map((streamer) => (
              <MenuItem key={streamer.id} value={streamer.id}>
                {streamer.display_name || streamer.username}
              </MenuItem>
            ))}
          </TextField>
        )
      }
    >
      {!data ? (
        isError ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={160} />
        )
      ) : data.total === 0 ? (
        <Box sx={{ py: 6, textAlign: "center", color: "text.secondary" }}>
          <Mic sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{streamerId ? t("live:recordings_empty_filter") : t("live:recordings_empty")}</Typography>
        </Box>
      ) : (
        <>
          <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
            {data.broadcasts.map(renderBroadcast)}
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
        </>
      )}

      {deleting && (
        <ConfirmDialog
          title={t("live:recording_delete_title")}
          message={t("live:recording_delete_message", {
            name: deleting.streamer_name,
            date: formatDateTime(deleting.started_at, i18n.language),
          })}
          confirmLabel={deleteRecording.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteRecording.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </TabCard>
  );
}
