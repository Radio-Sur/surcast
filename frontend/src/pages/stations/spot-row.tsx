import Close from "@mui/icons-material/Close";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Box from "@mui/material/Box";
import IconButton from "@mui/material/IconButton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useAuth } from "@/hooks/use-auth";
import { useUpdateSpot } from "@/hooks/use-campaigns";
import { formatBytes } from "@/lib/format-bytes";
import { reportHttpError } from "@/lib/report-error";
import { spotUrl } from "@/lib/services/campaigns";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Spot } from "@/types/campaigns";
import { AudioPlayer } from "./audio-player";

export function SpotRow({
  stationId,
  campaignId,
  spot,
  playing,
  onPlay,
  onEdit,
  onDelete,
}: {
  stationId: string;
  campaignId: string;
  spot: Spot;
  playing: boolean;
  onPlay: (spotId: string | null) => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation(["campaigns", "common"]);
  const { token } = useAuth();
  const { showError } = useSnackbar();
  const updateSpot = useUpdateSpot(stationId, campaignId);
  const { id, name } = spot;
  const enabled = updateSpot.isPending ? !!updateSpot.variables.data.enabled : spot.enabled;
  const details = [
    fmt(Math.max(1, Math.round(spot.duration_ms / 1000))),
    formatBytes(spot.file_size),
    t("weight_value", { weight: spot.weight }),
  ];

  return (
    <Box component="li" aria-label={name} sx={{ py: 0.75, borderTop: 1, borderColor: "divider" }}>
      <Box sx={{ display: "flex", alignItems: "center", gap: { xs: 0.25, sm: 1 } }}>
        <IconButton
          color="primary"
          aria-label={t(playing ? "spot_stop" : "spot_play", { name })}
          onClick={() => onPlay(playing ? null : id)}
        >
          {playing ? <Close /> : <PlayArrow />}
        </IconButton>
        <Box sx={{ flex: 1, minWidth: 0, opacity: enabled ? 1 : 0.6 }}>
          <Typography variant="body2" sx={{ fontWeight: 500, overflowWrap: "anywhere" }}>
            {name}
          </Typography>
          <Typography variant="caption" color="text.secondary">
            {details.join(" · ")}
          </Typography>
        </Box>
        <Switch
          checked={enabled}
          disabled={updateSpot.isPending}
          onChange={(e) =>
            updateSpot.mutate(
              { id, data: { enabled: e.target.checked } },
              { onError: (err) => reportHttpError(showError, err, "Failed to switch the spot") },
            )
          }
          slotProps={{ input: { "aria-label": t("spot_enabled", { name }) } }}
        />
        <RowActionsMenu
          actions={[
            { label: t("common:edit"), icon: <Edit fontSize="small" />, onClick: onEdit },
            { label: t("common:delete"), icon: <Delete fontSize="small" />, destructive: true, onClick: onDelete },
          ]}
        />
      </Box>
      {playing && <AudioPlayer url={spotUrl(stationId, campaignId, id, token)} failedMessage={t("spot_failed")} />}
    </Box>
  );
}
