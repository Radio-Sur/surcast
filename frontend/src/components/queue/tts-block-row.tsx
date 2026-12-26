import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import AutoMode from "@mui/icons-material/AutoMode";
import CheckCircleOutlined from "@mui/icons-material/CheckCircleOutlined";
import Delete from "@mui/icons-material/Delete";
import ErrorOutlined from "@mui/icons-material/ErrorOutlined";
import Refresh from "@mui/icons-material/Refresh";
import Schedule from "@mui/icons-material/Schedule";
import Box from "@mui/material/Box";
import ButtonBase from "@mui/material/ButtonBase";
import Checkbox from "@mui/material/Checkbox";
import Chip from "@mui/material/Chip";
import CircularProgress from "@mui/material/CircularProgress";
import { alpha } from "@mui/material/styles";
import Tooltip from "@mui/material/Tooltip";
import Typography from "@mui/material/Typography";
import { type ReactNode, useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useAuth } from "@/hooks/use-auth";
import { useRegenerateTtsBlock } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { QueueItem } from "@/types";
import type { TtsBlockStatus, TtsProvider } from "@/types/tts";
import { fmt, GripDots } from "./";
import { QueueCover } from "./queue-cover";
import { gluedTo } from "./queue-utils";

const PROVIDER_NAMES: Record<TtsProvider, string> = { elevenlabs: "ElevenLabs", edge: "Edge TTS", gtts: "gTTS" };

const STATUS_ICONS: Record<TtsBlockStatus, ReactNode> = {
  pending: <Schedule sx={{ fontSize: 14 }} />,
  rendering: <CircularProgress size={12} color="inherit" />,
  ready: <CheckCircleOutlined color="success" sx={{ fontSize: 14 }} />,
  failed: <ErrorOutlined sx={{ fontSize: 14 }} />,
};

interface TtsBlockRowProps {
  block: QueueItem;
  dimmed?: boolean;
  selected?: boolean;
  onToggleSelect?: () => void;
  /** Without it the row is read-only. */
  onDelete?: (itemId: string) => void;
}

