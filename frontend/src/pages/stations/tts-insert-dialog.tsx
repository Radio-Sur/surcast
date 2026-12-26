import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useInsertTtsBlock } from "@/hooks/use-tts";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { QueueItem } from "@/types";
import type { TtsPlacement } from "@/types/tts";
import { TtsTemplateSelect } from "./tts-template-select";

export interface TtsInsertTarget {
  /** `null` inserts at the end of the queue. */
  song: QueueItem | null;
  placement: TtsPlacement;
}

export function TtsInsertDialog({
  stationId,
  target: { song, placement },
  onClose,
}: {
  stationId: string;
  target: TtsInsertTarget;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { showError } = useSnackbar();
  const insertBlock = useInsertTtsBlock(stationId);
  const [templateId, setTemplateId] = useState("");

  const handleInsert = () =>
    insertBlock.mutate(
      song ? { template_id: templateId, queue_item_id: song.id, placement } : { template_id: templateId },
      {
        onSuccess: onClose,
        onError: (err) => reportHttpError(showError, err, "Failed to insert the TTS block"),
      },
    );

  return (
    <Dialog open onClose={onClose} maxWidth="xs" fullWidth>
      <DialogTitle>{t("tts-rules:insert")}</DialogTitle>
      <DialogContent>
        <DialogContentText sx={{ mb: 2, overflowWrap: "anywhere" }}>
          {song ? t(`tts-rules:insert_${placement}_song`, { title: song.title }) : t("tts-rules:insert_at_end")}
        </DialogContentText>
        <TtsTemplateSelect stationId={stationId} value={templateId} onChange={setTemplateId} />
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={!templateId || insertBlock.isPending} onClick={handleInsert}>
          {insertBlock.isPending ? t("common:adding") : t("common:add")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
