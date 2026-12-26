import Add from "@mui/icons-material/Add";
import Delete from "@mui/icons-material/Delete";
import Edit from "@mui/icons-material/Edit";
import Alert from "@mui/material/Alert";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Card from "@mui/material/Card";
import CardContent from "@mui/material/CardContent";
import Chip from "@mui/material/Chip";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import IconButton from "@mui/material/IconButton";
import Link from "@mui/material/Link";
import Skeleton from "@mui/material/Skeleton";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { CopyButton } from "@/components/copy-button";
import { useApiKeys, useDeleteApiKey, useUpdateApiKey, useUsableScopes } from "@/hooks/use-api-keys";
import { useStations } from "@/hooks/use-stations";
import { formatDateTime } from "@/lib/format-date-time";
import { reportHttpError } from "@/lib/report-error";
import { levelLabel, levelOf, presetOf, SCOPE_AREAS } from "@/lib/token-scopes";
import { ConfirmDialog } from "@/pages/admin/tts/confirm-dialog";
import { LoadError } from "@/pages/users/load-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { ApiKey, Scope } from "@/types/api-keys";
import { ApiTokenDialog } from "./api-token-dialog";

/** What a token may do, in as few words as possible. */
function useRights() {
  const { t } = useTranslation("api-keys");
  return (scopes: Scope[] | null, usable: Scope[]): string[] => {
    const preset = presetOf(scopes, usable);
    if (scopes === null || preset !== "custom") return [t(`presets.${preset}.label`)];
    const rights = SCOPE_AREAS.map(({ name }) => ({ name, level: levelOf(scopes, name) }))
      .filter(({ level }) => level !== "none")
      .map(({ name, level }) => `${t(`areas.${name}.label`)}: ${t(`levels.${levelLabel(name, level)}`)}`);
    return scopes.includes("library:delete") ? [...rights, t("library_delete")] : rights;
  };
}

