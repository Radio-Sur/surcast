import ArrowBack from "@mui/icons-material/ArrowBack";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { LiveChip, LiveSummary } from "@/components/live-chip";
import { usePermissions } from "@/hooks/use-permissions";
import type { Station } from "@/types";
import type { EmergencyStatus } from "@/types/emergency";
import type { LiveStatus } from "@/types/live";

interface Trouble {
  /** Playback has failed and is being started again. */
  recovering: boolean;
  /** Heard instead of the queue. */
  emergency: EmergencyStatus | null;
}

/** In place of whether the station plays. */
function TroubleChips({ recovering, emergency }: Trouble) {
  const { t } = useTranslation("emergency");
  return (
    <>
      {recovering && <Chip label={t("status_recovering")} size="small" color="error" sx={{ alignSelf: "center" }} />}
      {emergency && <Chip label={t("status_on")} size="small" color="warning" sx={{ alignSelf: "center" }} />}
    </>
  );
}

function TroubleSummary({ recovering, emergency }: Trouble) {
  const { t } = useTranslation("emergency");
  return (
    <Box sx={{ mt: 0.5 }}>
      {recovering && <Typography variant="body2">{t("recovering_hint")}</Typography>}
      {emergency && (
        <Typography variant="body2" sx={{ overflowWrap: "anywhere" }}>
          {t("on_hint", { song: [emergency.artist, emergency.title].filter(Boolean).join(" – ") })}
        </Typography>
      )}
    </Box>
  );
}

export function StationHeader({
  station,
  playing,
  live = null,
  elapsed = 0,
  recovering = false,
  emergency = null,
  operation,
  onBack,
  onToggle,
  onRestart,
  onEdit,
}: {
  station: Station;
  playing: boolean;
  /** The DJ on air, and for how long. */
  live?: LiveStatus | null;
  elapsed?: number;
  operation?: "starting" | "stopping" | "restarting" | null;
  onBack: () => void;
  onToggle: () => void;
  onRestart: () => void;
  onEdit: () => void;
} & Partial<Trouble>) {
  const { t } = useTranslation();
  const busy = !!operation;
  const troubled = recovering || emergency !== null;
  // A station in trouble is still started, so it can be stopped.
  const stoppable = playing || troubled;
  const { can, isDemo } = usePermissions();
  const canBroadcast = can("station.broadcast", station.id);

  return (
    <Box sx={{ display: "flex", alignItems: "center", gap: 1.5, flexWrap: "wrap" }}>
      <Button onClick={onBack} aria-label={t("common:go_back")} sx={{ minWidth: 40, p: 1 }} disabled={busy}>
        <ArrowBack />
      </Button>
      <Box sx={{ flex: { xs: "1 1 calc(100% - 80px)", md: 1 }, minWidth: 0 }}>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1.5, flexWrap: "wrap" }}>
          <Typography variant="h4" sx={{ lineHeight: 1.2, overflowWrap: "anywhere" }}>
            {station.name}
          </Typography>
          {live && !operation ? (
            <LiveChip />
          ) : troubled && !operation ? (
            <TroubleChips recovering={recovering} emergency={emergency} />
          ) : (
            <Chip
              label={
                operation
                  ? t(`stations:stream_${operation}`)
                  : playing
                    ? t("stations:stream_status_on_air")
                    : t("stations:stream_status_stopped")
              }
              size="small"
              color={playing ? "success" : "default"}
              variant={playing ? "filled" : "outlined"}
              sx={(theme) => ({
                alignSelf: "center",
                color: theme.palette.getContrastText(
                  playing ? theme.palette.success.light : theme.palette.background.paper,
                ),
                ...(playing && { bgcolor: theme.palette.success.light, fontWeight: 700 }),
              })}
            />
          )}
        </Box>
        <Typography variant="body2" color="text.secondary" sx={{ mt: 0.25 }}>
          {station.description || t("common:no_description")}
        </Typography>
        {live && (
          <Box sx={{ mt: 0.5 }}>
            <LiveSummary live={live} elapsed={elapsed} />
          </Box>
        )}
        {troubled && !live && <TroubleSummary recovering={recovering} emergency={emergency} />}
      </Box>
      {canBroadcast && (
        <>
          <Button
            variant="outlined"
            size="small"
            color={stoppable ? "error" : "success"}
            onClick={onToggle}
            disabled={busy}
            loading={operation === "starting" || operation === "stopping"}
          >
            {operation && operation !== "restarting"
              ? t(`stations:stream_${operation}`)
              : stoppable
                ? t("common:stop")
                : t("common:start")}
          </Button>
          <Button
            variant="outlined"
            size="small"
            onClick={onRestart}
            disabled={busy}
            loading={operation === "restarting"}
          >
            {operation === "restarting" ? t("stations:stream_restarting") : t("common:restart")}
          </Button>
        </>
      )}
      {can("station.settings", station.id) && (
        <Button variant="outlined" size="small" onClick={onEdit} disabled={busy || isDemo}>
          {t("common:edit")}
        </Button>
      )}
    </Box>
  );
}
