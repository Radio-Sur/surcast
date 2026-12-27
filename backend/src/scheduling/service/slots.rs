//! Which schedule or event is on, and when the next one begins.

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use sqlx::PgConnection;
use uuid::Uuid;

use super::recurrence::matches_recurrence;
use crate::errors::{AppError, DbResult};
use crate::scheduling::holidays::{HolidayRule, Holidays};
use crate::scheduling::models::{SlotProgram, StartMode, StationSchedule, StationScheduleEvent};
use crate::scheduling::repository;

/// How far ahead the next slot is looked for. Far more than it takes to be
/// heard on time.
pub(crate) const HORIZON: TimeDelta = TimeDelta::seconds(60);

/// The schedules and events of a station.
pub(crate) struct Slots {
    schedules: Vec<StationSchedule>,
    events: Vec<StationScheduleEvent>,
    holidays: Holidays,
}

/// One occurrence of a schedule or event.
#[derive(Clone, Debug)]
pub(crate) struct ActiveSlot {
    /// Names the occurrence by the date it started on, so an overnight slot
    /// stays the same run after midnight.
    pub run_key: String,
    pub starts_at: NaiveDateTime,
    pub program: SlotProgram,
}

/// Start and end of a slot that begins on `date`.
pub(super) fn span(date: NaiveDate, start: NaiveTime, end: NaiveTime) -> (NaiveDateTime, NaiveDateTime) {
    let end_date = if end > start { date } else { date + Days::new(1) };
    (date.and_time(start), end_date.and_time(end))
}

impl Slots {
    pub async fn load(connection: &mut PgConnection, station_id: Uuid) -> Result<Self, AppError> {
        Ok(Self {
            schedules: repository::find_schedules_for_station(&mut *connection, station_id).await?,
            events: repository::find_events_for_station(&mut *connection, station_id).await?,
            holidays: Holidays::load(connection, station_id).await?,
        })
    }

    /// The occurrence that is on. What is for holidays only comes first, then
    /// schedules come before events, among schedules the one that began last
    /// counts.
    pub fn active(&self, now: NaiveDateTime) -> Option<ActiveSlot> {
        self.active_of(now, |rule| rule == HolidayRule::Only)
            .or_else(|| self.active_of(now, |rule| rule != HolidayRule::Only))
    }

    fn active_of(&self, now: NaiveDateTime, wanted: impl Fn(HolidayRule) -> bool) -> Option<ActiveSlot> {
        // An overnight slot may have begun yesterday.
        let dates = [now.date(), now.date() - Days::new(1)];
        let started = |date: NaiveDate, start, end| {
            let (starts_at, ends_at) = span(date, start, end);
            (starts_at <= now && now < ends_at).then_some(starts_at)
        };
        let mut schedule: Option<(NaiveDateTime, &StationSchedule)> = None;
        for entry in self.schedules.iter().filter(|entry| wanted(entry.limits.holiday_rule)) {
            let begun = dates
                .into_iter()
                .filter(|date| self.schedule_begins(entry, *date))
                .find_map(|date| started(date, entry.start_time, entry.end_time));
            if let Some(starts_at) = begun.filter(|begun| schedule.is_none_or(|(latest, _)| *begun > latest)) {
                schedule = Some((starts_at, entry));
            }
        }
        if let Some((starts_at, entry)) = schedule {
            return Some(ActiveSlot {
                run_key: format!("schedule:{}:{}", entry.id, starts_at.date()),
                starts_at,
                program: entry.program.clone(),
            });
        }
        self.events
            .iter()
            .filter(|event| wanted(event.limits.holiday_rule))
            .find_map(|event| {
                let starts_at = dates
                    .into_iter()
                    .filter(|date| self.event_begins(event, *date))
                    .find_map(|date| started(date, event.start_time, event.end_time))?;
                Some(ActiveSlot {
                    run_key: format!("event:{}:{}", event.id, starts_at.date()),
                    starts_at,
                    program: event.program.clone(),
                })
            })
    }

