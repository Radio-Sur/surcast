import Alert from "@mui/material/Alert";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import ToggleButton from "@mui/material/ToggleButton";
import ToggleButtonGroup from "@mui/material/ToggleButtonGroup";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQueueJingle } from "@/hooks/use-jingles";
import { useInsertTtsBlock, useTtsTemplateOptions } from "@/hooks/use-tts";
import { ErrorCode } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { createDraft, isReadable, toRequest } from "@/pages/admin/tts/template-draft";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { QueueItem } from "@/types";
import type { BlockKind, BlockPosition, Placement } from "@/types/blocks";
import { type JingleChoice, JingleSelect } from "./jingle-select";
import { OneOffFields } from "./one-off-fields";
import { PlaybackFields } from "./playback-fields";
import { DEFAULT_PLAYBACK, formToPlayback, isPlaybackValid } from "./playback-form";
import { TtsTemplateSelect } from "./tts-template-select";

export interface InsertTarget {
  kind: BlockKind;
  /** `null`: at the end of the queue, or over what is on air at once. */
  item: QueueItem | null;
  placement: Placement;
}

type TextSource = "template" | "one_off";

/** Why an overlay cannot air at once, and what to do instead. */
function refusalOf(error: unknown) {
  if (!error) return null;
  const { code } = isHttpError(error);
  return code === ErrorCode.STREAM_NOT_PLAYING || code === ErrorCode.LIVE_ON_AIR ? code : null;
}

/** Adds speech or a jingle to the program by hand. */
export function InsertDialog({
  stationId,
  target: { kind, item, placement },
  onClose,
}: {
  stationId: string;
  target: InsertTarget;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation(["tts-rules", "jingles", "common"]);
  const { showError } = useSnackbar();
  const titleId = useId();
  const insertTts = useInsertTtsBlock(stationId);
  const queueJingle = useQueueJingle(stationId);
  const { data: templates } = useTtsTemplateOptions(kind === "tts" ? stationId : "");
  const [chosenSource, setChosenSource] = useState<TextSource | null>(null);
  const [templateId, setTemplateId] = useState("");
  const [draft, setDraft] = useState(() => createDraft(null, i18n.language));
  const [jingle, setJingle] = useState<JingleChoice | null>(null);
  const [playback, setPlayback] = useState({ ...DEFAULT_PLAYBACK, placement });

  const anchor = item ? "item" : "now";
  const { mode } = playback;
  const { isPending, error, reset } = kind === "tts" ? insertTts : queueJingle;
  const refusal = refusalOf(error);
  const source = chosenSource ?? (templates?.length === 0 ? "one_off" : "template");
  const isOneOff = kind === "tts" && source === "one_off";
  const hasText = isOneOff ? isReadable(draft) : templateId !== "";
  const chosen = kind === "tts" ? hasText : jingle !== null;

  const handleInsert = () => {
    const position: BlockPosition = {
      ...(item && { queue_item_id: item.id, placement: playback.placement }),
      ...(mode !== "insert" ? formToPlayback(playback) : playback.keep_in_recordings && { keep_in_recordings: true }),
    };
    const callbacks = {
      onSuccess: onClose,
      onError: (err: unknown) => {
        if (!refusalOf(err)) reportHttpError(showError, err, "Failed to add to the queue");
      },
    };
    if (isOneOff) insertTts.mutate({ one_off: toRequest(draft), ...position }, callbacks);
    else if (kind === "tts") insertTts.mutate({ template_id: templateId, ...position }, callbacks);
    else if (jingle) queueJingle.mutate({ ...jingle, ...position }, callbacks);
  };

  const describePlace = () => {
    if (mode === "overlay") return item ? t("insert_over_item", { title: item.title }) : t("insert_over_now");
    if (mode === "bridge") {
      return item ? t(`insert_bridge_${playback.placement}`, { title: item.title }) : t("insert_bridge_now");
    }
    return item
      ? t(`${kind === "tts" ? "tts-rules" : "jingles"}:insert_${playback.placement}_song`, { title: item.title })
      : t(kind === "tts" ? "tts-rules:insert_at_end" : "jingles:insert_at_end");
  };

  return (
    <Dialog
      open
      // A click beside the dialog must not throw a text away.
      onClose={(_, reason) => (reason === "backdropClick" && isOneOff && hasText ? undefined : onClose())}
      maxWidth="sm"
      fullWidth
      aria-labelledby={titleId}
    >
      <DialogTitle id={titleId}>{t(kind === "tts" ? "tts-rules:insert" : "jingles:insert")}</DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <DialogContentText sx={{ overflowWrap: "anywhere" }}>{describePlace()}</DialogContentText>
        {kind === "tts" ? (
          <>
            <ToggleButtonGroup
              exclusive
              fullWidth
              size="small"
              aria-label={t("source")}
              sx={{ "& .MuiToggleButton-root": { textTransform: "none" } }}
              value={source}
              onChange={(_, value: TextSource | null) => value && setChosenSource(value)}
            >
              <ToggleButton value="template">{t("source_template")}</ToggleButton>
              <ToggleButton value="one_off">{t("source_one_off")}</ToggleButton>
            </ToggleButtonGroup>
            {isOneOff ? (
              <OneOffFields
                draft={draft}
                onChange={(changes) => setDraft((previous) => ({ ...previous, ...changes }))}
              />
            ) : (
              <TtsTemplateSelect stationId={stationId} value={templateId} onChange={setTemplateId} />
            )}
          </>
        ) : (
          <JingleSelect stationId={stationId} onChange={setJingle} />
        )}
        <PlaybackFields
          clip={kind}
          anchor={anchor}
          form={playback}
          onChange={(patch) => {
            // The refusal was about the choice before.
            reset();
            setPlayback((previous) => ({ ...previous, ...patch }));
          }}
        />
        {refusal && <Alert severity="warning">{t(`refused_${refusal}`)}</Alert>}
      </DialogContent>
      <DialogActions>
        <Button onClick={onClose}>{t("common:cancel")}</Button>
        <Button
          variant="contained"
          disabled={!chosen || !isPlaybackValid(playback, anchor) || isPending}
          onClick={handleInsert}
        >
          {isPending ? t("common:adding") : mode === "overlay" && !item ? t("play_now") : t("common:add")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
