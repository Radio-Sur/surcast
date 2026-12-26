import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormHelperText from "@mui/material/FormHelperText";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveRotation } from "@/hooks/use-auto-dj";
import { reportHttpError } from "@/lib/report-error";
import { isBetween } from "@/pages/stations/rule-form";
import { DAY_KEYS } from "@/pages/stations/use-rule-summary";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { AutoDjMode, Rotation, RotationPace } from "@/types/auto-dj";
import { OrderSelect } from "./order-select";

const PACES: RotationPace[] = ["songs", "minutes", "hourly"];
const MAX_EVERY = 1440;
const MAX_MINUTE = 59;
const TIME_LABEL = { inputLabel: { shrink: true } };

/** Numbers as typed, times as `HH:MM`, "" for "not set". */
interface Form {
  name: string;
  playlist_id: string;
  pace: RotationPace;
  every: string;
  minute_of_hour: string;
  mode: AutoDjMode;
  days: number[];
  window_start: string;
  window_end: string;
}

const EMPTY_FORM: Form = {
  name: "",
  playlist_id: "",
  pace: "songs",
  every: "5",
  minute_of_hour: "0",
  mode: "shuffle",
  days: [],
  window_start: "",
  window_end: "",
};

const toForm = (rotation: Rotation): Form => ({
  name: rotation.name,
  playlist_id: rotation.playlist_id,
  pace: rotation.pace,
  every: String(rotation.every),
  minute_of_hour: String(rotation.minute_of_hour),
  mode: rotation.mode,
  days: rotation.days,
  window_start: rotation.window_start?.slice(0, 5) ?? "",
  window_end: rotation.window_end?.slice(0, 5) ?? "",
});

function windowHint({ window_start: start, window_end: end }: Form) {
  if (!start !== !end) return { key: "tts-rules:window_incomplete", error: true } as const;
  if (start && start === end) return { key: "tts-rules:window_same", error: true } as const;
  if (start > end) return { key: "tts-rules:window_overnight", error: false } as const;
  return { key: "auto-dj:rotation_window_hint", error: false } as const;
}

export function RotationDialog({
  stationId,
  playlists,
  rotation,
  onClose,
}: {
  stationId: string;
  playlists: Playlist[];
  /** `null` creates a new rotation. */
  rotation: Rotation | null;
  onClose: () => void;
}) {
  const { t } = useTranslation(["auto-dj", "common", "tts-rules", "schedule"]);
  const { showError } = useSnackbar();
  const daysId = useId();
  const save = useSaveRotation(stationId);
  const [form, setForm] = useState(() => (rotation ? toForm(rotation) : EMPTY_FORM));
  const change = (patch: Partial<Form>) => setForm((previous) => ({ ...previous, ...patch }));

  const { pace } = form;
  const playlist = playlists.find(({ id }) => id === form.playlist_id);
  const hourly = pace === "hourly";
  const everyValid = isBetween(form.every, 1, MAX_EVERY);
  const minuteValid = isBetween(form.minute_of_hour, 0, MAX_MINUTE);
  const window = windowHint(form);
  const valid = !!playlist && (hourly ? minuteValid : everyValid) && !window.error;

  const handleSave = () =>
    save.mutate(
      {
        id: rotation?.id,
        data: {
          name: form.name.trim(),
          enabled: rotation?.enabled ?? true,
          playlist_id: form.playlist_id,
          pace,
          every: hourly ? 1 : Number(form.every),
          minute_of_hour: hourly ? Number(form.minute_of_hour) : 0,
          mode: form.mode,
          days: form.days,
          window_start: form.window_start ? `${form.window_start}:00` : null,
          window_end: form.window_end ? `${form.window_end}:00` : null,
        },
      },
      {
        onSuccess: onClose,
        onError: (error) => reportHttpError(showError, error, "Failed to save the rotation"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>{t(rotation ? "rotation_edit" : "rotation_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            size="small"
            label={t("rotation_name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            select
            required
            size="small"
            label={t("rotation_playlist")}
            value={playlist ? form.playlist_id : ""}
            onChange={(e) => change({ playlist_id: e.target.value })}
            helperText={playlist ? undefined : t("tts-rules:playlist_required")}
          >
            {playlists.map(({ id, name }) => (
              <MenuItem key={id} value={id}>
                {name}
              </MenuItem>
            ))}
          </TextField>
          <Box sx={{ display: "flex", flexDirection: { xs: "column", sm: "row" }, gap: 2 }}>
            <TextField
              select
              fullWidth
              size="small"
              label={t("rotation_pace")}
              value={pace}
              onChange={(e) => change({ pace: e.target.value as RotationPace })}
            >
              {PACES.map((value) => (
                <MenuItem key={value} value={value}>
                  {t(`rotation_pace_${value}`)}
                </MenuItem>
              ))}
            </TextField>
            {hourly ? (
              <TextField
                type="number"
                fullWidth
                size="small"
                label={t("rotation_minute")}
                value={form.minute_of_hour}
                onChange={(e) => change({ minute_of_hour: e.target.value })}
                error={!minuteValid}
                helperText={
                  minuteValid ? t("rotation_minute_hint") : t("tts-rules:number_range", { min: 0, max: MAX_MINUTE })
                }
                slotProps={{ htmlInput: { min: 0, max: MAX_MINUTE } }}
              />
            ) : (
              <TextField
                type="number"
                fullWidth
                size="small"
                label={t(`rotation_every_${pace}`)}
                value={form.every}
                onChange={(e) => change({ every: e.target.value })}
                error={!everyValid}
                helperText={
                  everyValid
                    ? pace === "minutes" && t("rotation_every_minutes_hint")
                    : t("tts-rules:number_range", { min: 1, max: MAX_EVERY })
                }
                slotProps={{ htmlInput: { min: 1, max: MAX_EVERY } }}
              />
            )}
          </Box>
          <OrderSelect value={form.mode} playlist={playlist} onChange={(mode) => change({ mode })} />
          <Box>
            <Typography id={daysId} variant="body2" color="text.secondary" sx={{ mb: 1 }}>
              {t("tts-rules:days")}
            </Typography>
            <ToggleButtonGroup
              size="small"
              fullWidth
              value={form.days}
              onChange={(_, days: number[]) => change({ days: [...days].sort((a, b) => a - b) })}
              aria-labelledby={daysId}
            >
              {DAY_KEYS.map((key, day) => (
                <ToggleButton key={key} value={day} sx={{ px: 0.5, textTransform: "none" }}>
                  {t(`schedule:day_${key}`)}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
            <FormHelperText>{t("tts-rules:days_hint")}</FormHelperText>
          </Box>
          <Box>
            <Box sx={{ display: "flex", gap: 2 }}>
              {(["window_start", "window_end"] as const).map((field) => (
                <TextField
                  key={field}
                  fullWidth
                  type="time"
                  size="small"
                  label={t(`tts-rules:${field}`)}
                  value={form[field]}
                  onChange={(e) => change({ [field]: e.target.value })}
                  error={window.error}
                  slotProps={TIME_LABEL}
                />
              ))}
            </Box>
            <FormHelperText error={window.error}>{t(window.key)}</FormHelperText>
          </Box>
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!valid || save.isPending} onClick={handleSave}>
          {t(save.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
