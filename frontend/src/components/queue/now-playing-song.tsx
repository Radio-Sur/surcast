import SkipNext from "@mui/icons-material/SkipNext";
import Box from "@mui/material/Box";
import CircularProgress from "@mui/material/CircularProgress";
import IconButton from "@mui/material/IconButton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { QueueItem } from "@/types";
import { QueueCover } from "./queue-cover";

export function SpokenText({ text }: { text?: string | null }) {
  if (!text) return null;
  return (
    <Typography
      variant="body2"
      title={text}
      sx={{
        opacity: 0.8,
        display: "-webkit-box",
        WebkitLineClamp: 3,
        WebkitBoxOrient: "vertical",
        overflow: "hidden",
      }}
    >
      {text}
    </Typography>
  );
}

export function NowPlayingSong({
  song,
  connected,
  onSkip,
  isSkipping,
}: {
  song: QueueItem;
  connected: boolean;
  onSkip?: () => void;
  isSkipping?: boolean;
}) {
  const { t } = useTranslation();

  return (
    <Box sx={{ mt: 1.5, minWidth: 0 }}>
      <Box
        sx={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
        }}
      >
        {song.kind === "tts" && (
          <Box sx={{ mr: 1.5 }}>
            <QueueCover item={song} />
          </Box>
        )}
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Typography variant="body1" noWrap title={song.title} sx={{ fontWeight: 600 }}>
            {song.title}
          </Typography>
          {song.kind === "tts" ? (
            <SpokenText text={song.tts?.text} />
          ) : (
            <Typography variant="body2" noWrap title={`${song.artist} · ${song.album}`} sx={{ opacity: 0.8 }}>
              {song.artist || t("common:unknown_artist")}
              {song.album ? ` · ${song.album}` : ""}
            </Typography>
          )}
        </Box>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1, ml: 1, flexShrink: 0 }}>
          <Box
            sx={{
              width: 8,
              height: 8,
              borderRadius: "50%",
              bgcolor: connected ? "success.light" : "error.light",
            }}
          />
          {onSkip && (
            <IconButton size="small" onClick={onSkip} disabled={isSkipping} sx={{ color: "inherit" }}>
              {isSkipping ? <CircularProgress size={16} sx={{ color: "inherit" }} /> : <SkipNext />}
            </IconButton>
          )}
        </Box>
      </Box>
    </Box>
  );
}