    /// The next slot that takes over the queue within [`HORIZON`], and when.
    pub fn next_takeover(&self, now: NaiveDateTime) -> Option<(ActiveSlot, DateTime<Local>)> {
        let starts_at = self.next_start(now, now + HORIZON)?;
        let slot = self.active(starts_at).filter(|slot| slot.starts_at == starts_at)?;
        // Not at all when daylight saving time skips the start.
        Some((slot, starts_at.and_local_timezone(Local).earliest()?))
    }

    /// The slot the queue is filled for, and the time to judge it at. An
    /// `exact` slot has the queue some seconds before it begins.
    pub async fn on_queue(
        &self,
        connection: &mut PgConnection,
        station_id: Uuid,
        now: DateTime<Local>,
    ) -> Result<(Option<ActiveSlot>, DateTime<Local>), AppError> {
        let clock = now.naive_local();
        if let Some((slot, starts_at)) = self.next_takeover(clock) {
            if has_begun(connection, station_id, &slot.run_key).await? {
                return Ok((Some(slot), starts_at));
            }
        }
        Ok((self.active(clock), now))
    }

    fn next_start(&self, now: NaiveDateTime, until: NaiveDateTime) -> Option<NaiveDateTime> {
        let dates = [now.date(), now.date() + Days::new(1)];
        let schedules = self
            .schedules
            .iter()
            .filter(|entry| entry.program.start_mode != StartMode::Queue)
            .flat_map(|entry| {
                dates
                    .into_iter()
                    .filter(move |date| self.schedule_begins(entry, *date))
                    .map(move |date| date.and_time(entry.start_time))
            });
        let events = self
            .events
            .iter()
            .filter(|event| event.program.start_mode != StartMode::Queue)
            .flat_map(|event| {
                dates
                    .into_iter()
                    .filter(move |date| self.event_begins(event, *date))
                    .map(move |date| date.and_time(event.start_time))
            });
        schedules
            .chain(events)
            .filter(|starts_at| *starts_at > now && *starts_at <= until)
            .min()
    }

    fn schedule_begins(&self, schedule: &StationSchedule, date: NaiveDate) -> bool {
        i64::from(schedule.day_of_week) == i64::from(date.weekday().num_days_from_monday()) && schedule.limits.allow(date, &self.holidays)
    }

    fn event_begins(&self, event: &StationScheduleEvent, date: NaiveDate) -> bool {
        matches_recurrence(date, event.start_date, &event.recurrence) && event.limits.allow(date, &self.holidays)
    }
}

