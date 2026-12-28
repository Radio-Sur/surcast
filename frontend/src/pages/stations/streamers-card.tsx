import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Mic from "@mui/icons-material/Mic";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { LiveChip } from "@/components/live-chip";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useDeleteStreamer, useSaveStreamer, useStreamers } from "@/hooks/use-streamers";
import { formatDateTime } from "@/lib/format-date-time";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Streamer } from "@/types/live";
import { StreamerDialog } from "./streamer-dialog";
import { TabCard } from "./tab-card";

/** The accounts DJ software signs in with. */
export function StreamersCard({
  stationId,
  onAirId,
}: {
  stationId: string;
  /** The DJ on air. */
  onAirId: string | null;
}) {
  const { t, i18n } = useTranslation();
  const { showError } = useSnackbar();
  const { data: streamers, isError, error } = useStreamers(stationId);
  const saveStreamer = useSaveStreamer(stationId);
  const deleteStreamer = useDeleteStreamer(stationId);
  const [editing, setEditing] = useState<Streamer | "new" | null>(null);
  const [deleting, setDeleting] = useState<Streamer | null>(null);

  const setActive = (streamer: Streamer, is_active: boolean) => {
    const { id, username, display_name, comments, enforce_schedule, schedule, record_clean, tracklist } = streamer;
    saveStreamer.mutate(
      {
        id,
        data: { username, display_name, comments, enforce_schedule, schedule, record_clean, tracklist, is_active },
      },
      { onError: (err) => reportHttpError(showError, err, "Failed to save the DJ account") },
    );
  };

  const handleDelete = (streamer: Streamer) =>
    deleteStreamer.mutate(streamer.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the DJ account"),
    });

  const renderStreamer = (streamer: Streamer) => {
    const name = streamer.display_name || streamer.username;
    const saving = saveStreamer.isPending && saveStreamer.variables.id === streamer.id;
    return (
      <Box
        component="li"
        key={streamer.id}
        aria-label={name}
        sx={{
          display: "flex",
          alignItems: "center",
          gap: { xs: 0.5, sm: 1.5 },
          px: { xs: 0.5, sm: 1.5 },
          py: 1.25,
          border: 1,
          borderColor: "divider",
          borderRadius: 2,
        }}
      >
        <Switch
          checked={saving ? saveStreamer.variables.data.is_active : streamer.is_active}
          disabled={saveStreamer.isPending}
          onChange={(e) => setActive(streamer, e.target.checked)}
          slotProps={{ input: { "aria-label": t("live:dj_active", { name }) } }}
          sx={{ flexShrink: 0 }}
        />
        <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere", opacity: streamer.is_active ? 1 : 0.6 }}>
          <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {name}
            </Typography>
            {name !== streamer.username && (
              <Typography variant="body2" color="text.secondary">
                {streamer.username}
              </Typography>
            )}
            {streamer.id === onAirId && <LiveChip />}
            {streamer.enforce_schedule && <Chip size="small" variant="outlined" label={t("live:dj_scheduled")} />}
          </Box>
          <Typography variant="caption" color="text.secondary" component="div">
            {streamer.last_broadcast_at
              ? t("live:last_broadcast", { date: formatDateTime(streamer.last_broadcast_at, i18n.language) })
              : t("live:never_broadcast")}
          </Typography>
          {streamer.comments && <Typography variant="caption">{streamer.comments}</Typography>}
        </Box>
        <RowActionsMenu
          actions={[
            { label: t("common:edit"), icon: <Edit fontSize="small" />, onClick: () => setEditing(streamer) },
            {
              label: t("common:delete"),
              icon: <Delete fontSize="small" />,
              destructive: true,
              onClick: () => setDeleting(streamer),
            },
          ]}
        />
      </Box>
    );
  };

  return (
    <TabCard
      title={t("live:djs_title")}
      hint={t("live:djs_hint")}
      action={
        <Button size="small" startIcon={<Add />} variant="contained" onClick={() => setEditing("new")}>
          {t("live:dj_add")}
        </Button>
      }
    >
      {isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : !streamers ? (
        <Skeleton variant="rounded" height={80} />
      ) : streamers.length > 0 ? (
        <Box component="ul" sx={{ display: "flex", flexDirection: "column", gap: 1, m: 0, p: 0, listStyle: "none" }}>
          {streamers.map(renderStreamer)}
        </Box>
      ) : (
        <Box sx={{ py: 4, textAlign: "center", color: "text.secondary" }}>
          <Mic sx={{ fontSize: 48, mb: 1, opacity: 0.3 }} />
          <Typography>{t("live:djs_empty")}</Typography>
          <Typography variant="body2">{t("live:djs_empty_hint")}</Typography>
        </Box>
      )}

      {editing && (
        <StreamerDialog
          stationId={stationId}
          streamer={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
        />
      )}
      {deleting && (
        <ConfirmDialog
          title={t("live:dj_delete_title")}
          message={t("live:dj_delete_message", { name: deleting.display_name || deleting.username })}
          confirmLabel={deleteStreamer.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteStreamer.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </TabCard>
  );
}
