import UploadFile from "@mui/icons-material/UploadFile";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import LinearProgress from "@mui/material/LinearProgress";
import Typography from "@mui/material/Typography";
import type { UseMutationResult } from "@tanstack/react-query";
import { type ChangeEvent, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ErrorCode } from "@/lib/error-codes";
import { isHttpError } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import type { FileUpload } from "@/lib/upload-file";
import { useSnackbar } from "@/providers/snackbar-provider";

interface Progress {
  name: string;
  fraction: number;
}

/** An upload that may take long. `uploaded` is shown afterwards, `failed` is for diagnostics. */
export function useFileUpload<T>(
  { mutate }: UseMutationResult<T, Error, FileUpload>,
  { uploaded, failed }: { uploaded: string; failed: string },
) {
  const { showError, showSnackbar } = useSnackbar();
  const abort = useRef<AbortController>(null);
  const [progress, setProgress] = useState<Progress | null>(null);

  const start = (file: File) => {
    const { name } = file;
    abort.current = new AbortController();
    setProgress({ name, fraction: 0 });
    mutate(
      { file, signal: abort.current.signal, onProgress: (fraction) => setProgress({ name, fraction }) },
      {
        onSuccess: () => showSnackbar(uploaded, "success"),
        onError: (error) => {
          if (isHttpError(error).code !== ErrorCode.REQUEST_CANCELLED) reportHttpError(showError, error, failed);
        },
        onSettled: () => setProgress(null),
      },
    );
  };

  return { start, progress, cancel: () => abort.current?.abort() };
}

export function UploadButton({
  label,
  accept,
  disabled,
  onPick,
}: {
  label: string;
  accept: string;
  disabled: boolean;
  onPick: (file: File) => void;
}) {
  const handlePick = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    // The same file can be chosen again after a failure.
    event.target.value = "";
    if (file) onPick(file);
  };
  return (
    <Button component="label" variant="outlined" startIcon={<UploadFile />} disabled={disabled}>
      {label}
      <input type="file" accept={accept} hidden onChange={handlePick} aria-label={label} />
    </Button>
  );
}

export function UploadProgress({ progress, onCancel }: { progress: Progress; onCancel: () => void }) {
  const { t } = useTranslation("common");
  const { name, fraction } = progress;
  // The server checks the file before it answers.
  const checking = fraction >= 1;
  return (
    <Box role="status" sx={{ display: "flex", alignItems: "center", gap: 2 }}>
      <Box sx={{ flex: 1, minWidth: 0 }}>
        <Typography variant="body2" sx={{ mb: 1, overflowWrap: "anywhere" }}>
          {checking ? t("checking_file", { name }) : t("uploading_file", { name, percent: Math.floor(fraction * 100) })}
        </Typography>
        <LinearProgress variant={checking ? "indeterminate" : "determinate"} value={fraction * 100} />
      </Box>
      <Button onClick={onCancel}>{t("cancel")}</Button>
    </Box>
  );
}