/// Whether this occurrence was given the queue.
pub(crate) async fn has_begun(connection: &mut PgConnection, station_id: Uuid, run_key: &str) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_slot_starts WHERE station_id = $1 AND run_key = $2)")
        .bind(station_id)
        .bind(run_key)
        .fetch_one(connection)
        .await
        .db_error("failed to check slot start")
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::scheduling::models::{DateLimits, Recurrence, RecurrenceType};

    fn time(hour: u32, minute: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
    }

    fn program(start_mode: StartMode) -> SlotProgram {
        SlotProgram {
            start_mode,
            ..SlotProgram::default()
        }
    }

    fn schedule(day_of_week: i16, start_time: NaiveTime, end_time: NaiveTime, start_mode: StartMode) -> StationSchedule {
        StationSchedule {
            id: Uuid::new_v4(),
            station_id: Uuid::nil(),
            day_of_week,
            start_time,
            end_time,
            program: program(start_mode),
            limits: DateLimits::default(),
            playlist_name: None,
            clock_name: None,
            created_at: Utc::now(),
        }
    }

    fn daily(start_date: NaiveDate, start_time: NaiveTime, end_time: NaiveTime, start_mode: StartMode) -> StationScheduleEvent {
        StationScheduleEvent {
            id: Uuid::new_v4(),
            station_id: Uuid::nil(),
            title: None,
            start_date,
            start_time,
            end_time,
            program: program(start_mode),
            playlist_name: None,
            clock_name: None,
            recurrence: Recurrence {
                recurrence_type: RecurrenceType::Daily,
                recurrence_interval: None,
                recurrence_days: None,
                recurrence_end_date: None,
                recurrence_count: None,
            },
            limits: DateLimits::default(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn monday() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()
    }

    fn date(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn slots(schedules: Vec<StationSchedule>, events: Vec<StationScheduleEvent>, holidays: &[&str]) -> Slots {
        Slots {
            schedules,
            events,
            holidays: holidays.iter().map(|day| (date(day), false)).collect(),
        }
    }

    /// The program that is on, named by its songs ahead.
    fn on_air(slots: &Slots, day: &str, hour: u32) -> Option<i32> {
        let active = slots.active(date(day).and_time(time(hour, 30)))?;
        active.program.auto_dj_songs_ahead
    }

    fn named_schedule(name: i32, day_of_week: i16, hours: (u32, u32), rule: HolidayRule) -> StationSchedule {
        let mut schedule = schedule(day_of_week, time(hours.0, 0), time(hours.1, 0), StartMode::Queue);
        schedule.program.auto_dj_songs_ahead = Some(name);
        schedule.limits.holiday_rule = rule;
        schedule
    }

    fn named_event(name: i32, hours: (u32, u32), rule: HolidayRule) -> StationScheduleEvent {
        let mut event = daily(date("2026-01-01"), time(hours.0, 0), time(hours.1, 0), StartMode::Queue);
        event.program.auto_dj_songs_ahead = Some(name);
        event.limits.holiday_rule = rule;
        event
    }

    #[test]
    fn overnight_slots_belong_to_their_start_day() {
        let tuesday = monday() + Days::new(1);
        let schedules = slots(vec![schedule(0, time(23, 0), time(1, 0), StartMode::Queue)], Vec::new(), &[]);
        let events = slots(Vec::new(), vec![daily(monday(), time(23, 0), time(1, 0), StartMode::Queue)], &[]);
        for (slots, prefix) in [
            (&schedules, format!("schedule:{}", schedules.schedules[0].id)),
            (&events, format!("event:{}", events.events[0].id)),
        ] {
            let run_key = |date: NaiveDate, hour, minute| slots.active(date.and_time(time(hour, minute))).map(|slot| slot.run_key);
            let started_monday = Some(format!("{prefix}:2026-01-05"));
            assert_eq!(run_key(monday(), 0, 30), None);
            assert_eq!(run_key(monday(), 23, 30), started_monday);
            assert_eq!(run_key(tuesday, 0, 30), started_monday);
            assert_eq!(run_key(tuesday, 1, 0), None);
        }
    }

    #[test]
    fn schedules_come_before_events() {
        let slots = slots(
            vec![schedule(0, time(12, 0), time(13, 0), StartMode::Queue)],
            vec![daily(monday(), time(10, 0), time(14, 0), StartMode::Queue)],
            &[],
        );
        let kind = |hour| {
            let active = slots.active(monday().and_time(time(hour, 30))).unwrap();
            active.run_key.split(':').next().unwrap().to_owned()
        };
        assert_eq!([11, 12, 13].map(kind), ["event", "schedule", "event"]);
    }

    #[test]
    fn only_slots_that_take_over_wake_the_watcher() {
        let slots = slots(
            vec![
                schedule(0, time(12, 1), time(13, 0), StartMode::Queue),
                schedule(0, time(12, 3), time(13, 0), StartMode::Next),
                schedule(1, time(0, 2), time(1, 0), StartMode::Exact),
            ],
            vec![daily(monday(), time(12, 2), time(12, 3), StartMode::Exact)],
            &[],
        );
        let next = |from: NaiveDateTime| slots.next_start(from, from + TimeDelta::minutes(5));
        let monday_at = |hour, minute| monday().and_time(time(hour, minute));
        assert_eq!(next(monday_at(11, 50)), None);
        assert_eq!(next(monday_at(12, 0)), Some(monday_at(12, 2)));
        // A start that is reached is no longer ahead.
        assert_eq!(next(monday_at(12, 2)), Some(monday_at(12, 3)));
        assert_eq!(next(monday_at(23, 58)), Some((monday() + Days::new(1)).and_time(time(0, 2))));
    }

    #[test]
    fn programs_for_holidays_come_before_all_others() {
        use HolidayRule::{Any, Only, Skip};
        // 2026-12-25 is a Friday.
        let slots = slots(
            vec![named_schedule(1, 4, (10, 14), Any), named_schedule(2, 4, (12, 13), Only)],
            vec![
                named_event(3, (8, 16), Only),
                named_event(4, (16, 18), Skip),
                named_event(5, (18, 20), Any),
            ],
            &["2026-12-25"],
        );
        let day = |day| [9, 11, 12, 13, 16, 18].map(|hour| on_air(&slots, day, hour));
        // The event for holidays wins over the usual schedule, but not over
        // the schedule for holidays.
        assert_eq!(day("2026-12-25"), [Some(3), Some(3), Some(2), Some(3), None, Some(5)]);
        assert_eq!(day("2026-12-18"), [None, Some(1), Some(1), Some(1), Some(4), Some(5)]);
    }

    #[test]
    fn the_date_a_slot_begins_on_decides_about_the_holiday() {
        use HolidayRule::{Only, Skip};
        let slots = slots(
            Vec::new(),
            vec![named_event(1, (22, 4), Skip), named_event(2, (22, 4), Only)],
            &["2027-01-01"],
        );
        // Began on New Year's Eve, and runs to its end on the holiday.
        assert_eq!(on_air(&slots, "2026-12-31", 23), Some(1));
        assert_eq!(on_air(&slots, "2027-01-01", 3), Some(1));
        assert_eq!(on_air(&slots, "2027-01-01", 4), None);
        assert_eq!(on_air(&slots, "2027-01-01", 23), Some(2));
        assert_eq!(on_air(&slots, "2027-01-02", 3), Some(2));
        assert_eq!(on_air(&slots, "2027-01-02", 23), Some(1));
    }

    #[test]
    fn yearly_leap_days_are_holidays_in_leap_years() {
        let mut slots = slots(Vec::new(), vec![named_event(1, (10, 12), HolidayRule::Only)], &[]);
        slots.holidays = Holidays::from_iter([(date("2024-02-29"), true)]);
        let on = |day| on_air(&slots, day, 10).is_some();
        assert!(on("2028-02-29"));
        assert!(!on("2027-02-28"));
        assert!(!on("2027-03-01"));
    }

    #[test]
    fn skipped_dates_leave_out_the_occurrence_that_begins_then() {
        let skipped = vec![date("2026-01-05")];
        let mut night = named_event(1, (22, 4), HolidayRule::Any);
        night.limits.excluded_dates = skipped.clone();
        let mut morning = named_schedule(2, 0, (6, 8), HolidayRule::Any);
        morning.limits.excluded_dates = skipped;
        let slots = slots(vec![morning], vec![night], &[]);

        assert_eq!(on_air(&slots, "2026-01-05", 3), Some(1), "began the night before");
        assert_eq!(on_air(&slots, "2026-01-05", 6), None);
        assert_eq!(on_air(&slots, "2026-01-05", 22), None);
        assert_eq!(on_air(&slots, "2026-01-06", 3), None);
        assert_eq!(on_air(&slots, "2026-01-06", 22), Some(1));
        assert_eq!(on_air(&slots, "2026-01-12", 6), Some(2));
    }

    #[test]
    fn what_does_not_begin_does_not_take_over() {
        let mut skipped = schedule(0, time(12, 0), time(13, 0), StartMode::Exact);
        skipped.limits.excluded_dates = vec![monday()];
        let mut on_holidays = daily(monday(), time(12, 1), time(13, 0), StartMode::Exact);
        on_holidays.limits.holiday_rule = HolidayRule::Only;
        let mut slots = slots(vec![skipped], vec![on_holidays], &[]);

        let from = monday().and_time(time(11, 59));
        let next = |slots: &Slots| slots.next_start(from, from + TimeDelta::minutes(5));
        assert_eq!(next(&slots), None);
        slots.holidays = Holidays::from_iter([(monday(), false)]);
        assert_eq!(next(&slots), Some(monday().and_time(time(12, 1))));
    }

    #[test]
    fn a_slot_behind_one_for_holidays_does_not_take_over() {
        let before = monday().and_time(time(11, 59)) + TimeDelta::seconds(30);
        let takes_over = |holidays: &[&str]| {
            let usual = schedule(0, time(12, 0), time(13, 0), StartMode::Exact);
            let special = named_event(1, (10, 14), HolidayRule::Only);
            slots(vec![usual], vec![special], holidays).next_takeover(before).is_some()
        };
        assert!(takes_over(&[]));
        assert!(!takes_over(&["2026-01-05"]));
    }
}
