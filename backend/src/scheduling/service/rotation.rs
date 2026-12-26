//! When a rotation is due. No I/O.

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeDelta, Timelike, Utc};

use crate::scheduling::models::{Pace, Rotation};

/// Whether a song of the rotation has to come at `airs_at`. `songs_counter`
/// counts the regular songs since its last one.
pub(super) fn is_due(rotation: &Rotation, airs_at: DateTime<Local>) -> bool {
    if !rotation.enabled || !in_window(rotation, airs_at) {
        return false;
    }
    let last_fired = rotation.last_fired_at.unwrap_or(rotation.created_at);
    match rotation.pace {
        Pace::Songs => rotation.songs_counter >= rotation.every,
        // A pace shorter than a song must not push out the regular ones.
        Pace::Minutes => {
            rotation.songs_counter > 0 && airs_at.with_timezone(&Utc) - last_fired >= TimeDelta::minutes(rotation.every.into())
        }
        Pace::Hourly => last_fired < latest_minute(airs_at, i64::from(rotation.minute_of_hour)),
    }
}

/// The last time the clock showed this minute.
fn latest_minute(at: DateTime<Local>, minute_of_hour: i64) -> DateTime<Utc> {
    let since = (i64::from(at.minute()) - minute_of_hour).rem_euclid(60);
    let start_of_minute = TimeDelta::seconds(at.second().into()) + TimeDelta::nanoseconds(at.nanosecond().into());
    at.with_timezone(&Utc) - start_of_minute - TimeDelta::minutes(since)
}

fn in_window(rotation: &Rotation, at: DateTime<Local>) -> bool {
    let (date, time) = (at.date_naive(), at.time());
    let on_day = |date: NaiveDate| rotation.days.is_empty() || rotation.days.contains(&(date.weekday().num_days_from_monday() as i16));
    let start = rotation.window_start.unwrap_or(NaiveTime::MIN);
    match rotation.window_end {
        None => on_day(date),
        Some(end) if start < end => (start..end).contains(&time) && on_day(date),
        Some(_) if time >= start => on_day(date),
        // Past midnight the window still belongs to the day it opened on.
        Some(end) => time < end && on_day(date - Days::new(1)),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use uuid::Uuid;

    use super::*;
    use crate::scheduling::models::AutoDjMode;

    /// Monday, 5 January 2026.
    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 1, 5, hour, minute, 0).unwrap()
    }

    fn rotation(pace: Pace, every: i32) -> Rotation {
        Rotation {
            id: Uuid::nil(),
            station_id: Uuid::nil(),
            playlist_id: Uuid::nil(),
            playlist_name: String::new(),
            name: String::new(),
            enabled: true,
            position: 0,
            pace,
            every,
            minute_of_hour: 0,
            mode: AutoDjMode::Shuffle,
            days: Vec::new(),
            window_start: None,
            window_end: None,
            songs_counter: 0,
            last_fired_at: None,
            created_at: at(12, 0).with_timezone(&Utc),
            updated_at: at(12, 0).with_timezone(&Utc),
        }
    }

    #[test]
    fn songs_are_counted_since_the_last_one() {
        let mut rotation = rotation(Pace::Songs, 4);
        for (songs, due) in [(0, false), (3, false), (4, true), (7, true)] {
            rotation.songs_counter = songs;
            assert_eq!(is_due(&rotation, at(12, 0)), due, "{songs}");
        }
        rotation.enabled = false;
        assert!(!is_due(&rotation, at(12, 0)));
    }

    #[test]
    fn minutes_run_from_the_last_air_time_and_let_other_songs_through() {
        let mut rotation = rotation(Pace::Minutes, 30);
        rotation.songs_counter = 1;
        assert!(!is_due(&rotation, at(12, 29)));
        assert!(is_due(&rotation, at(12, 30)));
        rotation.last_fired_at = Some(at(12, 31).with_timezone(&Utc));
        assert!(!is_due(&rotation, at(13, 0)));
        assert!(is_due(&rotation, at(13, 1)));
        rotation.songs_counter = 0;
        assert!(!is_due(&rotation, at(14, 0)));
    }

    #[test]
    fn hourly_fires_once_after_its_minute() {
        let mut rotation = rotation(Pace::Hourly, 1);
        rotation.minute_of_hour = 15;
        assert!(!is_due(&rotation, at(12, 14)));
        assert!(is_due(&rotation, at(12, 15)));
        assert!(is_due(&rotation, at(12, 50)));
        rotation.last_fired_at = Some(at(12, 17).with_timezone(&Utc));
        assert!(!is_due(&rotation, at(12, 59)));
        assert!(!is_due(&rotation, at(13, 14)));
        assert!(is_due(&rotation, at(13, 16)));
    }

    #[test]
    fn days_and_window_are_those_of_the_air_time() {
        let mut rotation = rotation(Pace::Songs, 1);
        rotation.songs_counter = 1;
        rotation.days = vec![6];
        assert!(!is_due(&rotation, at(12, 0)));
        rotation.window_start = NaiveTime::from_hms_opt(22, 0, 0);
        rotation.window_end = NaiveTime::from_hms_opt(2, 0, 0);
        // Sunday's window reaches into Monday.
        assert!(is_due(&rotation, at(1, 59)));
        assert!(!is_due(&rotation, at(2, 0)));
        assert!(!is_due(&rotation, at(23, 0)));
        rotation.days = vec![0];
        assert!(is_due(&rotation, at(23, 0)));
        assert!(!is_due(&rotation, at(1, 0)));
    }
}
