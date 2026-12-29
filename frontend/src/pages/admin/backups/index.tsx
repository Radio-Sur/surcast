import Backup from "@mui/icons-material/Backup";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import LinearProgress from "@mui/material/LinearProgress";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { CopyButton } from "@/components/copy-button";
import { UploadButton, UploadProgress, useFileUpload } from "@/components/file-upload";
import { PageHeader } from "@/components/page-header";
import { useBackups, useDeleteBackup, useUploadBackup } from "@/hooks/use-backups";
import { ErrorCode, errorMessage } from "@/lib/error-codes";
import { formatBytes } from "@/lib/format-bytes";
import { formatDateTime } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Backup as BackupFile, BackupRun, BackupStatus } from "@/types/backups";
import { BackupList } from "./backup-list";
import { CreateDialog } from "./create-dialog";
import { RestoreDialog, RestoreProgress } from "./restore-dialog";
import { ScheduleForm } from "./schedule-form";
import { Section } from "./section";

function Failure({ run, children }: { run: BackupRun; children: ReactNode }) {
  return (
    <Alert severity="error" action={run.error && <CopyButton text={run.error} />}>
      {children} {errorMessage(run.error_code, ErrorCode.BACKUP_FAILED)}
    </Alert>
  );
}

function Failures({ status: { last_run, last_restore, running } }: { status: BackupStatus }) {
  const { t, i18n } = useTranslation("backups");
  const date = (run: BackupRun) => formatDateTime(run.finished_at, i18n.language);
  return (
    <>
      {last_restore?.state === "failed" && (
        <Failure run={last_restore}>
          {t("restore_failed", { name: last_restore.file_name, date: date(last_restore) })}{" "}
          {last_restore.error_code !== ErrorCode.BACKUP_FILES_INCOMPLETE && t("restore_failed_unchanged")}
        </Failure>
      )}
      {!running && last_run?.state === "failed" && (
        <Failure run={last_run}>{t("last_failed", { date: date(last_run) })}</Failure>
      )}
    </>
  );
}

/** Says when a backup that was running on this page is complete. A failure stays visible on the page. */
function useCompletionNotice({ running, last_run }: BackupStatus) {
  const { t } = useTranslation("backups");
  const { showSnackbar } = useSnackbar();
  const isRunning = !!running;
  const [wasRunning, setWasRunning] = useState(isRunning);
  useEffect(() => {
    if (wasRunning === isRunning) return;
    setWasRunning(isRunning);
    if (!isRunning && last_run?.state === "completed") showSnackbar(t("created"), "success");
  }, [wasRunning, isRunning, last_run, showSnackbar, t]);
}

type Open = { dialog: "create" } | { dialog: "restore" | "delete"; backup: BackupFile } | null;

function Backups({ status, onRestore }: { status: BackupStatus; onRestore: (id: string) => void }) {
  const { t, i18n } = useTranslation(["backups", "common"]);
  const { showError, showSnackbar } = useSnackbar();
  const remove = useDeleteBackup();
  const upload = useFileUpload(useUploadBackup(), { uploaded: t("uploaded"), failed: "Failed to upload the backup" });
  const [open, setOpen] = useState<Open>(null);
  const close = () => setOpen(null);
  const { running } = status;
  useCompletionNotice(status);

  const handleDelete = (backup: BackupFile) =>
    remove.mutate(backup.file_name, {
      onSuccess: () => {
        close();
        showSnackbar(t("deleted"), "success");
      },
      onError: (error) => reportHttpError(showError, error, "Failed to delete the backup"),
    });

  return (
    <>
      <PageHeader
        title={t("title")}
        subtitle={t("subtitle")}
        actions={
          <>
            <Button component={Link} to="/admin/azuracast">
              {t("import_azuracast")}
            </Button>
            <UploadButton label={t("upload")} accept=".zip" disabled={!!upload.progress} onPick={upload.start} />
            <Button
              variant="contained"
              startIcon={<Backup />}
              disabled={!!running}
              onClick={() => setOpen({ dialog: "create" })}
            >
              {t("create")}
            </Button>
          </>
        }
      />
      <Alert severity="info">{t("hint")}</Alert>
      <Failures status={status} />
      {running && (
        <Box role="status">
          <Typography variant="body2" sx={{ mb: 1 }}>
            {running.bytes > 0 ? t("creating_progress", { size: formatBytes(running.bytes) }) : t("creating")}
          </Typography>
          <LinearProgress />
        </Box>
      )}
      {upload.progress && <UploadProgress progress={upload.progress} onCancel={upload.cancel} />}
      <Section title={t("list_title")} detail={t("free_space", { size: formatBytes(status.free_bytes) })}>
        <BackupList
          backups={status.backups}
          disabled={!!running}
          onRestore={(backup) => setOpen({ dialog: "restore", backup })}
          onDelete={(backup) => setOpen({ dialog: "delete", backup })}
        />
      </Section>
      <Section title={t("schedule_title")}>
        <ScheduleForm
          key={status.last_restore?.finished_at}
          settings={status.settings}
          nextRunAt={status.next_run_at}
        />
      </Section>

      {open?.dialog === "create" && <CreateDialog onClose={close} />}
      {open?.dialog === "restore" && (
        <RestoreDialog
          backup={open.backup}
          onRequested={(id) => {
            close();
            onRestore(id);
          }}
          onClose={close}
        />
      )}
      {open?.dialog === "delete" && (
        <ConfirmDialog
          title={t("delete_title")}
          message={t("delete_message", { date: formatDateTime(open.backup.created_at, i18n.language) })}
          confirmLabel={t(remove.isPending ? "common:deleting" : "common:delete")}
          pending={remove.isPending}
          onConfirm={() => handleDelete(open.backup)}
          onClose={close}
        />
      )}
    </>
  );
}

export function AdminBackupsPage() {
  const { t } = useTranslation("backups");
  const queryClient = useQueryClient();
  const { showSnackbar } = useSnackbar();
  const { data: status, error, refetch } = useBackups();
  const [restoreId, setRestoreId] = useState<string | null>(null);

  const handleRestored = useCallback(
    (result: BackupRun) => {
      setRestoreId(null);
      // Everything the panel knows may be different now.
      void queryClient.invalidateQueries();
      if (result.state === "completed") showSnackbar(t("restored"), "success");
    },
    [queryClient, showSnackbar, t],
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 1000 }}>
      {status ? (
        <Backups status={status} onRestore={setRestoreId} />
      ) : (
        <>
          <PageHeader title={t("title")} subtitle={t("subtitle")} />
          {error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />}
        </>
      )}
      {restoreId && <RestoreProgress id={restoreId} onDone={handleRestored} />}
    </Box>
  );
}
