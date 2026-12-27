//! Which schedules and events would be on at the same time. No I/O.

use chrono::{Days, NaiveDate, NaiveTime, TimeDelta};

use super::recurrence::matches_recurrence;
use super::slots::span;
use crate::scheduling::holidays::HolidayRule;
use crate::scheduling::models::{DateLimits, EventInput, Recurrence, ScheduleInput, StationSchedule, StationScheduleEvent};

const DAY: i64 = 24 * 60 * 60;
const WEEK: i64 = 7 * DAY;

/// How many days two events are compared for, from the first date of the later
/// one on.
const COMPARED_DAYS: usize = 366;

/// The hours of a weekly schedule. The end may be on the next day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WeeklyHours {
    pub day_of_week: i16,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    pub holiday_rule: HolidayRule,
}

impl From<&StationSchedule> for WeeklyHours {
    fn from(schedule: &StationSchedule) -> Self {
        Self {
            day_of_week: schedule.day_of_week,
            start_time: schedule.start_time,
            end_time: schedule.end_time,
            holiday_rule: schedule.limits.holiday_rule,
        }
    }
}

impl From<&ScheduleInput> for WeeklyHours {
    fn from(schedule: &ScheduleInput) -> Self {
        Self {
            day_of_week: schedule.day_of_week,
            start_time: schedule.start_time,
            end_time: schedule.end_time,
            holiday_rule: schedule.limits.holiday_rule,
        }
    }
}

impl WeeklyHours {
    /// Seconds since the beginning of Monday, and the length.
    fn start_and_length(self) -> (i64, i64) {
        let since_midnight = (self.start_time - NaiveTime::MIN).num_seconds();
        let overnight = if self.end_time > self.start_time { 0 } else { DAY };
        let length = (self.end_time - self.start_time).num_seconds() + overnight;
        (i64::from(self.day_of_week) * DAY + since_midnight, length)
    }

    /// Sunday night runs into Monday. Skipped dates do not matter: they are
    /// single weeks.
    pub fn overlaps(self, other: Self) -> bool {
        let ((start, length), (other_start, other_length)) = (self.start_and_length(), other.start_and_length());
        self.holiday_rule.competes_with(other.holiday_rule)
            && ((other_start - start).rem_euclid(WEEK) < length || (start - other_start).rem_euclid(WEEK) < other_length)
    }
}

/// Every occurrence of an event.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Series<'a> {
    pub start_date: NaiveDate,
    pub start_time: NaiveTime,
    pub end_time: NaiveTime,
    pub recurrence: &'a Recurrence,
    pub limits: &'a DateLimits,
}

impl<'a> From<&'a StationScheduleEvent> for Series<'a> {
    fn from(event: &'a StationScheduleEvent) -> Self {
        Self {
            start_date: event.start_date,
            start_time: event.start_time,
            end_time: event.end_time,
            recurrence: &event.recurrence,
            limits: &event.limits,
        }
    }
}

impl<'a> From<&'a EventInput> for Series<'a> {
    fn from(event: &'a EventInput) -> Self {
        Self {
            start_date: event.start_date,
            start_time: event.start_time,
            end_time: event.end_time,
            recurrence: &event.recurrence,
            limits: &event.limits,
        }
    }
}

