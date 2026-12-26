//! When scheduled backups are due, and which of them are kept.

use chrono::{DateTime, Datelike, Days, NaiveDate, TimeDelta, TimeZone, Utc};

use super::models::BackupSettings;

/// The scheduled moment on `date`, if there is one.
fn on<Tz: TimeZone>(settings: &BackupSettings, date: NaiveDate, zone: &Tz) -> Option<DateTime<Tz>> {
    let day = date.weekday().num_days_from_monday() as i16;
    if !settings.days.is_empty() && !settings.days.contains(&day) {
        return None;
    }
    let time = date.and_time(settings.time);
    // When clocks are set forward, the time may not exist on that day.
    [time, time + TimeDelta::hours(1)]
        .iter()
        .find_map(|time| zone.from_local_datetime(time).earliest())
}

/// The next scheduled moment after `now`.
pub(super) fn next<Tz: TimeZone>(settings: &BackupSettings, now: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    if !settings.enabled {
        return None;
    }
    // On the same weekday the time may have passed, hence a full week more.
    (0..=7)
        .filter_map(|days| on(settings, now.date_naive().checked_add_days(Days::new(days))?, &now.timezone()))
        .find(|moment| moment > now)
}

/// Whether a scheduled moment has passed since `done_until`. Several missed
/// ones are made up for by one backup.
pub(super) fn is_due<Tz: TimeZone>(settings: &BackupSettings, done_until: DateTime<Utc>, now: &DateTime<Tz>) -> bool {
    next(settings, &done_until.with_timezone(&now.timezone())).is_some_and(|moment| moment <= *now)
}

/// The scheduled backups to delete out of those that exist, newest first.
pub(super) fn surplus<T>(existing: &[T], keep_count: i32) -> &[T] {
    match usize::try_from(keep_count) {
        Ok(keep) if keep > 0 && keep < existing.len() => &existing[keep..],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, NaiveTime};

    use super::*;

    fn at(text: &str) -> DateTime<FixedOffset> {
        text.parse().unwrap()
    }

    fn settings(days: &[i16], time: &str) -> BackupSettings {
        BackupSettings {
            enabled: true,
            days: days.to_vec(),
            time: time.parse::<NaiveTime>().unwrap(),
            keep_count: 7,
            include_music: false,
            include_recordings: false,
        }
    }

    #[test]
    fn the_next_moment_follows_the_local_clock_and_the_chosen_days() {
        // 2026-03-02 is a Monday.
        let daily = settings(&[], "04:00:00");
        assert_eq!(
            next(&daily, &at("2026-03-02T03:59:59+02:00")),
            Some(at("2026-03-02T04:00:00+02:00"))
        );
        assert_eq!(
            next(&daily, &at("2026-03-02T04:00:00+02:00")),
            Some(at("2026-03-03T04:00:00+02:00"))
        );
        let weekend = settings(&[5, 6], "23:30:00");
        assert_eq!(
            next(&weekend, &at("2026-03-02T12:00:00+02:00")),
            Some(at("2026-03-07T23:30:00+02:00"))
        );
        let mondays = settings(&[0], "04:00:00");
        assert_eq!(
            next(&mondays, &at("2026-03-02T05:00:00+02:00")),
            Some(at("2026-03-09T04:00:00+02:00"))
        );
        let off = BackupSettings { enabled: false, ..daily };
        assert_eq!(next(&off, &at("2026-03-02T03:00:00+02:00")), None);
    }

    #[test]
    fn a_backup_is_due_once_and_made_up_for_after_a_pause() {
        let daily = settings(&[], "04:00:00");
        let due = |done: &str, now: &str| is_due(&daily, at(done).to_utc(), &at(now));
        assert!(!due("2026-03-02T04:00:10+02:00", "2026-03-03T03:59:59+02:00"));
        assert!(due("2026-03-02T04:00:10+02:00", "2026-03-03T04:00:00+02:00"));
        // The one of that moment has started.
        assert!(!due("2026-03-03T04:00:00+02:00", "2026-03-03T04:00:20+02:00"));
        // The server was down for days.
        assert!(due("2026-03-02T04:00:10+02:00", "2026-03-20T01:00:00+02:00"));
        // The schedule was saved after today's moment.
        assert!(!due("2026-03-03T12:00:00+02:00", "2026-03-03T12:01:00+02:00"));

        let off = BackupSettings {
            enabled: false,
            ..daily.clone()
        };
        assert!(!is_due(
            &off,
            at("2026-03-01T00:00:00+02:00").to_utc(),
            &at("2026-03-20T00:00:00+02:00")
        ));
    }

    #[test]
    fn only_more_than_the_wanted_number_is_deleted() {
        let existing = ["d", "c", "b", "a"];
        assert_eq!(surplus(&existing, 3), ["a"]);
        assert_eq!(surplus(&existing, 1), ["c", "b", "a"]);
        assert!(surplus(&existing, 4).is_empty());
        assert!(surplus(&existing, 0).is_empty());
    }
}
