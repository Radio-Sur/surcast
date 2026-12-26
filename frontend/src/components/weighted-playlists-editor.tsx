import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import IconButton from "@mui/material/IconButton";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { AutoFillPlaylistEntry, Playlist } from "@/types";

const MAX_SHARE = 1000;

/** Saves on Enter or when the field is left; anything invalid is dropped. */
function ShareField({ entry, onChange }: { entry: AutoFillPlaylistEntry; onChange: (weight: number) => void }) {
  const { t } = useTranslation("auto-dj");
  const [draft, setDraft] = useState<string | null>(null);

  const commit = () => {
    const weight = Number(draft);
    if (Number.isInteger(weight) && weight >= 1 && weight <= MAX_SHARE && weight !== entry.weight) onChange(weight);
    setDraft(null);
  };

  return (
    <TextField
      size="small"
      type="number"
      value={draft ?? entry.weight}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === "Enter") commit();
      }}
      sx={{ width: 84 }}
      slotProps={{
        htmlInput: { min: 1, max: MAX_SHARE, "aria-label": t("share_named", { name: entry.playlist_name }) },
      }}
    />
  );
}

export function WeightedPlaylistsEditor({
  playlists,
  entries,
  onAdd,
  onUpdateWeight,
  onRemove,
  isAdding,
}: {
  playlists: Playlist[];
  entries: AutoFillPlaylistEntry[];
  onAdd: (playlistId: string, weight: number) => void;
  onUpdateWeight: (id: string, weight: number) => void;
  onRemove: (id: string) => void;
  isAdding: boolean;
}) {
  const { t } = useTranslation(["auto-dj", "common"]);
  const [playlistId, setPlaylistId] = useState("");
  const [share, setShare] = useState("1");
  const total = entries.reduce((sum, { weight }) => sum + weight, 0);
  const available = playlists.filter(({ id }) => !entries.some((entry) => entry.playlist_id === id));
  const shareValid = /^\d+$/.test(share) && Number(share) >= 1 && Number(share) <= MAX_SHARE;

  const handleAdd = () => {
    onAdd(playlistId, Number(share));
    setPlaylistId("");
    setShare("1");
  };

  return (
    <Box>
      <Typography variant="subtitle2" sx={{ mb: 1 }}>
        {t("shares_title")}
      </Typography>
      {entries.length > 0 ? (
        <Box
          component="ul"
          sx={{ listStyle: "none", m: 0, mb: 2, p: 0, display: "flex", flexDirection: "column", gap: 1 }}
        >
          {entries.map((entry) => (
            <Box
              key={entry.id}
              component="li"
              sx={{ display: "flex", alignItems: "center", gap: 1, p: 1, borderRadius: 1, bgcolor: "action.hover" }}
            >
              <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere" }}>
                <Typography variant="body2">{entry.playlist_name}</Typography>
                <Typography variant="caption" color="text.secondary">
                  {t("share_percent", { percent: Math.round((entry.weight / total) * 100) })}
                </Typography>
              </Box>
              <ShareField entry={entry} onChange={(weight) => onUpdateWeight(entry.id, weight)} />
              <IconButton
                size="small"
                color="error"
                aria-label={t("share_remove", { name: entry.playlist_name })}
                onClick={() => onRemove(entry.id)}
              >
                <Delete fontSize="small" />
              </IconButton>
            </Box>
          ))}
        </Box>
      ) : (
        <Alert severity="warning" sx={{ mb: 2 }}>
          {t("shares_empty")}
        </Alert>
      )}
      <Box sx={{ display: "flex", gap: 1, alignItems: "center", flexWrap: "wrap" }}>
        <TextField
          select
          size="small"
          label={t("playlist")}
          value={playlistId}
          disabled={available.length === 0}
          onChange={(e) => setPlaylistId(e.target.value)}
          sx={{ flex: { xs: "1 1 100%", sm: 1 }, minWidth: 0 }}
        >
          {available.map(({ id, name }) => (
            <MenuItem key={id} value={id}>
              {name}
            </MenuItem>
          ))}
        </TextField>
        <TextField
          size="small"
          type="number"
          label={t("share")}
          value={share}
          onChange={(e) => setShare(e.target.value)}
          error={!shareValid}
          sx={{ width: 100 }}
          slotProps={{ htmlInput: { min: 1, max: MAX_SHARE } }}
        />
        <Button startIcon={<Add />} onClick={handleAdd} disabled={!playlistId || !shareValid || isAdding}>
          {t("common:add")}
        </Button>
      </Box>
    </Box>
  );
}
