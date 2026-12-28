import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import CircularProgress from "@mui/material/CircularProgress";
import FormControlLabel from "@mui/material/FormControlLabel";
import MenuItem from "@mui/material/MenuItem";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ClockSelect } from "@/components/auto-dj/clock-select";
import { ClocksSection } from "@/components/auto-dj/clocks-section";
import { OrderSelect } from "@/components/auto-dj/order-select";
import { RotationsSection } from "@/components/auto-dj/rotations-section";
import { SeparationFields } from "@/components/auto-dj/separation-fields";
import { SliderField } from "@/components/auto-dj/slider-field";
import { PlaylistSelect } from "@/components/playlist-select";
import { WeightedPlaylistsEditor } from "@/components/weighted-playlists-editor";
import { useClocks } from "@/hooks/use-auto-dj";
import {
  useAddAutoFillPlaylist,
  useAutoFill,
  useDeleteAutoFillPlaylist,
  useTriggerAutoFill,
  useUpdateAutoFill,
  useUpdateAutoFillPlaylist,
} from "@/hooks/use-auto-fill";
import { usePermissions } from "@/hooks/use-permissions";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AutoFillConfig, AutoFillSettings, Playlist, ScheduleSourceType } from "@/types";

const SOURCES: ScheduleSourceType[] = ["station_library", "global_library", "playlist", "weighted_playlists", "clock"];

function SourceFields({
  stationId,
  playlists,
  config,
  withClocks,
  onChange,
}: {
  stationId: string;
  playlists: Playlist[];
  config: AutoFillConfig;
  withClocks: boolean;
  onChange: (settings: Partial<AutoFillSettings>) => void;
}) {
  const { t } = useTranslation("auto-dj");
  const { showError } = useSnackbar();
  const { data: clocks } = useClocks(stationId, withClocks);
  const addPlaylist = useAddAutoFillPlaylist(stationId);
  const updatePlaylist = useUpdateAutoFillPlaylist(stationId);
  const deletePlaylist = useDeleteAutoFillPlaylist(stationId);
  // Saved together with the playlist or clock: without one there would be silence.
  const [unsaved, setUnsaved] = useState<"playlist" | "clock" | null>(null);

  const source = unsaved ?? config.source_type;
  const playlist = playlists.find(({ id }) => id === config.source_playlist_id);
  const missing = unsaved ? "pending" : "missing";

  const chooseSource = (source_type: ScheduleSourceType) => {
    if (source_type === config.source_type) return setUnsaved(null);
    if (source_type === "clock" || (source_type === "playlist" && !config.source_playlist_id))
      return setUnsaved(source_type);
    setUnsaved(null);
    onChange({ source_type });
  };
  const report = (title: string) => ({ onError: (error: unknown) => reportHttpError(showError, error, title) });

  return (
    <>
      <TextField
        select
        fullWidth
        size="small"
        label={t("source")}
        value={source}
        onChange={(e) => chooseSource(e.target.value as ScheduleSourceType)}
        helperText={t(`source_${source}_hint`)}
      >
        {SOURCES.filter((value) => withClocks || value !== "clock").map((value) => (
          <MenuItem key={value} value={value}>
            {t(`source_${value}`)}
          </MenuItem>
        ))}
      </TextField>

      {source === "playlist" && (
        <PlaylistSelect
          fullWidth
          size="small"
          label={t("playlist")}
          playlists={playlists}
          value={config.source_playlist_id}
          saved={{ playlist_id: config.source_playlist_id, playlist_name: config.source_playlist_name }}
          onChange={(source_playlist_id) => {
            setUnsaved(null);
            onChange({ source_type: "playlist", source_playlist_id });
          }}
          error={!config.source_playlist_id && !unsaved}
          helperText={config.source_playlist_id ? undefined : t(`playlist_${missing}`)}
        />
      )}

      {source === "clock" && (
        <ClockSelect
          clocks={clocks}
          value={unsaved ? null : config.clock_id}
          error={t(`clock_${missing}`)}
          onChange={(clock_id) => {
            setUnsaved(null);
            onChange({ source_type: "clock", clock_id });
          }}
        />
      )}

      {source === "weighted_playlists" && (
        <WeightedPlaylistsEditor
          playlists={playlists}
          entries={config.weighted_playlists}
          isAdding={addPlaylist.isPending}
          onAdd={(playlist_id, weight) =>
            addPlaylist.mutate({ playlist_id, weight }, report("Failed to add a playlist to AutoDJ"))
          }
          onUpdateWeight={(id, weight) =>
            updatePlaylist.mutate({ id, data: { weight } }, report("Failed to change the share of a playlist"))
          }
          onRemove={(id) => deletePlaylist.mutate(id, report("Failed to remove a playlist from AutoDJ"))}
        />
      )}

      {/* The items of a clock have an order each. */}
      {source !== "clock" && (
        <OrderSelect
          value={config.mode}
          playlist={source === "playlist" ? playlist : undefined}
          onChange={(mode) => onChange({ mode })}
        />
      )}
    </>
  );
}

