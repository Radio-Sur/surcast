import type { MasterMeCatalog, MasterMeParameter } from "@/types/master-me";

/** The steps of master_me, in the order in which the sound passes them. */
export const MODULES = ["input", "gate", "eq", "leveler", "kneecomp", "mscomp", "limiter", "brickwall"] as const;
export type Module = (typeof MODULES)[number];

/** Names without the module they belong to. */
const KNOWN = [
  "in_gain",
  "mono",
  "phase_l",
  "phase_r",
  "dc_blocker",
  "stereo_correct",
  "threshold",
  "attack",
  "hold",
  "release",
  "highpass_freq",
  "tilt_gain",
  "side_gain",
  "side_freq",
  "side_bandwidth",
  "speed",
  "brake_threshold",
  "max_plus",
  "max_minus",
  "strength",
  "knee",
  "link",
  "fffb",
  "makeup",
  "drywet",
  "crossover",
  "output_gain",
  "ceiling",
] as const;

export interface ModuleParameter extends MasterMeParameter {
  /** Of the multiband compressor. */
  band: "low" | "high" | null;
  /** `null`: a later version of the server has it, and there is no text for it. */
  label: (typeof KNOWN)[number] | null;
}

export interface ModuleGroup {
  module: Module;
  /** The parameter that takes the module out of the way. The input has none. */
  bypass: string | null;
  parameters: ModuleParameter[];
}

/** The parameters by module. The target loudness belongs to none of them. */
export function groupParameters({ parameters }: MasterMeCatalog): ModuleGroup[] {
  const groups = MODULES.map((module): ModuleGroup => ({ module, bypass: null, parameters: [] }));
  for (const parameter of parameters) {
    if (parameter.name === "target") continue;
    const group = groups.find(({ module }) => parameter.name.startsWith(`${module}_`)) ?? groups[0];
    const name = group === groups[0] ? parameter.name : parameter.name.slice(group.module.length + 1);
    if (name === "bypass") {
      group.bypass = parameter.name;
      continue;
    }
    const band = name.startsWith("low_") ? "low" : name.startsWith("high_") ? "high" : null;
    const label = band ? name.slice(band.length + 1) : name;
    group.parameters.push({ ...parameter, band, label: KNOWN.find((known) => known === label) ?? null });
  }
  return groups.filter((group) => group.parameters.length > 0);
}

/**
 * The values of a slider that has about the same ratio between all of them: every value with two digits, which is as
 * exact as anybody hears.
 */
export function logarithmicValues({ min, max, step }: MasterMeParameter) {
  const values: number[] = [];
  for (let value = min; value < max; value += Math.max(step, 10 ** (Math.floor(Math.log10(value)) - 1))) {
    values.push(value);
  }
  return [...values, max];
}

/** The value of a slider that is nearest to a typed one. */
export function nearestValue({ min, max, step }: MasterMeParameter, typed: number) {
  const value = min + Math.round((typed - min) / step) * step;
  // Without what binary fractions leave behind.
  return Math.min(max, Math.max(min, Number(value.toFixed(3))));
}

/** The borders between the frequency ranges of the multiband compressor in Hz: equal ratios from the first to the last. */
export function bandBorders(values: Record<string, number>, bands: number) {
  const { mscomp_low_crossover: low, mscomp_high_crossover: high } = values;
  return Array.from({ length: bands - 1 }, (_, index) => low * (high / low) ** (index / (bands - 2)));
}

/** Where the value is in the list, or the one nearest to it. */
export function nearestIndex(values: number[], value: number) {
  const distance = (index: number) => Math.abs(values[index] - value);
  return values.reduce((nearest, _, index) => (distance(index) < distance(nearest) ? index : nearest), 0);
}

/** `settings` with another value, which is left out when the preset has the same. */
export function changeSetting(
  settings: Record<string, number>,
  preset: Record<string, number>,
  name: string,
  value: number,
) {
  const { [name]: _, ...others } = settings;
  return value === preset[name] ? others : { ...others, [name]: value };
}

export function sameSettings(a: Record<string, number>, b: Record<string, number>) {
  const names = Object.keys(a);
  return names.length === Object.keys(b).length && names.every((name) => a[name] === b[name]);
}
