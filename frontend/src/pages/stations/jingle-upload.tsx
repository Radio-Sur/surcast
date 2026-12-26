import Close from "@mui/icons-material/Close";
import UploadFile from "@mui/icons-material/UploadFile";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import IconButton from "@mui/material/IconButton";
import LinearProgress from "@mui/material/LinearProgress";
import Typography from "@mui/material/Typography";
import { type ChangeEvent, type DragEvent, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useUploadJingle } from "@/hooks/use-jingles";
import { ErrorCode, errorMessage } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";

/** Some systems do not know the type of the rarer formats, only their extension. */
const ACCEPTED = "audio/*,.mp3,.wav,.ogg,.flac,.aac,.m4a,.wma,.opus";

interface UploadedFile {
  key: number;
  name: string;
  /** From 0 to 1; `null` while it waits for its turn. */
  fraction: number | null;
  error: string | null;
}

/**
 * Sends files one after another, each in a request of its own, so that every
 * one has its progress and one that fails does not take the others with it.
 */
export function useJingleUpload(stationId: string, setId: string) {
  const { mutateAsync } = useUploadJingle(stationId);
  const [files, setFiles] = useState<UploadedFile[]>([]);
  const nextKey = useRef(0);
  const queue = useRef(Promise.resolve());
  const abort = useRef(new AbortController());

  const remove = (key: number) => setFiles((previous) => previous.filter((file) => file.key !== key));
  const update = (key: number, patch: Partial<UploadedFile>) =>
    setFiles((previous) => previous.map((file) => (file.key === key ? { ...file, ...patch } : file)));

  const send = async (key: number, file: File, signal: AbortSignal) => {
    if (signal.aborted) return remove(key);
    update(key, { fraction: 0 });
    try {
      const { errors } = await mutateAsync({
        setId,
        file,
        signal,
        onProgress: (fraction) => update(key, { fraction }),
      });
      if (errors.length > 0) update(key, { error: errorMessage(errors[0].code, ErrorCode.UPLOAD_FAILED) });
      else remove(key);
    } catch (err) {
      const { code, message } = isHttpError(err);
      if (code === ErrorCode.REQUEST_CANCELLED) remove(key);
      else update(key, { error: message });
    }
  };

  const add = (added: File[]) => {
    const { signal } = abort.current;
    for (const file of added) {
      const key = nextKey.current++;
      setFiles((previous) => [...previous, { key, name: file.name, fraction: null, error: null }]);
      queue.current = queue.current.then(() => send(key, file, signal));
    }
  };

  const cancel = () => {
    abort.current.abort();
    abort.current = new AbortController();
  };

  return { files, add, cancel, dismiss: remove };
}

export function JingleUpload({
  upload: { files, add, cancel, dismiss },
}: {
  upload: ReturnType<typeof useJingleUpload>;
}) {
  const { t } = useTranslation(["jingles", "common"]);
  const [dragOver, setDragOver] = useState(false);
  const sending = files.some((file) => file.error === null);

  const handlePick = (event: ChangeEvent<HTMLInputElement>) => {
    add([...(event.target.files ?? [])]);
    // The same file can be chosen again after a failure.
    event.target.value = "";
  };
  const handleDrop = (event: DragEvent) => {
    event.preventDefault();
    setDragOver(false);
    add([...event.dataTransfer.files]);
  };

  const describe = ({ name, fraction }: UploadedFile) => {
    if (fraction === null) return t("upload_waiting", { name });
    // The server listens to the whole file before it answers.
    if (fraction >= 1) return t("upload_checking", { name });
    return t("upload_sending", { name, percent: Math.floor(fraction * 100) });
  };

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 1 }}>
      <Box
        data-testid="jingle-dropzone"
        onDragOver={(e) => {
          e.preventDefault();
          setDragOver(true);
        }}
        onDragLeave={() => setDragOver(false)}
        onDrop={handleDrop}
        sx={{
          display: "flex",
          flexDirection: { xs: "column", sm: "row" },
          alignItems: "center",
          justifyContent: "center",
          gap: 1.5,
          p: 2,
          border: "2px dashed",
          borderColor: dragOver ? "primary.main" : "divider",
          borderRadius: 2,
          bgcolor: dragOver ? "action.hover" : undefined,
          color: "text.secondary",
        }}
      >
        <Button component="label" variant="outlined" size="small" startIcon={<UploadFile />} sx={{ flexShrink: 0 }}>
          {t("upload")}
          <input type="file" accept={ACCEPTED} multiple hidden onChange={handlePick} aria-label={t("upload")} />
        </Button>
        <Typography variant="body2" sx={{ textAlign: "center" }}>
          {t("upload_hint")}
        </Typography>
      </Box>

      {files.map((file) =>
        file.error === null ? (
          <Box key={file.key} role="status">
            <Typography variant="body2" sx={{ mb: 0.5, overflowWrap: "anywhere" }}>
              {describe(file)}
            </Typography>
            <LinearProgress
              variant={file.fraction !== null && file.fraction >= 1 ? "indeterminate" : "determinate"}
              value={(file.fraction ?? 0) * 100}
            />
          </Box>
        ) : (
          <Alert
            key={file.key}
            severity="error"
            action={
              <IconButton size="small" color="inherit" aria-label={t("common:close")} onClick={() => dismiss(file.key)}>
                <Close fontSize="small" />
              </IconButton>
            }
          >
            {t("upload_failed", { name: file.name, reason: file.error })}
          </Alert>
        ),
      )}
      {sending && (
        <Button size="small" onClick={cancel} sx={{ alignSelf: "flex-end" }}>
          {t("upload_cancel")}
        </Button>
      )}
    </Box>
  );
}
