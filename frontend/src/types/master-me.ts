/** `unmeasured`: only what even loudness cannot take care of. */
export type MasterMeScope = "all" | "unmeasured";

export interface MasterMeSettings {
  enabled: boolean;
  preset: string;
  /** What differs from the preset, by the name of the parameter. Switches are 0 or 1. */
  settings: Record<string, number>;
  scope: MasterMeScope;
}

export interface StationMasterMe extends MasterMeSettings {
  /** LUFS: that of even loudness while it is on. */
  target: number;
  /** `off` also while the station is stopped. */
  state: "off" | "running" | "bypassed";
  /** `code: detail`. */
  error: string | null;
  /** False while the scope leaves the song on air alone. */
  is_heard: boolean;
  /** The last three seconds in LUFS, and what the leveler adds in dB. */
  levels: { input: number; output: number; gain: number } | null;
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
