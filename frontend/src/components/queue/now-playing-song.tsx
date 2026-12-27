import SkipNext from "@mui/icons-material/SkipNext";
import Box from "@mui/material/Box";
import CircularProgress from "@mui/material/CircularProgress";
import IconButton from "@mui/material/IconButton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { QueueItem } from "@/types";
import { QueueCover } from "./queue-cover";
import { describeJingle } from "./queue-utils";

/** What is said about the current item below its title. */
export function NowPlayingDetails({ item }: { item: QueueItem }) {
  const { t } = useTranslation();
  if (item.kind === "tts") return <SpokenText text={item.tts?.text} />;
  const details =
    item.kind === "jingle"
      ? describeJingle(t, item.jingle)
      : [item.artist || t("common:unknown_artist"), item.album].filter(Boolean).join(" · ");
  return (
    <Typography variant="body2" noWrap title={details} sx={{ opacity: 0.8 }}>
      {details}
    </Typography>
  );
}

function SpokenText({ text }: { text?: string | null }) {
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
  return (
    <Box sx={{ mt: 1.5, minWidth: 0 }}>
      <Box
        sx={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
        }}
      >
        {song.kind !== "song" && (
          <Box sx={{ mr: 1.5 }}>
            <QueueCover item={song} />
          </Box>
        )}
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Typography variant="body1" noWrap title={song.title} sx={{ fontWeight: 600 }}>
            {song.title}
          </Typography>
          <NowPlayingDetails item={song} />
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
