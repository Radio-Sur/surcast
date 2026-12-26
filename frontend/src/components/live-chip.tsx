import Mic from "@mui/icons-material/Mic";
import Chip from "@mui/material/Chip";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { fmt } from "@/components/queue/queue-utils";
import type { LiveStatus } from "@/types/live";

/** Marks a station whose DJ is on air. */
export function LiveChip() {
  const { t } = useTranslation();
  return (
    <Chip
      icon={<Mic />}
      label={t("stations:stream_status_live")}
      size="small"
      color="error"
      sx={{ fontWeight: 700, flexShrink: 0 }}
    />
  );
}

export function liveTime(elapsed: number) {
  return elapsed > 0 ? fmt(elapsed) : "0:00";
}

/** Who is on air, with what, and for how long. */
export function LiveSummary({ live, elapsed }: { live: LiveStatus; elapsed: number }) {
  return (
    <Typography variant="body2" sx={{ minWidth: 0, overflowWrap: "anywhere" }}>
      {[live.streamer_name, live.title, liveTime(elapsed)].filter(Boolean).join(" · ")}
    </Typography>
  );
}
