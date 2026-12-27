import type { TFunction } from "i18next";
import { formatDate } from "@/lib/format-date-time";
import { compete, takesPlaceOn } from "@/lib/holidays";
import type { ScheduleEntry, ScheduleEvent } from "@/types";
import type { Holiday } from "@/types/calendar";

const DAY_MINUTES = 24 * 60;
const WEEK_MINUTES = 7 * DAY_MINUTES;

/** Index = `day_of_week`. */
export const DAY_LONG_KEYS = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"] as const;

export const HOURS = Array.from({ length: 24 }, (_, i) => i);
export const HOUR_HEIGHT = 36;
export const COLUMN_HEIGHT = HOUR_HEIGHT * 24;

export function timeToMinutes(t: string) {
  const [h, m] = t.split(":").map(Number);
  return h * 60 + m;
}

/** The playlist or clock a slot plays, or else the kind of its source. */
export function programName(t: TFunction, slot: ScheduleEntry | ScheduleEvent): string {
  const name =
    slot.source_type === "playlist" ? slot.playlist_name : slot.source_type === "clock" ? slot.clock_name : null;
  return name || t(`schedule:source_type_${slot.source_type}`);
}

export function eventLabel(t: TFunction, slot: ScheduleEntry | ScheduleEvent): string {
  return ("title" in slot && slot.title) || programName(t, slot);
}

export function minutesToTime(min: number) {
  const h = Math.floor(min / 60) % 24;
  const m = min % 60;
  return `${h.toString().padStart(2, "0")}:${m.toString().padStart(2, "0")}`;
}

export function fmtDuration(sec: number) {
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (h > 0) return `${h}h ${m}m`;
  return `${m} min`;
}

export function getWeekStart(date: Date): Date {
  const d = new Date(date);
  const day = d.getDay();
  const diff = d.getDate() - day + (day === 0 ? -6 : 1);
  d.setDate(diff);
  d.setHours(0, 0, 0, 0);
  return d;
}

export function isDateInRecurrence(event: ScheduleEvent, date: Date): boolean {
  const eventDate = new Date(`${event.start_date}T00:00:00`);
  const day = new Date(date.getFullYear(), date.getMonth(), date.getDate());
  if (day < eventDate) return false;
  if (event.recurrence_end_date) {
    const end = new Date(`${event.recurrence_end_date}T00:00:00`);
    if (day > end) return false;
  }
  const diffDays =
    (Date.UTC(day.getFullYear(), day.getMonth(), day.getDate()) -
      Date.UTC(eventDate.getFullYear(), eventDate.getMonth(), eventDate.getDate())) /
    86400000;
  const withinCount = (index: number) => event.recurrence_count == null || index < event.recurrence_count;
  switch (event.recurrence_type) {
    case "none":
      return date.toDateString() === eventDate.toDateString();
    case "daily":
      return withinCount(diffDays);
    case "every_n_days": {
      const interval = Math.max(1, event.recurrence_interval ?? 1);
      return diffDays % interval === 0 && withinCount(diffDays / interval);
    }
    case "weekly":
      return diffDays % 7 === 0 && withinCount(diffDays / 7);
    case "biweekly":
      return diffDays % 14 === 0 && withinCount(diffDays / 14);
    case "monthly": {
      if (day.getDate() !== eventDate.getDate()) return false;
      // Months without that day are passed over and do not count.
      let earlier = 0;
      for (
        const month = new Date(eventDate.getFullYear(), eventDate.getMonth(), 1);
        month.getFullYear() !== day.getFullYear() || month.getMonth() !== day.getMonth();
        month.setMonth(month.getMonth() + 1)
      ) {
        const lastDay = new Date(month.getFullYear(), month.getMonth() + 1, 0).getDate();
        if (lastDay >= eventDate.getDate()) earlier++;
      }
      return withinCount(earlier);
    }
    case "custom_days": {
      const dayIdx = (date.getDay() + 6) % 7;
      const days = new Set(event.recurrence_days ?? []);
      if (!days.has(dayIdx)) return false;
      const startDay = (eventDate.getDay() + 6) % 7;
      let occurrences = Math.floor(diffDays / 7) * days.size;
      for (let i = 0; i <= diffDays % 7; i++) {
        if (days.has((startDay + i) % 7)) occurrences++;
      }
      return withinCount(occurrences - 1);
    }
    default:
      return false;
  }
}

/** Whether an event or a weekly slot begins on that date. `null` when it is not its turn. */
export function occurrenceOn(
  slot: ScheduleEntry | ScheduleEvent,
  date: Date,
  holidays: Holiday[],
): "on" | "skipped" | null {
  const day = formatDate(date);
  const isItsTurn =
    "day_of_week" in slot ? slot.day_of_week === (date.getDay() + 6) % 7 : isDateInRecurrence(slot, date);
  if (!isItsTurn || !takesPlaceOn(slot.holiday_rule, holidays, day)) return null;
  return slot.excluded_dates.includes(day) ? "skipped" : "on";
}

/** In minutes since the midnight before the start. The end may be on the next day. */
function minutesOf({ start_time, end_time }: Pick<ScheduleEvent, "start_time" | "end_time">) {
  const start = timeToMinutes(start_time);
  const end = timeToMinutes(end_time);
  return { start, end: end <= start ? end + DAY_MINUTES : end };
}

/**
 * The weekly slot that is in the way of others on `days`. Like in the backend,
 * Sunday night runs into Monday, skipped dates do not matter, and a slot whose
 * hours stay as they are is left alone.
 */
