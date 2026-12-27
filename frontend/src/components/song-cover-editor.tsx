import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { FileButton } from "@/components/file-button";
import { SongCover } from "@/components/song-cover";
import { useChangeSongCover } from "@/hooks/use-songs";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";

const MAX_BYTES = 10 * 1024 * 1024;

/** Shows the cover of a song and changes it at once, apart from the form around it. */
export function SongCoverEditor({ songId, hasCover }: { songId: string; hasCover: boolean }) {
  const { t } = useTranslation();
  const { showSnackbar, showError } = useSnackbar();
  const changeCover = useChangeSongCover();

  const change = (file: File | null) => {
    // The server closes the connection on much larger files, which looks like a network error.
    if (file && file.size > MAX_BYTES) {
      showSnackbar(t("errors:codes.COVER_TOO_LARGE"), "error");
      return;
    }
    changeCover.mutate(
      { id: songId, file },
      {
        onSuccess: () => showSnackbar(t(file ? "songs:cover_saved" : "songs:cover_removed"), "success"),
        onError: (error) => reportHttpError(showError, error, "Failed to change the cover"),
      },
    );
  };

  return (
    <Box sx={{ display: "flex", alignItems: "center", gap: 2, mt: 1 }}>
      <SongCover songId={songId} hasCover={hasCover} size={96} />
      <Box sx={{ minWidth: 0 }}>
        <Box sx={{ display: "flex", flexWrap: "wrap", gap: 1 }}>
          <FileButton
            accept="image/jpeg,image/png,image/webp"
            variant="outlined"
            disabled={changeCover.isPending}
            onFile={change}
          >
            {changeCover.isPending ? t("common:saving") : t(hasCover ? "songs:cover_change" : "songs:cover_add")}
          </FileButton>
          {hasCover && (
            <Button color="error" disabled={changeCover.isPending} onClick={() => change(null)}>
              {t("songs:cover_remove")}
            </Button>
          )}
        </Box>
        <Typography variant="caption" color="text.secondary" sx={{ display: "block", mt: 0.5 }}>
          {t("songs:cover_hint")}
        </Typography>
      </Box>
    </Box>
  );
}
