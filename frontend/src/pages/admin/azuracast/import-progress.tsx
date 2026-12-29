import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import LinearProgress from "@mui/material/LinearProgress";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useCancelImport } from "@/hooks/use-azuracast";
import { formatBytes } from "@/lib/format-bytes";
import { reportHttpError } from "@/lib/report-error";
import { Section } from "@/pages/admin/backups/section";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AzuracastProgress } from "@/types/azuracast";

export function ImportProgress({ progress }: { progress: AzuracastProgress }) {
  const { t } = useTranslation("azuracast");
  const { showError } = useSnackbar();
  const cancel = useCancelImport();
  const [asking, setAsking] = useState(false);
  const { file_name, phase, done, total, current, cancelling } = progress;
  const percent = total > 0 ? Math.min(100, Math.floor((done / total) * 100)) : null;
  const stopping = cancelling || cancel.isPending;
  // The stations are saved by then, so there is less to lose.
  const onlyStatistics = phase === "statistics";
  const cancelLabel = t(onlyStatistics ? "skip_statistics" : "cancel_import");

  const handleCancel = () =>
    cancel.mutate(undefined, {
      onSuccess: () => setAsking(false),
      onError: (error) => reportHttpError(showError, error, "Failed to cancel the import"),
    });

  return (
    <Section title={t("running_title", { name: file_name })}>
      <Box sx={{ display: "flex", flexWrap: "wrap", justifyContent: "space-between", columnGap: 2, mb: 1 }}>
        <Typography variant="body2" role="status">
          {t(cancelling ? "cancelling" : `phase_${phase}`)}
        </Typography>
        {percent !== null && (
          <Typography variant="body2" color="text.secondary">
            {phase === "files"
              ? t("progress_bytes", { done: formatBytes(Math.min(done, total)), total: formatBytes(total) })
              : `${percent}%`}
          </Typography>
        )}
      </Box>
      <LinearProgress
        aria-label={t(`phase_${phase}`)}
        variant={percent === null ? "indeterminate" : "determinate"}
        value={percent ?? undefined}
      />
      <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 2, mt: 1 }}>
        <Typography variant="caption" color="text.secondary" noWrap title={current ?? undefined}>
          {current}
        </Typography>
        <Button disabled={stopping} onClick={() => setAsking(true)} sx={{ flexShrink: 0 }}>
          {cancelLabel}
        </Button>
      </Box>
      {asking && (
        <ConfirmDialog
          title={t(onlyStatistics ? "skip_statistics_title" : "cancel_title")}
          message={t(onlyStatistics ? "skip_statistics_message" : "cancel_message")}
          confirmLabel={cancelLabel}
          cancelLabel={t("cancel_keep")}
          pending={stopping}
          onConfirm={handleCancel}
          onClose={() => setAsking(false)}
        />
      )}
    </Section>
  );
}
