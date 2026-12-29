import ExpandMore from "@mui/icons-material/ExpandMore";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import Checkbox from "@mui/material/Checkbox";
import FormGroup from "@mui/material/FormGroup";
import Typography from "@mui/material/Typography";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import { formatBytes } from "@/lib/format-bytes";
import type { AzuracastStation } from "@/types/azuracast";
import { CheckOption } from "./check-option";
import { MediaFields } from "./media-fields";
import { PlaylistFields } from "./playlist-fields";
import { hasPart, isWhole, mediaAmount, PARTS, type Part, type StationChoice } from "./selection";
import { useAmountText } from "./use-amount-text";

function useStationSummary(station: AzuracastStation, choice: StationChoice) {
  const { t } = useTranslation("azuracast-selection");
  const amountText = useAmountText();
  if (!choice.chosen) return t("station_off");
  const media = mediaAmount(station, choice);
  const parts = PARTS.filter((part) => choice[part]).map((part) => t(`part_${part}_short`));
  return [
    media.songs > 0 ? amountText(media) : t("station_without_files"),
    choice.playlists.size > 0 && t("playlists", { count: choice.playlists.size }),
    parts.join(", "),
  ]
    .filter(Boolean)
    .join(" · ");
}

/** A collapsible section with everything that can be chosen of one station. */
export function StationFields({
  station,
  choice,
  defaultExpanded,
  onChange,
}: {
  station: AzuracastStation;
  choice: StationChoice;
  defaultExpanded: boolean;
  onChange: (change: Partial<StationChoice>) => void;
}) {
  const { t } = useTranslation("azuracast-selection");
  const id = useId();
  const summary = useStationSummary(station, choice);
  const disabled = !choice.chosen;

  const partHint = (part: Part) => {
    if (!hasPart(station, part)) return t("part_missing");
    if (part === "settings") return t("part_settings_hint");
    return t(`part_${part}_count`, { count: station[part], size: formatBytes(station.recordings_bytes) });
  };

  return (
    <Box sx={{ position: "relative" }}>
      {/* Not inside the summary, which is a button. */}
      <Checkbox
        checked={choice.chosen}
        indeterminate={choice.chosen && !isWhole(station, choice)}
        onChange={(e) => onChange({ chosen: e.target.checked })}
        slotProps={{ input: { "aria-label": t("station_import", { name: station.name }) } }}
        sx={{ position: "absolute", top: 3, left: 6, zIndex: 1 }}
      />
      <Accordion
        variant="outlined"
        disableGutters
        defaultExpanded={defaultExpanded}
        slotProps={{ heading: { component: "h4" }, transition: { unmountOnExit: true } }}
        sx={{ borderRadius: 3, "&::before": { display: "none" } }}
      >
        <AccordionSummary expandIcon={<ExpandMore />} id={`${id}-title`} aria-controls={`${id}-content`} sx={{ pl: 7 }}>
          <Box
            component="span"
            sx={{ display: "flex", flexWrap: "wrap", alignItems: "baseline", columnGap: 1.5, minWidth: 0 }}
          >
            <Typography component="span" sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>
              {station.name}
            </Typography>
            <Typography component="span" variant="body2" color="text.secondary">
              {summary}
            </Typography>
          </Box>
        </AccordionSummary>
        <AccordionDetails sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
          <FormGroup
            sx={{
              display: "grid",
              gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "repeat(2, minmax(0, 1fr))" },
              columnGap: 2,
            }}
          >
            {PARTS.map((part) => (
              <CheckOption
                key={part}
                label={t(`part_${part}`)}
                hint={partHint(part)}
                checked={choice[part]}
                disabled={disabled || !hasPart(station, part)}
                onChange={(checked) => {
                  const change: Partial<Record<Part, boolean>> = { [part]: checked };
                  onChange(change);
                }}
              />
            ))}
          </FormGroup>
          <MediaFields station={station} choice={choice} disabled={disabled} onChange={onChange} />
          {station.playlists.length > 0 && (
            <PlaylistFields
              playlists={station.playlists}
              chosen={choice.playlists}
              disabled={disabled}
              onChange={(playlists) => onChange({ playlists })}
            />
          )}
        </AccordionDetails>
      </Accordion>
    </Box>
  );
}
