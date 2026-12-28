use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::broadcast::format::{AudioFormat, Container, EncoderSpec};
use crate::errors::AppError;
use crate::live::recordings::is_interruption;

const GIB: i64 = 1024 * 1024 * 1024;
const SEGMENT_MINUTES: [i32; 5] = [15, 30, 60, 120, 180];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub(super) struct ProgramSettings {
    pub enabled: bool,
    pub format: AudioFormat,
    pub bitrate_kbps: i32,
    pub segment_minutes: i32,
    /// 0 = no limit, as for `max_gb`.
    pub keep_days: i32,
    pub max_gb: i32,
}

impl Default for ProgramSettings {
    /// The column defaults of `station_program_recording_settings`.
    fn default() -> Self {
        Self {
            enabled: false,
            format: AudioFormat::Mp3,
            bitrate_kbps: 128,
            segment_minutes: 60,
            keep_days: 7,
            max_gb: 10,
        }
    }
}

impl ProgramSettings {
    pub fn validate(&self) -> Result<(), AppError> {
        let invalid = |message: String| Err(AppError::bad_request(message).with_code("PROGRAM_RECORDING_INVALID"));
        if !SEGMENT_MINUTES.contains(&self.segment_minutes) {
            return invalid(format!("segment_minutes must be one of {SEGMENT_MINUTES:?}"));
        }
        for (name, value, range) in [
            // Lossless formats ignore it, but it is stored for a later switch.
            ("bitrate_kbps", self.bitrate_kbps, 8..=512),
            ("keep_days", self.keep_days, 0..=36_500),
            ("max_gb", self.max_gb, 0..=1_000_000),
        ] {
            if !range.contains(&value) {
                return invalid(format!("{name} must be between {} and {}", range.start(), range.end()));
            }
        }
        self.spec().validate()
    }

    pub fn spec(&self) -> EncoderSpec {
        EncoderSpec {
            format: self.format,
            container: Container::File,
            bitrate_kbps: self.bitrate_kbps as u32,
            sample_rate: self.format.sample_rates()[0],
            channels: 2,
        }
    }

    /// 0 = no limit.
    pub fn max_bytes(&self) -> i64 {
        i64::from(self.max_gb) * GIB
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProgramState {
    Off,
    /// On, but the station is not started.
    Stopped,
    Starting,
    Recording,
    /// Should be recording, but cannot because of the error. Tries again.
    Failed,
}

#[derive(Serialize)]
pub(super) struct SettingsResponse {
    #[serde(flatten)]
    pub settings: ProgramSettings,
    pub state: ProgramState,
    /// `<code>: <detail in English>`, see `live::recorder::Problem`.
    pub error: Option<String>,
    pub used_bytes: i64,
}

/// A file, as stored and as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub(super) struct ProgramFile {
    pub id: Uuid,
    #[serde(skip)]
    pub station_id: Uuid,
    /// Relative to the recordings directory.
    #[serde(skip)]
    pub path: String,
    pub format: AudioFormat,
    pub started_at: DateTime<Utc>,
    /// `None` while it is being written.
    pub ended_at: Option<DateTime<Utc>>,
    pub bytes: i64,
    pub missing_ms: i64,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ListedFile {
    #[serde(flatten)]
    file: ProgramFile,
    /// The error is that the server stopped. What was saved until then is in
    /// the file.
    interrupted: bool,
}

impl From<ProgramFile> for ListedFile {
    fn from(file: ProgramFile) -> Self {
        Self {
            interrupted: is_interruption(file.error.as_deref()),
            file,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct ListQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
    /// In the time zone of the server, like the times at which files start.
    pub day: Option<NaiveDate>,
}

#[derive(Serialize)]
pub(super) struct RecordingPage {
    pub recordings: Vec<ListedFile>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_outside_their_limits_are_refused() {
        let code = |change: fn(&mut ProgramSettings)| {
            let mut settings = ProgramSettings::default();
            change(&mut settings);
            settings.validate().err().map(|error| error.code())
        };
        assert_eq!(code(|_| {}), None);
        for minutes in SEGMENT_MINUTES {
            let settings = ProgramSettings {
                segment_minutes: minutes,
                ..ProgramSettings::default()
            };
            settings.validate().unwrap();
        }
        assert_eq!(code(|settings| settings.segment_minutes = 45), Some("PROGRAM_RECORDING_INVALID"));
        assert_eq!(code(|settings| settings.keep_days = -1), Some("PROGRAM_RECORDING_INVALID"));
        assert_eq!(code(|settings| settings.max_gb = -1), Some("PROGRAM_RECORDING_INVALID"));
        assert_eq!(code(|settings| settings.bitrate_kbps = 100), Some("AUDIO_FORMAT_UNSUPPORTED"));
        assert_eq!(code(|settings| settings.format = AudioFormat::Flac), None);
    }
}