function TokenItem({
  token,
  usable,
  stationNames,
  onEdit,
  onDelete,
}: {
  token: ApiKey;
  usable: Scope[];
  stationNames: Map<string, string>;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const { t, i18n } = useTranslation("api-keys");
  const { showError } = useSnackbar();
  const update = useUpdateApiKey();
  const describe = useRights();
  const expired = token.expires_at !== null && new Date(token.expires_at) <= new Date();
  const date = (value: string) => formatDateTime(value, i18n.language);
  const stations = token.station_ids?.flatMap((id) => stationNames.get(id) ?? []);

  const toggle = () =>
    update.mutate(
      { id: token.id, data: { is_active: !token.is_active } },
      { onError: (error) => reportHttpError(showError, error, t("save_failed")) },
    );

  return (
    <Box
      component="li"
      sx={{ display: "flex", flexWrap: "wrap", gap: 1, py: 2, borderTop: 1, borderColor: "divider", width: "100%" }}
    >
      <Box sx={{ flex: "1 1 240px", minWidth: 0 }}>
        <Typography sx={{ fontWeight: 600, overflowWrap: "anywhere" }}>{token.name}</Typography>
        <Typography variant="body2" color="text.secondary" sx={{ fontFamily: "monospace" }}>
          {token.key_prefix}…
        </Typography>
        <Box component="ul" aria-label={t("rights")} sx={{ display: "flex", flexWrap: "wrap", gap: 0.75, my: 1, p: 0 }}>
          {describe(token.scopes, usable).map((right) => (
            <Chip key={right} component="li" size="small" label={right} />
          ))}
          {stations?.map((name) => (
            <Chip
              key={name}
              component="li"
              size="small"
              variant="outlined"
              color="primary"
              label={t("only_station", { name })}
            />
          ))}
          {stations?.length === 0 && (
            <Chip component="li" size="small" variant="outlined" color="warning" label={t("no_stations_left")} />
          )}
        </Box>
        <Typography variant="body2" color="text.secondary">
          {token.last_used_at ? t("last_used", { date: date(token.last_used_at) }) : t("never_used")}
          {" · "}
          {token.expires_at
            ? t(expired ? "expired_at" : "expires", { date: date(token.expires_at) })
            : t("never_expires")}
        </Typography>
      </Box>
      <Box sx={{ display: "flex", alignItems: "center", alignSelf: "flex-start" }}>
        {expired ? (
          <Chip size="small" color="warning" label={t("expired")} />
        ) : (
          <Switch
            checked={token.is_active}
            disabled={update.isPending}
            onChange={toggle}
            slotProps={{ input: { "aria-label": t("active_named", { name: token.name }) } }}
          />
        )}
        <IconButton aria-label={t("edit_named", { name: token.name })} onClick={onEdit}>
          <Edit fontSize="small" />
        </IconButton>
        <IconButton aria-label={t("delete_named", { name: token.name })} color="error" onClick={onDelete}>
          <Delete fontSize="small" />
        </IconButton>
      </Box>
    </Box>
  );
}

function CreatedDialog({ token, onClose }: { token: string; onClose: () => void }) {
  const { t } = useTranslation(["api-keys", "common"]);
  const titleId = useId();
  return (
    <Dialog
      open
      // The token is gone afterwards, so only the button closes this.
      onClose={() => {}}
      aria-labelledby={titleId}
      maxWidth="sm"
      fullWidth
    >
      <DialogTitle id={titleId}>{t("created_title")}</DialogTitle>
      <DialogContent sx={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Alert severity="warning">{t("created_help")}</Alert>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1, p: 1.5, borderRadius: 2, bgcolor: "action.hover" }}>
          <Typography sx={{ flex: 1, fontFamily: "monospace", overflowWrap: "anywhere" }}>{token}</Typography>
          <CopyButton text={token} />
        </Box>
      </DialogContent>
      <DialogActions sx={{ px: 3, pb: 2 }}>
        <Button variant="contained" onClick={onClose}>
          {t("created_close")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}

export function ApiTokensSection() {
  const { t } = useTranslation(["api-keys", "common"]);
  const { showError } = useSnackbar();
  const tokens = useApiKeys();
  const scopes = useUsableScopes();
  const stationList = useStations();
  const stations = stationList.data;
  const deleteToken = useDeleteApiKey();
  const [editing, setEditing] = useState<ApiKey | "new" | null>(null);
  const [deleting, setDeleting] = useState<ApiKey | null>(null);
  const [created, setCreated] = useState<string | null>(null);

  const error = tokens.error ?? scopes.error ?? stationList.error;
  const ready = tokens.data && scopes.data && stations;
  const stationNames = new Map(stations?.map((station) => [station.id, station.name]));

  return (
    <Card variant="outlined" sx={{ borderRadius: 3 }}>
      <CardContent
        sx={{ display: "flex", flexDirection: "column", alignItems: "flex-start", gap: 2.5, p: { xs: 2, sm: 3 } }}
      >
        <div>
          <Typography variant="h6" component="h2">
            {t("title")}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {t("help")}{" "}
            <Link href="/api/docs" target="_blank" rel="noopener">
              {t("docs")}
            </Link>
          </Typography>
        </div>

        {ready ? (
          <>
            {tokens.data.length > 0 ? (
              <Box component="ul" sx={{ m: 0, p: 0, width: "100%", listStyle: "none" }}>
                {tokens.data.map((token) => (
                  <TokenItem
                    key={token.id}
                    token={token}
                    usable={scopes.data}
                    stationNames={stationNames}
                    onEdit={() => setEditing(token)}
                    onDelete={() => setDeleting(token)}
                  />
                ))}
              </Box>
            ) : (
              <Typography color="text.secondary">{t("empty")}</Typography>
            )}
            <Button variant="contained" startIcon={<Add />} onClick={() => setEditing("new")}>
              {t("new")}
            </Button>
          </>
        ) : error ? (
          <LoadError
            error={error}
            onRetry={() => {
              tokens.refetch();
              scopes.refetch();
              stationList.refetch();
            }}
          />
        ) : (
          <Skeleton variant="rounded" width="100%" height={120} />
        )}

        {ready && editing && (
          <ApiTokenDialog
            token={editing === "new" ? null : editing}
            usable={scopes.data}
            stations={stations}
            onCreated={setCreated}
            onClose={() => setEditing(null)}
          />
        )}
        {created && <CreatedDialog token={created} onClose={() => setCreated(null)} />}
        {deleting && (
          <ConfirmDialog
            title={t("delete_title", { name: deleting.name })}
            message={t("delete_message")}
            confirmLabel={t("common:delete")}
            pending={deleteToken.isPending}
            onConfirm={() =>
              deleteToken.mutate(deleting.id, {
                onSuccess: () => setDeleting(null),
                onError: (err) => reportHttpError(showError, err, t("delete_failed")),
              })
            }
            onClose={() => setDeleting(null)}
          />
        )}
      </CardContent>
    </Card>
  );
}
