import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Paper from "@mui/material/Paper";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useDismissDuplicates, useMergeDuplicates } from "@/hooks/use-duplicates";
import { usePermissions } from "@/hooks/use-permissions";
import { displayDate } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { validityState } from "@/lib/validity";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { DuplicateGroup } from "@/types/duplicates";
import { DuplicateSongRow } from "./duplicate-song-row";

export function DuplicateGroupCard({
  group,
  playingId,
  onPlay,
}: {
  group: DuplicateGroup;
  playingId: string | null;
  onPlay: (songId: string | null) => void;
}) {
  const { t, i18n } = useTranslation(["duplicates", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const { can } = usePermissions();
  const canMerge = can("library.delete");
  const radioName = useId();
  const merge = useMergeDuplicates();
  const dismiss = useDismissDuplicates();
  const [keepId, setKeepId] = useState(group.suggested_id);
  const [excluded, setExcluded] = useState<string[]>([]);
  const [confirming, setConfirming] = useState(false);

  const { songs } = group;
  const kept = songs.find((song) => song.id === keepId) ?? songs[0];
  const removed = songs.filter((song) => song.id !== kept.id && !excluded.includes(song.id));
  // Songs added twice on purpose share a file, and that of the kept song stays.
  const deletedFiles = [
    ...new Set(
      removed.filter((song) => !song.missing_since && song.file_path !== kept.file_path).map((song) => song.file_path),
    ),
  ];
  // Its dates then count for everything that played one of the others.
  const validity = validityState(kept);
  const limit = validity === "expired" ? kept.valid_until : kept.valid_from;
  const pending = merge.isPending || dismiss.isPending;

  // Awaited here, because the card is gone once the new groups are there.
  const handleMerge = async () => {
    if (removed.some((song) => song.id === playingId)) onPlay(null);
    try {
      await merge.mutateAsync({ keep: kept.id, remove: removed.map((song) => song.id) });
      showSnackbar(t("merged"), "success");
    } catch (err) {
      reportHttpError(showError, err, "Failed to merge songs");
    }
    setConfirming(false);
  };

  const handleDismiss = async () => {
    if (songs.some((song) => song.id === playingId)) onPlay(null);
    try {
      await dismiss.mutateAsync(songs.map((song) => song.id));
      showSnackbar(t("dismissed"), "success");
    } catch (err) {
      reportHttpError(showError, err, "Failed to dismiss duplicates");
    }
  };

  return (
    <Paper
      component="li"
      variant="outlined"
      aria-label={t("group_label", { artist: kept.artist || t("common:unknown_artist"), title: kept.title })}
      sx={{ borderRadius: 3, p: { xs: 1.5, sm: 2 } }}
    >
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1, mb: 1 }}>
        <Chip
          size="small"
          color={group.kind === "same_audio" ? "primary" : "default"}
          variant="outlined"
          label={t(group.kind)}
        />
        <Typography variant="body2" color="text.secondary">
          {t(`${group.kind}_hint`)}
        </Typography>
      </Box>
      <Box role={canMerge ? "radiogroup" : undefined}>
        {songs.map((song) => (
          <DuplicateSongRow
            key={song.id}
            song={song}
            suggested={song.id === group.suggested_id}
            kept={song.id === kept.id}
            // A missing file cannot take the place of one that plays.
            keep={
              canMerge
                ? {
                    name: radioName,
                    disabled: !!song.missing_since && !kept.missing_since,
                    onKeep: () => setKeepId(song.id),
                  }
                : null
            }
            included={!excluded.includes(song.id)}
            onInclude={
              canMerge && songs.length > 2
                ? (included) =>
                    setExcluded((ids) => (included ? ids.filter((id) => id !== song.id) : [...ids, song.id]))
                : null
            }
            playing={playingId === song.id}
            onPlay={onPlay}
          />
        ))}
      </Box>
      <Box sx={{ display: "flex", justifyContent: "flex-end", flexWrap: "wrap", gap: 1, mt: 1 }}>
        {can("library.edit") && (
          <Button onClick={handleDismiss} disabled={pending}>
            {t("not_duplicate")}
          </Button>
        )}
        {canMerge && (
          <Button variant="outlined" onClick={() => setConfirming(true)} disabled={pending || removed.length === 0}>
            {t("merge")}
          </Button>
        )}
      </Box>

      {confirming && (
        <ConfirmDialog
          title={t("merge_title")}
          message={t("merge_message", { path: kept.file_path })}
          confirmLabel={merge.isPending ? t("merging") : t("merge")}
          pending={merge.isPending}
          onConfirm={handleMerge}
          onClose={() => {
            if (!merge.isPending) setConfirming(false);
          }}
        >
          {validity !== "valid" && limit && (
            <Alert severity="warning">{t(`kept_${validity}`, { date: displayDate(limit, i18n.language) })}</Alert>
          )}
          {deletedFiles.length === 0 ? (
            <Typography variant="body2">{t("merge_no_files")}</Typography>
          ) : (
            <div>
              <Typography variant="body2">{t("merge_files", { count: deletedFiles.length })}</Typography>
              <Box component="ul" sx={{ pl: 3, my: 1, maxHeight: 240, overflowY: "auto" }}>
                {deletedFiles.map((path) => (
                  <Typography key={path} component="li" variant="body2" sx={{ overflowWrap: "anywhere" }}>
                    {path}
                  </Typography>
                ))}
              </Box>
            </div>
          )}
        </ConfirmDialog>
      )}
    </Paper>
  );
}
