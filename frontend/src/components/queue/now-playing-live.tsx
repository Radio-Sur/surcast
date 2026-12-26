import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { LiveChip, liveTime } from "@/components/live-chip";
import type { LiveListeners } from "@/types";
import type { LiveStatus } from "@/types/live";
import { LiveListenersBadge } from "./live-listeners-badge";

/** Takes the place of the current song while a DJ is on air. */
export function NowPlayingLive({
  live,
  elapsed,
  listeners,
  onDisconnect,
}: {
  live: LiveStatus;
  elapsed: number;
  listeners?: LiveListeners | null;
  /** Missing when the account may not do it. */
  onDisconnect?: () => void;
}) {
  const { t } = useTranslation();

  return (
    <Box sx={{ mb: 2, p: 2, borderRadius: 2, bgcolor: "primary.main", color: "primary.contrastText" }}>
      <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 1 }}>
        <LiveChip />
        {listeners && <LiveListenersBadge listeners={listeners} />}
      </Box>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1.5, mt: 1.5 }}>
        <Box sx={{ flex: "1 1 160px", minWidth: 0 }}>
          <Typography variant="h6" noWrap title={live.streamer_name} sx={{ fontWeight: 700, lineHeight: 1.2 }}>
            {live.streamer_name}
          </Typography>
          {live.title && (
            <Typography variant="body2" noWrap title={live.title} sx={{ opacity: 0.8 }}>
              {live.title}
            </Typography>
          )}
        </Box>
        <Typography variant="body1" sx={{ fontWeight: 600, fontVariantNumeric: "tabular-nums" }}>
          {liveTime(elapsed)}
        </Typography>
        {onDisconnect && (
          <Button
            variant="outlined"
            size="small"
            onClick={onDisconnect}
            // The theme paints outlined buttons in the color of this card.
            sx={{ color: "inherit", borderColor: "currentColor" }}
          >
            {t("live:disconnect")}
          </Button>
        )}
      </Box>
    </Box>
  );
}
