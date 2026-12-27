/** Whatever the date, not on holidays, or only on them. The date it begins on counts. */
export type HolidayRule = "any" | "skip" | "only";

/** When something may be on air, as `YYYY-MM-DD`, both included. `null` is no limit. */
export interface Validity {
  valid_from: string | null;
  valid_until: string | null;
}

/** What leaves out single dates of a schedule or an event. */
export interface DateLimits {
  holiday_rule: HolidayRule;
  excluded_dates: string[];
}

export interface Holiday {
  id: string;
  station_id: string;
  name: string;
  date: string;
  /** On that day of every year. 29 February counts in leap years only. */
  yearly: boolean;
  created_at: string;
  updated_at: string;
}

export type SaveHoliday = Pick<Holiday, "name" | "date" | "yearly">;
