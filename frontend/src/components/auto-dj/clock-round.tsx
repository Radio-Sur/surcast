import Box from "@mui/material/Box";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { fmtDuration } from "@/components/schedule/schedule-utils";
import type { Playlist } from "@/types";
import type { ClockSource, SaveClockItem } from "@/types/auto-dj";
import type { JingleSet } from "@/types/jingles";

/** Libraries have no average length to ask for. */
const LIBRARY_SONG_SECONDS = 210;

const COLORS = ["primary", "secondary", "success", "warning", "info", "error"] as const;

export function isLibrary(source: ClockSource) {
  return source === "station_library" || source === "global_library";
}

/** Average length of what the item plays; 0 when it has nothing to play. */
function averageSeconds(item: SaveClockItem, playlists: Playlist[], jingleSets: JingleSet[]) {
  if (isLibrary(item.source_type)) return LIBRARY_SONG_SECONDS;
  if (item.source_type === "playlist") {
    const playlist = playlists.find(({ id }) => id === item.playlist_id);
    return playlist && playlist.song_count > 0 ? playlist.total_duration_seconds / playlist.song_count : 0;
  }
  const jingles =
    jingleSets.find(({ id }) => id === item.jingle_set_id)?.jingles.filter(({ enabled }) => enabled) ?? [];
  if (jingles.length === 0) return 0;
  return jingles.reduce((sum, jingle) => sum + jingle.duration_ms, 0) / jingles.length / 1000;
}

function formatLength(seconds: number) {
  return seconds < 60 ? `${Math.max(1, Math.round(seconds))} s` : fmtDuration(Math.round(seconds / 60) * 60);
}

/** One round of a clock: its length, and its items in proportion. */
export function ClockRound({
  items,
  names,
  playlists,
  jingleSets,
}: {
  items: SaveClockItem[];
  names: string[];
  playlists: Playlist[];
  jingleSets: JingleSet[];
}) {
  const { t } = useTranslation("auto-dj");
  const sources = [...new Set(items.map(sourceKey))];
  const seconds = items.map((item) => item.count * averageSeconds(item, playlists, jingleSets));
  const total = seconds.reduce((sum, value) => sum + value, 0);
  if (total === 0) return null;

  return (
    <Box>
      <Box
        component="ol"
        sx={{ listStyle: "none", m: 0, p: 0, display: "flex", gap: "2px", borderRadius: 1, overflow: "hidden" }}
      >
        {items.map((item, index) => {
          if (seconds[index] === 0) return null;
          const color = COLORS[sources.indexOf(sourceKey(item)) % COLORS.length];
          const label = t("item_segment", {
            number: index + 1,
            name: names[index],
            count: item.count,
            length: formatLength(seconds[index]),
          });
          return (
            <Tooltip key={index} title={label} arrow>
              <Box
                component="li"
                style={{ flexGrow: seconds[index] }}
                sx={{
                  flexBasis: 0,
                  // A jingle stays visible next to an hour of music.
                  minWidth: 6,
                  height: 22,
                  overflow: "hidden",
                  textAlign: "center",
                  fontSize: "0.7rem",
                  lineHeight: "22px",
                  bgcolor: `${color}.main`,
                  color: `${color}.contrastText`,
                }}
              >
                {seconds[index] / total > 0.06 && index + 1}
              </Box>
            </Tooltip>
          );
        })}
      </Box>
      <Typography variant="caption" component="div" color="text.secondary">
        {t("clock_round", { length: formatLength(total) })}
        {items.some(({ source_type }) => isLibrary(source_type)) && `. ${t("clock_round_hint", { length: "3:30" })}`}
      </Typography>
    </Box>
  );
}

function sourceKey(item: SaveClockItem) {
  return item.playlist_id ?? item.jingle_set_id ?? item.source_type;
}
