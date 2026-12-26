import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { PlaylistMode } from "@/types";
import { PlaylistModeField } from "./playlist-mode";

export function PlaylistEditDialog({
  open,
  initialName,
  initialDescription,
  initialMode,
  isPending,
  onSave,
  onClose,
}: {
  open: boolean;
  initialName: string;
  initialDescription: string;
  initialMode: PlaylistMode;
  isPending: boolean;
  onSave: (name: string, description: string, mode: PlaylistMode) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [name, setName] = useState(initialName);
  const [desc, setDesc] = useState(initialDescription);
  const [mode, setMode] = useState(initialMode);

  return (
    <Dialog open={open} onClose={onClose} maxWidth="sm" fullWidth>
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
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" onClick={() => onSave(name, desc, mode)} disabled={!name.trim() || isPending}>
          {isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