export function TtsBlockRow({
  block,
  dimmed,
  selected,
  onToggleSelect,
  onDelete,
  glued,
  dragHandleProps,
}: TtsBlockRowProps & {
  /** Part of a draggable song: keeps its columns aligned with the song's. */
  glued?: boolean;
  dragHandleProps?: Record<string, unknown>;
}) {
  const { t } = useTranslation();
  const { user } = useAuth();
  const { showError } = useSnackbar();
  const regenerate = useRegenerateTtsBlock(block.station_id);
  const [expanded, setExpanded] = useState(false);

  const tts = block.tts;
  if (!tts) return null;

  const failed = tts.status === "failed";
  const status = [
    t(`tts-rules:status_${tts.status}`),
    tts.status === "ready" && tts.provider && PROVIDER_NAMES[tts.provider],
    failed && tts.error,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <Box
      sx={{
        display: "flex",
        alignItems: "center",
        gap: { xs: 0.25, sm: 1 },
        px: { xs: 0.5, sm: 1.25 },
        py: { xs: 1, sm: 0.75 },
        minWidth: 0,
        opacity: dimmed ? 0.5 : 1,
        bgcolor: (theme) => alpha(theme.palette.info.main, 0.08),
        boxShadow: (theme) => `inset 3px 0 0 ${theme.palette.info.main}`,
        "&:hover": { bgcolor: (theme) => alpha(theme.palette.info.main, 0.16) },
        "& > .MuiIconButton-root": {
          p: "5px",
          flexShrink: 0,
          color: "text.secondary",
          "& svg": { fontSize: 20 },
        },
        "& > .MuiCheckbox-root": { p: { xs: 0.5, sm: 1.125 }, flexShrink: 0 },
      }}
    >
      {onToggleSelect && (
        <Checkbox
          size="small"
          checked={!!selected}
          onChange={onToggleSelect}
          slotProps={{ input: { "aria-label": block.title } }}
        />
      )}
      {glued && <Box sx={{ width: { xs: 60, sm: 78 }, flexShrink: 0 }} />}
      {dragHandleProps && (
        <Box
          {...dragHandleProps}
          aria-label={t("tts-rules:drag", { name: block.title })}
          sx={{
            cursor: "grab",
            touchAction: "none",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            width: 32,
            minHeight: 44,
            flexShrink: 0,
            color: "text.secondary",
            "&:hover": { color: "text.primary" },
          }}
        >
          <GripDots />
        </Box>
      )}
      <Box sx={{ display: { xs: "none", sm: "block" }, minWidth: 24 }} />
      <Box
        sx={{
          flex: 1,
          minWidth: 0,
          ml: { xs: 0, sm: 3 },
          display: "flex",
          alignItems: "center",
          gap: { xs: 0.75, sm: 1.5 },
        }}
      >
        <QueueCover item={block} />
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Box sx={{ display: "flex", alignItems: "center", gap: 0.75, minWidth: 0 }}>
            <Typography variant="body2" noWrap title={block.title} sx={{ fontWeight: 500 }}>
              {block.title}
            </Typography>
            {gluedTo(block) && (
              <Tooltip title={t("tts-rules:auto_hint")}>
                <Chip
                  icon={<AutoMode />}
                  label={t("tts-rules:auto")}
                  size="small"
                  variant="outlined"
                  color="info"
                  tabIndex={0}
                  sx={{ height: 18, fontSize: 11, flexShrink: 0, "& .MuiChip-icon": { fontSize: 13 } }}
                />
              </Tooltip>
            )}
          </Box>
          <ButtonBase
            disabled={!tts.text && !tts.error}
            aria-expanded={expanded}
            onClick={() => setExpanded(!expanded)}
            sx={{ display: "block", width: "100%", textAlign: "left", borderRadius: 0.5 }}
          >
            {tts.text && (
              <Typography
                variant="caption"
                noWrap={!expanded}
                sx={{ display: "block", ...(expanded && { whiteSpace: "pre-wrap", wordBreak: "break-word" }) }}
              >
                {tts.text}
              </Typography>
            )}
            <Typography
              variant="caption"
              color={failed ? "error" : "text.secondary"}
              sx={{ display: "flex", alignItems: "center", gap: 0.5, minWidth: 0 }}
            >
              {STATUS_ICONS[tts.status]}
              <Box
                component="span"
                sx={
                  expanded
                    ? { minWidth: 0, wordBreak: "break-word" }
                    : { minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }
                }
              >
                {status}
              </Box>
            </Typography>
          </ButtonBase>
        </Box>
      </Box>
      {block.duration > 0 && (
        <Typography variant="caption" color="text.secondary" sx={{ flexShrink: 0 }}>
          {fmt(block.duration)}
        </Typography>
      )}
      {onDelete && (
        <RowActionsMenu
          actions={[
            // Demo accounts may not generate speech.
            ...(user?.role === "demo"
              ? []
              : [
                  {
                    label: t("tts-rules:regenerate"),
                    icon: <Refresh fontSize="small" />,
                    disabled: regenerate.isPending || tts.status === "rendering",
                    onClick: () =>
                      regenerate.mutate(block.id, {
                        onError: (err) => reportHttpError(showError, err, "Failed to regenerate the TTS block"),
                      }),
                  },
                ]),
            {
              label: t("common:delete"),
              icon: <Delete fontSize="small" />,
              destructive: true,
              onClick: () => onDelete(block.id),
            },
          ]}
        />
      )}
    </Box>
  );
}

/** A block inserted by hand: drags like a song. */
export function SortableTtsBlockRow(props: TtsBlockRowProps) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: props.block.id });

  return (
    <Box
      ref={setNodeRef}
      style={{
        transform: CSS.Transform.toString(transform),
        transition,
        opacity: isDragging ? 0.5 : 1,
        zIndex: isDragging ? 10 : undefined,
        position: "relative",
      }}
    >
      <TtsBlockRow {...props} dragHandleProps={{ ...attributes, ...listeners }} />
    </Box>
  );
}
