import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import FormGroup from "@mui/material/FormGroup";
import Typography from "@mui/material/Typography";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { AzuracastContents, AzuracastSelection } from "@/types/azuracast";
import { CheckOption } from "./check-option";
import { hasAccounts, initialChoice, type StationChoice, summarize, toSelection } from "./selection";
import { StationFields } from "./station-fields";
import { useAmountText } from "./use-amount-text";

/** Chooses what to import. It keeps the first contents it gets, so mount it anew for another archive. */
export function SelectionForm({
  contents,
  pending,
  onSubmit,
  onCancel,
}: {
  contents: AzuracastContents;
  pending: boolean;
  onSubmit: (selection: AzuracastSelection) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation(["azuracast-selection", "common"]);
  const amountText = useAmountText();
  const [choice, setChoice] = useState(() => initialChoice(contents));
  const total = summarize(contents, choice);
  const empty = !choice.accounts && !choice.settings && total.stations === 0;

  const changeStation = (id: number, change: Partial<StationChoice>) =>
    setChoice((previous) => ({
      ...previous,
      stations: { ...previous.stations, [id]: { ...previous.stations[id], ...change } },
    }));

  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 3 }}>
      <Box>
        <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
          {t("general_title")}
        </Typography>
        <FormGroup>
          <CheckOption
            label={t("accounts_label")}
            hint={
              hasAccounts(contents)
                ? t("accounts_hint", {
                    accounts: t("accounts", { count: contents.accounts }),
                    roles: t("roles", { count: contents.roles }),
                  })
                : t("part_missing")
            }
            checked={choice.accounts}
            disabled={!hasAccounts(contents)}
            onChange={(accounts) => setChoice((previous) => ({ ...previous, accounts }))}
          />
          <CheckOption
            label={t("settings_label")}
            hint={t("settings_hint")}
            checked={choice.settings}
            onChange={(settings) => setChoice((previous) => ({ ...previous, settings }))}
          />
        </FormGroup>
      </Box>

      {contents.stations.length > 0 && (
        <Box sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
          <Box>
            <Typography variant="subtitle1" component="h3" sx={{ fontWeight: 600 }}>
              {t("stations_title")}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {t("stations_hint")}
            </Typography>
          </Box>
          {contents.stations.map((station) => (
            <StationFields
              key={station.id}
              station={station}
              choice={choice.stations[station.id]}
              defaultExpanded={contents.stations.length === 1}
              onChange={(change) => changeStation(station.id, change)}
            />
          ))}
        </Box>
      )}

      <Box
        sx={{
          display: "flex",
          flexDirection: { xs: "column", sm: "row" },
          alignItems: { xs: "stretch", sm: "center" },
          gap: 1,
        }}
      >
        <Typography variant="body2" sx={{ flex: 1, mb: { xs: 1, sm: 0 } }}>
          {empty
            ? t("summary_empty")
            : t("summary", { stations: t("stations", { count: total.stations }), amount: amountText(total) })}
        </Typography>
        <Button onClick={onCancel}>{t("common:cancel")}</Button>
        <Button variant="contained" disabled={empty || pending} onClick={() => onSubmit(toSelection(contents, choice))}>
          {t("import")}
        </Button>
      </Box>
    </Box>
  );
}
