import Download from "@mui/icons-material/Download";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormHelperText from "@mui/material/FormHelperText";
import List from "@mui/material/List";
import ListItem from "@mui/material/ListItem";
import ListItemButton from "@mui/material/ListItemButton";
import ListItemText from "@mui/material/ListItemText";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { useAuth } from "@/hooks/use-auth";
import { useTracklist } from "@/hooks/use-broadcasts";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { tracklistZipUrl } from "@/lib/services/live";
import type { Broadcast, Tracklist, TracklistMoment, TracklistTrack } from "@/types/live";

function formatOffset(ms: number) {
  const seconds = Math.floor(ms / 1000);
  return seconds > 0 ? fmt(seconds) : "0:00";
}

function PlayedSong({
  moment,
  track,
  recorded,
  selected,
  onPlay,
}: {
  moment: TracklistMoment;
  track: TracklistTrack;
  /** Whether there is a recording that the song has a place in. */
  recorded: boolean;
  selected: boolean;
  /** Missing when it cannot be heard. */
  onPlay?: () => void;
}) {
  const { i18n } = useTranslation();
  const content = (
    <>
      <Typography
        variant="body2"
        color="text.secondary"
        sx={{ flexShrink: 0, mr: 2, fontVariantNumeric: "tabular-nums" }}
      >
        {new Date(moment.at).toLocaleTimeString(i18n.language, { timeStyle: "medium" })}
      </Typography>
      <ListItemText primary={track.title} secondary={track.artists.join(", ") || track.artist} />
      {recorded && moment.offset_ms !== null && (
        <Box sx={{ display: "flex", alignItems: "center", flexShrink: 0, ml: 1, color: "text.secondary" }}>
          {onPlay && <PlayArrow fontSize="small" />}
          <Typography variant="body2" sx={{ fontVariantNumeric: "tabular-nums" }}>
            {formatOffset(moment.offset_ms)}
          </Typography>
        </Box>
      )}
    </>
  );
  return onPlay ? (
    <ListItem disablePadding divider>
      <ListItemButton selected={selected} onClick={onPlay}>
        {content}
      </ListItemButton>
    </ListItem>
  ) : (
    <ListItem divider>{content}</ListItem>
  );
}

function PlayedSongs({
  tracklist,
  recorded,
  playing,
  onSeek,
}: {
  tracklist: Tracklist;
  recorded: boolean;
  playing: boolean;
  onSeek?: (seconds: number) => void;
}) {
  const { t } = useTranslation("shows");
  const [chosen, setChosen] = useState<number | null>(null);
  const { show, timeline, tracks } = tracklist;
  const running = show.ended_at === null;

  if (timeline.length === 0) {
    return (
      <Typography color="text.secondary" sx={{ py: 3, textAlign: "center" }}>
        {running ? t("songs_waiting") : show.kind === "live" ? t("songs_empty_live") : t("songs_empty_playlist")}
      </Typography>
    );
  }

  return (
    <>
      {running && <Alert severity="info">{t("songs_running")}</Alert>}
      {onSeek && <FormHelperText sx={{ mt: running ? 1 : 0 }}>{t("songs_play_hint")}</FormHelperText>}
      <List dense>
        {timeline.map((moment, index) => {
          const { offset_ms } = moment;
          return (
            <PlayedSong
              key={index}
              moment={moment}
              track={tracks[moment.track]}
              recorded={recorded}
              selected={playing && chosen === index}
              onPlay={
                onSeek && offset_ms !== null
                  ? () => {
                      setChosen(index);
                      onSeek(offset_ms / 1000);
                    }
                  : undefined
              }
            />
          );
        })}
      </List>
    </>
  );
}

/** What was played in a show. Mount it to open it. */
export function TracklistDialog({
  stationId,
  broadcast,
  playing,
  onSeek,
  onStop,
  onClose,
}: {
  stationId: string;
  broadcast: Broadcast;
  /** Whether the recording of this show is being played. */
  playing: boolean;
  /** Plays the recording from there. Missing when there is nothing to play. */
  onSeek?: (seconds: number) => void;
  onStop: () => void;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const { token } = useAuth();
  const { data, isError, error } = useTracklist(stationId, broadcast.id);
  const { recording, ended_at } = broadcast;
  // The entry of a deleted file stays, but a place in it means nothing.
  const isRecorded = recording !== null && (ended_at === null || recording.available);

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>
        {t("shows:tracklist")}
        <Typography variant="body2" color="text.secondary" component="div">
          {broadcast.streamer_name} · {formatDateTime(broadcast.started_at, i18n.language)}
        </Typography>
      </DialogTitle>
      <DialogContent>
        {data ? (
          <>
            <PlayedSongs tracklist={data} recorded={isRecorded} playing={playing} onSeek={onSeek} />
            <FormHelperText>{t("shows:zip_hint")}</FormHelperText>
          </>
        ) : isError ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={160} />
        )}
      </DialogContent>
      <DialogActions sx={{ flexWrap: "wrap" }}>
        {playing && <Button onClick={onStop}>{t("shows:stop")}</Button>}
        {data && (
          <Button
            component="a"
            href={tracklistZipUrl(stationId, broadcast.id, token)}
            download
            startIcon={<Download />}
          >
            {t("shows:download_zip")}
          </Button>
        )}
        <Button onClick={onClose}>{t("common:close")}</Button>
      </DialogActions>
    </Dialog>
  );
}
