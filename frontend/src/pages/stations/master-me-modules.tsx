import ExpandMore from "@mui/icons-material/ExpandMore";
import Accordion from "@mui/material/Accordion";
import AccordionDetails from "@mui/material/AccordionDetails";
import AccordionSummary from "@mui/material/AccordionSummary";
import Box from "@mui/material/Box";
import Button from "@mui/material/Button";
import Chip from "@mui/material/Chip";
import FormControlLabel from "@mui/material/FormControlLabel";
import Switch from "@mui/material/Switch";
import Typography from "@mui/material/Typography";
import { useId, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { groupParameters, type Module, type ModuleGroup, type ModuleParameter } from "@/lib/master-me";
import type { MasterMeCatalog } from "@/types/master-me";
import { type Activity, MainMeter, ModuleMeters } from "./master-me-meters";
import { ParameterSlider } from "./parameter-slider";

interface Values {
  /** Of the preset, by the name of the parameter. */
  preset: Record<string, number>;
  /** What differs from it. */
  settings: Record<string, number>;
  onChange: (name: string, value: number) => void;
}

/** What the station works with, which may differ from what is being changed. */
interface Playing {
  values: Record<string, number>;
  /** `null` while there is nothing to show. */
  activity: Activity | null;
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
  const { t } = useTranslation("master-me");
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
            unit={unit}
            value={value}
            preset={preset[name]}
            disabled={disabled}
            onChange={(value) => onChange(name, value)}
          />
        );
      })}
    </Box>
  );
}

function ModuleSection({
  group,
  values,
  playing,
  isOpen,
  onToggle,
}: {
  group: ModuleGroup;
  values: Values;
  playing: Playing;
  isOpen: boolean;
  onToggle: (isOpen: boolean) => void;
}) {
  const { t } = useTranslation("master-me");
  const headId = useId();
  const { module, bypass, parameters } = group;
  const { preset, settings, onChange } = values;
  const isOn = !bypass || (settings[bypass] ?? preset[bypass]) === 0;
  const changes = [bypass, ...parameters.map(({ name }) => name)].filter((name) => name && name in settings).length;
  const bands = (["low", "high", null] as const)
    .map((band) => ({ band, parameters: parameters.filter((parameter) => parameter.band === band) }))
    .filter((band) => band.parameters.length > 0);
  const activity = bypass && playing.values[bypass] === 1 ? null : playing.activity;

  return (
    <Accordion
      variant="outlined"
      disableGutters
      expanded={isOpen}
      onChange={(_, isOpen) => onToggle(isOpen)}
      slotProps={{ transition: { unmountOnExit: true } }}
    >
      <AccordionSummary
        expandIcon={<ExpandMore />}
        aria-labelledby={headId}
        slotProps={{ content: { sx: { flexWrap: "wrap", alignItems: "center", columnGap: 2, rowGap: 0.5, mr: 1 } } }}
      >
        <Box id={headId} sx={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 1, flexGrow: 1 }}>
          <Typography color={isOn ? undefined : "text.secondary"}>{t(`module_${module}`)}</Typography>
          {!isOn && <Chip size="small" label={t("module_off")} />}
          {changes > 0 && (
            <Chip size="small" color="primary" variant="outlined" label={t("changes", { count: changes })} />
          )}
        </Box>
        {activity && <MainMeter module={module} activity={activity} />}
      </AccordionSummary>
      <AccordionDetails sx={{ display: "flex", flexDirection: "column", gap: 1.5 }}>
        <Typography variant="body2" color="text.secondary">
          {t(`module_${module}_help`)}
        </Typography>
        {activity && <ModuleMeters module={module} activity={activity} values={playing.values} />}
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

/** Every step of master_me with its settings, and what it does at the moment. */
export function MasterMeModules({
  catalog,
  playing,
  ...values
}: { catalog: MasterMeCatalog; playing: Playing } & Values) {
  const { t } = useTranslation("master-me");
  const groups = useMemo(() => groupParameters(catalog), [catalog]);
  const [open, setOpen] = useState<Module[]>([]);
  const areAllOpen = open.length === groups.length;
  return (
    <Box>
      <Box sx={{ display: "flex", justifyContent: "flex-end", mb: 0.5 }}>
        <Button size="small" onClick={() => setOpen(areAllOpen ? [] : groups.map(({ module }) => module))}>
          {t(areAllOpen ? "close_all" : "open_all")}
        </Button>
      </Box>
      {groups.map((group) => (
        <ModuleSection
          key={group.module}
          group={group}
          values={values}
          playing={playing}
          isOpen={open.includes(group.module)}
          onToggle={(isOpen) =>
            setOpen((open) => (isOpen ? [...open, group.module] : open.filter((module) => module !== group.module)))
          }
        />
      ))}
    </Box>
  );
}
