import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { CopyButton } from "@/components/copy-button";
import { UploadButton, UploadProgress, useFileUpload } from "@/components/file-upload";
import { PageHeader } from "@/components/page-header";
import {
  useAzuracast,
  useAzuracastContents,
  useDeleteArchive,
  useStartImport,
  useUploadArchive,
} from "@/hooks/use-azuracast";
import { formatBytes } from "@/lib/format-bytes";
import { reportHttpError } from "@/lib/report-error";
import { ARCHIVE_ENDINGS } from "@/lib/services/azuracast";
import { Section } from "@/pages/admin/backups/section";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { LoadError } from "@/pages/admin/tts/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AzuracastArchive, AzuracastSelection, AzuracastStatus } from "@/types/azuracast";
import { ArchiveList } from "./archive-list";
import { ImportProgress } from "./import-progress";
import { ImportReport } from "./import-report";
import { SelectionForm } from "./selection-form";

/** Refreshes the panel when an import has saved something while this page is open, and says when it is complete. */
function useImportResults({ running, last_import }: AzuracastStatus) {
  const { t } = useTranslation("azuracast");
  const queryClient = useQueryClient();
  const { showSnackbar } = useSnackbar();
  const id = last_import?.id;
  const [seen, setSeen] = useState(id);
  useEffect(() => {
    if (id === seen) return;
    setSeen(id);
    // Songs stay even when it failed; otherwise anything in the panel may be new.
    void queryClient.invalidateQueries();
    if (last_import?.state === "completed") showSnackbar(t("completed"), "success");
  }, [id, seen, last_import, queryClient, showSnackbar, t]);

  // Everything but the statistics is there already.
  const hasStations = running?.phase === "statistics";
  useEffect(() => {
    if (hasStations) void queryClient.invalidateQueries();
  }, [hasStations, queryClient]);
}

function ArchiveSelection({
  archive,
  running,
  onClose,
}: {
  archive: AzuracastArchive;
  running: boolean;
  onClose: () => void;
}) {
  const { t } = useTranslation(["azuracast", "common"]);
  const { showError } = useSnackbar();
  const { data: contents, error, refetch } = useAzuracastContents(archive);
  const start = useStartImport();
  const heading = useRef<HTMLHeadingElement>(null);
  // The button that opened it is gone, and the list may have been scrolled down.
  useEffect(() => heading.current?.focus(), []);

  const handleSubmit = (selection: AzuracastSelection) =>
    start.mutate(
      { fileName: archive.file_name, selection },
      {
        onSuccess: onClose,
        onError: (error) => reportHttpError(showError, error, "Failed to start the import"),
      },
    );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <Typography
        ref={heading}
        tabIndex={-1}
        variant="h6"
        component="h2"
        sx={{ overflowWrap: "anywhere", outline: "none", scrollMarginTop: 96 }}
      >
        {t("selection_title", { name: archive.file_name })}
      </Typography>
      {contents ? (
        <SelectionForm
          contents={contents}
          pending={start.isPending || running}
          onSubmit={handleSubmit}
          onCancel={onClose}
        />
      ) : (
        <>
          {error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />}
          <Button onClick={onClose} sx={{ alignSelf: "flex-start" }}>
            {t("common:go_back")}
          </Button>
        </>
      )}
    </Box>
  );
}

function Import({ status }: { status: AzuracastStatus }) {
  const { t } = useTranslation(["azuracast", "common"]);
  const { showError, showSnackbar } = useSnackbar();
  const upload = useFileUpload(useUploadArchive(), {
    uploaded: t("uploaded"),
    failed: "Failed to upload the archive",
  });
  const remove = useDeleteArchive();
  const [chosen, setChosen] = useState<AzuracastArchive | null>(null);
  const [deleting, setDeleting] = useState<AzuracastArchive | null>(null);
  const { archives, directory, free_bytes, running, last_import } = status;
  useImportResults(status);

  const handleDelete = (archive: AzuracastArchive) =>
    remove.mutate(archive.file_name, {
      onSuccess: () => {
        setDeleting(null);
        showSnackbar(t("deleted"), "success");
      },
      onError: (error) => reportHttpError(showError, error, "Failed to delete the archive"),
    });

  return (
    <>
      <PageHeader
        title={t("title")}
        subtitle={t("intro")}
        actions={
          <>
            <Button component={Link} to="/admin/backups">
              {t("back")}
            </Button>
            <UploadButton
              label={t("upload")}
              accept={ARCHIVE_ENDINGS.join(",")}
              disabled={!!upload.progress}
              onPick={upload.start}
            />
          </>
        }
      />
      {upload.progress && <UploadProgress progress={upload.progress} onCancel={upload.cancel} />}
      {running && <ImportProgress progress={running} />}
      {chosen ? (
        <ArchiveSelection archive={chosen} running={!!running} onClose={() => setChosen(null)} />
      ) : (
        <>
          <Alert severity="info" action={<CopyButton text={directory} />} sx={{ overflowWrap: "anywhere" }}>
            {t("directory_hint", { directory })}
          </Alert>
          <Section title={t("list_title")} detail={t("free_space", { size: formatBytes(free_bytes) })}>
            <ArchiveList
              archives={archives}
              importing={running?.file_name ?? null}
              onChoose={setChosen}
              onDelete={setDeleting}
            />
          </Section>
          {last_import && <ImportReport report={last_import} />}
        </>
      )}
      {deleting && (
        <ConfirmDialog
          title={t("delete_title")}
          message={t("delete_message", { name: deleting.file_name })}
          confirmLabel={t(remove.isPending ? "common:deleting" : "common:delete")}
          pending={remove.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </>
  );
}

export function AdminAzuracastPage() {
  const { t } = useTranslation("azuracast");
  const { data: status, error, refetch } = useAzuracast();
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3, maxWidth: 1000 }}>
      {status ? (
        <Import status={status} />
      ) : (
        <>
          <PageHeader title={t("title")} subtitle={t("intro")} />
          {error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={400} />}
        </>
      )}
    </Box>
  );
}
