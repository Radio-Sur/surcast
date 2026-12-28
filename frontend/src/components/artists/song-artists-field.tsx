import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import { ArtistListEditor } from "@/components/artists/artist-list-editor";
import { usePermissions } from "@/hooks/use-permissions";
import type { SongArtists } from "@/hooks/use-song-artists";

/** The artists in the credit of a song: what is recognised, and the means to correct it. */
export function SongArtistsField({ artists }: { artists: SongArtists }) {
  const { t } = useTranslation("artists");
  const { isAdmin } = usePermissions();
  const titleId = useId();
  const { names, state, pending, failed } = artists;
  const typed = artists.adding.trim() !== "";
  let message = t(`state_${state}`);
  if (failed) message = t(typed ? "split_failed_adding" : "split_failed");
  else if (pending) message = t(typed ? "checking_adding" : "checking");

  return (
    <Box
      role="group"
      aria-labelledby={titleId}
      sx={{
        display: "flex",
        flexDirection: "column",
        gap: 1.5,
        p: 2,
        border: 1,
        borderColor: "divider",
        borderRadius: 1,
      }}
    >
      <Box>
        <Typography id={titleId} variant="subtitle2" component="h3">
          {t("list")}
        </Typography>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
          <Typography variant="body2" color={failed ? "warning.main" : "text.secondary"}>
            {message}
          </Typography>
          {(state === "manual" || state === "emptied") && (
            <Button size="small" onClick={artists.returnToAutomatic}>
              {t("return_to_automatic")}
            </Button>
          )}
          {state === "replaced" && (
            <Button size="small" onClick={artists.keepManual}>
              {t("keep_manual")}
            </Button>
          )}
        </Box>
      </Box>
      <ArtistListEditor
        ordered
        names={names}
        label={t("list")}
        addLabel={t("add")}
        busy={pending}
        adding={artists.adding}
        onAddingChange={artists.setAdding}
        onChange={artists.correct}
      />
      <Typography variant="caption" color="text.secondary">
        {t("list_hint")} {isAdmin && t("everywhere_hint")}
      </Typography>
    </Box>
  );
}
