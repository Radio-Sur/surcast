import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import LockReset from "@mui/icons-material/LockReset";
import Science from "@mui/icons-material/Science";
import Box from "@mui/material/Box";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import Paper from "@mui/material/Paper";
import Skeleton from "@mui/material/Skeleton";
import Table from "@mui/material/Table";
import TableBody from "@mui/material/TableBody";
import TableCell from "@mui/material/TableCell";
import TableContainer from "@mui/material/TableContainer";
import TableHead from "@mui/material/TableHead";
import TableRow from "@mui/material/TableRow";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ConfigureSandboxDialog } from "@/components/configure-sandbox-dialog";
import { MobileList } from "@/components/mobile-list";
import { RoleChip } from "@/components/role-chip";
import { RowActionsMenu } from "@/components/row-actions-menu";
import { useAuth } from "@/hooks/use-auth";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useRoles } from "@/hooks/use-roles";
import { useResetTwoFactor } from "@/hooks/use-two-factor";
import { useDeleteUser, useUsers } from "@/hooks/use-users";
import { formatDateTime } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { User } from "@/types/accounts";
import { AccountDialog } from "./account-dialog";
import { LoadError } from "./load-error";
import { TabToolbar } from "./tab-toolbar";

export function AccountsTab() {
  const { t, i18n } = useTranslation(["users", "common", "two-factor"]);
  const { showSnackbar, showError } = useSnackbar();
  const { user: currentUser } = useAuth();
  const isMobile = useIsMobile();
  const { data: users, error, refetch } = useUsers();
  const { data: roles } = useRoles();
  const deleteUser = useDeleteUser();
  const resetTwoFactor = useResetTwoFactor();
  const [editing, setEditing] = useState<User | "new" | null>(null);
  const [deleting, setDeleting] = useState<User | null>(null);
  const [resetting, setResetting] = useState<User | null>(null);
  const [sandboxUser, setSandboxUser] = useState<string | null>(null);

  if (!users) {
    return error ? <LoadError error={error} onRetry={refetch} /> : <Skeleton variant="rounded" height={300} />;
  }

  const activeAdmins = users.filter((user) => user.role === "admin" && user.is_active);
  const isOwn = (user: User) => user.id === currentUser?.id;
  const isLastAdmin = (user: User) => activeAdmins.length === 1 && activeAdmins[0].id === user.id;

  const handleDelete = (user: User) =>
    deleteUser.mutate(user.id, {
      onSuccess: () => setDeleting(null),
      onError: (err) => reportHttpError(showError, err, "Failed to delete user"),
    });

  const handleReset = (user: User) =>
    resetTwoFactor.mutate(user.id, {
      onSuccess: () => {
        setResetting(null);
        showSnackbar(t("two-factor:reset_done", { name: user.username }), "success");
      },
      onError: (err) => reportHttpError(showError, err, "Failed to reset two-factor sign-in"),
    });

  const roleNames = (user: User) =>
    (roles ?? []).filter((role) => user.role === "user" && user.role_ids.includes(role.id)).map((role) => role.name);

  const lastLogin = (user: User) =>
    user.last_login_at ? formatDateTime(user.last_login_at, i18n.language) : t("last_login_never");

  const name = (user: User) => (
    <>
      <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", columnGap: 1 }}>
        <Typography component="span" sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>
          {user.username}
        </Typography>
        {isOwn(user) && <Chip size="small" variant="outlined" label={t("own_account")} />}
        {user.two_factor_enabled && (
          <Chip size="small" variant="outlined" color="success" label={t("two-factor:badge")} />
        )}
        {!user.is_active && <Chip size="small" color="error" label={t("disabled")} />}
      </Box>
      {user.display_name && (
        <Typography variant="body2" color="text.secondary" sx={{ overflowWrap: "anywhere" }}>
          {user.display_name}
        </Typography>
      )}
    </>
  );

  const access = (user: User) => (
    <Box sx={{ display: "flex", flexWrap: "wrap", gap: 0.5 }}>
      <RoleChip role={user.role} />
      {roleNames(user).map((roleName) => (
        <Chip key={roleName} size="small" label={roleName} />
      ))}
      {user.role === "user" && user.role_ids.length === 0 && (
        <Typography variant="body2" color="text.secondary">
          {t("without_roles")}
        </Typography>
      )}
    </Box>
  );

  const actions = (user: User) => (
    <RowActionsMenu
      actions={[
        { label: t("edit"), icon: <Edit fontSize="small" />, onClick: () => setEditing(user) },
        ...(user.role === "demo"
          ? [
              {
                label: t("sandbox_title"),
                icon: <Science fontSize="small" />,
                onClick: () => setSandboxUser(user.id),
              },
            ]
          : []),
        ...(user.two_factor_enabled && !isOwn(user)
          ? [
              {
                label: t("two-factor:reset"),
                icon: <LockReset fontSize="small" />,
                onClick: () => setResetting(user),
              },
            ]
          : []),
        {
          label: t("delete"),
          icon: <Delete fontSize="small" />,
          disabled: isOwn(user) || isLastAdmin(user),
          destructive: true,
          onClick: () => setDeleting(user),
        },
      ]}
    />
  );

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
      <TabToolbar intro={t("accounts_intro")} button={t("add")} onAdd={() => setEditing("new")} />

      {users.length === 0 ? (
        <Paper variant="outlined" sx={{ py: 6, px: 2, textAlign: "center", color: "text.secondary", borderRadius: 3 }}>
          {t("empty")}
        </Paper>
      ) : isMobile ? (
        <MobileList>
          {users.map((user) => (
            <Card key={user.id} variant="outlined">
              <CardContent sx={{ p: 2, "&:last-child": { pb: 2 }, display: "flex", alignItems: "center", gap: 1 }}>
                <Box
                  sx={{
                    flex: 1,
                    minWidth: 0,
                    display: "flex",
                    flexDirection: "column",
                    gap: 0.75,
                    opacity: user.is_active ? 1 : 0.6,
                  }}
                >
                  <div>{name(user)}</div>
                  {access(user)}
                  <Typography variant="caption" color="text.secondary">
                    {t("table_last_login")}: {lastLogin(user)}
                  </Typography>
                </Box>
                {actions(user)}
              </CardContent>
            </Card>
          ))}
        </MobileList>
      ) : (
        <TableContainer component={Paper} variant="outlined" sx={{ borderRadius: 3 }}>
          <Table>
            <TableHead>
              <TableRow>
                <TableCell>{t("table_username")}</TableCell>
                <TableCell>{t("table_access")}</TableCell>
                <TableCell>{t("table_last_login")}</TableCell>
                <TableCell>{t("table_created")}</TableCell>
                <TableCell />
              </TableRow>
            </TableHead>
            <TableBody>
              {users.map((user) => (
                <TableRow
                  key={user.id}
                  hover
                  sx={user.is_active ? undefined : { "& > td:not(:last-of-type)": { opacity: 0.6 } }}
                >
                  <TableCell>{name(user)}</TableCell>
                  <TableCell>{access(user)}</TableCell>
                  <TableCell sx={{ color: "text.secondary" }}>{lastLogin(user)}</TableCell>
                  <TableCell sx={{ color: "text.secondary" }}>
                    {new Date(user.created_at).toLocaleDateString(i18n.language)}
                  </TableCell>
                  <TableCell align="right">{actions(user)}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </TableContainer>
      )}

      {editing && (
        <AccountDialog
          user={editing === "new" ? null : editing}
          protection={editing === "new" ? null : isOwn(editing) ? "own" : isLastAdmin(editing) ? "last_admin" : null}
          onClose={() => setEditing(null)}
        />
      )}
      {sandboxUser && <ConfigureSandboxDialog userId={sandboxUser} onClose={() => setSandboxUser(null)} />}
      {resetting && (
        <ConfirmDialog
          title={t("two-factor:reset_title")}
          message={t("two-factor:reset_message", { name: resetting.username })}
          confirmLabel={t("two-factor:reset_confirm")}
          pending={resetTwoFactor.isPending}
          onConfirm={() => handleReset(resetting)}
          onClose={() => setResetting(null)}
        />
      )}
      {deleting && (
        <ConfirmDialog
          title={t("delete_title")}
          message={t("delete_message", { name: deleting.username })}
          confirmLabel={deleteUser.isPending ? t("common:deleting") : t("common:delete")}
          pending={deleteUser.isPending}
          onConfirm={() => handleDelete(deleting)}
          onClose={() => setDeleting(null)}
        />
      )}
    </Box>
  );
}
