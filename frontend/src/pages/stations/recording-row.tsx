import Close from "@mui/icons-material/Close";
import Delete from "@mui/icons-material/Delete";
import Download from "@mui/icons-material/Download";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AudioPlayer, type Seek } from "./audio-player";

/** An entry of a list of recordings. Without a `file` it can be neither played, downloaded nor deleted. */
export function RecordingRow({
  title,
  running,
  marks,
  details,
  problems = [],
  file,
  actions,
  playing,
  seek,
  onPlayingChange,
  onDelete,
}: {
  title: string;
  /** Label of a recording that is still going on. */
  running?: string;
  /** Chips beside the title. */
  marks?: ReactNode;
  details: (string | null | false | undefined)[];
  problems?: string[];
  file?: { url: string; downloadUrl: string };
  /** Buttons that do not need the file. */
  actions?: ReactNode;
  playing: boolean;
  seek?: Seek;
  onPlayingChange: (playing: boolean) => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation("live");
  return (
    <Box component="li" sx={{ px: { xs: 1, sm: 2 }, py: 1.25, border: 1, borderColor: "divider", borderRadius: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
        <Box sx={{ flex: "1 1 200px", minWidth: 0, overflowWrap: "anywhere" }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {title}
            </Typography>
            {running && <Chip size="small" color="error" label={running} />}
            {marks}
          </Box>
          <Typography variant="body2" color="text.secondary">
            {details.filter(Boolean).join(" · ")}
          </Typography>
          {problems.map((problem) => (
            <Typography key={problem} variant="body2" color="error">
              {problem}
            </Typography>
          ))}
        </Box>
        {(file || actions) && (
          <Box sx={{ display: "flex", ml: "auto" }}>
            {actions}
            {file && (
              <>
                <Tooltip title={playing ? t("hide_player") : t("play")}>
                  <IconButton color="primary" onClick={() => onPlayingChange(!playing)}>
                    {playing ? <Close /> : <PlayArrow />}
                  </IconButton>
                </Tooltip>
                <Tooltip title={t("download")}>
                  <IconButton component="a" href={file.downloadUrl} download>
                    <Download />
                  </IconButton>
                </Tooltip>
                <Tooltip title={t("delete_recording")}>
                  <IconButton color="error" onClick={onDelete}>
                    <Delete />
                  </IconButton>
                </Tooltip>
              </>
            )}
          </Box>
        )}
      </Box>
      {file && playing && (
        <Box sx={{ mt: 1 }}>
          <AudioPlayer url={file.url} failedMessage={t("playback_failed")} seek={seek} />
        </Box>
      )}
    </Box>
  );
}
