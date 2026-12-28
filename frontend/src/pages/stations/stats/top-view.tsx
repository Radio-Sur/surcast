import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { MobileList } from "@/components/mobile-list";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useTopReport } from "@/hooks/use-reports";
import { LoadError } from "@/pages/admin/tts/load-error";
import type { ListenerRange } from "@/types";
import type { TopReport } from "@/types/stats";
import { ListenerChange } from "./listener-change";

const headSx = { fontWeight: 600 };

function Songs({ songs }: { songs: TopReport["songs"] }) {
  const { t, i18n } = useTranslation("stats");
  const isMobile = useIsMobile();
  const average = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 });

  if (isMobile) {
    return (
      <MobileList>
        {songs.map((song, index) => (
          <Card key={song.song_id ?? `${song.artist}\n${song.title}`} variant="outlined">
            <CardContent sx={{ display: "flex", gap: 1.5, p: 1.5, "&:last-child": { pb: 1.5 } }}>
              <Typography variant="body2" color="text.secondary" sx={{ minWidth: 20 }}>
                {index + 1}
              </Typography>
              <Box sx={{ minWidth: 0 }}>
                <Typography variant="body2" noWrap sx={{ fontWeight: 600 }}>
                  {song.title}
                </Typography>
                <Typography variant="caption" color="text.secondary" component="div" noWrap>
                  {song.artist || "—"}
                </Typography>
                <Typography variant="caption" color="text.secondary" component="div">
                  {t("plays_count", { count: song.plays })}
                  {" · "}
                  {t("avg_listeners_short", { value: average.format(song.avg_listeners) })}{" "}
                  <ListenerChange value={song.avg_change} />
                </Typography>
              </Box>
            </CardContent>
          </Card>
        ))}
      </MobileList>
    );
  }

  return (
    <TableContainer component={Paper} variant="outlined" sx={{ borderRadius: 3 }}>
      <Table size="small">
        <TableHead>
          <TableRow>
            <TableCell sx={headSx}>{t("col_rank")}</TableCell>
            <TableCell sx={headSx}>{t("col_title")}</TableCell>
            <TableCell sx={headSx}>{t("col_artist")}</TableCell>
            <TableCell sx={headSx} align="right">
              {t("col_plays")}
            </TableCell>
            <TableCell sx={headSx} align="right">
              {t("col_avg_listeners")}
            </TableCell>
            <TableCell sx={headSx} align="right">
              {t("col_change")}
            </TableCell>
          </TableRow>
        </TableHead>
        <TableBody>
          {songs.map((song, index) => (
            <TableRow key={song.song_id ?? `${song.artist}\n${song.title}`} hover>
              <TableCell>{index + 1}</TableCell>
              <TableCell sx={{ fontWeight: 500 }}>{song.title}</TableCell>
              <TableCell>{song.artist || "—"}</TableCell>
              <TableCell align="right">{song.plays.toLocaleString(i18n.language)}</TableCell>
              <TableCell align="right">{average.format(song.avg_listeners)}</TableCell>
              <TableCell align="right">
                <ListenerChange value={song.avg_change} />
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </TableContainer>
  );
}

function Artists({ artists }: { artists: TopReport["artists"] }) {
  const { t } = useTranslation(["stats", "common"]);
  return (
    <Paper
      component="ol"
      variant="outlined"
      sx={{ listStyle: "none", m: 0, px: 2, py: 1, borderRadius: { xs: 2, md: 3 } }}
    >
      {artists.map(({ artist, plays }, index) => (
        <Box component="li" key={artist} sx={{ display: "flex", gap: 1.5, py: 0.75 }}>
          <Typography variant="body2" color="text.secondary" sx={{ minWidth: 20 }}>
            {index + 1}
          </Typography>
          <Typography variant="body2" noWrap sx={{ flex: 1, minWidth: 0, fontWeight: 500 }}>
            {artist || t("common:unknown_artist")}
          </Typography>
          <Typography variant="body2" color="text.secondary" sx={{ flexShrink: 0 }}>
            {t("plays_count", { count: plays })}
          </Typography>
        </Box>
      ))}
    </Paper>
  );
}

export function TopView({ stationId, range }: { stationId: string; range: ListenerRange }) {
  const { t } = useTranslation("stats");
  const { data, error, refetch } = useTopReport(stationId, range);

  if (!data) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={300} />;
  }
  if (data.songs.length === 0) return <Typography color="text.secondary">{t("top_empty")}</Typography>;

  return (
    <Box
      sx={{
        display: "grid",
        gap: 3,
        alignItems: "start",
        gridTemplateColumns: { xs: "minmax(0, 1fr)", lg: "minmax(0, 2fr) minmax(0, 1fr)" },
      }}
    >
      <Box component="section">
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t("top_songs")}
        </Typography>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 1.5 }}>
          {t("top_songs_hint")}
        </Typography>
        <Songs songs={data.songs} />
      </Box>
      <Box component="section">
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t("top_artists")}
        </Typography>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 1.5 }}>
          {t("top_artists_hint")}
        </Typography>
        <Artists artists={data.artists} />
      </Box>
    </Box>
  );
}
