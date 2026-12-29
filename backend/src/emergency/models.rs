use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::broadcast::clip::ClipSource;
use crate::broadcast::emergency::EmergencyTrack;
use crate::errors::AppError;
use crate::scheduling::validity::Validity;
use crate::songs::handlers::resolve_audio_path;
use crate::streamer::pipeline::LoudnessConfig;

/// Shorter gaps happen between songs.
const MIN_AFTER_SECONDS: i32 = 3;
const MAX_AFTER_SECONDS: i32 = 300;

/// The setting of a station.
#[derive(Debug, Serialize, Deserialize, sqlx::FromRow)]
pub(super) struct Emergency {
    pub enabled: bool,
    /// `None` also after the playlist was deleted.
    pub playlist_id: Option<Uuid>,
    pub after_seconds: i32,
}

impl Emergency {
    pub fn check(&self) -> Result<(), AppError> {
        if !(MIN_AFTER_SECONDS..=MAX_AFTER_SECONDS).contains(&self.after_seconds) {
            let message = format!("after_seconds must be {MIN_AFTER_SECONDS}-{MAX_AFTER_SECONDS}");
            return Err(AppError::bad_request(message).with_code("EMERGENCY_DELAY_INVALID"));
        }
        if self.enabled && self.playlist_id.is_none() {
            return Err(AppError::bad_request("Emergency audio needs a playlist".into()).with_code("PLAYLIST_REQUIRED"));
        }
        Ok(())
    }
}

/// A song with everything that is needed to play it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EmergencySong {
    pub track: Arc<EmergencyTrack>,
    pub source: ClipSource,
    /// Judged when the song is chosen, which may be days after it was loaded.
    pub validity: Validity,
}

impl EmergencySong {
    /// Whether it may be heard on every one of these days.
    pub fn is_valid_on(&self, days: &RangeInclusive<NaiveDate>) -> bool {
        self.validity.includes(*days.start()) && self.validity.includes(*days.end())
    }

    /// How long it is heard, at most.
    pub fn length(&self) -> Duration {
        if self.source.length < SongRow::TO_THE_END {
            self.source.length
        } else {
            Duration::from_secs(self.track.duration.max(0).unsigned_abs().into())
        }
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct SongRow {
    pub song_id: Uuid,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration: i32,
    pub has_cover: bool,
    pub file_path: String,
    pub cue_in: f64,
    pub cue_out: f64,
    pub loudness: Option<f32>,
    pub true_peak_db: Option<f32>,
    #[sqlx(flatten)]
    pub validity: Validity,
}

impl SongRow {
    /// The end of the file, wherever that is.
    const TO_THE_END: Duration = Duration::from_secs(24 * 60 * 60);

    pub fn into_song(self, music_dir: &str, loudness: LoudnessConfig) -> EmergencySong {
        let seconds = |seconds: f64| Duration::try_from_secs_f64(seconds).unwrap_or_default();
        let length = seconds(self.cue_out - self.cue_in.max(0.0));
        EmergencySong {
            source: ClipSource {
                path: PathBuf::from(resolve_audio_path(music_dir, &self.file_path)),
                start: seconds(self.cue_in),
                // Not measured yet.
                length: if length.is_zero() { Self::TO_THE_END } else { length },
                gain: loudness.gain(self.loudness, self.true_peak_db).factor,
            },
            track: Arc::new(EmergencyTrack {
                song_id: self.song_id,
                title: self.title,
                artist: self.artist,
                artists: self.artists,
                album: self.album,
                duration: self.duration,
                has_cover: self.has_cover,
            }),
            validity: self.validity,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_usable_setting_is_accepted() {
        let code = |enabled, playlist_id, after_seconds| {
            let setting = Emergency {
                enabled,
                playlist_id,
                after_seconds,
            };
            setting.check().err().map(|error| error.code().to_owned())
        };
        let playlist = Some(Uuid::new_v4());
        assert_eq!(code(true, playlist, 3), None);
        assert_eq!(code(true, playlist, 300), None);
        assert_eq!(code(false, None, 10), None);
        for after_seconds in [2, 301, -10] {
            assert_eq!(code(false, playlist, after_seconds).as_deref(), Some("EMERGENCY_DELAY_INVALID"));
        }
        assert_eq!(code(true, None, 10).as_deref(), Some("PLAYLIST_REQUIRED"));
    }

    #[test]
    fn a_song_is_cut_and_leveled_like_in_the_queue() {
        let row = |cue_in, cue_out| SongRow {
            song_id: Uuid::nil(),
            title: "Calm".into(),
            artist: String::new(),
            artists: Vec::new(),
            album: String::new(),
            duration: 200,
            has_cover: false,
            file_path: "a/calm.mp3".into(),
            cue_in,
            cue_out,
            loudness: Some(-22.0),
            true_peak_db: Some(-10.0),
            validity: Validity::default(),
        };
        let loudness = LoudnessConfig {
            enabled: true,
            target: -16.0,
        };
        let song = row(1.5, 190.0).into_song("/music", loudness);
        assert_eq!(song.length(), Duration::from_millis(188_500));
        let source = song.source;
        assert_eq!(source.path, PathBuf::from("/music/a/calm.mp3"));
        assert_eq!(
            (source.start, source.length),
            (Duration::from_millis(1_500), Duration::from_millis(188_500))
        );
        assert!((source.gain - 10f64.powf(0.3)).abs() < 1e-6, "6 dB louder");

        // Before it was measured the end is 0.
        let song = row(0.0, 0.0).into_song("/music", LoudnessConfig::OFF);
        assert_eq!(song.length(), Duration::from_secs(200));
        let source = song.source;
        assert_eq!(
            (source.start, source.length, source.gain),
            (Duration::ZERO, SongRow::TO_THE_END, 1.0)
        );
    }
}
