export interface MasterMeSettings {
  enabled: boolean;
  preset: string;
  /** What differs from the preset, by the name of the parameter. Switches are 0 or 1. */
  settings: Record<string, number>;
}

/**
 * What every step does to the sound. Reductions are gains in dB, so at most 0: the strongest one of the last second.
 * Two values are left and right for peaks, and the middle and the sides for reductions.
 */
export interface MasterMeMeters {
  /** dBFS. */
  peak_in: [number, number];
  peak_out: [number, number];
  gate: number;
  /** How much the leveler rests, in percent. */
  leveler_brake: number;
  kneecomp: [number, number];
  /** From the lowest frequency range to the highest. */
  mscomp: [number, number][];
  limiter: number;
  brickwall: number;
}

export interface StationMasterMe extends MasterMeSettings {
  /** LUFS: that of even loudness while it is on. */
  target: number;
  /** `off` also while the station is stopped. */
  state: "off" | "running" | "bypassed";
  /** `code: detail`. */
  error: string | null;
  /** The last three seconds in LUFS, and what the leveler adds in dB. */
  levels: { input: number; output: number; gain: number } | null;
  /** `null` while it is not running. */
  meters: MasterMeMeters | null;
}

export interface MasterMeParameter {
  name: string;
  unit: "" | "dB" | "ms" | "Hz" | "%";
  min: number;
  max: number;
  step: number;
  is_switch: boolean;
  is_logarithmic: boolean;
}

export interface MasterMeCatalog {
  version: string;
  parameters: MasterMeParameter[];
  presets: { id: string; values: Record<string, number> }[];
}
