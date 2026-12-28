import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { SongArtistsField } from "@/components/artists/song-artists-field";
import { SongCoverEditor } from "@/components/song-cover-editor";
import { ValidityFields } from "@/components/validity-fields";
import { useSongArtists } from "@/hooks/use-song-artists";
import { isValidityReversed } from "@/lib/validity";
import type { Song, UpdateSong } from "@/types";

export type EditSongData = Pick<
  Song,
  "id" | "title" | "artist" | "artists" | "artists_source" | "album" | "valid_from" | "valid_until"
>;

interface EditSongProps {
  /** Kept apart from the song, because it changes while the dialog is open. */
  hasCover: boolean;
  isPending: boolean;
  onSave: (id: string, data: UpdateSong, writeToFile: boolean) => void;
  onClose: () => void;
}

export function EditSongDialog({ song, onClose, ...props }: EditSongProps & { song: EditSongData | null }) {
  const { t } = useTranslation();
  // Stays while the dialog fades out.
  const [shown, setShown] = useState(song);
  if (song && song !== shown) setShown(song);

  return (
    <Dialog open={!!song} onClose={onClose} maxWidth="sm" fullWidth slotProps={{ paper: { sx: { borderRadius: 3 } } }}>
      <DialogTitle sx={{ px: 3, pt: 3 }}>{t("songs:edit_title")}</DialogTitle>
      {shown && <EditSongForm key={shown.id} song={shown} onClose={onClose} {...props} />}
    </Dialog>
  );
}

function EditSongForm({ song, hasCover, isPending, onSave, onClose }: EditSongProps & { song: EditSongData }) {
  const { t } = useTranslation();
  const [fields, setFields] = useState({
    title: song.title,
    artist: song.artist,
    album: song.album,
    valid_from: song.valid_from,
    valid_until: song.valid_until,
  });
  const [writeToFile, setWriteToFile] = useState(false);
  const artists = useSongArtists(song, fields.artist);

  const change = (patch: Partial<typeof fields>) => setFields((previous) => ({ ...previous, ...patch }));

  const handleSave = () => {
    onSave(song.id, artists.toSave ? { ...fields, artists: artists.toSave } : fields, writeToFile);
    onClose();
  };

  return (
    <>
      <DialogContent
        sx={{
          px: 3,
          pt: 4,
          pb: 3,
          display: "flex",
          flexDirection: "column",
          gap: 3,
        }}
      >
        <SongCoverEditor songId={song.id} hasCover={hasCover} />
        <TextField
          label={t("songs:title_label")}
          value={fields.title}
          onChange={(e) => change({ title: e.target.value })}
          fullWidth
        />
        <TextField
          label={t("songs:artist_label")}
          value={fields.artist}
          onChange={(e) => change({ artist: e.target.value })}
          helperText={t("artists:credit_hint")}
          fullWidth
        />
        <SongArtistsField artists={artists} />
        <TextField
          label={t("songs:album_label")}
          value={fields.album}
          onChange={(e) => change({ album: e.target.value })}
          fullWidth
        />
        <ValidityFields value={fields} hint={t("calendar:validity_hint_song")} onChange={change} />
        <FormControlLabel
          control={<Checkbox checked={writeToFile} onChange={(e) => setWriteToFile(e.target.checked)} />}
          label={t("songs:write_to_file")}
        />
      </DialogContent>
      <DialogActions sx={{ px: 3, pb: 3 }}>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button onClick={handleSave} variant="contained" disabled={isPending || isValidityReversed(fields)}>
          {isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </>
  );
}
