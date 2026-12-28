import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { useAdBreaks, useDeleteAdBreak, useSaveAdBreak } from "@/hooks/use-campaigns";
import { useJingleSets } from "@/hooks/use-jingles";
import { useTtsTemplateOptions } from "@/hooks/use-tts";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AdBreak } from "@/types/campaigns";
import { AdBreakDialog } from "./ad-break-dialog";
import { ruleData, toInput } from "./rule-form";
import { TabCard } from "./tab-card";
import { useDaysText } from "./use-rule-summary";

/** When advertising is on air. */
export function AdBreaks({ stationId }: { stationId: string }) {
  const { t, i18n } = useTranslation(["campaigns", "tts-rules", "common"]);
  const { showError } = useSnackbar();
  const { data: breaks, error } = useAdBreaks(stationId);
  const { data: sets } = useJingleSets(stationId);
  const { data: templates } = useTtsTemplateOptions(stationId);
  const save = useSaveAdBreak(stationId);
  const remove = useDeleteAdBreak(stationId);
  const describeDays = useDaysText();
  const [editing, setEditing] = useState<AdBreak | "new" | null>(null);
  const [deleting, setDeleting] = useState<AdBreak | null>(null);

  const list = new Intl.ListFormat(i18n.language, { type: "conjunction" });
  const nameOf = (adBreak: AdBreak) => adBreak.name || t("break_fallback");
  const setName = (id: string) => sets?.find((set) => set.id === id)?.name ?? "…";
  const templateName = (id: string) => templates?.find((template) => template.id === id)?.name ?? "…";

  const describeTime = ({ every_minutes, times, days }: AdBreak) => {
    const when =
      every_minutes !== null
        ? t("tts-rules:summary_every_minutes", { count: every_minutes })
        : t("tts-rules:summary_schedule", { times: list.format(times.map(toInput)) });
    return [when, describeDays(days)].filter(Boolean).join(", ");
  };
  const describeContent = (adBreak: AdBreak) =>
    [
      t("break_max", { duration: fmt(adBreak.max_seconds) }),
      adBreak.opening_set_id && t("break_opening", { set: setName(adBreak.opening_set_id) }),
      adBreak.opening_template_id && t("break_opening_speech", { template: templateName(adBreak.opening_template_id) }),
      adBreak.closing_template_id && t("break_closing_speech", { template: templateName(adBreak.closing_template_id) }),
      adBreak.closing_set_id && t("break_closing", { set: setName(adBreak.closing_set_id) }),
    ]
      .filter(Boolean)
      .join(" · ");

  const setEnabled = (adBreak: AdBreak, enabled: boolean) =>
    save.mutate(
      { id: adBreak.id, data: { ...ruleData(adBreak), enabled } },
      { onError: (err) => reportHttpError(showError, err, "Failed to switch the ad break") },
    );

  const handleDelete = (adBreak: AdBreak) =>
    remove.mutate(adBreak.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the ad break"),
    });

  const renderBreak = (adBreak: AdBreak) => {
    const name = nameOf(adBreak);
    const saving = save.isPending && save.variables.id === adBreak.id;
    return (
      <Box
        component="li"
        key={adBreak.id}
        aria-label={name}
        sx={{
          display: "flex",
          alignItems: "center",
          gap: { xs: 0.5, sm: 1.5 },
          px: { xs: 0.5, sm: 1.5 },
          py: 1.25,
          border: 1,
          borderColor: "divider",
          borderRadius: 2,
        }}
      >
        <Switch
          checked={saving ? save.variables.data.enabled : adBreak.enabled}
          disabled={save.isPending}
          onChange={(e) => setEnabled(adBreak, e.target.checked)}
          slotProps={{ input: { "aria-label": t("break_enabled", { name }) } }}
          sx={{ flexShrink: 0 }}
        />
        <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere", opacity: adBreak.enabled ? 1 : 0.6 }}>
          <Typography variant="body2" sx={{ fontWeight: 600 }}>
            {name}
          </Typography>
          <Typography variant="body2">{describeTime(adBreak)}</Typography>
          <Typography variant="caption" color="text.secondary" component="div">
            {describeContent(adBreak)}
          </Typography>
        </Box>
        <IconButton size="small" aria-label={t("break_edit_named", { name })} onClick={() => setEditing(adBreak)}>
          <Edit fontSize="small" />
        </IconButton>
        <IconButton
          size="small"
          color="error"
          aria-label={t("break_delete_named", { name })}
          onClick={() => setDeleting(adBreak)}
        >
          <Delete fontSize="small" />
        </IconButton>
      </Box>
    );
  };

  return (
    <TabCard
      title={t("breaks_title")}
      hint={t("breaks_hint")}
      action={
        <Button size="small" variant="contained" startIcon={<Add />} onClick={() => setEditing("new")}>
          {t("break_add")}
        </Button>
      }
    >
      {!breaks ? (
        error ? (
          <Alert severity="error">{serverMessage(error)}</Alert>
        ) : (
          <Skeleton variant="rounded" height={80} />
        )
      ) : breaks.length === 0 ? (
        <Box sx={{ py: 4, textAlign: "center", color: "text.secondary" }}>
          <Typography>{t("breaks_empty")}</Typography>
          <Typography variant="body2">{t("breaks_empty_hint")}</Typography>
        </Box>
      ) : (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
          {breaks.map(renderBreak)}
        </Box>
      )}

      {editing && (
        <AdBreakDialog
          stationId={stationId}
          adBreak={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
        />
      )}
      {deleting && (
        <ConfirmDialog
          title={t("break_delete_title")}
          message={t("break_delete_message", { name: nameOf(deleting) })}
          confirmLabel={t(remove.isPending ? "common:deleting" : "common:delete")}
          pending={remove.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </TabCard>
  );
}
