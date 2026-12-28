/** Everything about a campaign that is decided in its form. */
export interface CampaignSettings {
  name: string;
  advertiser: string;
  enabled: boolean;
  /** `YYYY-MM-DD`, both days included. */
  starts_on: string;
  ends_on: string;
  plays_per_day: number;
  /** 0 = Monday ... 6 = Sunday; empty = every day. */
  days: number[];
  /** `HH:MM:SS`; both or none. */
  window_start: string | null;
  window_end: string | null;
  /** `null`: as many as the days give. */
  total_plays: number | null;
}

export type CampaignState = "planned" | "running" | "paused" | "ended";

export interface Spot {
  id: string;
  name: string;
  enabled: boolean;
  /** 1 to 100: how often it is chosen compared with the others. */
  weight: number;
  duration_ms: number;
  file_size: number;
  mime_type: string;
  /** LUFS. */
  loudness: number | null;
  created_at: string;
}

export type UpdateSpot = Partial<Pick<Spot, "name" | "enabled" | "weight">>;

export interface SpotUploadResult {
  spots: Spot[];
  errors: { file_name: string; code: string }[];
}

export interface Campaign extends CampaignSettings {
  id: string;
  station_id: string;
  state: CampaignState;
  today: { planned: number; aired: number };
  aired_total: number;
  spots: Spot[];
  created_at: string;
  updated_at: string;
}

/** Has either `times` or `every_minutes`. */
export interface AdBreakSettings {
  name: string;
  enabled: boolean;
  /** As `HH:MM:SS`. */
  times: string[];
  every_minutes: number | null;
  days: number[];
  /** With the opening and the closing. Speech counts with its expected length. */
  max_seconds: number;
  /** In the order in which they are heard, with the spots in the middle. */
  opening_set_id: string | null;
  opening_template_id: string | null;
  closing_template_id: string | null;
  closing_set_id: string | null;
}

export interface AdBreak extends AdBreakSettings {
  id: string;
  station_id: string;
  created_at: string;
  updated_at: string;
}

/** Calendar days of the server as `YYYY-MM-DD`, both included. */
export interface ReportPeriod {
  from: string;
  to: string;
}

interface Totals {
  planned: number;
  aired: number;
  missed: number;
}

export interface CampaignReport extends Totals {
  campaign_id: string;
  name: string;
  advertiser: string;
  /** Only its plays are left. */
  deleted: boolean;
  days: (Totals & { day: string })[];
}

export interface AdPlay {
  id: number;
  spot_id: string;
  campaign_name: string;
  advertiser: string;
  spot_name: string;
  started_at: string;
  duration_ms: number;
  seconds_heard: number;
  /** Whether it counts. */
  completed: boolean;
  listeners: number;
}

export interface PaginatedAdPlays {
  plays: AdPlay[];
  total: number;
  page: number;
  per_page: number;
}

/** What a CSV file has a row for. */
export type ExportRows = "days" | "plays";
