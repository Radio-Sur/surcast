import { describe, expect, it } from "vitest";
import {
  computeConflictInfo,
  fmtDuration,
  getWeekStart,
  HOURS,
  isDateInRecurrence,
  isPastEvent,
  minutesToTime,
  occurrenceOn,
  timeToMinutes,
  weeklyConflict,
} from "@/components/schedule/schedule-utils";
import { formatDate } from "@/lib/format-date-time";
import { fakeScheduleEntry, fakeScheduleEvent } from "@/mocks/data";
import { fakeHoliday } from "@/mocks/handlers/holidays";
import type { ScheduleEvent } from "@/types";
import type { HolidayRule } from "@/types/calendar";

describe("timeToMinutes", () => {
  it("converts HH:MM to minutes", () => {
    expect(timeToMinutes("00:00")).toBe(0);
    expect(timeToMinutes("01:00")).toBe(60);
    expect(timeToMinutes("02:30")).toBe(150);
    expect(timeToMinutes("23:59")).toBe(1439);
  });
});

describe("minutesToTime", () => {
  it("converts minutes to HH:MM", () => {
    expect(minutesToTime(0)).toBe("00:00");
    expect(minutesToTime(60)).toBe("01:00");
    expect(minutesToTime(150)).toBe("02:30");
    expect(minutesToTime(1440)).toBe("00:00");
    expect(minutesToTime(1500)).toBe("01:00");
  });
});

describe("fmtDuration", () => {
  it("formats seconds", () => {
    expect(fmtDuration(0)).toBe("0 min");
    expect(fmtDuration(1800)).toBe("30 min");
    expect(fmtDuration(3600)).toBe("1h 0m");
    expect(fmtDuration(5400)).toBe("1h 30m");
  });
});

describe("getWeekStart", () => {
  it("returns Monday of the same week", () => {
    const wed = new Date("2026-07-22T12:00:00");
    const monday = getWeekStart(wed);
    expect(monday.getDay()).toBe(1);
    expect(monday.getDate()).toBe(20);
    expect(monday.getHours()).toBe(0);
    expect(monday.getMinutes()).toBe(0);
  });
});

describe("formatDate", () => {
  it("formats date as YYYY-MM-DD", () => {
    expect(formatDate(new Date("2026-07-22"))).toBe("2026-07-22");
    expect(formatDate(new Date("2026-01-05"))).toBe("2026-01-05");
  });
});

describe("computeConflictInfo", () => {
  const event = (start_date: string, start_time: string, end_time: string, more?: Partial<ScheduleEvent>) =>
    fakeScheduleEvent({ start_date, start_time, end_time, ...more });
  // From Monday into Tuesday.
  const night = event("2026-01-05", "23:00", "02:00", { id: "night" });
  const adjusted = (events: ScheduleEvent[], slot: ScheduleEvent, editing: ScheduleEvent | null = null) => {
    const info = computeConflictInfo(events, slot, editing);
    return info && [info.adjStart, info.adjEnd];
  };

  it("offers the time after the event that is in the way", () => {
    const morning = event("2026-01-05", "09:00", "10:00");
    expect(adjusted([morning], event("2026-01-05", "09:30", "10:30"))).toEqual(["10:00", "11:00"]);
    expect(adjusted([morning], event("2026-01-05", "10:00", "11:00"))).toBeNull();
    const next = event("2026-01-05", "10:30", "11:30");
    expect(adjusted([morning, next], event("2026-01-05", "09:30", "10:15"))).toEqual([null, null]);
  });

  it("sees what reaches over midnight, also into a new year", () => {
    expect(adjusted([night], event("2026-01-06", "01:00", "03:00"))).toEqual(["02:00", "04:00"]);
    expect(adjusted([night], event("2026-01-06", "02:00", "03:00"))).toBeNull();
    const newYear = event("2026-12-31", "23:00", "02:00");
    expect(adjusted([newYear], event("2027-01-01", "00:00", "01:00"))).toEqual(["02:00", "03:00"]);
    const tuesday = event("2026-01-06", "00:30", "01:30");
    expect(adjusted([tuesday], event("2026-01-05", "23:30", "01:00"))).toEqual([null, null]);
  });

  it("does not take the morning of a day for the night after it", () => {
    expect(adjusted([night], event("2026-01-05", "00:00", "01:00"))).toBeNull();
  });

  it("never moves an event to the next day", () => {
    expect(adjusted([night], event("2026-01-05", "22:00", "23:30"))).toEqual([null, null]);
  });

  it("lets events for holidays lie over others and passes over skipped dates", () => {
    const slot = event("2026-01-05", "23:30", "23:45", { holiday_rule: "only" });
    expect(adjusted([night], slot)).toBeNull();
    expect(adjusted([{ ...night, holiday_rule: "only" }], slot)).toEqual([null, null]);
    expect(adjusted([{ ...night, excluded_dates: ["2026-01-05"] }], event("2026-01-06", "01:00", "03:00"))).toBeNull();
  });

  it("leaves an event alone whose hours do not change", () => {
    const slot = event("2026-01-06", "01:00", "03:00", { id: "old" });
    expect(adjusted([night, slot], slot, slot)).toBeNull();
    expect(adjusted([night, slot], { ...slot, end_time: "04:00" }, slot)).toEqual(["02:00", "05:00"]);
  });
});

