import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { usePermissions } from "@/hooks/use-permissions";
import type { Playlist, PlaylistRecording, SavePlaylist } from "@/types";
import { PlaylistModeField } from "./playlist-mode";
import { changedRecording, PlaylistRecordingFields } from "./recording-fields";

function recordingOf(playlist: Playlist): PlaylistRecording {
  const { record, record_clean, record_format, record_bitrate_kbps, tracklist } = playlist;
  return { record, record_clean, record_format, record_bitrate_kbps, tracklist };
}

/** Mount it to open it. */
export function PlaylistEditDialog({
  playlist,
  isPending,
  onSave,
  onClose,
}: {
  playlist: Playlist;
  isPending: boolean;
  onSave: (data: SavePlaylist) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { can, isDemo } = usePermissions();
  const [name, setName] = useState(playlist.name);
  const [desc, setDesc] = useState(playlist.description);
  const [mode, setMode] = useState(playlist.mode);
  // As it was when the dialog opened, because the playlist may be loaded again meanwhile.
  const [savedRecording] = useState(() => recordingOf(playlist));
  const [recording, setRecording] = useState(savedRecording);

  const handleSave = () =>
    onSave({
      name,
      description: desc.trim() || undefined,
      mode,
      ...changedRecording(recording, savedRecording),
    });

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>{t("playlists:edit_title")}</DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2, pt: "16px !important" }}>
        <TextField
          label={t("playlists:edit_name")}
          value={name}
          onChange={(e) => setName(e.target.value)}
          fullWidth
          autoFocus
        />
        <TextField
          label={t("playlists:edit_description")}
          value={desc}
          onChange={(e) => setDesc(e.target.value)}
          fullWidth
          multiline
          rows={2}
        />
        <PlaylistModeField value={mode} onChange={setMode} />
        {!isDemo && (
          <PlaylistRecordingFields value={recording} readOnly={!can("station.recordings")} onChange={setRecording} />
        )}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" onClick={handleSave} disabled={!name.trim() || isPending}>
          {isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
