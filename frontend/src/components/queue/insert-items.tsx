import Campaign from "@mui/icons-material/Campaign";
import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import Box from "@mui/material/Box";
import MenuItem from "@mui/material/MenuItem";
import type { TFunction } from "i18next";
import type { QueueItem } from "@/types";
import type { BlockKind, Placement } from "@/types/blocks";

/** Asks for speech or a jingle beside a queue row. */
export type InsertHandler = (item: QueueItem, kind: BlockKind, placement: Placement) => void;

export function insertActions(t: TFunction, onInsert: (kind: BlockKind, placement: Placement) => void) {
  return (["tts", "jingle"] as const).flatMap((kind) => {
    const Icon = kind === "tts" ? RecordVoiceOver : Campaign;
    return (["before", "after"] as const).map((placement) => ({
      label: t(kind === "tts" ? `tts-rules:insert_${placement}` : `jingles:insert_${placement}`),
      icon: <Icon fontSize="small" />,
      onClick: () => onInsert(kind, placement),
    }));
  });
}

/** Row menu entries. An array, because MUI menus do not accept fragments. */
export function insertItems(t: TFunction, onInsert: (kind: BlockKind, placement: Placement) => void) {
  return insertActions(t, onInsert).map(({ label, icon, onClick }) => (
    <MenuItem
      key={label}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
    >
      <Box component="span" sx={{ display: "inline-flex", mr: 1 }}>
        {icon}
      </Box>
      {label}
    </MenuItem>
  ));
}
