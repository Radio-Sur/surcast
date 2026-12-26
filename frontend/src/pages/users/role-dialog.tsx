import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { useSaveRole } from "@/hooks/use-roles";
import { useStations } from "@/hooks/use-stations";
import {
  GLOBAL_PERMISSION_GROUPS,
  GLOBAL_PERMISSIONS,
  STATION_PERMISSION_GROUPS,
  STATION_PERMISSIONS,
  withIncluded,
} from "@/lib/permissions";
import { reportHttpError } from "@/lib/report-error";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { GlobalPermission, Role, StationPermission } from "@/types/accounts";
import { PermissionSection } from "./permission-section";

/** Creates a role, or edits `role`. */
export function RoleDialog({ role, onClose }: { role: Role | null; onClose: () => void }) {
  const { t } = useTranslation(["users", "common"]);
  const { showError } = useSnackbar();
  const isMobile = useIsMobile("sm");
  const { data: allStations } = useStations();
  const saveRole = useSaveRole();
  const titleId = useId();
  const [name, setName] = useState(role?.name ?? "");
  const [description, setDescription] = useState(role?.description ?? "");
  const [permissions, setPermissions] = useState<GlobalPermission[]>(role?.permissions ?? []);
  const [everyStation, setEveryStation] = useState<StationPermission[]>(role?.all_stations_permissions ?? []);
  const [stations, setStations] = useState(role?.stations ?? []);

  const savedStations = role?.stations.map((station) => station.station_id) ?? [];
  const available = (allStations ?? []).filter((station) => !stations.some((own) => own.station_id === station.id));

  const changeStation = (id: string, selected: StationPermission[]) =>
    setStations((own) =>
      own.map((station) => (station.station_id === id ? { ...station, permissions: selected } : station)),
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
          stations: stations
            .filter((station) => station.permissions.length > 0)
            .map((station) => ({
              station_id: station.station_id,
              permissions: withIncluded(STATION_PERMISSIONS, station.permissions),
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
        <PermissionSection
          title={t("all_stations")}
          help={t("section_all_stations_help")}
          groups={STATION_PERMISSION_GROUPS}
          selected={everyStation}
          defaultExpanded
          onChange={setEveryStation}
        />

        <Box>
          <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
            {t("section_stations")}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {t("section_stations_help")}
          </Typography>
        </Box>
        {stations.map(({ station_id: id, permissions: selected }) => (
          <PermissionSection
            key={id}
            title={allStations?.find((station) => station.id === id)?.name ?? "…"}
            help={everyStation.length > 0 ? t("section_station_inherits") : undefined}
            groups={STATION_PERMISSION_GROUPS}
            selected={selected}
            inherited={everyStation}
            defaultExpanded={!savedStations.includes(id)}
            onChange={(next) => changeStation(id, next)}
          >
            <Button
              color="error"
              sx={{ alignSelf: "flex-start" }}
              onClick={() => setStations((own) => own.filter((station) => station.station_id !== id))}
            >
              {t("station_remove")}
            </Button>
          </PermissionSection>
        ))}
        {available.length > 0 && (
          <TextField
            select
            label={t("station_add")}
            value=""
            onChange={(e) =>
              setStations((own) => [...own, { station_id: e.target.value, permissions: ["station.view"] }])
            }
            slotProps={{ select: { native: true }, inputLabel: { shrink: true } }}
          >
            <option value="">{t("station_choose")}</option>
            {available.map((station) => (
              <option key={station.id} value={station.id}>
                {station.name}
              </option>
            ))}
          </TextField>
        )}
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
