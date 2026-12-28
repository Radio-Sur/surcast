import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";

/** Each artist as a link to their songs in the library. `max` of them are shown until somebody asks for the rest. */
export function ArtistChips({
  artists,
  max = Number.POSITIVE_INFINITY,
  onFollow,
}: {
  artists: string[];
  max?: number;
  onFollow?: () => void;
}) {
  const { t } = useTranslation("artists");
  const [expanded, setExpanded] = useState(false);
  const shown = expanded ? artists : artists.slice(0, max);
  const hidden = artists.slice(shown.length);

  return (
    <Box sx={{ display: "flex", flexWrap: "wrap", gap: 0.5, minWidth: 0 }}>
      {shown.map((name) => (
        <Chip
          key={name}
          component={Link}
          to={`/songs?${new URLSearchParams({ artist: name })}`}
          clickable
          size="small"
          variant="outlined"
          label={name}
          aria-label={t("songs_by", { name })}
          onClick={onFollow}
        />
      ))}
      {hidden.length > 0 && (
        <Chip
          size="small"
          label={`+${hidden.length}`}
          title={hidden.join("\n")}
          aria-label={t("show_more", { names: hidden.join(", ") })}
          onClick={() => setExpanded(true)}
        />
      )}
    </Box>
  );
}
