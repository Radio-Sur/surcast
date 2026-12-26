import PlaylistPlay from "@mui/icons-material/PlaylistPlay";
import SkipNext from "@mui/icons-material/SkipNext";
import Box from "@mui/material/Box";
import CircularProgress from "@mui/material/CircularProgress";
import IconButton from "@mui/material/IconButton";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import type { PlaylistGroup, QueueItem } from "@/types";
import { countSongs, fmt } from "./";
import { SpokenText } from "./now-playing-song";
import { QueueCover } from "./queue-cover";

export function NowPlayingPlaylistGroup({
  group,
  currentItem,
  connected,
  onSkip,
  isSkipping,
}: {
  group: PlaylistGroup;
  currentItem: QueueItem | null;
  connected: boolean;
  onSkip?: () => void;
  isSkipping?: boolean;
}) {
  const { t } = useTranslation();

  return (
    <>
      <Box
        sx={{
          display: "flex",
          alignItems: "flex-start",
          justifyContent: "space-between",
          mt: 1.5,
        }}
      >
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Typography variant="h6" noWrap title={group.playlist_name} sx={{ fontWeight: 700, lineHeight: 1.2 }}>
            {group.playlist_name}
          </Typography>
          <Typography variant="caption" component="div" noWrap sx={{ opacity: 0.7 }}>
            {t("stations:playlist_group_total", {
              count: countSongs(group.songs),
              duration: fmt(group.total_duration),
            })}
          </Typography>
        </Box>
        <PlaylistPlay sx={{ fontSize: 32, opacity: 0.4, flexShrink: 0, ml: 1 }} />
      </Box>

      {currentItem && (
        <Box
          sx={{
            mt: 2,
            pt: 1.5,
            borderTop: "1px solid",
            borderColor: "rgba(255,255,255,0.2)",
          }}
        >
          <Box
            sx={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
            }}
          >
            {currentItem.kind === "tts" && (
              <Box sx={{ mr: 1.5 }}>
                <QueueCover item={currentItem} />
              </Box>
            )}
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <Typography variant="caption" sx={{ opacity: 0.6, fontSize: 11 }}>
                {currentItem.kind === "tts" ? t("tts-rules:speaking_now") : t("stations:queue_current_track")}
              </Typography>
              <Typography variant="body1" noWrap title={currentItem.title} sx={{ fontWeight: 600, mt: 0.25 }}>
                {currentItem.title}
              </Typography>
              {currentItem.kind === "tts" ? (
                <SpokenText text={currentItem.tts?.text} />
              ) : (
                <>
                  <Typography
                    variant="body2"
                    noWrap
                    title={`${currentItem.artist} · ${currentItem.album}`}
                    sx={{ opacity: 0.8 }}
                  >
                    {currentItem.artist || t("common:unknown_artist")}
                    {currentItem.album ? ` · ${currentItem.album}` : ""}
                  </Typography>
                  <Typography variant="caption" sx={{ opacity: 0.6, mt: 0.5, mb: 0.25, display: "block" }}>
                    {t("stations:queue_song_of", {
                      current: countSongs(group.songs.slice(0, (group.current_song_index ?? 0) + 1)),
                      total: countSongs(group.songs),
                    })}
                  </Typography>
                </>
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
      )}
    </>
  );
}