function AutoDjSettings({
  stationId,
  playlists,
  withClocks,
}: {
  stationId: string;
  playlists: Playlist[];
  withClocks: boolean;
}) {
  const { t } = useTranslation(["auto-dj", "common"]);
  const { showError } = useSnackbar();
  const { data: config, isError, error } = useAutoFill(stationId);
  const update = useUpdateAutoFill(stationId);
  const trigger = useTriggerAutoFill(stationId);

  if (isError) return <Alert severity="error">{serverMessage(error)}</Alert>;
  if (!config) {
    return (
      <Typography variant="body2" color="text.secondary">
        {t("common:loading")}
      </Typography>
    );
  }

  const change = (settings: Partial<AutoFillSettings>) =>
    update.mutate(settings, {
      onError: (err) => reportHttpError(showError, err, "Failed to save the AutoDJ settings"),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Box>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
          <Typography variant="h6">{t("title")}</Typography>
          {update.isPending && (
            <CircularProgress size={14} aria-label={t("common:saving")} sx={{ color: "text.disabled" }} />
          )}
        </Box>
        <Typography variant="body2" color="text.secondary">
          {t("description")}
        </Typography>
      </Box>
      <FormControlLabel
        control={<Switch checked={config.enabled} onChange={(e) => change({ enabled: e.target.checked })} />}
        label={t("enable")}
      />

      {config.enabled && (
        <>
          <SourceFields
            stationId={stationId}
            playlists={playlists}
            config={config}
            withClocks={withClocks}
            onChange={change}
          />
          <FormControlLabel
            control={
              <Switch
                checked={config.avoid_artist_repeat}
                onChange={(e) => change({ avoid_artist_repeat: e.target.checked })}
              />
            }
            label={t("avoid_repeat")}
          />
          {config.avoid_artist_repeat && (
            <SliderField
              label={(count) => t("min_gap", { count })}
              value={config.min_song_gap}
              min={1}
              max={20}
              onChange={(min_song_gap) => change({ min_song_gap })}
            />
          )}
          <SliderField
            label={(count) => t("songs_ahead", { count })}
            hint={t("songs_ahead_hint")}
            value={config.songs_ahead}
            min={1}
            max={50}
            onChange={(songs_ahead) => change({ songs_ahead })}
          />
        </>
      )}

      {/* Scheduled events follow these rules too, so they stay when AutoDJ is off. */}
      <SeparationFields config={config} onChange={change} />

      <Button
        size="small"
        variant="outlined"
        sx={{ alignSelf: "flex-start" }}
        disabled={trigger.isPending}
        onClick={() =>
          trigger.mutate(undefined, {
            onError: (err) => reportHttpError(showError, err, "Failed to fill the queue"),
          })
        }
      >
        {t(trigger.isPending ? "common:filling" : "trigger")}
      </Button>
    </Box>
  );
}

const DIVIDED = { mt: 4, pt: 4, borderTop: 1, borderColor: "divider" };

export function AutoDJSection({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  // The backend keeps clocks and rotations closed for demo accounts.
  const withClocks = !usePermissions().isDemo;
  return (
    <>
      <AutoDjSettings stationId={stationId} playlists={playlists} withClocks={withClocks} />
      {withClocks && (
        <>
          <Box sx={DIVIDED}>
            <ClocksSection stationId={stationId} playlists={playlists} />
          </Box>
          <Box sx={DIVIDED}>
            <RotationsSection stationId={stationId} playlists={playlists} />
          </Box>
        </>
      )}
    </>
  );
}
