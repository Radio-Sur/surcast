import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RangeToggle } from "@/components/listeners/range-toggle";
import { usePermissions } from "@/hooks/use-permissions";
import { useLiveStation } from "@/providers/live-provider";
import type { ListenerRange } from "@/types";
import { ListenersView } from "./stats/listeners-view";
import { PlayedView } from "./stats/played-view";
import { TopView } from "./stats/top-view";

const VIEWS = ["listeners", "played", "top"] as const;
type View = (typeof VIEWS)[number];

/** The statistics tab of a station. */
export function ListenersTab({ stationId }: { stationId: string }) {
  const { t } = useTranslation("stats");
  // Demo accounts may read the listener chart, but not the history and the reports.
  const { isDemo } = usePermissions();
  const { listeners } = useLiveStation(stationId);
  const [view, setView] = useState<View>("listeners");
  const [range, setRange] = useState<ListenerRange>("7d");

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent
        sx={{
          display: "flex",
          flexDirection: "column",
          gap: 3,
          p: { xs: 1.5, sm: 4 },
          "&:last-child": { pb: { xs: 3, sm: 4 } },
        }}
      >
        <Box sx={{ display: "flex", alignItems: "baseline", flexWrap: "wrap", columnGap: 2 }}>
          <Typography variant="h6">{t("title")}</Typography>
          {listeners && (
            <Typography variant="body2" color="text.secondary">
              {t("connections_now", { count: listeners.online ? listeners.listeners : 0 })}
            </Typography>
          )}
        </Box>

        <Box sx={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: 1.5 }}>
          {!isDemo && (
            <ToggleButtonGroup
              size="small"
              exclusive
              color="primary"
              value={view}
              aria-label={t("view")}
              onChange={(_, value: View | null) => {
                if (value) setView(value);
              }}
            >
              {VIEWS.map((name) => (
                <ToggleButton key={name} value={name}>
                  {t(`view_${name}`)}
                </ToggleButton>
              ))}
            </ToggleButtonGroup>
          )}
          {view !== "played" && <RangeToggle value={range} onChange={setRange} />}
        </Box>

        {view === "listeners" && <ListenersView stationId={stationId} range={range} showReport={!isDemo} />}
        {view === "played" && <PlayedView stationId={stationId} />}
        {view === "top" && <TopView stationId={stationId} range={range} />}
      </CardContent>
    </Card>
  );
}