describe("isDateInRecurrence", () => {
  const baseEvent = fakeScheduleEvent({ start_date: "2026-01-01" });

  it("matches same date for one-time events", () => {
    expect(isDateInRecurrence(baseEvent, new Date("2026-01-01"))).toBe(true);
    expect(isDateInRecurrence(baseEvent, new Date("2026-01-02"))).toBe(false);
  });

  it("matches daily recurrence", () => {
    const event = { ...baseEvent, recurrence_type: "daily" as const };
    expect(isDateInRecurrence(event, new Date("2026-01-01"))).toBe(true);
    expect(isDateInRecurrence(event, new Date("2026-06-01"))).toBe(true);
  });

  it("respects recurrence end date", () => {
    const event = { ...baseEvent, recurrence_type: "daily" as const, recurrence_end_date: "2026-01-10" };
    expect(isDateInRecurrence(event, new Date("2026-01-05"))).toBe(true);
    expect(isDateInRecurrence(event, new Date("2026-01-15"))).toBe(false);
  });

  it("does not match dates before start", () => {
    const event = { ...baseEvent, recurrence_type: "daily" as const };
    expect(isDateInRecurrence(event, new Date("2025-12-31"))).toBe(false);
  });

  it.each(["daily", "every_n_days", "weekly", "biweekly", "monthly"] as const)(
    "honors a single occurrence for %s",
    (recurrence_type) => {
      const event = { ...baseEvent, recurrence_type, recurrence_count: 1 };
      expect(isDateInRecurrence(event, new Date(2026, 0, 1, 12))).toBe(true);
      expect(isDateInRecurrence(event, new Date(2026, 1, 1))).toBe(false);
    },
  );

  it("counts calendar days across the spring clock change", () => {
    const event = {
      ...baseEvent,
      start_date: "2026-03-28",
      recurrence_type: "every_n_days" as const,
      recurrence_interval: 2,
    };
    expect(isDateInRecurrence(event, new Date(2026, 2, 30))).toBe(true);
    expect(isDateInRecurrence(event, new Date(2026, 2, 29))).toBe(false);
  });

  it("counts selected weekdays only", () => {
    const event = {
      ...baseEvent,
      start_date: "2026-01-05",
      recurrence_type: "custom_days" as const,
      recurrence_days: [0, 2],
      recurrence_count: 2,
    };
    expect(isDateInRecurrence(event, new Date(2026, 0, 7))).toBe(true);
    expect(isDateInRecurrence(event, new Date(2026, 0, 12))).toBe(false);
  });

  it.each([
    ["2026-01-31", 3, ["2026-01-31", "2026-03-31", "2026-05-31"]],
    ["2026-12-31", 2, ["2026-12-31", "2027-01-31"]],
    ["2027-12-30", 3, ["2027-12-30", "2028-01-30", "2028-03-30"]],
    ["2028-01-29", 2, ["2028-01-29", "2028-02-29"]],
  ])("counts only months that have the day, from %s", (start_date, recurrence_count, expected) => {
    const event = { ...baseEvent, start_date, recurrence_type: "monthly" as const, recurrence_count };
    const [year, month, day] = start_date.split("-").map(Number);
    const dates = Array.from({ length: 400 }, (_, i) => new Date(year, month - 1, day + i))
      .filter((date) => isDateInRecurrence(event, date))
      .map(formatDate);
    expect(dates).toEqual(expected);
  });
});

