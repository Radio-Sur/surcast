import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import TextField from "@mui/material/TextField";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { usePlaylists } from "@/hooks/use-playlists";
import { useSaveRole } from "@/hooks/use-roles";
import { useStations } from "@/hooks/use-stations";
import {
  GLOBAL_PERMISSION_GROUPS,
  GLOBAL_PERMISSIONS,
  PLAYLIST_PERMISSION_GROUPS,
  PLAYLIST_PERMISSIONS,
  STATION_PERMISSION_GROUPS,
  STATION_PERMISSIONS,
  withIncluded,
} from "@/lib/permissions";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { GlobalPermission, Permission, PlaylistPermission, Role, StationPermission } from "@/types/accounts";
import { type Grant, GrantSections } from "./grant-sections";
import { PermissionSection } from "./permission-section";

/** Without what grants nothing, and with what is implied spelled out. */
function completed<P extends Permission>(all: readonly P[], grants: Grant<P>[]): Grant<P>[] {
  return grants
    .filter(({ permissions }) => permissions.length > 0)
    .map(({ id, permissions }) => ({ id, permissions: withIncluded(all, permissions) }));
}

/** Creates a role, or edits `role`. */
export function RoleDialog({ role, onClose }: { role: Role | null; onClose: () => void }) {
  const { t } = useTranslation(["users", "common"]);
  const { showError } = useSnackbar();
  const isMobile = useIsMobile("sm");
  const { data: allStations } = useStations();
  const { data: allPlaylists } = usePlaylists();
  const saveRole = useSaveRole();
  const titleId = useId();
  const [name, setName] = useState(role?.name ?? "");
  const [description, setDescription] = useState(role?.description ?? "");
  const [permissions, setPermissions] = useState<GlobalPermission[]>(role?.permissions ?? []);
  const [everyStation, setEveryStation] = useState<StationPermission[]>(role?.all_stations_permissions ?? []);
  const [stations, setStations] = useState<Grant<StationPermission>[]>(
    () => role?.stations.map(({ station_id: id, permissions }) => ({ id, permissions })) ?? [],
  );
  const [everyPlaylist, setEveryPlaylist] = useState<PlaylistPermission[]>(role?.all_playlists_permissions ?? []);
  const [playlists, setPlaylists] = useState<Grant<PlaylistPermission>[]>(
    () => role?.playlists.map(({ playlist_id: id, permissions }) => ({ id, permissions })) ?? [],
  );

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    if (saveRole.isPending) return;
    saveRole.mutate(
      {
        id: role?.id,
        data: {
          name: name.trim(),
          description: description.trim(),
          permissions: withIncluded(GLOBAL_PERMISSIONS, permissions),
          all_stations_permissions: withIncluded(STATION_PERMISSIONS, everyStation),
          stations: completed(STATION_PERMISSIONS, stations).map(({ id: station_id, permissions }) => ({
            station_id,
            permissions,
          })),
          all_playlists_permissions: withIncluded(PLAYLIST_PERMISSIONS, everyPlaylist),
          playlists: completed(PLAYLIST_PERMISSIONS, playlists).map(({ id: playlist_id, permissions }) => ({
            playlist_id,
            permissions,
          })),
        },
      },
      {
        onSuccess: onClose,
        onError: (error) => reportHttpError(showError, error, "Failed to save role"),
      },
    );
  };

  return (
    <Dialog
      open
      onClose={(_, reason) => {
        // A stray click must not throw away a long form.
        if (reason !== "backdropClick" && !saveRole.isPending) onClose();
      }}
      maxWidth="md"
      fullWidth
      fullScreen={isMobile}
      scroll="paper"
      aria-labelledby={titleId}
      slotProps={{ paper: { component: "form", onSubmit: submit } }}
    >
      <DialogTitle id={titleId}>{role ? t("role_edit_title", { name: role.name }) : t("role_new")}</DialogTitle>
      <DialogContent
        sx={{ display: "flex", flexDirection: "column", gap: 2, pt: "8px !important", "& > *": { flexShrink: 0 } }}
      >
        <TextField
          required
          autoFocus={!role}
          label={t("role_name")}
          value={name}
          onChange={(e) => setName(e.target.value)}
          slotProps={{ htmlInput: { maxLength: 255 } }}
        />
        <TextField
          label={t("role_description")}
          value={description}
          onChange={(e) => setDescription(e.target.value)}
          helperText={t("role_description_help")}
          multiline
        />

        <PermissionSection
          title={t("section_global")}
          groups={GLOBAL_PERMISSION_GROUPS}
          selected={permissions}
          defaultExpanded
          onChange={setPermissions}
        />
        <GrantSections
          texts={{
            every: t("all_playlists"),
            everyHelp: t("section_all_playlists_help"),
            single: t("section_playlists"),
            singleHelp: t("section_playlists_help"),
            inherits: t("section_playlist_inherits"),
            add: t("playlist_add"),
            choose: t("playlist_choose"),
            none: t("playlist_none"),
            remove: t("playlist_remove"),
          }}
          groups={PLAYLIST_PERMISSION_GROUPS}
          view="playlist.view"
          objects={allPlaylists}
          every={everyPlaylist}
          grants={playlists}
          onEveryChange={setEveryPlaylist}
          onGrantsChange={setPlaylists}
        />
        <GrantSections
          texts={{
            every: t("all_stations"),
            everyHelp: t("section_all_stations_help"),
            single: t("section_stations"),
            singleHelp: t("section_stations_help"),
            inherits: t("section_station_inherits"),
            add: t("station_add"),
            choose: t("station_choose"),
            none: t("station_none"),
            remove: t("station_remove"),
          }}
          groups={STATION_PERMISSION_GROUPS}
          view="station.view"
          objects={allStations}
          every={everyStation}
          grants={stations}
          onEveryChange={setEveryStation}
          onGrantsChange={setStations}
        />
      </DialogContent>
      <DialogActions sx={{ px: 3, py: 2 }}>
        <Button disabled={saveRole.isPending} onClick={onClose}>
          {t("common:cancel")}
        </Button>
        <Button type="submit" variant="contained" loading={saveRole.isPending} disabled={!name.trim()}>
          {t("common:save")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
