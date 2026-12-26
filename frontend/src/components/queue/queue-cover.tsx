import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Box from "@mui/material/Box";
import { SongCover } from "@/components/song-cover";
import type { QueueItem } from "@/types";

/** Cover of a queued song; TTS blocks have none and show a speech icon. */
export function QueueCover({ item }: { item: QueueItem }) {
  if (item.song_id === null) {
    return (
      <Box
        sx={{
          width: 32,
          height: 32,
          borderRadius: 0.75,
          bgcolor: "info.main",
          color: "info.contrastText",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          flexShrink: 0,
        }}
      >
        <RecordVoiceOver fontSize="small" />
      </Box>
    );
  }
  return <SongCover songId={item.song_id} hasCover={item.has_cover} size={32} autoDj={item.is_auto_dj} />;
}
