import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import AutoMode from "@mui/icons-material/AutoMode";
import CheckCircleOutlined from "@mui/icons-material/CheckCircleOutlined";
import Delete from "@mui/icons-material/Delete";
import ErrorOutlined from "@mui/icons-material/ErrorOutlined";
import Layers from "@mui/icons-material/Layers";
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
import type { QueueTts, TtsBlockStatus, TtsProvider } from "@/types/tts";
import { fmt, GripDots } from "./";
import { type InsertHandler, insertActions } from "./insert-items";
import { QueueCover } from "./queue-cover";
import { blockOf, describeJingle, isOverlay } from "./queue-utils";

const PROVIDER_NAMES: Record<TtsProvider, string> = { elevenlabs: "ElevenLabs", edge: "Edge TTS", gtts: "gTTS" };

const STATUS_ICONS: Record<TtsBlockStatus, ReactNode> = {
  pending: <Schedule sx={{ fontSize: 14 }} />,
  rendering: <CircularProgress size={12} color="inherit" />,
  ready: <CheckCircleOutlined color="success" sx={{ fontSize: 14 }} />,
  failed: <ErrorOutlined sx={{ fontSize: 14 }} />,
};

/** Hangs an overlay on the row above with a bent line. */
const OVERLAY_SX = {
  ml: { xs: 3, sm: 6 },
  position: "relative",
  borderRadius: 1.5,
  mb: 0.5,
  "&::before": {
    content: '""',
    position: "absolute",
    left: { xs: -14, sm: -20 },
    top: -4,
    width: { xs: 12, sm: 18 },
    height: "calc(50% + 4px)",
    borderLeft: 2,
    borderBottom: 2,
    borderColor: "text.disabled",
    borderBottomLeftRadius: 6,
  },
} as const;

/** Returns a function telling what part of the row underneath an overlay covers. */
export function useOverlayPlace() {
  const { t, i18n } = useTranslation("tts-rules");
  const number = new Intl.NumberFormat(i18n.language);
  return (overlay: QueueItem) => {
    const block = blockOf(overlay);
    if (block?.mode === "bridge") return t(block.anchor_item_id ? `row_bridge_${block.placement}` : "row_bridge_next");
    if (!block?.anchor_item_id) return t("row_over_air");
    return t(`row_over_${block.placement}`, { seconds: number.format(block.overlay_offset_ms / 1000) });
  };
}

/** Text and state of speech; a click shows the whole text. */
function SpeechDetails({ tts }: { tts: QueueTts }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const failed = tts.status === "failed";
  const status = [
    t(`tts-rules:status_${tts.status}`),
    tts.status === "ready" && tts.provider && PROVIDER_NAMES[tts.provider],
    failed && tts.error,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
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
  );
}

interface BlockRowProps {
  block: QueueItem;
  dimmed?: boolean;
  selected?: boolean;
  onToggleSelect?: () => void;
  /** Without it the row is read-only. */
  onDelete?: (itemId: string) => void;
  onInsert?: InsertHandler;
}

/** Speech or a jingle in the queue. An overlay is drawn as a part of the row above it. */
export function BlockRow({
  block,
  dimmed,
  selected,
  onToggleSelect,
  onDelete,
  onInsert,
  glued,
  onAir,
  dragHandleProps,
}: BlockRowProps & {
  /** Part of a draggable song: keeps its columns aligned with the song's. */
  glued?: boolean;
  /** What it belongs to is on air and not among the rows around it. */
  onAir?: boolean;
  dragHandleProps?: Record<string, unknown>;
}) {
  const { t } = useTranslation();
  const { user } = useAuth();
  const { showError } = useSnackbar();
  const regenerate = useRegenerateTtsBlock(block.station_id);
  const describePlace = useOverlayPlace();

  const { tts, jingle } = block;
  const overlay = isOverlay(block);
  const settings = blockOf(block);
  const adBreak = settings?.ad_break;
  const color = adBreak ? "warning" : jingle ? "secondary" : "info";
  const automatic = settings?.rule_id && settings.anchor_item_id;

  return (
    <Box
      data-overlay={overlay || undefined}
      sx={{
        display: "flex",
        alignItems: "center",
        gap: { xs: 0.25, sm: 1 },
        px: { xs: 0.5, sm: 1.25 },
        py: { xs: 1, sm: 0.75 },
        minWidth: 0,
        opacity: dimmed ? 0.5 : 1,
        bgcolor: (theme) => alpha(theme.palette[color].main, 0.08),
        ...(overlay ? OVERLAY_SX : { boxShadow: (theme) => `inset 3px 0 0 ${theme.palette[color].main}` }),
        "&:hover": { bgcolor: (theme) => alpha(theme.palette[color].main, 0.16) },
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
      {glued && !overlay && <Box sx={{ width: { xs: 60, sm: 78 }, flexShrink: 0 }} />}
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
      {!overlay && <Box sx={{ display: { xs: "none", sm: "block" }, minWidth: 24 }} />}
      <Box
        sx={{
          flex: 1,
          minWidth: 0,
          ml: { xs: 0, sm: overlay ? 0 : 3 },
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
            {automatic && (
              <Tooltip title={t("tts-rules:auto_hint")}>
                <Chip
                  icon={<AutoMode />}
                  label={t("tts-rules:auto")}
                  size="small"
                  variant="outlined"
                  color={color}
                  tabIndex={0}
                  sx={{ height: 18, fontSize: 11, flexShrink: 0, "& .MuiChip-icon": { fontSize: 13 } }}
                />
              </Tooltip>
            )}
            {adBreak && (
              <Tooltip title={t("campaigns:queue_ad_hint")}>
                <Chip
                  label={t("campaigns:queue_ad")}
                  size="small"
                  variant="outlined"
                  color={color}
                  tabIndex={0}
                  sx={{ height: 18, fontSize: 11, flexShrink: 0 }}
                />
              </Tooltip>
            )}
          </Box>
          {overlay && (
            <Typography variant="caption" sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
              <Layers sx={{ fontSize: 14 }} />
              {onAir ? t("tts-rules:row_over_air") : describePlace(block)}
            </Typography>
          )}
          {tts && <SpeechDetails tts={tts} />}
          {jingle && (
            <Typography variant="caption" component="div" noWrap color="text.secondary">
              {describeJingle(t, jingle)}
            </Typography>
          )}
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
            // Nothing can be put beside an overlay, which has no turn.
            // Nor inside of an ad break.
            ...(onInsert && !overlay && !adBreak
              ? insertActions(t, (kind, placement) => onInsert(block, kind, placement))
              : []),
            // Demo accounts may not generate speech.
            ...(!tts || user?.role === "demo"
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
export function SortableBlockRow({
  before,
  after,
  ...props
}: BlockRowProps & {
  /** Rows glued to this one; they are dragged along. */
  before?: ReactNode;
  after?: ReactNode;
}) {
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
      {before}
      <BlockRow {...props} dragHandleProps={{ ...attributes, ...listeners }} />
      {after}
    </Box>
  );
}
