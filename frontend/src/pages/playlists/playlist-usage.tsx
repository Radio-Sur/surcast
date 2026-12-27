import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { DAY_KEYS } from "@/pages/stations/use-rule-summary";
import type { PlaylistUsage, PlaylistUse } from "@/types";

/** Tells what deleting a playlist does to the stations that use it. Shows nothing when none does. */
export function PlaylistUsageWarning({ usage }: { usage: PlaylistUsage }) {
  const { t } = useTranslation();
  const { uses, hidden_stations } = usage;
  if (uses.length === 0 && hidden_stations === 0) return null;

  const describe = ({ kind, name, day_of_week, station_name }: PlaylistUse) => {
    const day = day_of_week === null ? "" : t(`schedule:day_${DAY_KEYS[day_of_week]}`);
    const details = [day, name].filter(Boolean).join(" ");
    return `${station_name}: ${t(`playlists:usage_kind_${kind}`)}${details && ` – ${details}`}`;
  };
  const groups = [
    { title: t("playlists:usage_deleted"), items: uses.filter((use) => use.deleted) },
    { title: t("playlists:usage_emptied"), items: uses.filter((use) => !use.deleted) },
  ];

  return (
    <Alert severity="warning" sx={{ mt: 2 }}>
      {groups.map(
        ({ title, items }) =>
          items.length > 0 && (
            <Box key={title} sx={{ mb: 1 }}>
              <Typography variant="body2" sx={{ fontWeight: 600 }}>
                {title}
              </Typography>
              <Box component="ul" sx={{ m: 0, pl: 2.5, maxHeight: 200, overflowY: "auto" }}>
                {items.map((use, index) => (
                  <li key={index}>{describe(use)}</li>
                ))}
              </Box>
            </Box>
          ),
      )}
      {hidden_stations > 0 && (
        <Typography variant="body2">{t("playlists:usage_hidden", { count: hidden_stations })}</Typography>
      )}
    </Alert>
  );
}
