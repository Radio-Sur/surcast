use std::time::Duration;

use chrono::{DateTime, Datelike, Days, LocalResult, NaiveDateTime, NaiveTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

use super::LiveStatus;
use crate::broadcast::format::{AudioFormat, Container, EncoderSpec};
use crate::broadcast::mixer::LiveTransition;
use crate::errors::AppError;

/// How a station takes DJs on air.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct LiveSettings {
    pub enabled: bool,
    pub buffer_ms: i32,
    pub transition_before: bool,
    pub transition_before_ms: i32,
    pub transition_after: bool,
    pub transition_after_ms: i32,
    pub record: bool,
    pub record_format: AudioFormat,
    pub record_bitrate_kbps: i32,
    /// Whether DJs may play jingles from their page while on air. Written
    /// through [`SaveLiveSettings`].
    #[serde(skip_deserializing)]
    pub dj_jingles: bool,
}

#[derive(Debug, Deserialize)]
pub struct SaveLiveSettings {
    #[serde(flatten)]
    pub settings: LiveSettings,
    /// Clients written before it existed leave it out, which changes nothing.
    pub dj_jingles: Option<bool>,
}

impl Default for LiveSettings {
    /// The column defaults of `station_live_settings`.
    fn default() -> Self {
        Self {
            enabled: false,
            buffer_ms: 1000,
            transition_before: true,
            transition_before_ms: 3000,
            transition_after: true,
            transition_after_ms: 3000,
            record: false,
            record_format: AudioFormat::Mp3,
            record_bitrate_kbps: 192,
            dj_jingles: true,
        }
    }
}

impl LiveSettings {
    pub fn validate(&self) -> Result<(), AppError> {
        for (name, value, range) in [
            ("buffer_ms", self.buffer_ms, 200..=30_000),
            ("transition_before_ms", self.transition_before_ms, 500..=30_000),
            ("transition_after_ms", self.transition_after_ms, 500..=30_000),
            // Lossless formats ignore it, but it is stored for a later switch.
            ("record_bitrate_kbps", self.record_bitrate_kbps, 8..=512),
        ] {
            if !range.contains(&value) {
                return Err(
                    AppError::bad_request(format!("{name} must be between {} and {}", range.start(), range.end()))
                        .with_code("LIVE_SETTINGS_INVALID"),
                );
            }
        }
        self.recording_spec().validate()
    }

    pub(crate) fn transition(&self) -> LiveTransition {
        let ms = |value: i32| Duration::from_millis(value as u64);
        LiveTransition {
            buffer: ms(self.buffer_ms),
            before: self.transition_before.then(|| ms(self.transition_before_ms)),
            after: self.transition_after.then(|| ms(self.transition_after_ms)),
        }
    }

    pub fn recording_spec(&self) -> EncoderSpec {
        recording_spec(self.record_format, self.record_bitrate_kbps)
    }
}

/// How the recording of a show is encoded.
pub fn recording_spec(format: AudioFormat, bitrate_kbps: i32) -> EncoderSpec {
    EncoderSpec {
        format,
        container: Container::File,
        bitrate_kbps: bitrate_kbps as u32,
        sample_rate: format.sample_rates()[0],
        channels: 2,
    }
}

/// What to type into the DJ software besides the host and the account.
#[derive(Debug, Serialize)]
pub struct LiveConnection {
    pub port: u16,
    pub mount: String,
}

#[derive(Debug, Serialize)]
pub struct LiveSettingsResponse {
    #[serde(flatten)]
    pub settings: LiveSettings,
    pub connection: LiveConnection,
}

/// A weekly slot in server-local time. An end not after the start is on the
/// next day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct ScheduleEntry {
    pub day_of_week: i16,
    #[serde(serialize_with = "clock_time")]
    pub start_time: NaiveTime,
    #[serde(serialize_with = "clock_time")]
    pub end_time: NaiveTime,
}

fn clock_time<S: Serializer>(time: &NaiveTime, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&time.format("%H:%M"))
}

impl ScheduleEntry {
    /// The end of this slot if it covers `at`.
    fn end_covering(&self, at: NaiveDateTime) -> Option<NaiveDateTime> {
        [0, 1].into_iter().find_map(|days_ago| {
            let day = at.date().checked_sub_days(Days::new(days_ago))?;
            if day.weekday().num_days_from_monday() as i16 != self.day_of_week {
                return None;
            }
            let start = day.and_time(self.start_time);
            let end = if self.end_time > self.start_time {
                day.and_time(self.end_time)
            } else {
                day.checked_add_days(Days::new(1))?.and_time(self.end_time)
            };
            (start <= at && at < end).then_some(end)
        })
    }

