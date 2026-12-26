import { arrayMove } from "@dnd-kit/sortable";
import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogContentText from "@mui/material/DialogContentText";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useDeleteRotation, useReorderRotations, useRotations, useSaveRotation } from "@/hooks/use-auto-dj";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { serverMessage } from "@/lib/is-http-error";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Playlist } from "@/types";
import type { Rotation } from "@/types/auto-dj";
import { RotationDialog } from "./rotation-dialog";
import { SortableList, SortableRow } from "./sortable-list";
import { useRotationSummary } from "./use-rotation-summary";

export function RotationsSection({ stationId, playlists }: { stationId: string; playlists: Playlist[] }) {
  const { t } = useTranslation(["auto-dj", "common"]);
  const { showError } = useSnackbar();
  const isMobile = useIsMobile("sm");
  const summarize = useRotationSummary();
  const { data: rotations, isError, error } = useRotations(stationId);
  const saveRotation = useSaveRotation(stationId);
  const deleteRotation = useDeleteRotation(stationId);
  const reorder = useReorderRotations(stationId);
  const [editing, setEditing] = useState<Rotation | "new" | null>(null);
  const [deleting, setDeleting] = useState<Rotation | null>(null);

  const nameOf = (rotation: Rotation) => rotation.name || rotation.playlist_name;

  const setEnabled = (rotation: Rotation, enabled: boolean) => {
    const {
      id,
      station_id: _station,
      playlist_name: _playlist,
      position: _position,
      created_at: _created,
      updated_at: _updated,
      ...data
    } = rotation;
    saveRotation.mutate(
      { id, data: { ...data, enabled } },
      { onError: (err) => reportHttpError(showError, err, "Failed to save the rotation") },
    );
  };

  const move = (from: number, to: number) => {
    if (!rotations) return;
    reorder.mutate(arrayMove(rotations, from, to), {
      onError: (err) => reportHttpError(showError, err, "Failed to reorder rotations"),
    });
  };

  const handleDelete = () => {
    if (!deleting) return;
    deleteRotation.mutate(deleting.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete the rotation"),
    });
  };

  const renderRotation = (rotation: Rotation, index: number, { length }: Rotation[]) => {
    const name = nameOf(rotation);
    const saving = saveRotation.isPending && saveRotation.variables.id === rotation.id;
    const isChart = playlists.find(({ id }) => id === rotation.playlist_id)?.mode === "chart";
    return (
      <SortableRow key={rotation.id} id={rotation.id} index={index} count={length} name={name} onMove={move}>
        <Box sx={{ display: "flex", alignItems: "center", gap: { xs: 0.5, sm: 1.5 } }}>
          <Switch
            checked={saving ? saveRotation.variables.data.enabled : rotation.enabled}
            disabled={saveRotation.isPending}
            onChange={(e) => setEnabled(rotation, e.target.checked)}
            slotProps={{ input: { "aria-label": t("rotation_enabled", { name }) } }}
            sx={{ flexShrink: 0 }}
          />
          <Box sx={{ flex: 1, minWidth: 0, overflowWrap: "anywhere", opacity: rotation.enabled ? 1 : 0.6 }}>
            {rotation.name && (
              <Typography variant="body2" sx={{ fontWeight: 600 }}>
                {rotation.name}
              </Typography>
            )}
            <Typography variant="body2">{summarize(rotation)}</Typography>
            {!isChart && (
              <Typography variant="caption" color="text.secondary">
                {t("rotation_details", { order: t(`order_${rotation.mode}`) })}
              </Typography>
            )}
          </Box>
          {isMobile ? (
            <RowActionsMenu
              actions={[
                { label: t("common:edit"), icon: <Edit fontSize="small" />, onClick: () => setEditing(rotation) },
                {
                  label: t("common:delete"),
                  icon: <Delete fontSize="small" />,
                  destructive: true,
                  onClick: () => setDeleting(rotation),
                },
              ]}
            />
          ) : (
            <Box sx={{ display: "flex" }}>
              <IconButton size="small" aria-label={t("edit_named", { name })} onClick={() => setEditing(rotation)}>
                <Edit fontSize="small" />
              </IconButton>
              <IconButton
                size="small"
                color="error"
                aria-label={t("delete_named", { name })}
                onClick={() => setDeleting(rotation)}
              >
                <Delete fontSize="small" />
              </IconButton>
            </Box>
          )}
        </Box>
      </SortableRow>
    );
  };

  return (
    <Box component="section" aria-label={t("rotations_title")}>
      <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 1 }}>
        <Typography variant="h6">{t("rotations_title")}</Typography>
        <Button size="small" variant="contained" startIcon={<Add />} onClick={() => setEditing("new")}>
          {t("rotation_add")}
        </Button>
      </Box>
      <Typography variant="body2" color="text.secondary" sx={{ my: 1 }}>
        {t("rotations_hint")} {rotations && rotations.length > 1 && t("rotations_order_hint")}
      </Typography>

      {isError ? (
        <Alert severity="error">{serverMessage(error)}</Alert>
      ) : !rotations ? (
        <Skeleton variant="rounded" height={80} />
      ) : rotations.length > 0 ? (
        <SortableList ids={rotations.map(({ id }) => id)} label={t("rotations_title")} onMove={move}>
          {rotations.map(renderRotation)}
        </SortableList>
      ) : (
        <Box sx={{ py: 3, textAlign: "center", color: "text.secondary" }}>
          <Typography>{t("rotations_empty")}</Typography>
          <Typography variant="body2">{t("rotations_empty_hint")}</Typography>
        </Box>
      )}

      {editing && (
        <RotationDialog
          stationId={stationId}
          playlists={playlists}
          rotation={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
        />
      )}
      {deleting && (
        <Dialog open onClose={() => setDeleting(null)}>
          <DialogTitle>{t("rotation_delete_title")}</DialogTitle>
          <DialogContent>
            <DialogContentText>{t("rotation_delete_message", { name: nameOf(deleting) })}</DialogContentText>
          </DialogContent>
          <DialogActions>
            <Button onClick={() => setDeleting(null)}>{t("common:cancel")}</Button>
            <Button color="error" disabled={deleteRotation.isPending} onClick={handleDelete}>
              {t(deleteRotation.isPending ? "common:deleting" : "common:delete")}
            </Button>
          </DialogActions>
        </Dialog>
      )}
    </Box>
  );
}