export function weeklyConflict(
  schedules: ScheduleEntry[],
  slot: Pick<ScheduleEntry, "start_time" | "end_time" | "holiday_rule"> & { days: number[] },
  editing: ScheduleEntry | null,
): ScheduleEntry | undefined {
  const { days, start_time, end_time, holiday_rule } = slot;
  if (!start_time || !end_time || start_time === end_time) return undefined;
  if (
    editing &&
    days[0] === editing.day_of_week &&
    (["start_time", "end_time", "holiday_rule"] as const).every((key) => editing[key] === slot[key])
  )
    return undefined;

  const inWeek = (day: number, hours: Pick<ScheduleEntry, "start_time" | "end_time">) => {
    const { start, end } = minutesOf(hours);
    return { start: day * DAY_MINUTES + start, length: end - start };
  };
  const after = (from: number, to: number) => (to - from + WEEK_MINUTES) % WEEK_MINUTES;
  const wanted = days.map((day) => inWeek(day, slot));
  return schedules
    .filter((other) => other.id !== editing?.id && compete(other.holiday_rule, holiday_rule))
    .find((other) => {
      const taken = inWeek(other.day_of_week, other);
      return wanted.some(
        ({ start, length }) => after(start, taken.start) < length || after(taken.start, start) < taken.length,
      );
    });
}

export function isPastEvent(event: ScheduleEvent): boolean {
  const today = formatDate(new Date());
  if (event.recurrence_type !== "none") return !!event.recurrence_end_date && event.recurrence_end_date < today;
  if (event.start_date < today) return true;
  if (event.start_date === today) {
    const nowMinutes = new Date().getHours() * 60 + new Date().getMinutes();
    const endMinutes = timeToMinutes(event.end_time);
    return nowMinutes >= endMinutes;
  }
  return false;
}

export function isActiveEvent(event: ScheduleEvent): boolean {
  const today = formatDate(new Date());
  if (event.start_date !== today) return false;
  const nowMinutes = new Date().getHours() * 60 + new Date().getMinutes();
  const startMinutes = timeToMinutes(event.start_time);
  const endMinutes = timeToMinutes(event.end_time);
  const adjustedEnd = endMinutes <= startMinutes ? endMinutes + 1440 : endMinutes;
  return nowMinutes >= startMinutes && nowMinutes < adjustedEnd;
}

export function isAddingToPast(startDate: string, startTime: string, editingEvent: ScheduleEvent | null): boolean {
  if (editingEvent) return false;
  const today = formatDate(new Date());
  if (startDate !== today) return false;
  const currMin = new Date().getHours() * 60 + new Date().getMinutes();
  return timeToMinutes(startTime) <= currMin;
}

/** Whether songs already queued still play when the event should start. */
export function queueRunsPast(
  queueEndEstimate: string | null | undefined,
  startDate: string,
  startTime: string,
): boolean {
  const queueEndMinutes = queueEndEstimate
    ? (() => {
        const now = new Date();
        const currMin = now.getHours() * 60 + now.getMinutes();
        const raw = timeToMinutes(queueEndEstimate);
        return raw < currMin ? raw + 24 * 60 : raw;
      })()
    : null;
  if (queueEndMinutes == null || startDate !== formatDate(new Date())) return false;
  return timeToMinutes(startTime) < queueEndMinutes;
}

interface ConflictInfo {
  conflict: ScheduleEvent;
  adjStart: string | null;
  adjEnd: string | null;
}

/**
 * What keeps an event from beginning at its time on its first date, and when it
 * could begin instead on that date. Later dates are left to the backend, and so
 * are events whose hours stay as they are.
 */
export function computeConflictInfo(
  events: ScheduleEvent[] | undefined,
  slot: Pick<ScheduleEvent, "start_date" | "start_time" | "end_time" | "holiday_rule">,
  editingEvent: ScheduleEvent | null,
): ConflictInfo | null {
  if (!events || !slot.start_date || !slot.start_time || !slot.end_time) return null;
  if (
    editingEvent &&
    (editingEvent.excluded_dates.includes(slot.start_date) ||
      (["start_date", "start_time", "end_time", "holiday_rule"] as const).every((k) => editingEvent[k] === slot[k]))
  )
    return null;

  const rivals = events.filter((e) => e.id !== editingEvent?.id && compete(e.holiday_rule, slot.holiday_rule));
  const first = new Date(`${slot.start_date}T00:00:00`);
  // Nothing lasts longer than a day.
  const occurrences = [-1, 0, 1].flatMap((offset) => {
    const date = new Date(first.getFullYear(), first.getMonth(), first.getDate() + offset);
    return rivals
      .filter((e) => isDateInRecurrence(e, date) && !e.excluded_dates.includes(formatDate(date)))
      .map((event) => {
        const { start, end } = minutesOf(event);
        return { event, start: start + offset * DAY_MINUTES, end: end + offset * DAY_MINUTES };
      });
  });
  const conflictsWith = (start: number, end: number) => occurrences.filter((o) => start < o.end && o.start < end);

  const { start, end } = minutesOf(slot);
  const conflicts = conflictsWith(start, end);
  if (conflicts.length === 0) return null;
  const last = conflicts.reduce((latest, o) => (o.end > latest.end ? o : latest));
  const adjEnd = last.end + end - start;
  if (last.end >= DAY_MINUTES || conflictsWith(last.end, adjEnd).length > 0) {
    return { conflict: last.event, adjStart: null, adjEnd: null };
  }
  return { conflict: last.event, adjStart: minutesToTime(last.end), adjEnd: minutesToTime(adjEnd) };
}