    /// The first beginning of this slot after `from`.
    fn start_after(&self, from: NaiveDateTime) -> Option<NaiveDateTime> {
        (0..=7).find_map(|days| {
            let day = from.date().checked_add_days(Days::new(days))?;
            let start = day.and_time(self.start_time);
            (day.weekday().num_days_from_monday() as i16 == self.day_of_week && start > from).then_some(start)
        })
    }
}

/// Until when a DJ who may be on air at `now` may stay, or `None` outside the
/// schedule. Slots that touch or overlap count as one.
pub fn slot_end(schedule: &[ScheduleEntry], now: NaiveDateTime) -> Option<NaiveDateTime> {
    let mut end = None;
    loop {
        let from = end.unwrap_or(now);
        match schedule.iter().filter_map(|entry| entry.end_covering(from)).max() {
            // A schedule without gaps never ends; a week is far enough.
            Some(later) if later - now < TimeDelta::days(7) => end = Some(later),
            Some(later) => return Some(later),
            None => return end,
        }
    }
}

/// The slot a DJ is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CurrentSlot<T> {
    /// `None` when the schedule has no gaps.
    pub ends_at: Option<T>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NextSlot<T> {
    pub starts_at: T,
    pub ends_at: T,
}

/// The slot that covers `now` and the one after the following gap. Slots that
/// touch or overlap count as one, as in [`slot_end`].
pub fn slots_at(schedule: &[ScheduleEntry], now: NaiveDateTime) -> (Option<CurrentSlot<NaiveDateTime>>, Option<NextSlot<NaiveDateTime>>) {
    let end = slot_end(schedule, now);
    // What covers a whole week covers every week.
    if end.is_some_and(|end| end - now >= TimeDelta::days(7)) {
        return (Some(CurrentSlot { ends_at: None }), None);
    }
    let next = schedule
        .iter()
        .filter_map(|entry| entry.start_after(end.unwrap_or(now)))
        .min()
        .and_then(|starts_at| {
            Some(NextSlot {
                starts_at,
                ends_at: slot_end(schedule, starts_at)?,
            })
        });
    (end.map(|end| CurrentSlot { ends_at: Some(end) }), next)
}