describe("occurrenceOn", () => {
  const daily = fakeScheduleEvent({ start_date: "2026-12-01", recurrence_type: "daily" });
  const christmas = [fakeHoliday({ date: "2020-12-25", yearly: true })];
  const states = (event: ScheduleEvent) =>
    [24, 25].map((day) => occurrenceOn(event, new Date(2026, 11, day), christmas));

  it("follows the holiday rule and the skipped dates", () => {
    expect(states(daily)).toEqual(["on", "on"]);
    expect(states({ ...daily, holiday_rule: "skip" })).toEqual(["on", null]);
    expect(states({ ...daily, holiday_rule: "only" })).toEqual([null, "on"]);
    expect(states({ ...daily, excluded_dates: ["2026-12-24"] })).toEqual(["skipped", "on"]);
  });

  it("has 29 February as a holiday in leap years only", () => {
    const leap = [fakeHoliday({ date: "2024-02-29", yearly: true })];
    const event = { ...daily, start_date: "2026-01-01", holiday_rule: "only" as const };
    expect(occurrenceOn(event, new Date(2027, 1, 28), leap)).toBeNull();
    expect(occurrenceOn(event, new Date(2027, 2, 1), leap)).toBeNull();
    expect(occurrenceOn(event, new Date(2028, 1, 29), leap)).toBe("on");
  });
});

describe("weeklyConflict", () => {
  const night = fakeScheduleEntry({ id: "night", day_of_week: 6, start_time: "23:00", end_time: "02:00" });
  const wanted = (days: number[], start_time: string, end_time: string, holiday_rule: HolidayRule = "any") => ({
    days,
    start_time,
    end_time,
    holiday_rule,
  });

  it("follows Sunday night into Monday, on any of the days", () => {
    expect(weeklyConflict([night], wanted([0], "01:00", "03:00"), null)).toBe(night);
    expect(weeklyConflict([night], wanted([3, 6], "22:00", "23:30"), null)).toBe(night);
    expect(weeklyConflict([night], wanted([0], "02:00", "03:00"), null)).toBeUndefined();
    expect(weeklyConflict([night], wanted([1, 6], "01:00", "03:00"), null)).toBeUndefined();
  });

  it("lets slots only for holidays lie over others", () => {
    expect(weeklyConflict([night], wanted([6], "23:00", "01:00", "only"), null)).toBeUndefined();
    expect(weeklyConflict([night], wanted([6], "23:00", "01:00", "skip"), null)).toBe(night);
  });

  it("leaves a slot alone whose hours do not change", () => {
    const other = { ...night, id: "other" };
    expect(weeklyConflict([night, other], wanted([6], "23:00", "02:00"), night)).toBeUndefined();
    expect(weeklyConflict([night, other], wanted([6], "23:00", "01:00"), night)).toBe(other);
  });
});

describe("isPastEvent", () => {
  it("keeps a repeating event editable until its last day is over", () => {
    const event = fakeScheduleEvent({ start_date: "2020-01-01" });
    expect(isPastEvent(event)).toBe(true);
    expect(isPastEvent({ ...event, recurrence_type: "daily" })).toBe(false);
    expect(isPastEvent({ ...event, recurrence_type: "daily", recurrence_end_date: "2020-02-01" })).toBe(true);
  });
});

describe("constants", () => {
  it("HOURS has 24 entries", () => {
    expect(HOURS).toHaveLength(24);
  });
});
