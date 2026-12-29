import Box from "@mui/material/Box";
import Typography from "@mui/material/Typography";
import { useTranslation } from "react-i18next";
import { bandBorders, type Module } from "@/lib/master-me";
import type { MasterMeMeters, StationMasterMe } from "@/types/master-me";

/** The bar reaches from the origin to the value. */
interface Scale {
  min: number;
  max: number;
  origin: number;
}

const REDUCTION: Scale = { min: -12, max: 0, origin: 0 };
const GAIN: Scale = { min: -30, max: 30, origin: 0 };
const PEAK: Scale = { min: -60, max: 0, origin: -60 };
const PERCENT: Scale = { min: 0, max: 100, origin: 0 };

export interface Activity {
  levels: NonNullable<StationMasterMe["levels"]>;
  meters: MasterMeMeters;
}

interface Meter {
  label: "peak" | "peak_left" | "peak_right" | "reduction" | "gain" | "brake" | "middle" | "sides";
  value: number;
  scale: Scale;
}

const reduction = (value: number, label: Meter["label"] = "reduction"): Meter => ({ label, value, scale: REDUCTION });
const peaks = ([left, right]: [number, number]): Meter[] => [
  { label: "peak_left", value: left, scale: PEAK },
  { label: "peak_right", value: right, scale: PEAK },
];

/** The one that tells the most about a step, or `null` when nothing is measured there. */
function mainMeter(module: Module, { levels, meters }: Activity): Meter | null {
  switch (module) {
    case "input":
      return { label: "peak", value: Math.max(...meters.peak_in), scale: PEAK };
    case "leveler":
      return { label: "gain", value: levels.gain, scale: GAIN };
    case "kneecomp":
      return reduction(Math.min(...meters.kneecomp));
    case "mscomp":
      return reduction(Math.min(...meters.mscomp.flat()));
    case "eq":
      return null;
    default:
      return reduction(meters[module]);
  }
}

function allMeters(module: Module, activity: Activity): Meter[] {
  const { meters } = activity;
  const main = mainMeter(module, activity);
  switch (module) {
    case "input":
      return peaks(meters.peak_in);
    case "kneecomp":
      return [reduction(meters.kneecomp[0], "middle"), reduction(meters.kneecomp[1], "sides")];
    case "leveler":
      return [...(main ? [main] : []), { label: "brake", value: meters.leveler_brake, scale: PERCENT }];
    case "brickwall":
      return [...(main ? [main] : []), ...peaks(meters.peak_out)];
    default:
      return main ? [main] : [];
  }
}

function useMeterText() {
  const { i18n } = useTranslation();
  return ({ label, value, scale }: Meter) => {
    if (scale === PERCENT) return `${value.toLocaleString(i18n.language)} %`;
    const digits = { minimumFractionDigits: 1, maximumFractionDigits: 1 };
    const sign = scale === GAIN ? "exceptZero" : "auto";
    // "Turns down by" says it already.
    const shown = label === "reduction" ? Math.abs(value) : value;
    return `${shown.toLocaleString(i18n.language, { ...digits, signDisplay: sign })} dB`;
  };
}

const within = ({ min, max }: Scale, value: number) => Math.min(max, Math.max(min, value));

function Bar({ value, scale }: Pick<Meter, "value" | "scale">) {
  const place = (value: number) => ((within(scale, value) - scale.min) / (scale.max - scale.min)) * 100;
  const [from, to] = [place(scale.origin), place(value)].sort((a, b) => a - b);
  return (
    <Box
      sx={{
        position: "relative",
        flexGrow: 1,
        height: 8,
        borderRadius: 1,
        bgcolor: "action.hover",
        overflow: "hidden",
      }}
    >
      <Box
        sx={{
          position: "absolute",
          insetBlock: 0,
          left: `${from}%`,
          width: `${to - from}%`,
          bgcolor: scale === PEAK ? "success.main" : "primary.main",
          transition: "left 0.3s, width 0.3s",
          "@media (prefers-reduced-motion: reduce)": { transition: "none" },
        }}
      />
    </Box>
  );
}

/** For the head of a step. Screen readers find the same below, and are not told of every change here. */
export function MainMeter({ module, activity }: { module: Module; activity: Activity }) {
  const { t } = useTranslation("master-me");
  const text = useMeterText();
  const meter = mainMeter(module, activity);
  if (!meter) return null;
  return (
    <Box
      aria-hidden
      sx={{ display: "flex", alignItems: "center", gap: 1.5, width: { xs: "100%", sm: 300 }, flexShrink: 0 }}
    >
      <Typography variant="caption" color="text.secondary" sx={{ width: 130, whiteSpace: "nowrap" }}>
        {t(`meter_${meter.label}`)} {text(meter)}
      </Typography>
      <Bar {...meter} />
    </Box>
  );
}

