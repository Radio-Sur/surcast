import type { Campaign, CampaignSettings, ReportPeriod } from "@/types/campaigns";
import { isBetween, toInput, toTime, windowError } from "./rule-form";

export const MAX_PLAYS_PER_DAY = 1000;
export const MAX_TOTAL_PLAYS = 1_000_000;
export const MAX_WEIGHT = 100;
const MAX_REPORT_DAYS = 366;
const REPORT_DAYS = 30;
const DAY_MS = 24 * 60 * 60 * 1000;

/** Dialog state: raw input values, "" for "not set". */
export interface CampaignForm {
  name: string;
  advertiser: string;
  starts_on: string;
  ends_on: string;
  plays_per_day: string;
  total_plays: string;
  days: number[];
  window_start: string;
  window_end: string;
}

/** The local calendar day, `offset` days later, as `YYYY-MM-DD`. */
export function calendarDay(offset = 0) {
  const now = new Date();
  const day = new Date(now.getFullYear(), now.getMonth(), now.getDate() + offset);
  const two = (value: number) => String(value).padStart(2, "0");
  return `${day.getFullYear()}-${two(day.getMonth() + 1)}-${two(day.getDate())}`;
}

export function formatDay(day: string, language: string) {
  return new Date(`${day}T00:00:00`).toLocaleDateString(language, { dateStyle: "medium" });
}

export function campaignToForm(campaign: Campaign | null): CampaignForm {
  return {
    name: campaign?.name ?? "",
    advertiser: campaign?.advertiser ?? "",
    starts_on: campaign?.starts_on ?? calendarDay(),
    ends_on: campaign?.ends_on ?? calendarDay(REPORT_DAYS - 1),
    plays_per_day: String(campaign?.plays_per_day ?? 8),
    total_plays: campaign?.total_plays?.toString() ?? "",
    days: campaign?.days ?? [],
    window_start: toInput(campaign?.window_start ?? null),
    window_end: toInput(campaign?.window_end ?? null),
  };
}

export function areDatesValid({ starts_on, ends_on }: CampaignForm) {
  return starts_on !== "" && ends_on !== "" && starts_on <= ends_on;
}

export function isTotalValid({ total_plays }: CampaignForm) {
  return total_plays === "" || isBetween(total_plays, 1, MAX_TOTAL_PLAYS);
}

export function isCampaignValid(form: CampaignForm) {
  return (
    form.name.trim() !== "" &&
    form.advertiser.trim() !== "" &&
    areDatesValid(form) &&
    isBetween(form.plays_per_day, 1, MAX_PLAYS_PER_DAY) &&
    isTotalValid(form) &&
    windowError(form) === null
  );
}

/** The settings of a valid form. */
export function formToCampaign(form: CampaignForm, enabled: boolean): CampaignSettings {
  return {
    name: form.name.trim(),
    advertiser: form.advertiser.trim(),
    enabled,
    starts_on: form.starts_on,
    ends_on: form.ends_on,
    plays_per_day: Number(form.plays_per_day),
    total_plays: form.total_plays === "" ? null : Number(form.total_plays),
    days: form.days,
    window_start: form.window_start ? toTime(form.window_start) : null,
    window_end: form.window_end ? toTime(form.window_end) : null,
  };
}

/** A stored campaign as a request that only switches it. */
export function switchedCampaign(campaign: Campaign, enabled: boolean): CampaignSettings {
  const { name, advertiser, starts_on, ends_on, plays_per_day, total_plays, days, window_start, window_end } = campaign;
  return {
    name,
    advertiser,
    enabled,
    starts_on,
    ends_on,
    plays_per_day,
    total_plays,
    days,
    window_start,
    window_end,
  };
}

export function lastDays(): ReportPeriod {
  return { from: calendarDay(1 - REPORT_DAYS), to: calendarDay() };
}

export function isPeriodValid({ from, to }: ReportPeriod) {
  return from !== "" && to !== "" && from <= to && (Date.parse(to) - Date.parse(from)) / DAY_MS < MAX_REPORT_DAYS;
}
