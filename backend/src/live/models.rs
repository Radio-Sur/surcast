use std::time::Duration;

use chrono::{DateTime, Datelike, Days, NaiveDateTime, NaiveTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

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
        EncoderSpec {
            format: self.record_format,
            container: Container::File,
            bitrate_kbps: self.record_bitrate_kbps as u32,
            sample_rate: self.record_format.sample_rates()[0],
            channels: 2,
        }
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

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Streamer {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub comments: String,
    pub is_active: bool,
    pub enforce_schedule: bool,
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
    pub schedule: Option<Vec<ScheduleEntryRequest>>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Recording {
    pub format: AudioFormat,
    pub bytes: i64,
    pub error: Option<String>,
    /// Whether the file can be played: finished and not deleted.
    pub available: bool,
}

#[derive(Debug, Serialize)]
pub struct Broadcast {
    pub id: Uuid,
    pub streamer_id: Option<Uuid>,
    pub streamer_name: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub recording: Option<Recording>,
}

#[derive(Debug, Deserialize)]
pub struct BroadcastQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    pub streamer_id: Option<Uuid>,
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
}
