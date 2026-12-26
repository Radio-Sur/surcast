import Campaign from "@mui/icons-material/Campaign";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Box from "@mui/material/Box";
import { SongCover } from "@/components/song-cover";
import type { QueueItem } from "@/types";

/** Cover of a queued song; speech and jingles have none and show an icon. */
export function QueueCover({ item }: { item: QueueItem }) {
  if (item.song_id === null) {
    const jingle = item.kind === "jingle";
    return (
      <Box
        sx={{
          width: 32,
          height: 32,
          borderRadius: 0.75,
          bgcolor: jingle ? "secondary.main" : "info.main",
          color: jingle ? "secondary.contrastText" : "info.contrastText",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          flexShrink: 0,
        }}
      >
        {jingle ? <Campaign fontSize="small" /> : <RecordVoiceOver fontSize="small" />}
      </Box>
    );
  }
  return <SongCover songId={item.song_id} hasCover={item.has_cover} size={32} autoDj={item.is_auto_dj} />;
}
