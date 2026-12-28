import Visibility from "@mui/icons-material/Visibility";
import VisibilityOff from "@mui/icons-material/VisibilityOff";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormHelperText from "@mui/material/FormHelperText";
import IconButton from "@mui/material/IconButton";
import InputAdornment from "@mui/material/InputAdornment";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { SwitchField } from "@/components/switch-field";
import { useSaveStreamer } from "@/hooks/use-streamers";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { SaveStreamer, Streamer } from "@/types/live";
import { slotError, WeeklyScheduleEditor } from "./weekly-schedule-editor";

const NEW_STREAMER = {
  username: "",
  password: "",
  display_name: "",
  comments: "",
  is_active: true,
  enforce_schedule: false,
  schedule: [] as SaveStreamer["schedule"],
  record_clean: true,
  tracklist: false,
};

function toForm(streamer: Streamer | null) {
  if (!streamer) return NEW_STREAMER;
  const { username, display_name, comments, is_active, enforce_schedule, schedule, record_clean, tracklist } = streamer;
  return {
    username,
    password: "",
    display_name,
    comments,
    is_active,
    enforce_schedule,
    schedule,
    record_clean,
    tracklist,
  };
}

export function StreamerDialog({
  stationId,
  streamer,
  onClose,
}: {
  stationId: string;
  /** `null` creates a new account. */
  streamer: Streamer | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const saveStreamer = useSaveStreamer(stationId);
  const [form, setForm] = useState(() => toForm(streamer));
  const [showPassword, setShowPassword] = useState(false);

  const change = (patch: Partial<typeof form>) => setForm((prev) => ({ ...prev, ...patch }));

  const scheduleValid = !form.enforce_schedule || (form.schedule.length > 0 && !form.schedule.some(slotError));
  const valid = form.username.trim() !== "" && (streamer !== null || form.password !== "") && scheduleValid;

  const handleSave = () => {
    const { password, ...rest } = form;
    const data: SaveStreamer = {
      ...rest,
      username: form.username.trim(),
      display_name: form.display_name.trim(),
      comments: form.comments.trim(),
      // Unfinished hours may be left behind when the schedule is switched off.
      schedule: form.schedule
        .filter((slot) => !slotError(slot))
        .sort((a, b) => a.day_of_week - b.day_of_week || a.start_time.localeCompare(b.start_time)),
      ...(password && { password }),
    };
    saveStreamer.mutate(
      { id: streamer?.id, data },
      { onSuccess: onClose, onError: (err) => reportHttpError(showError, err, "Failed to save the DJ account") },
    );
  };

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth>
      <DialogTitle>{streamer ? t("live:dj_edit") : t("live:dj_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            size="small"
            required
            label={t("live:username")}
            value={form.username}
            onChange={(e) => change({ username: e.target.value })}
            slotProps={{ htmlInput: { maxLength: 100, autoComplete: "off" } }}
          />
          <TextField
            size="small"
            required={!streamer}
            type={showPassword ? "text" : "password"}
            label={t("live:password")}
            value={form.password}
            onChange={(e) => change({ password: e.target.value })}
            helperText={streamer ? t("live:password_keep") : undefined}
            slotProps={{
              // Otherwise the browser fills in the panel's own password.
              htmlInput: { autoComplete: "new-password" },
              input: {
                endAdornment: (
                  <InputAdornment position="end">
                    <IconButton
                      size="small"
                      edge="end"
                      aria-label={showPassword ? t("common:hide") : t("common:show")}
                      onClick={() => setShowPassword(!showPassword)}
                    >
                      {showPassword ? <VisibilityOff /> : <Visibility />}
                    </IconButton>
                  </InputAdornment>
                ),
              },
            }}
          />
          <TextField
            size="small"
            label={t("live:display_name")}
            value={form.display_name}
            onChange={(e) => change({ display_name: e.target.value })}
            helperText={t("live:display_name_hint")}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            size="small"
            multiline
            minRows={2}
            label={t("live:comments")}
            value={form.comments}
            onChange={(e) => change({ comments: e.target.value })}
          />
          <FormControlLabel
            control={<Switch checked={form.is_active} onChange={(e) => change({ is_active: e.target.checked })} />}
            label={t("live:active")}
          />
          <Box>
            <FormControlLabel
              control={
                <Switch
                  checked={form.enforce_schedule}
                  onChange={(e) => change({ enforce_schedule: e.target.checked })}
                />
              }
              label={t("live:enforce_schedule")}
            />
            <FormHelperText sx={{ mt: 0 }}>{t("live:enforce_schedule_hint")}</FormHelperText>
          </Box>
          {form.enforce_schedule && (
            <Box>
              <WeeklyScheduleEditor schedule={form.schedule} onChange={(schedule) => change({ schedule })} />
              {form.schedule.length === 0 && <FormHelperText error>{t("live:schedule_required")}</FormHelperText>}
            </Box>
          )}
          <SwitchField
            label={t("shows:dj_clean")}
            hint={t("shows:dj_clean_hint")}
            checked={form.record_clean}
            onChange={(record_clean) => change({ record_clean })}
          />
          <SwitchField
            label={t("shows:dj_titles")}
            hint={t("shows:dj_titles_hint")}
            checked={form.tracklist}
            onChange={(tracklist) => change({ tracklist })}
          />
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!valid || saveStreamer.isPending} onClick={handleSave}>
          {saveStreamer.isPending ? t("common:saving") : t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
