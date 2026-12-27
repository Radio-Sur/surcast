import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import ExpandLess from "@mui/icons-material/ExpandLess";
import ExpandMore from "@mui/icons-material/ExpandMore";
import Box from "@mui/material/Box";
import ButtonBase from "@mui/material/ButtonBase";
import Chip from "@mui/material/Chip";
import LinearProgress from "@mui/material/LinearProgress";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useDeleteCampaign, useDeleteSpot, useSaveCampaign, useUploadSpot } from "@/hooks/use-campaigns";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Campaign, CampaignState, Spot } from "@/types/campaigns";
import { CampaignDialog } from "./campaign-dialog";
import { formatDay, switchedCampaign } from "./campaign-form";
import { UploadArea, useAudioUpload } from "./jingle-upload";
import { toInput } from "./rule-form";
import { SpotDialog } from "./spot-dialog";
import { SpotRow } from "./spot-row";
import { useDaysText } from "./use-rule-summary";

const STATE_COLORS = {
  planned: "info",
  running: "success",
  paused: "warning",
  ended: "default",
} as const satisfies Record<CampaignState, string>;

type Dialog = { kind: "edit-campaign" | "delete-campaign" } | { kind: "edit" | "delete"; spot: Spot };

export function CampaignCard({
  campaign,
  open,
  onToggle,
  playingId,
  onPlay,
}: {
  campaign: Campaign;
  open: boolean;
  onToggle: () => void;
  playingId: string | null;
  onPlay: (spotId: string | null) => void;
}) {
  const { t, i18n } = useTranslation(["campaigns", "common"]);
  const { showError } = useSnackbar();
  const contentId = useId();
  const describeDays = useDaysText();
  const { id, name, station_id: stationId, state, today, spots } = campaign;
  const save = useSaveCampaign(stationId);
  const deleteCampaign = useDeleteCampaign(stationId);
  const deleteSpot = useDeleteSpot(stationId, id);
  const { mutateAsync: uploadSpot } = useUploadSpot(stationId);
  const upload = useAudioUpload((request) => uploadSpot({ campaignId: id, ...request }));
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const close = () => setDialog(null);

  const enabled = save.isPending ? !!save.variables.data.enabled : campaign.enabled;
  const window =
    campaign.window_start && campaign.window_end
      ? `${toInput(campaign.window_start)}–${toInput(campaign.window_end)}`
      : "";
  const day = (value: string) => formatDay(value, i18n.language);
  const plan = [
    `${day(campaign.starts_on)} – ${day(campaign.ends_on)}`,
    t("per_day", { count: campaign.plays_per_day }),
    [describeDays(campaign.days), window].filter(Boolean).join(" "),
    campaign.total_plays !== null && t("total", { count: campaign.total_plays }),
  ]
    .filter(Boolean)
    .join(" · ");

  const setEnabled = (value: boolean) =>
    save.mutate(
      { id, data: switchedCampaign(campaign, value) },
      { onError: (err) => reportHttpError(showError, err, "Failed to switch the campaign") },
    );

  const handleDelete = () =>
    deleteCampaign.mutate(id, {
      onSuccess: close,
      onError: (err) => reportHttpError(showError, err, "Failed to delete the campaign"),
    });

  const handleDeleteSpot = (spot: Spot) => {
    if (playingId === spot.id) onPlay(null);
    deleteSpot.mutate(spot.id, {
      onSuccess: close,
      onError: (err) => reportHttpError(showError, err, "Failed to delete the spot"),
    });
  };

  return (
    <Box component="li" aria-label={name} sx={{ border: 1, borderColor: "divider", borderRadius: 2 }}>
      <Box sx={{ display: "flex", alignItems: "center", pr: 0.5 }}>
        <ButtonBase
          onClick={onToggle}
          aria-expanded={open}
          aria-controls={open ? contentId : undefined}
          sx={{
            flex: 1,
            minWidth: 0,
            justifyContent: "flex-start",
            textAlign: "left",
            gap: 1,
            px: { xs: 1, sm: 2 },
            py: 1.5,
            borderRadius: 2,
          }}
        >
          {open ? <ExpandLess fontSize="small" /> : <ExpandMore fontSize="small" />}
          <Box sx={{ flex: 1, minWidth: 0 }}>
            <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
              <Typography sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>{name}</Typography>
              <Chip size="small" variant="outlined" color={STATE_COLORS[state]} label={t(`state_${state}`)} />
            </Box>
            <Typography variant="body2" sx={{ overflowWrap: "anywhere" }}>
              {campaign.advertiser}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {plan}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {[today.planned > 0 && t("today", today), t("aired_total", { count: campaign.aired_total })]
                .filter(Boolean)
                .join(" · ")}
            </Typography>
            {today.planned > 0 && (
              <LinearProgress
                variant="determinate"
                color={today.aired >= today.planned ? "success" : "primary"}
                value={Math.min(100, (today.aired / today.planned) * 100)}
                aria-label={t("today", today)}
                sx={{ mt: 0.5, maxWidth: 320, borderRadius: 1 }}
              />
            )}
            {state !== "ended" && !spots.some((spot) => spot.enabled) && (
              <Typography variant="caption" component="div" sx={{ color: "warning.main" }}>
                {t("no_spots")}
              </Typography>
            )}
          </Box>
        </ButtonBase>
        <Switch
          checked={enabled}
          disabled={save.isPending}
          onChange={(e) => setEnabled(e.target.checked)}
          slotProps={{ input: { "aria-label": t("campaign_enabled", { name }) } }}
        />
        <RowActionsMenu
          actions={[
            {
              label: t("common:edit"),
              icon: <Edit fontSize="small" />,
              onClick: () => setDialog({ kind: "edit-campaign" }),
            },
            {
              label: t("common:delete"),
              icon: <Delete fontSize="small" />,
              destructive: true,
              onClick: () => setDialog({ kind: "delete-campaign" }),
            },
          ]}
        />
      </Box>

      {open && (
        <Box id={contentId} sx={{ px: { xs: 1, sm: 2 }, pb: 2, display: "flex", flexDirection: "column", gap: 1.5 }}>
          {spots.length === 0 ? (
            <Typography variant="body2" color="text.secondary">
              {t("spots_empty")}
            </Typography>
          ) : (
            <Box component="ul" sx={{ m: 0, p: 0, listStyle: "none" }}>
              {spots.map((spot) => (
                <SpotRow
                  key={spot.id}
                  stationId={stationId}
                  campaignId={id}
                  spot={spot}
                  playing={playingId === spot.id}
                  onPlay={onPlay}
                  onEdit={() => setDialog({ kind: "edit", spot })}
                  onDelete={() => setDialog({ kind: "delete", spot })}
                />
              ))}
            </Box>
          )}
          <UploadArea upload={upload} />
        </Box>
      )}

      {dialog?.kind === "edit-campaign" && (
        <CampaignDialog stationId={stationId} campaign={campaign} onSaved={close} onClose={close} />
      )}
      {dialog?.kind === "delete-campaign" && (
        <ConfirmDialog
          title={t("campaign_delete_title")}
          message={t("campaign_delete_message", { name })}
          confirmLabel={t(deleteCampaign.isPending ? "common:deleting" : "common:delete")}
          pending={deleteCampaign.isPending}
          onConfirm={handleDelete}
          onClose={close}
        />
      )}
      {dialog?.kind === "edit" && (
        <SpotDialog stationId={stationId} campaignId={id} spot={dialog.spot} onClose={close} />
      )}
      {dialog?.kind === "delete" && (
        <ConfirmDialog
          title={t("spot_delete_title")}
          message={t("spot_delete_message", { name: dialog.spot.name })}
          confirmLabel={t(deleteSpot.isPending ? "common:deleting" : "common:delete")}
          pending={deleteSpot.isPending}
          onConfirm={() => handleDeleteSpot(dialog.spot)}
          onClose={close}
        />
      )}
    </Box>
  );
}
