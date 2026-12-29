import ExpandMore from "@mui/icons-material/ExpandMore";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import Chip from "@mui/material/Chip";
import FormControlLabel from "@mui/material/FormControlLabel";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { groupParameters, type ModuleGroup, type ModuleParameter } from "@/lib/master-me";
import type { MasterMeCatalog } from "@/types/master-me";
import { ParameterSlider } from "./parameter-slider";

interface Values {
  /** Of the preset, by the name of the parameter. */
  preset: Record<string, number>;
  /** What differs from it. */
  settings: Record<string, number>;
  onChange: (name: string, value: number) => void;
}

function Parameters({
  parameters,
  disabled,
  values,
}: {
  parameters: ModuleParameter[];
  disabled: boolean;
  values: Values;
}) {
  const { t, i18n } = useTranslation("master-me");
  const { preset, settings, onChange } = values;
  return (
    <Box sx={{ display: "grid", gridTemplateColumns: { xs: "1fr", md: "1fr 1fr" }, columnGap: 4, rowGap: 1 }}>
      {parameters.map((parameter) => {
        const { name, unit } = parameter;
        const label = parameter.label ? t(`param_${parameter.label}`) : name;
        const value = settings[name] ?? preset[name];
        return parameter.is_switch ? (
          <FormControlLabel
            key={name}
            control={<Switch checked={value === 1} onChange={(e) => onChange(name, e.target.checked ? 1 : 0)} />}
            label={label}
            disabled={disabled}
          />
        ) : (
          <ParameterSlider
            key={name}
            parameter={parameter}
            label={label}
            value={value}
            preset={preset[name]}
            format={(value) => `${value.toLocaleString(i18n.language)} ${unit}`.trim()}
            disabled={disabled}
            onChange={(value) => onChange(name, value)}
          />
        );
      })}
    </Box>
  );
}

function ModuleSection({ group, values }: { group: ModuleGroup; values: Values }) {
  const { t } = useTranslation("master-me");
  const { module, bypass, parameters } = group;
  const { preset, settings, onChange } = values;
  const isOn = !bypass || (settings[bypass] ?? preset[bypass]) === 0;
  const changes = [bypass, ...parameters.map(({ name }) => name)].filter((name) => name && name in settings).length;
  const bands = (["low", "high", null] as const)
    .map((band) => ({ band, parameters: parameters.filter((parameter) => parameter.band === band) }))
    .filter((band) => band.parameters.length > 0);

  return (
    <Accordion variant="outlined" disableGutters slotProps={{ transition: { unmountOnExit: true } }}>
      <AccordionSummary expandIcon={<ExpandMore />}>
        <Box sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1 }}>
          <Typography color={isOn ? undefined : "text.secondary"}>{t(`module_${module}`)}</Typography>
          {!isOn && <Chip size="small" label={t("module_off")} />}
          {changes > 0 && (
            <Chip size="small" color="primary" variant="outlined" label={t("changes", { count: changes })} />
          )}
        </Box>
      </AccordionSummary>
      <AccordionDetails sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
        <Typography variant="body2" color="text.secondary">
          {t(`module_${module}_help`)}
        </Typography>
        {bypass && (
          <FormControlLabel
            control={<Switch checked={isOn} onChange={(e) => onChange(bypass, e.target.checked ? 0 : 1)} />}
            label={t("module_on")}
          />
        )}
        {bands.map(({ band, parameters }) => (
          <Box key={band}>
            {band && (
              <Typography variant="subtitle2" component="h4" gutterBottom>
                {t(`band_${band}`)}
              </Typography>
            )}
            <Parameters parameters={parameters} disabled={!isOn} values={values} />
          </Box>
        ))}
      </AccordionDetails>
    </Accordion>
  );
}

/** Every step of master_me with its settings. */
export function MasterMeModules({ catalog, ...values }: { catalog: MasterMeCatalog } & Values) {
  const groups = useMemo(() => groupParameters(catalog), [catalog]);
  return (
    <Box>
      {groups.map((group) => (
        <ModuleSection key={group.module} group={group} values={values} />
      ))}
    </Box>
  );
}
