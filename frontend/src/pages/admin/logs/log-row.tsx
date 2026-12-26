import Box from "@mui/material/Box";
import ButtonBase from "@mui/material/ButtonBase";
import Chip from "@mui/material/Chip";
import { memo } from "react";
import { useTranslation } from "react-i18next";
import { CopyButton } from "@/components/copy-button";
import type { LogEntry, LogLevel } from "@/types/logs";

export const LEVEL_COLORS = {
  trace: "default",
  debug: "default",
  info: "info",
  warn: "warning",
  error: "error",
} as const satisfies Record<LogLevel, string>;

const asText = (value: unknown) => (typeof value === "string" ? value : JSON.stringify(value));

function Details({ entry, stationName }: { entry: LogEntry; stationName?: string }) {
  const { t, i18n } = useTranslation("logs");
  const time = new Date(entry.time).toLocaleString(i18n.language, { dateStyle: "full", timeStyle: "medium" });
  const { station_id, ...fields } = entry.fields;
  const rows = [
    [t("field_time"), time],
    [t("field_target"), entry.target],
    ...(station_id ? [[t("station"), stationName ?? asText(station_id)]] : []),
    [t("field_message"), entry.message],
    ...Object.entries(fields).map(([name, value]) => [name, asText(value)]),
  ];
  return (
    <Box sx={{ position: "relative", px: { xs: 1, sm: 2 }, py: 1, bgcolor: "action.hover" }}>
      <Box sx={{ position: "absolute", top: 4, right: 4 }}>
        <CopyButton text={JSON.stringify(entry, null, 2)} />
      </Box>
      <Box
        component="dl"
        sx={{
          display: "grid",
          gridTemplateColumns: { xs: "minmax(0, 1fr)", sm: "minmax(120px, max-content) minmax(0, 1fr)" },
          columnGap: 2,
          rowGap: { xs: 0, sm: 0.5 },
          m: 0,
          pr: 5,
        }}
      >
        {rows.map(([name, value]) => (
          <Box key={name} sx={{ display: "contents" }}>
            <Box component="dt" sx={{ color: "text.secondary", overflowWrap: "anywhere" }}>
              {name}
            </Box>
            <Box component="dd" sx={{ m: 0, mb: { xs: 1, sm: 0 }, whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
              {value}
            </Box>
          </Box>
        ))}
      </Box>
    </Box>
  );
}

export const LogRow = memo(function LogRow({
  entry,
  stationName,
  expanded,
  onToggle,
}: {
  entry: LogEntry;
  stationName?: string;
  expanded: boolean;
  onToggle: (id: number) => void;
}) {
  const { t, i18n } = useTranslation("logs");
  const time = new Date(entry.time).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "medium" });
  return (
    <Box
      component="li"
      sx={{
        borderBottom: 1,
        borderColor: "divider",
        fontFamily: "monospace",
        fontSize: 13,
        // Rows outside the view cost nothing to draw.
        contentVisibility: "auto",
        containIntrinsicSize: { xs: "auto 64px", md: "auto 34px" },
      }}
    >
      <ButtonBase
        aria-expanded={expanded}
        onClick={() => onToggle(entry.id)}
        sx={{
          display: "flex",
          flexWrap: { xs: "wrap", md: "nowrap" },
          justifyContent: "flex-start",
          alignItems: "center",
          columnGap: 1.5,
          rowGap: 0.25,
          width: "100%",
          minHeight: 33,
          px: { xs: 1, sm: 2 },
          py: 0.5,
          font: "inherit",
          textAlign: "left",
          "&:hover, &.Mui-focusVisible": { bgcolor: "action.hover" },
        }}
      >
        <Box component="span" sx={{ color: "text.secondary", flexShrink: 0 }}>
          {time}
        </Box>
        <Chip
          size="small"
          variant="outlined"
          color={LEVEL_COLORS[entry.level]}
          label={t(`name_${entry.level}`)}
          sx={{ flexShrink: 0, height: 20, minWidth: 84, fontSize: 12 }}
        />
        {stationName && (
          <Box
            component="span"
            sx={{
              flexShrink: 0,
              maxWidth: 160,
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              fontWeight: 600,
            }}
          >
            {stationName}
          </Box>
        )}
        <Box
          component="span"
          sx={{
            flex: { xs: "1 0 100%", md: "1 1 0" },
            minWidth: 0,
            overflow: "hidden",
            overflowWrap: "anywhere",
            display: "-webkit-box",
            WebkitBoxOrient: "vertical",
            WebkitLineClamp: { xs: "2", md: "1" },
          }}
        >
          {entry.message}
        </Box>
      </ButtonBase>
      {expanded && <Details entry={entry} stationName={stationName} />}
    </Box>
  );
});
