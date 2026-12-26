import RecordVoiceOver from "@mui/icons-material/RecordVoiceOver";
import MenuItem from "@mui/material/MenuItem";
import type { TFunction } from "i18next";
import type { TtsPlacement } from "@/types/tts";

/** Row menu entries. An array, because MUI menus do not accept fragments. */
export function insertTtsItems(t: TFunction, onInsert: (placement: TtsPlacement) => void) {
  return (["before", "after"] as const).map((placement) => (
    <MenuItem
      key={placement}
      onClick={(e) => {
        e.stopPropagation();
        onInsert(placement);
      }}
    >
      <RecordVoiceOver fontSize="small" sx={{ mr: 1 }} /> {t(`tts-rules:insert_${placement}`)}
    </MenuItem>
  ));
}
