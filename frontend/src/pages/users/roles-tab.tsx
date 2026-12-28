import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import IconButton from "@mui/material/IconButton";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { MobileList } from "@/components/mobile-list";
import { useDeleteRole, useRoles } from "@/hooks/use-roles";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Role } from "@/types/accounts";
import { LoadError } from "./load-error";
import { RoleDialog } from "./role-dialog";
import { TabToolbar } from "./tab-toolbar";

export function RolesTab() {
  const { t } = useTranslation(["users", "common"]);
  const { showError } = useSnackbar();
  const { data: roles, error, refetch } = useRoles();
  const deleteRole = useDeleteRole();
  const [editing, setEditing] = useState<Role | "new" | null>(null);
  const [deleting, setDeleting] = useState<Role | null>(null);

  if (!roles) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={300} />;
  }

  const handleDelete = (role: Role) =>
    deleteRole.mutate(role.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete role"),
    });

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <TabToolbar intro={t("roles_intro")} button={t("role_new")} onAdd={() => setEditing("new")} />

      {roles.length === 0 ? (
        <Paper variant="outlined" sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}>
          {t("roles_empty")}
        </Paper>
      ) : (
        <MobileList>
          {roles.map((role) => (
            <Card key={role.id} variant="outlined">
              <CardContent sx={{ p: 2, "&:last-child": { pb: 2 }, display: "flex", alignItems: "center", gap: 1 }}>
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <Typography sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>{role.name}</Typography>
                  {role.description && (
                    <Typography variant="body2" color="text.secondary" sx={{ overflowWrap: "anywhere" }}>
                      {role.description}
                    </Typography>
                  )}
                  <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 0.75, mt: 1 }}>
                    <Chip size="small" variant="outlined" label={t("role_user_count", { count: role.user_count })} />
                    {role.all_playlists_permissions.length > 0 && <Chip size="small" label={t("all_playlists")} />}
                    {role.playlists.length > 0 && (
                      <Chip size="small" label={t("role_playlist_count", { count: role.playlists.length })} />
                    )}
                    {role.all_stations_permissions.length > 0 && <Chip size="small" label={t("all_stations")} />}
                    {role.stations.length > 0 && (
                      <Chip size="small" label={t("role_station_count", { count: role.stations.length })} />
                    )}
                  </Box>
                </Box>
                <IconButton aria-label={t("role_edit_named", { name: role.name })} onClick={() => setEditing(role)}>
                  <Edit fontSize="small" />
                </IconButton>
                <IconButton
                  aria-label={t("role_delete_named", { name: role.name })}
                  color="error"
                  onClick={() => setDeleting(role)}
                >
                  <Delete fontSize="small" />
                </IconButton>
              </CardContent>
            </Card>
          ))}
        </MobileList>
      )}

      {editing && <RoleDialog role={editing === "new" ? null : editing} onClose={() => setEditing(null)} />}
      {deleting && (
        <ConfirmDialog
          title={t("role_delete_title", { name: deleting.name })}
          message={
            deleting.user_count === 0
              ? t("role_delete_unused")
              : t("role_delete_message", { count: deleting.user_count })
          }
          confirmLabel={deleteRole.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteRole.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </Box>
  );
}
