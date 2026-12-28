import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { PlaylistSelect } from "@/components/playlist-select";
import { useEmergency, useSaveEmergency } from "@/hooks/use-emergency";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { EmergencyAudio } from "@/types/emergency";
import { TabCard } from "./tab-card";

/** Seconds, as the server accepts them. */
const AFTER_RANGE = { min: 3, max: 300 };

function parseAfter(input: string) {
  const value = Number(input);
  return Number.isInteger(value) && value >= AFTER_RANGE.min && value <= AFTER_RANGE.max ? value : null;
}

function EmergencyForm({
  stationId,
  playlists,
  saved,
}: {
  stationId: string;
  playlists: Playlist[];
  saved: EmergencyAudio;
}) {
  const { t } = useTranslation(["emergency", "common"]);
  const { showSnackbar, showError } = useSnackbar();
  const save = useSaveEmergency(stationId);
  const [enabled, setEnabled] = useState(saved.enabled);
  const [playlistId, setPlaylistId] = useState(saved.playlist_id ?? "");
  const [after, setAfter] = useState(String(saved.after_seconds));

  const afterSeconds = parseAfter(after);
  const valid = !enabled || (playlistId !== "" && afterSeconds !== null);
  // What is hidden while it is off need not be complete.
  const request: EmergencyAudio = {
    enabled,
    playlist_id: playlistId || null,
    after_seconds: afterSeconds ?? saved.after_seconds,
  };
  const changed =
    request.enabled !== saved.enabled ||
    request.playlist_id !== saved.playlist_id ||
    request.after_seconds !== saved.after_seconds;

  const handleSave = () =>
    save.mutate(request, {
      onSuccess: () => showSnackbar(t("saved"), "success"),
      onError: (err) => reportHttpError(showError, err, "Failed to save the emergency audio settings"),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2.5 }}>
      <Box>
        <FormControlLabel
          control={<Switch checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />}
          label={t("enable")}
        />
        <FormHelperText sx={{ mt: 0 }}>{t("enable_hint")}</FormHelperText>
      </Box>
      {enabled && (
        <Box
          sx={{
            display: "grid",
            gridTemplateColumns: { xs: "1fr", sm: "repeat(2, minmax(0, 1fr))" },
            gap: 2,
            maxWidth: 640,
          }}
        >
          <PlaylistSelect
            required
            size="small"
            label={t("playlist")}
            playlists={playlists}
            value={playlistId}
            onChange={setPlaylistId}
            helperText={playlistId ? t("playlist_hint") : t("playlist_required")}
          />
          <TextField
            type="number"
            size="small"
            label={t("after")}
            value={after}
            onChange={(e) => setAfter(e.target.value)}
            error={afterSeconds === null}
            helperText={afterSeconds === null ? t("after_invalid", AFTER_RANGE) : undefined}
            slotProps={{ htmlInput: { ...AFTER_RANGE, step: 1 } }}
          />
        </Box>
      )}
      <Button
        variant="contained"
        sx={{ alignSelf: "flex-start" }}
        disabled={!valid || !changed || save.isPending}
        onClick={handleSave}
      >
        {save.isPending ? t("common:saving") : t("common:save")}
      </Button>
    </Box>
  );
}

export function EmergencyCard({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  const { t } = useTranslation("emergency");
  const { data: saved, isError, error } = useEmergency(stationId);
  return (
    <TabCard title={t("title")} hint={t("hint")}>
      {saved ? (
        <EmergencyForm stationId={stationId} playlists={playlists} saved={saved} />
      ) : isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={120} />
      )}
    </TabCard>
  );
}
