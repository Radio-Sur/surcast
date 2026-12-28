import Close from "@mui/icons-material/Close";
import Download from "@mui/icons-material/Download";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import TablePagination from "@mui/material/TablePagination";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { FORMAT_NAMES } from "@/lib/audio-format";
import { formatBytes } from "@/lib/format-bytes";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { AudioPlayer } from "@/pages/stations/audio-player";
import { InterruptedNote } from "@/pages/stations/recording-row";
import { TabCard } from "@/pages/stations/tab-card";
import type { Broadcast } from "@/types/live";
import { useDjRecordings } from "./hooks";
import { djRecordingUrl } from "./service";

const PER_PAGE = 10;

/** The DJ's own recordings, to play and download. */
export function RecordingsCard({ token }: { token: string }) {
  const { t, i18n } = useTranslation();
  const [page, setPage] = useState(0);
  const [playingId, setPlayingId] = useState<string | null>(null);
  const { data, isError, error } = useDjRecordings(page + 1, PER_PAGE);

  const renderRecording = ({ id, started_at, ended_at, recording }: Broadcast) => {
    const playing = playingId === id;
    const seconds = ended_at ? Math.round((Date.parse(ended_at) - Date.parse(started_at)) / 1000) : 0;
    const details = [
      ended_at && fmt(seconds),
      recording && FORMAT_NAMES[recording.format],
      recording && formatBytes(recording.bytes),
    ];
    const date = formatDateTime(started_at, i18n.language);
    return (
      <Box
        component="li"
        key={id}
        aria-label={date}
        sx={{ px: { xs: 1, sm: 2 }, py: 1.25, border: 1, borderColor: "divider", borderRadius: 2 }}
      >
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Box sx={{ flex: "1 1 180px", minWidth: 0, overflowWrap: "anywhere" }}>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {date}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {details.filter(Boolean).join(" · ")}
            </Typography>
            {recording?.interrupted && <InterruptedNote recovered={recording.available} />}
          </Box>
          {recording?.available ? (
            <Box sx={{ display: "flex", ml: "auto" }}>
              <Tooltip title={playing ? t("live:hide_player") : t("live:play")}>
                <IconButton color="primary" onClick={() => setPlayingId(playing ? null : id)}>
                  {playing ? <Close /> : <PlayArrow />}
                </IconButton>
              </Tooltip>
              <Tooltip title={t("live:download")}>
                <IconButton component="a" href={djRecordingUrl(id, token, true)} download>
                  <Download />
                </IconButton>
              </Tooltip>
            </Box>
          ) : (
            <Chip size="small" color="error" label={t("live:in_progress")} />
          )}
        </Box>
        {playing && (
          <Box sx={{ mt: 1 }}>
            <AudioPlayer url={djRecordingUrl(id, token)} failedMessage={t("live:playback_failed")} />
          </Box>
        )}
      </Box>
    );
  };

  return (
    <TabCard title={t("dj:recordings_title")}>
      {!data ? (
        isError ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={120} />
        )
      ) : data.total === 0 ? (
        <Typography variant="body2" color="text.secondary">
          {t("dj:recordings_empty")}
        </Typography>
      ) : (
        <>
          <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
            {data.broadcasts.map(renderRecording)}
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
    </TabCard>
  );
}
