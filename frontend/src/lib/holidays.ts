import type { Holiday, HolidayRule } from "@/types/calendar";

/** The holidays on `date` (`YYYY-MM-DD`). */
export function holidaysOn(holidays: Holiday[], date: string) {
  return holidays.filter((day) => day.date === date || (day.yearly && day.date.slice(5) === date.slice(5)));
}

/** Whether something with this rule takes place on `date`. */
export function takesPlaceOn(rule: HolidayRule, holidays: Holiday[], date: string) {
  return rule === "any" || (rule === "only") === holidaysOn(holidays, date).length > 0;
}

/** Whether slots with these rules must not overlap. What is for holidays only comes before the rest. */
export function compete(a: HolidayRule, b: HolidayRule) {
  return (a === "only") === (b === "only");
}