/// The moment after `now` at which the clock shows `time`. `local` looks a
/// time up in the time zone.
pub fn moment(time: NaiveDateTime, now: DateTime<Utc>, local: impl Fn(&NaiveDateTime) -> LocalResult<DateTime<Utc>>) -> DateTime<Utc> {
    // An hour skipped in spring is over the moment it would begin.
    (0..=180)
        .find_map(|minutes| match local(&(time + TimeDelta::minutes(minutes))) {
            LocalResult::None => None,
            LocalResult::Single(at) => Some(at),
            // An hour that is repeated in autumn.
            LocalResult::Ambiguous(first, second) => Some(if first > now { first } else { second }),
        })
        .unwrap_or_else(|| time.and_utc())
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Streamer {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub comments: String,
    pub is_active: bool,
    pub enforce_schedule: bool,
    /// Whether recordings of their shows leave out jingles and speech.
    pub record_clean: bool,
    /// Whether the titles of their shows are kept.
    pub tracklist: bool,
    #[sqlx(skip)]
    pub schedule: Vec<ScheduleEntry>,
    pub last_broadcast_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct ScheduleEntryRequest {
    pub day_of_week: i16,
    pub start_time: String,
    pub end_time: String,
}

impl ScheduleEntryRequest {
    pub fn parse(&self) -> Result<ScheduleEntry, AppError> {
        if !(0..=6).contains(&self.day_of_week) {
            return Err(AppError::bad_request("day_of_week must be 0-6".into()).with_code("INVALID_DAY_OF_WEEK"));
        }
        let time = |value: &str| {
            NaiveTime::parse_from_str(value, "%H:%M")
                .map_err(|_| AppError::bad_request(format!("Invalid time '{value}', use HH:MM")).with_code("INVALID_TIME"))
        };
        Ok(ScheduleEntry {
            day_of_week: self.day_of_week,
            start_time: time(&self.start_time)?,
            end_time: time(&self.end_time)?,
        })
    }
}

/// Body of POST and PUT. Fields left out keep their value, or get the default
/// of a new account.
#[derive(Debug, Deserialize)]
pub struct SaveStreamerRequest {
    pub username: Option<String>,
    pub password: Option<String>,
    pub display_name: Option<String>,
    pub comments: Option<String>,
    pub is_active: Option<bool>,
    pub enforce_schedule: Option<bool>,
    pub record_clean: Option<bool>,
    pub tracklist: Option<bool>,
    pub schedule: Option<Vec<ScheduleEntryRequest>>,
}

/// What a show is made of: a DJ, or a run of a playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ShowKind {
    Live,
    Playlist,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Recording {
    pub format: AudioFormat,
    pub bytes: i64,
    /// In English.
    pub error: Option<String>,
    /// The error is that the server stopped. What was saved until then is
    /// `available`.
    pub interrupted: bool,
    /// Whether the file can be played: finished and not deleted.
    pub available: bool,
    /// `None` while it is running or unknown.
    pub duration_ms: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Broadcast {
    pub id: Uuid,
    pub kind: ShowKind,
    /// `None` for a DJ, and once the playlist was deleted.
    pub playlist_id: Option<Uuid>,
    pub streamer_id: Option<Uuid>,
    /// The name of the playlist for one of a playlist.
    pub streamer_name: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// Whether jingles and speech are left out of the recording.
    pub recording_clean: bool,
    /// `None` when no track list is kept.
    pub track_count: Option<i64>,
    pub recording: Option<Recording>,
}

#[derive(Debug, Deserialize)]
pub struct BroadcastQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub streamer_id: Option<Uuid>,
    pub kind: Option<ShowKind>,
}

#[derive(Debug, Serialize)]
pub struct BroadcastPage {
    pub broadcasts: Vec<Broadcast>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Deserialize)]
pub struct RecordingQuery {
    #[serde(default)]
    pub download: u8,
}

#[derive(Debug, Deserialize)]
pub struct DjLoginRequest {
    /// Slug or id.
    pub station: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct DjSession {
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct DjStation {
    pub id: Uuid,
    pub name: String,
    /// Nobody can connect to a station that is not started.
    pub is_started: bool,
}

/// Everything to type into the DJ software except the password.
#[derive(Debug, Serialize)]
pub struct DjConnection {
    /// From the public address of the panel, `None` when it is not set.
    pub host: Option<String>,
    pub port: u16,
    pub mount: String,
    pub username: String,
    pub formats: [AudioFormat; 5],
}

/// The content of the DJ page.
#[derive(Debug, Serialize)]
pub struct DjStatus {
    /// The clock of the server, by which the other times are meant.
    pub now: DateTime<Utc>,
    pub id: Uuid,
    pub name: String,
    pub station: DjStation,
    pub live_enabled: bool,
    pub connection: DjConnection,
    /// The server disconnects DJs at the end of their slot.
    pub enforce_schedule: bool,
    pub current_slot: Option<CurrentSlot<DateTime<Utc>>>,
    pub next_slot: Option<NextSlot<DateTime<Utc>>>,
    pub on_air: Option<LiveStatus>,
    pub jingles_enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct DjRecordingsQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(day_of_week: i16, start: &str, end: &str) -> ScheduleEntry {
        ScheduleEntryRequest {
            day_of_week,
            start_time: start.into(),
            end_time: end.into(),
        }
        .parse()
        .unwrap()
    }

    /// 2024-01-01 was a Monday.
    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("2024-01-{text}"), "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn a_slot_covers_its_start_but_not_its_end() {
        let schedule = [slot(0, "20:00", "22:00")];
        assert_eq!(slot_end(&schedule, at("01 19:59")), None);
        assert_eq!(slot_end(&schedule, at("01 20:00")), Some(at("01 22:00")));
        assert_eq!(slot_end(&schedule, at("01 22:00")), None);
        assert_eq!(slot_end(&schedule, at("02 21:00")), None);
    }

    #[test]
    fn a_slot_may_cross_midnight_and_the_end_of_the_week() {
        let schedule = [slot(6, "23:00", "02:00")];
        assert_eq!(slot_end(&schedule, at("07 23:30")), Some(at("08 02:00")));
        assert_eq!(slot_end(&schedule, at("08 01:59")), Some(at("08 02:00")));
        assert_eq!(slot_end(&schedule, at("08 02:00")), None);
        assert_eq!(
            slot_end(&schedule, at("07 01:00")),
            None,
            "the early hours belong to the day before"
        );
    }

    #[test]
    fn equal_times_are_a_whole_day() {
        let schedule = [slot(2, "06:00", "06:00")];
        assert_eq!(slot_end(&schedule, at("03 06:00")), Some(at("04 06:00")));
        assert_eq!(slot_end(&schedule, at("04 05:59")), Some(at("04 06:00")));
        assert_eq!(slot_end(&schedule, at("04 06:00")), None);
    }

    #[test]
    fn adjacent_slots_are_one_show() {
        let schedule = [slot(0, "20:00", "00:00"), slot(1, "00:00", "02:00"), slot(1, "01:00", "03:00")];
        assert_eq!(slot_end(&schedule, at("01 21:00")), Some(at("02 03:00")));
    }

    #[test]
    fn a_schedule_without_gaps_terminates() {
        let schedule: Vec<_> = (0..7).map(|day| slot(day, "00:00", "00:00")).collect();
        assert!(slot_end(&schedule, at("01 21:00")).unwrap() >= at("08 00:00"));
    }

    #[test]
    fn settings_outside_their_limits_are_refused() {
        let code = |settings: LiveSettings| settings.validate().unwrap_err().code();
        let default = LiveSettings::default;
        default().validate().unwrap();
        assert_eq!(
            code(LiveSettings {
                buffer_ms: 199,
                ..default()
            }),
            "LIVE_SETTINGS_INVALID"
        );
        assert_eq!(
            code(LiveSettings {
                transition_after_ms: 30_001,
                ..default()
            }),
            "LIVE_SETTINGS_INVALID"
        );
        assert_eq!(
            code(LiveSettings {
                record_bitrate_kbps: 100,
                ..default()
            }),
            "AUDIO_FORMAT_UNSUPPORTED"
        );
        LiveSettings {
            record_format: AudioFormat::Opus,
            ..default()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn between_shows_the_next_slot_is_the_closest_one() {
        let schedule = [slot(0, "20:00", "22:00"), slot(3, "08:00", "09:00")];
        let thursday = NextSlot {
            starts_at: at("04 08:00"),
            ends_at: at("04 09:00"),
        };
        let monday = NextSlot {
            starts_at: at("08 20:00"),
            ends_at: at("08 22:00"),
        };
        assert_eq!(slots_at(&schedule, at("01 22:00")), (None, Some(thursday)));
        assert_eq!(slots_at(&schedule, at("04 09:00")), (None, Some(monday)));
        assert_eq!(slots_at(&[], at("01 12:00")), (None, None));
    }

    #[test]
    fn a_weekly_slot_is_its_own_successor() {
        let schedule = [slot(0, "20:00", "22:00")];
        let current = CurrentSlot {
            ends_at: Some(at("01 22:00")),
        };
        let next = NextSlot {
            starts_at: at("08 20:00"),
            ends_at: at("08 22:00"),
        };
        assert_eq!(slots_at(&schedule, at("01 20:00")), (Some(current), Some(next)));
    }

    #[test]
    fn time_left_runs_past_midnight_and_through_adjacent_slots() {
        // Sunday night into Monday, then straight on until 4:00.
        let schedule = [slot(6, "22:00", "02:00"), slot(0, "02:00", "04:00"), slot(0, "05:00", "06:00")];
        let (current, next) = slots_at(&schedule, at("07 23:55"));
        assert_eq!(current.unwrap().ends_at, Some(at("08 04:00")));
        let expected = NextSlot {
            starts_at: at("08 05:00"),
            ends_at: at("08 06:00"),
        };
        assert_eq!(next, Some(expected), "the adjacent slot is not the next one");
        assert_eq!(slots_at(&schedule, at("08 01:00")).0, current, "the same show after midnight");

        let (current, next) = slots_at(&schedule, at("08 06:00"));
        assert_eq!(current, None);
        let expected = NextSlot {
            starts_at: at("14 22:00"),
            ends_at: at("15 04:00"),
        };
        assert_eq!(next, Some(expected));
    }

    #[test]
    fn a_schedule_without_gaps_has_no_end_and_nothing_after_it() {
        let schedule: Vec<_> = (0..7).map(|day| slot(day, "00:00", "00:00")).collect();
        assert_eq!(slots_at(&schedule, at("01 21:00")), (Some(CurrentSlot { ends_at: None }), None));
    }

    #[test]
    fn clock_changes_move_the_moment_of_a_slot() {
        let utc = |text: &str| at(text).and_utc();
        // From UTC+1 to UTC+2: 2:00 to 3:00 does not exist.
        let spring = |time: &NaiveDateTime| {
            if *time < at("10 02:00") {
                LocalResult::Single((*time - TimeDelta::hours(1)).and_utc())
            } else if *time < at("10 03:00") {
                LocalResult::None
            } else {
                LocalResult::Single((*time - TimeDelta::hours(2)).and_utc())
            }
        };
        assert_eq!(moment(at("10 01:30"), utc("10 00:00"), spring), utc("10 00:30"));
        assert_eq!(moment(at("10 02:30"), utc("10 00:00"), spring), utc("10 01:00"));
        assert_eq!(moment(at("10 04:00"), utc("10 00:00"), spring), utc("10 02:00"));

        // Back again: 2:00 to 3:00 comes twice.
        let autumn =
            |time: &NaiveDateTime| LocalResult::Ambiguous((*time - TimeDelta::hours(2)).and_utc(), (*time - TimeDelta::hours(1)).and_utc());
        assert_eq!(moment(at("10 02:30"), utc("10 00:10"), autumn), utc("10 00:30"));
        assert_eq!(moment(at("10 02:30"), utc("10 00:40"), autumn), utc("10 01:30"));
    }
}
