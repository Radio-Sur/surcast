import Campaign from "@mui/icons-material/Campaign";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Sell from "@mui/icons-material/Sell";
import Box from "@mui/material/Box";
import { SongCover } from "@/components/song-cover";
import type { QueueItem } from "@/types";

/** Cover of a queued song; speech, jingles and spots have none and show an icon. */
export function QueueCover({ item }: { item: QueueItem }) {
  if (item.song_id === null) {
    const color = item.jingle?.campaign ? "warning" : item.kind === "jingle" ? "secondary" : "info";
    const icons = { warning: Sell, secondary: Campaign, info: RecordVoiceOver };
    const Icon = icons[color];
    return (
      <Box
        sx={{
          width: 32,
          height: 32,
          borderRadius: 0.75,
          bgcolor: `${color}.main`,
          color: `${color}.contrastText`,
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          flexShrink: 0,
        }}
      >
        <Icon fontSize="small" />
      </Box>
    );
  }
  return <SongCover songId={item.song_id} hasCover={item.has_cover} size={32} autoDj={item.is_auto_dj} />;
}
