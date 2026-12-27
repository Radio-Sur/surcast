import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormHelperText from "@mui/material/FormHelperText";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSaveCampaign } from "@/hooks/use-campaigns";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Campaign } from "@/types/campaigns";
import {
  areDatesValid,
  type CampaignForm,
  campaignToForm,
  formToCampaign,
  isCampaignValid,
  isTotalValid,
  MAX_PLAYS_PER_DAY,
  MAX_TOTAL_PLAYS,
} from "./campaign-form";
import { DaysField } from "./rule-conditions";
import { isBetween, windowError } from "./rule-form";

const SHRINK = { inputLabel: { shrink: true } };
const MAX_TEXT = { htmlInput: { maxLength: 255 } };
const PAIR = { display: "grid", gridTemplateColumns: "repeat(2, minmax(0, 1fr))", gap: 2 };

export function CampaignDialog({
  stationId,
  campaign,
  onSaved,
  onClose,
}: {
  stationId: string;
  /** `null` creates a new campaign. */
  campaign: Campaign | null;
  onSaved: (campaign: Campaign) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation(["campaigns", "tts-rules", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const save = useSaveCampaign(stationId);
  const [form, setForm] = useState(() => campaignToForm(campaign));
  const change = (patch: Partial<CampaignForm>) => setForm((previous) => ({ ...previous, ...patch }));

  const datesValid = areDatesValid(form);
  const perDayValid = isBetween(form.plays_per_day, 1, MAX_PLAYS_PER_DAY);
  const totalValid = isTotalValid(form);
  const windowProblem = windowError(form);
  const { window_start: start, window_end: end } = form;

  const handleSave = () =>
    save.mutate(
      { id: campaign?.id, data: formToCampaign(form, campaign?.enabled ?? true) },
      {
        onSuccess: onSaved,
        onError: (err) => reportHttpError(showError, err, "Failed to save the campaign"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="sm" fullWidth aria-labelledby={titleId}>
      <DialogTitle id={titleId}>{t(campaign ? "campaign_edit" : "campaign_add")}</DialogTitle>
      <DialogContent>
        <Box sx={{ display: "flex", flexDirection: "column", gap: 2, mt: 1 }}>
          <TextField
            autoFocus
            required
            size="small"
            label={t("name")}
            value={form.name}
            onChange={(e) => change({ name: e.target.value })}
            slotProps={MAX_TEXT}
          />
          <TextField
            required
            size="small"
            label={t("advertiser")}
            value={form.advertiser}
            onChange={(e) => change({ advertiser: e.target.value })}
            helperText={t("advertiser_hint")}
            slotProps={MAX_TEXT}
          />
          <Box sx={PAIR}>
            {(["starts_on", "ends_on"] as const).map((field) => (
              <TextField
                key={field}
                required
                type="date"
                size="small"
                label={t(field)}
                value={form[field]}
                onChange={(e) => change({ [field]: e.target.value })}
                error={field === "ends_on" && !datesValid}
                helperText={field === "ends_on" && !datesValid ? t("dates_invalid") : undefined}
                slotProps={SHRINK}
                sx={{ colorScheme: (theme) => theme.palette.mode }}
              />
            ))}
          </Box>
          <TextField
            required
            type="number"
            size="small"
            label={t("plays_per_day")}
            value={form.plays_per_day}
            onChange={(e) => change({ plays_per_day: e.target.value })}
            error={!perDayValid}
            helperText={perDayValid ? t("plays_per_day_hint") : t("number_range", { min: 1, max: MAX_PLAYS_PER_DAY })}
            slotProps={{ htmlInput: { min: 1, max: MAX_PLAYS_PER_DAY } }}
          />
          <DaysField days={form.days} onChange={(days) => change({ days })} />
          <Box>
            <Box sx={PAIR}>
              {(["window_start", "window_end"] as const).map((field) => (
                <TextField
                  key={field}
                  type="time"
                  size="small"
                  label={t(`tts-rules:${field}`)}
                  value={form[field]}
                  onChange={(e) => change({ [field]: e.target.value })}
                  error={!!windowProblem}
                  slotProps={SHRINK}
                />
              ))}
            </Box>
            <FormHelperText error={!!windowProblem}>
              {windowProblem
                ? t(`tts-rules:${windowProblem}`)
                : start > end
                  ? t("window_overnight", { start, end })
                  : t("window_hint")}
            </FormHelperText>
          </Box>
          <TextField
            type="number"
            size="small"
            label={t("total_plays")}
            value={form.total_plays}
            onChange={(e) => change({ total_plays: e.target.value })}
            error={!totalValid}
            helperText={totalValid ? t("total_plays_hint") : t("number_range", { min: 1, max: MAX_TOTAL_PLAYS })}
            slotProps={{ htmlInput: { min: 1, max: MAX_TOTAL_PLAYS } }}
          />
        </Box>
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!isCampaignValid(form) || save.isPending} onClick={handleSave}>
          {t(save.isPending ? "common:saving" : "common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
