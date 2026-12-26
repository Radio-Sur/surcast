import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import Delete from "@mui/icons-material/Delete";
import MoreVert from "@mui/icons-material/MoreVert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import Menu from "@mui/material/Menu";
import MenuItem from "@mui/material/MenuItem";
import Typography from "@mui/material/Typography";
import type React from "react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { QueueItem } from "@/types";
import type { TtsPlacement } from "@/types/tts";
import { fmt, GripDots } from "./";
import { insertTtsItems } from "./insert-tts-items";
import { QueueCover } from "./queue-cover";

export function QueueRow({
  song,
  index,
  selected,
  onToggleSelect,
  onDelete,
  onMoveToTop,
  onInsertTts,
  renderActions,
  before,
  after,
}: {
  song: QueueItem;
  index: number;
  selected?: boolean;
  onToggleSelect?: () => void;
  onDelete: () => void;
  onMoveToTop: () => void;
  onInsertTts?: (song: QueueItem, placement: TtsPlacement) => void;
  renderActions?: (closeMenu: () => void) => React.ReactNode;
  /** Rows glued to this one; they are dragged along. */
  before?: React.ReactNode;
  after?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const [menuAnchor, setMenuAnchor] = useState<HTMLElement | null>(null);
  const [deleteOpen, setDeleteOpen] = useState(false);

  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: song.id });

  const style = {
    transform: CSS.Transform.toString(transform),
    transition,
    opacity: isDragging ? 0.5 : 1,
    zIndex: isDragging ? 10 : undefined,
    position: "relative" as const,
  };

  return (
    <Box ref={setNodeRef} style={style}>
      {before}
      <Box
        sx={{
          display: "flex",
          alignItems: "center",
          gap: { xs: 0.25, sm: 1 },
          px: { xs: 0.5, sm: 1.25 },
          py: { xs: 1, sm: 0.75 },
          minWidth: 0,
          "& > .MuiIconButton-root": { flexShrink: 0 },
          "& > .MuiCheckbox-root": { p: { xs: 0.5, sm: 1.125 }, flexShrink: 0 },
          borderRadius: 2,
          "&:hover": { bgcolor: "action.hover" },
        }}
      >
        <Checkbox
          size="small"
          checked={!!selected}
          onChange={() => onToggleSelect?.()}
          onClick={(e) => e.stopPropagation()}
        />
        <IconButton
          size="small"
          {...attributes}
          {...listeners}
          sx={{ cursor: "grab", touchAction: "none", width: 32, height: 32 }}
        >
          <Box sx={{ display: "flex", transform: "translateX(-1px)" }}>
            <GripDots />
          </Box>
        </IconButton>
        <Typography
          variant="body2"
          sx={{ display: { xs: "none", sm: "block" }, minWidth: 24, textAlign: "right", color: "text.secondary" }}
        >
          {index + 1}
        </Typography>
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
          <QueueCover item={song} />
          <Box sx={{ flex: 1, minWidth: 0 }}>
            <Typography variant="body2" noWrap title={song.title} sx={{ fontWeight: 500 }}>
              {song.title}
            </Typography>
            <Typography
              variant="caption"
              component="div"
              noWrap
              color="text.secondary"
              title={`${song.artist} · ${song.album}`}
            >
              {song.artist || t("common:unknown_artist")}
              {song.album ? ` · ${song.album}` : ""}
            </Typography>
          </Box>
        </Box>
        <Typography variant="caption" color="text.secondary" sx={{ display: { xs: "none", sm: "block" } }}>
          {song.duration > 0 ? fmt(song.duration) : t("common:duration_unknown")}
        </Typography>
        <IconButton
          size="small"
          onClick={(e) => {
            e.stopPropagation();
            setMenuAnchor(e.currentTarget);
          }}
          sx={{ color: "text.secondary" }}
        >
          <MoreVert fontSize="small" />
        </IconButton>
        <Menu anchorEl={menuAnchor} open={!!menuAnchor} onClose={() => setMenuAnchor(null)}>
          {renderActions?.(() => setMenuAnchor(null))}
          {onInsertTts &&
            insertTtsItems(t, (placement) => {
              setMenuAnchor(null);
              onInsertTts(song, placement);
            })}
          <MenuItem
            onClick={() => {
              setMenuAnchor(null);
              setDeleteOpen(true);
            }}
          >
            <Delete fontSize="small" sx={{ mr: 1 }} /> {t("common:delete")}
          </MenuItem>
          <MenuItem
            onClick={() => {
              setMenuAnchor(null);
              onMoveToTop();
            }}
          >
            {t("stations:move_to_top")}
          </MenuItem>
        </Menu>
        <Dialog open={deleteOpen} onClose={() => setDeleteOpen(false)}>
          <DialogTitle>{t("stations:queue_delete_song_title")}</DialogTitle>
          <DialogContent>
            <DialogContentText>{t("stations:queue_delete_song_message", { title: song.title })}</DialogContentText>
          </DialogContent>
          <DialogActions>
            <Button onClick={() => setDeleteOpen(false)}>{t("common:cancel")}</Button>
            <Button
              onClick={() => {
                setDeleteOpen(false);
                onDelete();
              }}
              color="error"
            >
              {t("common:delete")}
            </Button>
          </DialogActions>
        </Dialog>
      </Box>
      {after}
    </Box>
  );
}
