import Close from "@mui/icons-material/Close";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Radio from "@mui/material/Radio";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { SongCover } from "@/components/song-cover";
import { ValidityChip } from "@/components/validity-chip";
import { useAuth } from "@/hooks/use-auth";
import { formatBytes } from "@/lib/format-bytes";
import { displayDate } from "@/lib/format-date-time";
import { songFileUrl } from "@/lib/services/duplicates";
import { AudioPlayer } from "@/pages/stations/audio-player";
import type { DuplicateCandidate, NamedReference } from "@/types/duplicates";

const names = (places: NamedReference[]) => places.map((place) => place.name).join(", ");

export function DuplicateSongRow({
  song,
  suggested,
  kept,
  keep,
  included,
  onInclude,
  playing,
  onPlay,
}: {
  song: DuplicateCandidate;
  suggested: boolean;
  kept: boolean;
  /** Lets the account choose this song as the one to keep. */
  keep: { name: string; disabled: boolean; onKeep: () => void } | null;
  included: boolean;
  /** `null` when there is nothing to leave out. */
  onInclude: ((included: boolean) => void) | null;
  playing: boolean;
  onPlay: (songId: string | null) => void;
}) {
  const { t, i18n } = useTranslation(["duplicates", "common"]);
  const { token } = useAuth();
  const path = song.file_path;
  const day = (date: string) => displayDate(date, i18n.language);
  const { valid_from, valid_until } = song;
  const properties = [
    song.format?.toUpperCase(),
    song.bitrate_kbps && t("bitrate", { value: song.bitrate_kbps }),
    formatBytes(song.file_size),
    song.duration > 0 ? fmt(song.duration) : t("common:duration_unknown"),
    song.loudness === null ? t("loudness_unknown") : t("loudness", { value: song.loudness }),
    t(song.has_cover ? "cover" : "no_cover"),
    t("plays", { count: song.plays }),
  ];

  return (
    <Box sx={{ py: 1, borderTop: 1, borderColor: "divider", opacity: included || kept ? 1 : 0.6 }}>
      <Box sx={{ display: "flex", alignItems: "center", gap: { xs: 0.5, sm: 1 } }}>
        {keep && (
          <Radio
            size="small"
            name={keep.name}
            checked={kept}
            disabled={keep.disabled}
            onChange={keep.onKeep}
            slotProps={{ input: { "aria-label": t("keep", { path }) } }}
          />
        )}
        <IconButton
          color="primary"
          disabled={!!song.missing_since}
          aria-label={t(playing ? "stop" : "play", { path })}
          onClick={() => onPlay(playing ? null : song.id)}
        >
          {playing ? <Close /> : <PlayArrow />}
        </IconButton>
        <SongCover songId={song.id} hasCover={song.has_cover} />
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
            <Typography variant="body2" sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>
              {[song.artist || t("common:unknown_artist"), song.title, song.album].filter(Boolean).join(" – ")}
            </Typography>
            {suggested && <Chip size="small" color="success" variant="outlined" label={t("suggested")} />}
            {song.missing_since && <Chip size="small" color="error" variant="outlined" label={t("missing")} />}
            <ValidityChip dates={song} />
          </Box>
          {(valid_from || valid_until) && (
            <Typography variant="body2" color="text.secondary">
              {valid_from && valid_until
                ? t("valid_between", { from: day(valid_from), until: day(valid_until) })
                : valid_from
                  ? t("valid_from", { from: day(valid_from) })
                  : t("valid_until", { until: day(valid_until!) })}
            </Typography>
          )}
          <Typography variant="body2" sx={{ overflowWrap: "anywhere" }}>
            {path}
          </Typography>
          <Typography variant="caption" color="text.secondary" component="div">
            {properties.filter(Boolean).join(" · ")}
          </Typography>
          <Typography variant="caption" color="text.secondary" component="div" sx={{ overflowWrap: "anywhere" }}>
            {song.playlists.length === 0 && song.stations.length === 0
              ? t("unused")
              : [
                  song.playlists.length > 0 && t("playlists", { names: names(song.playlists) }),
                  song.stations.length > 0 && t("stations", { names: names(song.stations) }),
                ]
                  .filter(Boolean)
                  .join(" · ")}
          </Typography>
        </Box>
        {onInclude && !kept && (
          <Checkbox
            size="small"
            checked={included}
            onChange={(e) => onInclude(e.target.checked)}
            slotProps={{ input: { "aria-label": t("include", { path }) } }}
          />
        )}
      </Box>
      {playing && <AudioPlayer url={songFileUrl(song.id, token)} failedMessage={t("playback_failed")} />}
    </Box>
  );
}