const BAND_HEIGHT = 44;

/** The reductions by frequency: of the middle upwards, and of the sides downwards. */
function Bands({ bands, borders }: { bands: [number, number][]; borders: number[] }) {
  const { t, i18n } = useTranslation("master-me");
  const text = useMeterText();
  const frequency = (value: number) => Number(value.toPrecision(2)).toLocaleString(i18n.language);
  const range = (index: number) => {
    if (index === 0) return t("range_below", { to: frequency(borders[0]) });
    if (index === borders.length) return t("range_above", { from: frequency(borders[index - 1]) });
    return t("range_between", { from: frequency(borders[index - 1]), to: frequency(borders[index]) });
  };
  return (
    <Box sx={{ display: "flex", gap: 1, maxWidth: 560 }}>
      <Box sx={{ display: "flex", flexDirection: "column" }}>
        {(["middle", "sides"] as const).map((part) => (
          <Box key={part} sx={{ height: BAND_HEIGHT, display: "flex", alignItems: "center" }}>
            <Typography variant="caption" color="text.secondary">
              {t(`meter_${part}`)}
            </Typography>
          </Box>
        ))}
      </Box>
      <Box sx={{ display: "flex", flexGrow: 1, gap: "2px", minWidth: 0 }}>
        {bands.map((parts, index) => (
          <Box key={range(index)} title={range(index)} sx={{ flex: "1 1 0", minWidth: 0 }}>
            {(["middle", "sides"] as const).map((part, row) => (
              <Box
                key={part}
                role="meter"
                aria-label={`${t(`meter_${part}`)}, ${range(index)}`}
                aria-valuemin={REDUCTION.min}
                aria-valuemax={REDUCTION.max}
                aria-valuenow={within(REDUCTION, parts[row])}
                aria-valuetext={text(reduction(parts[row], part))}
                sx={{
                  height: BAND_HEIGHT,
                  display: "flex",
                  alignItems: row === 0 ? "flex-end" : "flex-start",
                  bgcolor: "action.hover",
                  borderTop: row === 1 ? "2px solid" : undefined,
                  borderColor: "divider",
                }}
              >
                <Box
                  sx={{
                    width: "100%",
                    height: `${(within(REDUCTION, parts[row]) / REDUCTION.min) * 100}%`,
                    bgcolor: "primary.main",
                    transition: "height 0.3s",
                    "@media (prefers-reduced-motion: reduce)": { transition: "none" },
                  }}
                />
              </Box>
            ))}
            {/* At the border to the range before. */}
            <Typography variant="caption" color="text.secondary" component="div" sx={{ height: 20 }}>
              {index > 0 && frequency(borders[index - 1])}
            </Typography>
          </Box>
        ))}
      </Box>
      <Typography variant="caption" color="text.secondary" sx={{ alignSelf: "flex-end", height: 20 }}>
        Hz
      </Typography>
    </Box>
  );
}

/** Everything that is measured at one step. `values` are the settings that it works with. */
export function ModuleMeters({
  module,
  activity,
  values,
}: {
  module: Module;
  activity: Activity;
  values: Record<string, number>;
}) {
  const { t } = useTranslation("master-me");
  const text = useMeterText();
  if (module === "mscomp") {
    const bands = activity.meters.mscomp;
    return <Bands bands={bands} borders={bandBorders(values, bands.length)} />;
  }
  const meters = allMeters(module, activity);
  if (meters.length === 0) return null;
  return (
    <Box sx={{ display: "flex", flexDirection: "column", gap: 0.75, maxWidth: 560 }}>
      {meters.map((meter) => {
        const { label, value, scale } = meter;
        return (
          <Box
            key={label}
            role="meter"
            aria-label={`${t(`module_${module}`)}: ${t(`meter_${label}`)}`}
            aria-valuemin={scale.min}
            aria-valuemax={scale.max}
            aria-valuenow={within(scale, value)}
            aria-valuetext={text(meter)}
            sx={{ display: "flex", alignItems: "center", gap: 1.5 }}
          >
            <Typography variant="body2" sx={{ width: 110, flexShrink: 0 }}>
              {t(`meter_${label}`)}
            </Typography>
            <Bar value={value} scale={scale} />
            <Typography variant="body2" sx={{ width: 72, flexShrink: 0, textAlign: "right", whiteSpace: "nowrap" }}>
              {text(meter)}
            </Typography>
          </Box>
        );
      })}
    </Box>
  );
}
