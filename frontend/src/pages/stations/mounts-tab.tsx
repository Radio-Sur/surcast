import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Star from "@mui/icons-material/Star";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Link from "@mui/material/Link";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import type { TFunction } from "i18next";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { CopyButton } from "@/components/copy-button";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useDeleteMount, useMounts, useMountUrl, useSaveMount } from "@/hooks/use-mounts";
import { FORMAT_NAMES } from "@/lib/audio-format";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Mount, MountStatus } from "@/types/mounts";
import { MountDialog } from "./mount-dialog";
import { TabCard } from "./tab-card";

const ERROR_CODES = [
  "invalid_address",
  "unreachable",
  "certificate",
  "unauthorized",
  "mount_in_use",
  "refused",
  "connection_lost",
  "timeout",
  "too_slow",
  "encoder",
] as const;

const STATE_COLORS: Record<MountStatus["state"], string> = {
  connecting: "warning.main",
  connected: "success.main",
  retrying: "error.main",
};

/** Errors arrive as `code: detail`. */
function mountErrorText(t: TFunction, error: string) {
  const separator = error.indexOf(": ");
  const code = ERROR_CODES.find((c) => c === (separator < 0 ? error : error.slice(0, separator)));
  return code ? t(`mounts:error_${code}`, { detail: separator < 0 ? "" : error.slice(separator + 2) }) : error;
}

function MountState({ mount }: { mount: Mount }) {
  const { t, i18n } = useTranslation();
  const { status } = mount;
  if (!mount.enabled) return null;

  return (
    <>
      <Box sx={{ display: "flex", alignItems: "center", gap: 1, flexWrap: "wrap" }}>
        <Box
          sx={{
            width: 8,
            height: 8,
            borderRadius: "50%",
            flexShrink: 0,
            bgcolor: status ? STATE_COLORS[status.state] : "action.disabled",
          }}
        />
        <Typography variant="body2">
          {status
            ? t(`mounts:state_${status.state}`, { since: formatDateTime(status.since, i18n.language) })
            : t("mounts:state_stopped")}
        </Typography>
        {mount.listeners !== null && (
          <Typography variant="body2" color="text.secondary">
            {t("mounts:listeners", { count: mount.listeners })}
          </Typography>
        )}
      </Box>
      {status?.error && (
        <Typography variant="body2" color="error">
          {mountErrorText(t, status.error)}
        </Typography>
      )}
    </>
  );
}

export function MountsTab({ stationId, readOnly = false }: { stationId: string; readOnly?: boolean }) {
  const { t, i18n } = useTranslation();
  const { showError } = useSnackbar();
  const { data: mounts, isError, error } = useMounts(stationId);
  const saveMount = useSaveMount(stationId);
  const deleteMount = useDeleteMount(stationId);
  const mountUrl = useMountUrl();
  const [editing, setEditing] = useState<Mount | "new" | null>(null);
  const [deleting, setDeleting] = useState<Mount | null>(null);

  const makeDefault = (mount: Mount) =>
    saveMount.mutate(
      { id: mount.id, data: { is_default: true } },
      { onError: (err) => reportHttpError(showError, err, "Failed to change the default mount") },
    );

  const handleDelete = (mount: Mount) =>
    deleteMount.mutate(mount.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the mount"),
    });

  const describeSound = (mount: Mount) =>
    [
      FORMAT_NAMES[mount.format],
      mount.format === "flac" ? t("mounts:lossless") : t("mounts:bitrate_value", { rate: mount.bitrate_kbps }),
      t("mounts:sample_rate_value", { value: (mount.sample_rate / 1000).toLocaleString(i18n.language) }),
      t(`mounts:channels_${mount.channels}`),
    ].join(" · ");

  const renderMount = (mount: Mount) => {
    const url = mountUrl(mount.path);
    return (
      <Box
        component="li"
        key={mount.id}
        aria-label={mount.path}
        sx={{
          display: "flex",
          alignItems: "flex-start",
          gap: 1,
          px: { xs: 1, sm: 2 },
          py: 1.5,
          border: 1,
          borderColor: "divider",
          borderRadius: 2,
        }}
      >
        <Box sx={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 0.5 }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
            <Typography variant="body1" sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>
              {mount.name || mount.path}
            </Typography>
            {mount.is_default && <Chip size="small" color="primary" label={t("mounts:mark_default")} />}
            {mount.is_public && <Chip size="small" variant="outlined" label={t("mounts:mark_public")} />}
            {!mount.enabled && <Chip size="small" label={t("mounts:mark_disabled")} />}
          </Box>
          <Box sx={{ display: "flex", alignItems: "center", gap: 0.5 }}>
            <Link href={url} target="_blank" rel="noopener noreferrer" variant="body2" sx={{ wordBreak: "break-all" }}>
              {url}
            </Link>
            <CopyButton text={url} />
          </Box>
          <Typography variant="body2" color="text.secondary">
            {describeSound(mount)}
          </Typography>
          <MountState mount={mount} />
        </Box>
        {!readOnly && (
          <RowActionsMenu
            actions={[
              { label: t("common:edit"), icon: <Edit fontSize="small" />, onClick: () => setEditing(mount) },
              {
                label: t("mounts:make_default"),
                icon: <Star fontSize="small" />,
                disabled: mount.is_default || !mount.enabled || saveMount.isPending,
                onClick: () => makeDefault(mount),
              },
              {
                label: t("common:delete"),
                icon: <Delete fontSize="small" />,
                destructive: true,
                disabled: mount.is_default,
                onClick: () => setDeleting(mount),
              },
            ]}
          />
        )}
      </Box>
    );
  };

  return (
    <TabCard
      title={t("mounts:title")}
      hint={t("mounts:hint")}
      action={
        !readOnly && (
          <Button size="small" startIcon={<Add />} variant="contained" onClick={() => setEditing("new")}>
            {t("mounts:add")}
          </Button>
        )
      }
    >
      {mounts ? (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
          {mounts.map(renderMount)}
        </Box>
      ) : isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : (
        <Skeleton variant="rounded" height={120} />
      )}

      {editing && (
        <MountDialog
          stationId={stationId}
          mount={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
        />
      )}
      {deleting && (
        <ConfirmDialog
          title={t("mounts:delete_title")}
          message={t("mounts:delete_message", { path: deleting.path })}
          confirmLabel={deleteMount.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteMount.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </TabCard>
  );
}
