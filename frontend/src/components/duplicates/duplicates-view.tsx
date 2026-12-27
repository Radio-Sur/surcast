import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Pagination from "@mui/material/Pagination";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useDuplicates } from "@/hooks/use-duplicates";
import { DuplicateGroupCard } from "./duplicate-group-card";

const PER_PAGE = 20;

/** Songs that are in the library more than once. */
export function DuplicatesView() {
  const { t } = useTranslation("duplicates");
  const [page, setPage] = useState(1);
  const [playingId, setPlayingId] = useState<string | null>(null);
  const { data, isError } = useDuplicates(page, PER_PAGE);

  const pages = data ? Math.max(1, Math.ceil(data.total / PER_PAGE)) : null;
  // The last groups of the last page may just have been merged.
  useEffect(() => {
    if (pages !== null && page > pages) setPage(pages);
  }, [page, pages]);

  if (!data) {
    return isError ? <Alert severity="error">{t("failed")}</Alert> : <Skeleton variant="rounded" height={300} />;
  }

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Typography variant="body2" color="text.secondary">
        {t("intro")}
      </Typography>
      {data.unexamined > 0 && <Alert severity="info">{t("unexamined", { count: data.unexamined })}</Alert>}
      {data.total === 0 ? (
        <Paper variant="outlined" sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}>
          {t("empty")}
        </Paper>
      ) : (
        <Box component="ul" sx={{ listStyle: "none", p: 0, m: 0, display: "flex", flexDirection: "column", gap: 2 }}>
          {data.groups.map((group) => (
            <DuplicateGroupCard
              key={group.songs.map((song) => song.id).join()}
              group={group}
              playingId={playingId}
              onPlay={setPlayingId}
            />
          ))}
        </Box>
      )}
      {pages !== null && pages > 1 && (
        <Pagination
          count={pages}
          page={Math.min(page, pages)}
          onChange={(_, next) => {
            setPlayingId(null);
            setPage(next);
          }}
          sx={{ alignSelf: "center" }}
        />
      )}
    </Box>
  );
}
