import Autocomplete from "@mui/material/Autocomplete";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControl from "@mui/material/FormControl";
import FormControlLabel from "@mui/material/FormControlLabel";
import FormLabel from "@mui/material/FormLabel";
import Radio from "@mui/material/Radio";
import RadioGroup from "@mui/material/RadioGroup";
import TextField from "@mui/material/TextField";
import Typography from "@mui/material/Typography";
import { type ReactNode, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { useCreateApiKey, useUpdateApiKey } from "@/hooks/use-api-keys";
import { useIsMobile } from "@/hooks/use-is-mobile";
import { reportHttpError } from "@/lib/report-error";
import { type Preset, presetOf, presetScopes } from "@/lib/token-scopes";
import { useSnackbar } from "@/providers/snackbar-provider";
import type { Station } from "@/types";
import type { ApiKey, Scope } from "@/types/api-keys";
import { ScopeTable } from "./scope-table";

const PRESETS: Preset[] = ["metadata", "read", "everything", "custom"];

/** The local day of a moment, as a date input wants it. */
function dayOf(value: string): string {
  const date = new Date(value);
  const twoDigits = (number: number) => String(number).padStart(2, "0");
  return `${date.getFullYear()}-${twoDigits(date.getMonth() + 1)}-${twoDigits(date.getDate())}`;
}

function Explained({ label, help }: { label: string; help: ReactNode }) {
  return (
    <Box sx={{ py: 1 }}>
      {label}
      <Typography variant="body2" color="text.secondary">
        {help}
      </Typography>
    </Box>
  );
}

/** Creates a token, or edits `token`. */
export function ApiTokenDialog({
  token,
  usable,
  stations,
  onCreated,
  onClose,
}: {
  token: ApiKey | null;
  usable: Scope[];
  stations: Station[];
  onCreated: (key: string) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation(["api-keys", "common"]);
  const { showError } = useSnackbar();
  const isMobile = useIsMobile("sm");
  const create = useCreateApiKey();
  const update = useUpdateApiKey();
  const titleId = useId();
  const savedDay = token?.expires_at ? dayOf(token.expires_at) : "";
  const [name, setName] = useState(token?.name ?? "");
  const [day, setDay] = useState(savedDay);
  const [preset, setPreset] = useState<Preset>(token ? presetOf(token.scopes, usable) : "metadata");
  const [scopes, setScopes] = useState<Scope[]>(token?.scopes ?? ["metadata:read"]);
  const [limited, setLimited] = useState(token !== null && token.station_ids !== null);
  // Deleted stations are left behind.
  const [chosen, setChosen] = useState(stations.filter((station) => token?.station_ids?.includes(station.id)));
  const pending = create.isPending || update.isPending;

  const changePreset = (next: Preset) => {
    // The table starts with what was chosen before.
    if (next !== "custom") setScopes(presetScopes(next, usable) ?? usable);
    setPreset(next);
  };

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    if (pending) return;
    // Until the end of that day, here.
    const expires_at = day ? new Date(`${day}T23:59:59`).toISOString() : null;
    const data = {
      name: name.trim(),
      scopes: preset === "custom" ? scopes : presetScopes(preset, usable),
      station_ids: limited ? chosen.map((station) => station.id) : null,
    };
    if (token) {
      update.mutate(
        { id: token.id, data: day === savedDay ? data : { ...data, expires_at } },
        { onSuccess: onClose, onError: (error) => reportHttpError(showError, error, t("save_failed")) },
      );
    } else {
      create.mutate(
        { ...data, expires_at },
        {
          onSuccess: ({ key }) => {
            onCreated(key);
            onClose();
          },
          onError: (error) => reportHttpError(showError, error, t("create_failed")),
        },
      );
    }
  };

  return (
    <Dialog
      open
      onClose={(_, reason) => {
        // A stray click must not throw away a long form.
        if (reason !== "backdropClick" && !pending) onClose();
      }}
      maxWidth="md"
      fullWidth
      fullScreen={isMobile}
      aria-labelledby={titleId}
      slotProps={{ paper: { component: "form", onSubmit: submit } }}
    >
      <DialogTitle id={titleId}>{token ? t("edit_title", { name: token.name }) : t("new")}</DialogTitle>
      <DialogContent
        sx={{ display: "flex", flexDirection: "column", gap: 3, pt: "8px !important", "& > *": { flexShrink: 0 } }}
      >
        <TextField
          required
          autoFocus={!token}
          label={t("name")}
          value={name}
          onChange={(e) => setName(e.target.value)}
          helperText={t("name_help")}
          slotProps={{ htmlInput: { maxLength: 255 } }}
        />
        <TextField
          type="date"
          label={t("expiry")}
          value={day}
          onChange={(e) => setDay(e.target.value)}
          helperText={t("expiry_help")}
          slotProps={{
            inputLabel: { shrink: true },
            // An expired token can be edited without choosing a new day.
            htmlInput: { min: day === savedDay ? undefined : dayOf(new Date().toISOString()) },
          }}
        />

        <FormControl>
          <FormLabel id={`${titleId}-rights`}>{t("rights")}</FormLabel>
          <RadioGroup
            aria-labelledby={`${titleId}-rights`}
            value={preset}
            onChange={(_, value) => changePreset(value as Preset)}
          >
            {PRESETS.map((option) => (
              <FormControlLabel
                key={option}
                value={option}
                sx={{ alignItems: "flex-start" }}
                control={<Radio slotProps={{ input: { "aria-label": t(`presets.${option}.label`) } }} />}
                label={<Explained label={t(`presets.${option}.label`)} help={t(`presets.${option}.help`)} />}
              />
            ))}
          </RadioGroup>
        </FormControl>
        {preset === "custom" && <ScopeTable scopes={scopes} usable={usable} onChange={setScopes} />}

        <Box>
          <FormControlLabel
            sx={{ alignItems: "flex-start" }}
            control={
              <Checkbox
                checked={limited}
                onChange={(e) => setLimited(e.target.checked)}
                slotProps={{ input: { "aria-label": t("limit_stations") } }}
              />
            }
            label={<Explained label={t("limit_stations")} help={t("limit_stations_help")} />}
          />
          {limited && (
            <Autocomplete
              multiple
              disableCloseOnSelect
              options={stations}
              value={chosen}
              onChange={(_, value) => setChosen(value)}
              getOptionLabel={(station) => station.name}
              getOptionKey={(station) => station.id}
              isOptionEqualToValue={(option, value) => option.id === value.id}
              noOptionsText={t("no_stations")}
              openText={t("common:open")}
              closeText={t("common:close")}
              clearText={t("common:clear")}
              renderInput={(params) => <TextField {...params} label={t("stations")} />}
              sx={{ mt: 1 }}
            />
          )}
        </Box>
      </DialogContent>
      <DialogActions sx={{ px: 3, py: 2 }}>
        <Button disabled={pending} onClick={onClose}>
          {t("common:cancel")}
        </Button>
        <Button
          type="submit"
          variant="contained"
          loading={pending}
          disabled={!name.trim() || (limited && chosen.length === 0)}
        >
          {token ? t("common:save") : t("common:create")}
        </Button>
      </DialogActions>
    </Dialog>
  );
}
