import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormGroup from "@mui/material/FormGroup";
import FormHelperText from "@mui/material/FormHelperText";
import FormLabel from "@mui/material/FormLabel";
import Link from "@mui/material/Link";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link as RouterLink } from "react-router-dom";
import { ACCOUNT_PAGE } from "@/components/layout/pages";
import { useRoles } from "@/hooks/use-roles";
import { useCreateUser, useUpdateUser } from "@/hooks/use-users";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { AccountType, User } from "@/types/accounts";

const ACCOUNT_TYPES: AccountType[] = ["user", "admin", "demo"];

/**
 * Creates an account, or edits `user`. A protected account keeps its type and
 * stays active: nobody locks themselves out, and one administrator remains.
 */
export function AccountDialog({
  user,
  protection,
  onClose,
}: {
  user: User | null;
  protection: "own" | "last_admin" | null;
  onClose: () => void;
}) {
  const { t } = useTranslation(["users", "common"]);
  const { showError } = useSnackbar();
  const { data: roles } = useRoles();
  const create = useCreateUser();
  const update = useUpdateUser();
  const titleId = useId();
  const [username, setUsername] = useState("");
  const [displayName, setDisplayName] = useState(user?.display_name ?? "");
  const [type, setType] = useState<AccountType>(user?.role ?? "user");
  const [roleIds, setRoleIds] = useState(user?.role_ids ?? []);
  const [password, setPassword] = useState("");
  const [active, setActive] = useState(user?.is_active ?? true);
  const pending = create.isPending || update.isPending;

  const toggleRole = (id: string) =>
    setRoleIds((ids) => (ids.includes(id) ? ids.filter((other) => other !== id) : [...ids, id]));

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (pending) return;
    const assigned = type === "user" ? { role_ids: roleIds } : {};
    try {
      if (user) {
        await update.mutateAsync({
          id: user.id,
          data: {
            display_name: displayName.trim(),
            ...(protection ? {} : { role: type, is_active: active }),
            ...assigned,
            ...(password ? { password } : {}),
          },
        });
      } else {
        await create.mutateAsync({ username, password, role: type, display_name: displayName.trim(), ...assigned });
      }
      onClose();
    } catch (error) {
      reportHttpError(showError, error, user ? "Failed to update user" : "Failed to create user");
    }
  };

  return (
    <Dialog
      open
      onClose={pending ? undefined : onClose}
      maxWidth="sm"
      fullWidth
      aria-labelledby={titleId}
      slotProps={{ paper: { sx: { borderRadius: 3 } } }}
    >
      <form onSubmit={submit}>
        <DialogTitle id={titleId}>{user ? t("edit_title", { name: user.username }) : t("add")}</DialogTitle>
        <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2.5, pt: "8px !important" }}>
          {protection && <Alert severity="info">{t(`protected_${protection}`)}</Alert>}
          {!user && (
            <TextField
              required
              autoFocus
              label={t("table_username")}
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              autoComplete="off"
              helperText={t("username_help")}
            />
          )}
          <TextField
            label={t("display_name")}
            value={displayName}
            onChange={(e) => setDisplayName(e.target.value)}
            autoComplete="off"
            helperText={t("display_name_help")}
            slotProps={{ htmlInput: { maxLength: 255 } }}
          />
          <TextField
            select
            label={t("type_label")}
            value={type}
            onChange={(e) => setType(e.target.value as AccountType)}
            disabled={!!protection}
            helperText={t(`type_help_${type}`)}
            slotProps={{ select: { native: true } }}
          >
            {ACCOUNT_TYPES.map((name) => (
              <option key={name} value={name}>
                {t(`role_${name}`)}
              </option>
            ))}
          </TextField>
          {!user && type === "demo" && <Alert severity="warning">{t("demo_not_ready")}</Alert>}
          {user?.role === "demo" && type !== "demo" && <Alert severity="warning">{t("demo_leaves_sandbox")}</Alert>}

          {type === "user" && (
            <FormControl component="fieldset">
              <FormLabel component="legend">{t("roles_label")}</FormLabel>
              <FormGroup>
                {roles?.map((role) => (
                  <FormControlLabel
                    key={role.id}
                    sx={{ alignItems: "flex-start", mr: 0 }}
                    control={<Checkbox checked={roleIds.includes(role.id)} onChange={() => toggleRole(role.id)} />}
                    label={
                      <Box sx={{ pt: 1 }}>
                        {role.name}
                        {role.description && (
                          <Typography variant="body2" color="text.secondary">
                            {role.description}
                          </Typography>
                        )}
                      </Box>
                    }
                  />
                ))}
              </FormGroup>
              {roleIds.length === 0 && (
                <FormHelperText sx={{ mx: 0 }}>
                  {t(roles?.length === 0 ? "no_roles_yet" : "no_roles_chosen")}
                </FormHelperText>
              )}
            </FormControl>
          )}

          {protection === "own" ? (
            <Typography variant="body2" color="text.secondary">
              {t("own_password")}{" "}
              <Link component={RouterLink} to={ACCOUNT_PAGE.path}>
                {t("own_password_link")}
              </Link>
            </Typography>
          ) : (
            <TextField
              required={!user}
              label={user ? t("new_password") : t("password")}
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete="new-password"
              helperText={user ? t("new_password_help") : t("password_help")}
              slotProps={{ htmlInput: { minLength: 8, maxLength: 72 } }}
            />
          )}

          {user && !protection && (
            <FormControl>
              <FormControlLabel
                control={<Switch checked={active} onChange={(e) => setActive(e.target.checked)} />}
                label={t("active_label")}
              />
              <FormHelperText sx={{ mx: 0 }}>{t("active_help")}</FormHelperText>
            </FormControl>
          )}
        </DialogContent>
        <DialogActions sx={{ px: 3, pt: 2, pb: 3 }}>
          <Button disabled={pending} onClick={onClose}>
            {t("common:cancel")}
          </Button>
          <Button type="submit" variant="contained" loading={pending}>
            {user ? t("common:save") : t("common:create")}
          </Button>
        </DialogActions>
      </form>
    </Dialog>
  );
}
