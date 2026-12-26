export interface StereoToolSoftware {
  installed: boolean;
  version: string | null;
  has_license_key: boolean;
  /** `code: detail`. */
  error: string | null;
}

export interface StationStereoTool {
  installed: boolean;
  enabled: boolean;
  preset_name: string | null;
  /** `off` also while the station is stopped. */
  state: "off" | "starting" | "running" | "bypassed";
  /** `code: detail`. */
  error: string | null;
  delay_ms: number | null;
}
