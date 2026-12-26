import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import MenuItem from "@mui/material/MenuItem";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveJingleRule } from "@/hooks/use-jingles";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { JingleRule, JingleSet } from "@/types/jingles";
import { PlaybackFields } from "./playback-fields";
import { RuleConditions } from "./rule-conditions";
import { areSettingsValid, changeRule, formToSettings, type RuleForm, ruleData, settingsToForm } from "./rule-form";

export function JingleRuleDialog({
  stationId,
  playlists,
  sets,
  rule,
  onClose,
}: {
  stationId: string;
  playlists: Playlist[];
  sets: JingleSet[];
  /** `null` creates a new rule. */
  rule: JingleRule | null;
  onClose: () => void;
}) {
  const { t } = useTranslation(["jingles", "tts-rules", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const saveRule = useSaveJingleRule(stationId);
  const [setId, setSetId] = useState(rule?.set_id ?? (sets.length === 1 ? sets[0].id : ""));
  const [form, setForm] = useState(() => settingsToForm(rule));
  const change = (patch: Partial<RuleForm>) => setForm((previous) => changeRule(previous, patch));

  const handleSave = () =>
    saveRule.mutate(
      {
        id: rule?.id,
        data: { enabled: true, ...(rule && ruleData(rule)), ...formToSettings(form), set_id: setId },
      },
      {
        onSuccess: onClose,
        onError: (err) => reportHttpError(showError, err, "Failed to save the jingle rule"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(rule ? "tts-rules:rule_edit" : "tts-rules:rule_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            size="small"
            label={t("tts-rules:name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            select
            required
            size="small"
            label={t("set")}
            value={setId}
            onChange={(e) => setSetId(e.target.value)}
            helperText={t("rule_set_hint")}
          >
            {sets.map((set) => (
              <MenuItem key={set.id} value={set.id}>
                {set.name}
              </MenuItem>
            ))}
          </TextField>
          <RuleConditions form={form} playlists={playlists} onChange={change} />
          <PlaybackFields clip="jingle" anchor={form.trigger} form={form} onChange={change} />
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button
          variant="contained"
          disabled={!setId || !areSettingsValid(form) || saveRule.isPending}
          onClick={handleSave}
        >
          {t(saveRule.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
