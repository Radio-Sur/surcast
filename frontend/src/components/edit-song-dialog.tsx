import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import TextField from "@mui/material/TextField";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SongCoverEditor } from "@/components/song-cover-editor";
import { ValidityFields } from "@/components/validity-fields";
import { isValidityReversed } from "@/lib/validity";
import type { Song } from "@/types";

export type EditSongData = Pick<Song, "id" | "title" | "artist" | "album" | "valid_from" | "valid_until">;

export function EditSongDialog({
  song,
  hasCover,
  isPending,
  onSave,
  onClose,
}: {
  song: EditSongData | null;
  /** Kept apart from `song`, because it changes while the dialog is open. */
  hasCover: boolean;
  isPending: boolean;
  onSave: (data: EditSongData, writeToFile: boolean) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [editData, setEditData] = useState<EditSongData | null>(null);
  const [writeToFile, setWriteToFile] = useState(false);

  useEffect(() => {
    setEditData(song);
    setWriteToFile(false);
  }, [song]);

  return (
    <Dialog open={!!song} onClose={onClose} maxWidth="sm" fullWidth slotProps={{ paper: { sx: { borderRadius: 3 } } }}>
      <DialogTitle sx={{ px: 3, pt: 3 }}>{t("songs:edit_title")}</DialogTitle>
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
        {song && <SongCoverEditor songId={song.id} hasCover={hasCover} />}
        <TextField
          label={t("songs:title_label")}
          value={editData?.title ?? ""}
          onChange={(e) => setEditData((s) => (s ? { ...s, title: e.target.value } : null))}
          fullWidth
        />
        <TextField
          label={t("songs:artist_label")}
          value={editData?.artist ?? ""}
          onChange={(e) => setEditData((s) => (s ? { ...s, artist: e.target.value } : null))}
          fullWidth
        />
        <TextField
          label={t("songs:album_label")}
          value={editData?.album ?? ""}
          onChange={(e) => setEditData((s) => (s ? { ...s, album: e.target.value } : null))}
          fullWidth
        />
        {editData && (
          <ValidityFields
            value={editData}
            hint={t("calendar:validity_hint_song")}
            onChange={(patch) => setEditData((s) => (s ? { ...s, ...patch } : null))}
          />
        )}
        <FormControlLabel
          control={<Checkbox checked={writeToFile} onChange={(e) => setWriteToFile(e.target.checked)} />}
          label={t("songs:write_to_file")}
        />
      </DialogContent>
      <DialogActions sx={{ px: 3, pb: 3 }}>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button
          onClick={() => {
            if (editData) {
              onSave(editData, writeToFile);
              onClose();
            }
          }}
          variant="contained"
          disabled={isPending || (!!editData && isValidityReversed(editData))}
        >
          {isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