impl Series<'_> {
    /// Which dates are holidays does not matter here: they can change later.
    fn begins_on(&self, date: NaiveDate) -> bool {
        matches_recurrence(date, self.start_date, self.recurrence) && !self.limits.excluded_dates.contains(&date)
    }

    /// Whether this is `other` with, at most, more dates skipped.
    pub fn is_part_of(&self, other: &Series<'_>) -> bool {
        let hours = |series: &Series<'_>| (series.start_date, series.start_time, series.end_time, series.limits.holiday_rule);
        let skipped = &self.limits.excluded_dates;
        hours(self) == hours(other)
            && self.recurrence == other.recurrence
            && other.limits.excluded_dates.iter().all(|date| skipped.contains(date))
    }

    /// The date on which the first occurrence of `other` that overlaps with one
    /// of this event begins.
    pub fn first_overlap(&self, other: &Series<'_>) -> Option<NaiveDate> {
        if !self.limits.holiday_rule.competes_with(other.limits.holiday_rule) {
            return None;
        }
        // The one that began earlier may reach into the first date.
        let from = self.start_date.max(other.start_date) - Days::new(1);
        from.iter_days()
            .take(COMPARED_DAYS + 1)
            .filter(|date| self.begins_on(*date))
            .find_map(|date| {
                let (start, end) = span(date, self.start_time, self.end_time);
                // Nothing lasts longer than a day.
                [-1, 0, 1]
                    .map(|days| date + TimeDelta::days(days))
                    .into_iter()
                    .filter(|date| other.begins_on(*date))
                    .find(|date| {
                        let (other_start, other_end) = span(*date, other.start_time, other.end_time);
                        start < other_end && other_start < end
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduling::models::RecurrenceType;

    fn time(text: &str) -> NaiveTime {
        NaiveTime::parse_from_str(text, "%H:%M").unwrap()
    }

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn weekly(day_of_week: i16, start: &str, end: &str) -> WeeklyHours {
        WeeklyHours {
            day_of_week,
            start_time: time(start),
            end_time: time(end),
            holiday_rule: HolidayRule::Any,
        }
    }

    #[test]
    fn weekly_hours_are_compared_as_intervals_of_the_week() {
        for (a, b, overlap) in [
            (weekly(0, "23:00", "02:00"), weekly(1, "01:00", "03:00"), true),
            // A day apart.
            (weekly(0, "23:00", "02:00"), weekly(0, "00:00", "01:00"), false),
            (weekly(0, "23:00", "02:00"), weekly(1, "02:00", "03:00"), false),
            // From Sunday to Monday.
            (weekly(6, "22:00", "04:00"), weekly(0, "03:59", "05:00"), true),
            (weekly(6, "22:00", "04:00"), weekly(0, "04:00", "05:00"), false),
            (weekly(0, "22:00", "04:00"), weekly(6, "03:00", "05:00"), false),
            (weekly(2, "10:00", "12:00"), weekly(2, "10:30", "11:00"), true),
            (weekly(2, "10:00", "12:00"), weekly(2, "12:00", "13:00"), false),
            (weekly(2, "10:00", "12:00"), weekly(3, "10:00", "12:00"), false),
            (weekly(4, "22:00", "02:00"), weekly(4, "23:00", "01:00"), true),
            // Until midnight.
            (weekly(4, "22:00", "00:00"), weekly(5, "00:00", "01:00"), false),
        ] {
            assert_eq!(a.overlaps(b), overlap, "{a:?} {b:?}");
            assert_eq!(b.overlaps(a), overlap, "{b:?} {a:?}");
        }
    }

    #[test]
    fn weekly_hours_for_holidays_overlap_only_with_each_other() {
        use HolidayRule::{Any, Only, Skip};
        let hours = |holiday_rule| WeeklyHours {
            holiday_rule,
            ..weekly(2, "10:00", "12:00")
        };
        for (a, b, overlap) in [(Any, Skip, true), (Only, Only, true), (Only, Any, false), (Skip, Only, false)] {
            assert_eq!(hours(a).overlaps(hours(b)), overlap, "{a:?} {b:?}");
        }
    }

    struct Event {
        start_date: NaiveDate,
        start_time: NaiveTime,
        end_time: NaiveTime,
        recurrence: Recurrence,
        limits: DateLimits,
    }

    impl Event {
        fn once(start_date: &str, start: &str, end: &str) -> Self {
            Self::every(RecurrenceType::None, start_date, start, end)
        }

        fn every(recurrence_type: RecurrenceType, start_date: &str, start: &str, end: &str) -> Self {
            Self {
                start_date: date(start_date),
                start_time: time(start),
                end_time: time(end),
                recurrence: Recurrence {
                    recurrence_type,
                    recurrence_interval: None,
                    recurrence_days: None,
                    recurrence_end_date: None,
                    recurrence_count: None,
                },
                limits: DateLimits::default(),
            }
        }

        fn on_holidays(mut self, rule: HolidayRule) -> Self {
            self.limits.holiday_rule = rule;
            self
        }

        fn without(mut self, excluded: &str) -> Self {
            self.limits.excluded_dates.push(date(excluded));
            self
        }

        fn series(&self) -> Series<'_> {
            Series {
                start_date: self.start_date,
                start_time: self.start_time,
                end_time: self.end_time,
                recurrence: &self.recurrence,
                limits: &self.limits,
            }
        }

        fn overlap(&self, other: &Self) -> Option<NaiveDate> {
            let found = self.series().first_overlap(&other.series());
            assert_eq!(found.is_some(), other.series().first_overlap(&self.series()).is_some());
            found
        }
    }

    #[test]
    fn events_are_compared_across_midnight() {
        // A Monday, and the last night of the year.
        for (day, next) in [("2026-01-05", "2026-01-06"), ("2026-12-31", "2027-01-01")] {
            let night = Event::once(day, "23:00", "02:00");
            assert_eq!(night.overlap(&Event::once(next, "01:00", "03:00")), Some(date(next)));
            assert_eq!(night.overlap(&Event::once(next, "02:00", "03:00")), None);
            assert_eq!(night.overlap(&Event::once(day, "00:00", "01:00")), None);
            assert_eq!(night.overlap(&Event::once(day, "22:00", "23:30")), Some(date(day)));
        }
    }

    #[test]
    fn a_series_overlaps_wherever_one_of_its_dates_does() {
        let nights = Event::every(RecurrenceType::Daily, "2026-01-01", "23:00", "01:00");
        // Years after the series began, and on the day before it does.
        assert_eq!(
            nights.overlap(&Event::once("2028-02-29", "00:30", "02:00")),
            Some(date("2028-02-29"))
        );
        assert_eq!(nights.overlap(&Event::once("2026-01-01", "00:30", "02:00")), None);
        assert_eq!(nights.overlap(&Event::once("2028-02-29", "02:00", "04:00")), None);

        let mondays = Event::every(RecurrenceType::Weekly, "2026-01-05", "23:00", "02:00");
        let tuesdays = Event::every(RecurrenceType::Weekly, "2026-03-03", "01:00", "03:00");
        assert_eq!(mondays.overlap(&tuesdays), Some(date("2026-03-03")));
    }

    #[test]
    fn a_skipped_date_is_free() {
        let shows = Event::every(RecurrenceType::Weekly, "2026-01-05", "10:00", "12:00").without("2026-01-19");
        assert_eq!(shows.overlap(&Event::once("2026-01-19", "10:00", "12:00")), None);
        assert_eq!(
            shows.overlap(&Event::once("2026-01-12", "10:00", "12:00")),
            Some(date("2026-01-12"))
        );
        // The night before the skipped one still counts.
        let nights = Event::every(RecurrenceType::Daily, "2026-01-01", "23:00", "02:00").without("2026-01-19");
        let morning = Event::once("2026-01-19", "01:00", "03:00");
        assert_eq!(nights.overlap(&morning), Some(date("2026-01-19")));
        assert_eq!(nights.without("2026-01-18").overlap(&morning), None);
    }

    #[test]
    fn only_more_skipped_dates_leave_an_event_as_it_was() {
        let shows = || Event::every(RecurrenceType::Weekly, "2026-01-05", "10:00", "12:00").without("2026-01-19");
        let is_part = |event: Event| event.series().is_part_of(&shows().series());
        assert!(is_part(shows()));
        assert!(is_part(shows().without("2026-01-26")));
        assert!(!is_part(Event::every(RecurrenceType::Weekly, "2026-01-05", "10:00", "12:00")));
        assert!(!is_part(shows().on_holidays(HolidayRule::Skip)));
    }

    #[test]
    fn events_for_holidays_overlap_only_with_each_other() {
        use HolidayRule::{Any, Only, Skip};
        let event = |rule| Event::every(RecurrenceType::Daily, "2026-01-01", "10:00", "12:00").on_holidays(rule);
        for (a, b, overlap) in [
            (Any, Skip, true),
            (Skip, Skip, true),
            (Only, Only, true),
            (Only, Skip, false),
            (Only, Any, false),
        ] {
            assert_eq!(event(a).overlap(&event(b)).is_some(), overlap, "{a:?} {b:?}");
        }
    }
}
