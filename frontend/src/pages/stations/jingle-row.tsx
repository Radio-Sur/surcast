import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import ArrowDownward from "@mui/icons-material/ArrowDownward";
import ArrowUpward from "@mui/icons-material/ArrowUpward";
import Close from "@mui/icons-material/Close";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import PlayArrow from "@mui/icons-material/PlayArrow";
import Box from "@mui/material/Box";
import IconButton from "@mui/material/IconButton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { fmt, GripDots } from "@/components/queue";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { ValidityChip } from "@/components/validity-chip";
import { useAuth } from "@/hooks/use-auth";
import { useUpdateJingle } from "@/hooks/use-jingles";
import { usePeriodText } from "@/hooks/use-period-text";
import { formatBytes } from "@/lib/format-bytes";
import { reportHttpError } from "@/lib/report-error";
import { jingleUrl } from "@/lib/services/jingles";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Jingle } from "@/types/jingles";
import { AudioPlayer } from "./audio-player";

export function JingleRow({
  stationId,
  jingle,
  playing,
  onPlay,
  onEdit,
  onDelete,
  onMove,
}: {
  stationId: string;
  jingle: Jingle;
  playing: boolean;
  onPlay: (jingleId: string | null) => void;
  onEdit: () => void;
  onDelete: () => void;
  /** Missing where the order does not matter; `null` for a direction without a neighbour. */
  onMove?: { up: (() => void) | null; down: (() => void) | null };
}) {
  const { t } = useTranslation(["jingles", "common"]);
  const { token } = useAuth();
  const { showError } = useSnackbar();
  const updateJingle = useUpdateJingle(stationId);
  const period = usePeriodText()(jingle);
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: jingle.id,
    disabled: !onMove,
  });
  const { id, name } = jingle;
  const enabled = updateJingle.isPending ? !!updateJingle.variables.data.enabled : jingle.enabled;

  return (
    <Box
      component="li"
      ref={setNodeRef}
      aria-label={name}
      style={{ transform: CSS.Transform.toString(transform), transition, opacity: isDragging ? 0.5 : 1 }}
      sx={{ py: 0.75, borderTop: 1, borderColor: "divider", position: "relative", zIndex: isDragging ? 1 : undefined }}
    >
      <Box sx={{ display: "flex", alignItems: "center", gap: { xs: 0.25, sm: 1 } }}>
        {onMove && (
          <Box
            {...attributes}
            {...listeners}
            aria-label={t("jingle_drag", { name })}
            sx={{
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              width: 32,
              minHeight: 44,
              flexShrink: 0,
              cursor: "grab",
              touchAction: "none",
              color: "text.secondary",
            }}
          >
            <GripDots />
          </Box>
        )}
        <IconButton
          color="primary"
          aria-label={t(playing ? "jingle_stop" : "jingle_play", { name })}
          onClick={() => onPlay(playing ? null : id)}
        >
          {playing ? <Close /> : <PlayArrow />}
        </IconButton>
        <Box sx={{ flex: 1, minWidth: 0, opacity: enabled ? 1 : 0.6 }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
            <Typography variant="body2" sx={{ fontWeight: 500, overflowWrap: "anywhere" }}>
              {name}
            </Typography>
            <ValidityChip dates={jingle} />
          </Box>
          <Typography variant="caption" color="text.secondary">
            {fmt(Math.max(1, Math.round(jingle.duration_ms / 1000)))} · {formatBytes(jingle.file_size)}
            {period && ` · ${period}`}
          </Typography>
        </Box>
        <Switch
          checked={enabled}
          disabled={updateJingle.isPending}
          onChange={(e) =>
            updateJingle.mutate(
              { id, data: { enabled: e.target.checked } },
              { onError: (err) => reportHttpError(showError, err, "Failed to switch the jingle") },
            )
          }
          slotProps={{ input: { "aria-label": t("jingle_enabled", { name }) } }}
        />
        <RowActionsMenu
          actions={[
            { label: t("common:edit"), icon: <Edit fontSize="small" />, onClick: onEdit },
            ...(onMove
              ? [
                  {
                    label: t("jingle_up"),
                    icon: <ArrowUpward fontSize="small" />,
                    disabled: !onMove.up,
                    onClick: () => onMove.up?.(),
                  },
                  {
                    label: t("jingle_down"),
                    icon: <ArrowDownward fontSize="small" />,
                    disabled: !onMove.down,
                    onClick: () => onMove.down?.(),
                  },
                ]
              : []),
            { label: t("common:delete"), icon: <Delete fontSize="small" />, destructive: true, onClick: onDelete },
          ]}
        />
      </Box>
      {playing && <AudioPlayer url={jingleUrl(stationId, id, token)} failedMessage={t("playback_failed")} />}
    </Box>
  );
}
