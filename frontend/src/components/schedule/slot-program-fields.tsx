import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { ClockSelect } from "@/components/auto-dj/clock-select";
import { PlaylistSelect } from "@/components/playlist-select";
import { useClocks } from "@/hooks/use-auto-dj";
import { useAutoFill } from "@/hooks/use-auto-fill";
import { usePermissions } from "@/hooks/use-permissions";
import type { Playlist, ScheduleSourceType, SlotProgram } from "@/types";
import { AutoDJFormFields } from "./auto-dj-form-fields";
import { fmtDuration } from "./schedule-utils";
import { StartModeField } from "./start-mode-field";

const SOURCES: ScheduleSourceType[] = ["playlist", "station_library", "global_library", "weighted_playlists", "clock"];

/** What an event or a weekly slot plays, and how it starts. */
export function SlotProgramFields({
  stationId,
  playlists,
  program,
  saved,
  startTime,
  readOnly = false,
  onChange,
}: {
  stationId: string;
  playlists: Playlist[];
  program: SlotProgram;
  /** The slot before the change. */
  saved?: { playlist_id: string | null; playlist_name: string | null } | null;
  startTime: string;
  readOnly?: boolean;
  onChange: (changed: Partial<SlotProgram>) => void;
}) {
  const { t } = useTranslation();
  // The backend keeps clocks closed for demo accounts.
  const withClocks = !usePermissions().isDemo;
  const { data: clocks } = useClocks(stationId, withClocks);
  const { data: autoFill } = useAutoFill(stationId);
  const { source_type } = program;
  const playlist = playlists.find(({ id }) => id === program.playlist_id);

  return (
    <>
      <TextField
        select
        size="small"
        label={t("schedule:dialog_source_type")}
        value={source_type}
        onChange={(e) => onChange({ source_type: e.target.value as ScheduleSourceType })}
        disabled={readOnly}
      >
        {SOURCES.filter((source) => withClocks || source !== "clock").map((source) => (
          <MenuItem key={source} value={source}>
            {t(`schedule:source_type_${source}`)}
          </MenuItem>
        ))}
      </TextField>

      {source_type === "playlist" && (
        <PlaylistSelect
          size="small"
          label={t("schedule:dialog_playlist")}
          playlists={playlists}
          value={program.playlist_id}
          saved={saved}
          nameOf={({ name, total_duration_seconds: seconds }) =>
            seconds > 0 ? `${name} (${fmtDuration(seconds)})` : name
          }
          onChange={(playlist_id) => onChange({ playlist_id })}
          disabled={readOnly}
        />
      )}

      {source_type === "clock" && (
        <ClockSelect
          clocks={clocks}
          value={program.clock_id}
          error={t("auto-dj:clock_missing")}
          disabled={readOnly}
          onChange={(clock_id) => onChange({ clock_id })}
        />
      )}

      {source_type === "playlist" && playlist?.mode === "chart" ? (
        <Typography variant="body2" color="text.secondary">
          {t("schedule:dialog_chart_hint")}
        </Typography>
      ) : (
        <AutoDJFormFields
          program={program}
          stationSongsAhead={autoFill?.songs_ahead}
          readOnly={readOnly}
          onChange={onChange}
        />
      )}

      <StartModeField
        value={program.start_mode}
        startTime={startTime}
        readOnly={readOnly}
        onChange={(start_mode) => onChange({ start_mode })}
      />
    </>
  );
}
