//! Audio formats offered for mounts and recordings.

use serde::{Deserialize, Serialize};

use crate::errors::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum AudioFormat {
    Mp3,
    Aac,
    Vorbis,
    Opus,
    Flac,
}

impl AudioFormat {
    pub const ALL: [Self; 5] = [Self::Mp3, Self::Aac, Self::Vorbis, Self::Opus, Self::Flac];

    /// Bitrates offered to the user, in kbit/s. Empty for lossless formats.
    pub fn bitrates(self) -> &'static [u32] {
        match self {
            Self::Mp3 => &[32, 48, 64, 96, 128, 160, 192, 224, 256, 320],
            Self::Aac => &[32, 48, 64, 96, 128, 160, 192, 256],
            Self::Vorbis => &[64, 80, 96, 128, 160, 192, 224, 256, 320],
            Self::Opus => &[24, 32, 48, 64, 96, 128, 160, 192, 256],
            Self::Flac => &[],
        }
    }

    pub fn sample_rates(self) -> &'static [u32] {
        match self {
            // The codec works at 48 kHz internally.
            Self::Opus => &[48_000],
            _ => &[44_100, 48_000],
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Aac => "audio/aac",
            Self::Vorbis | Self::Opus | Self::Flac => "application/ogg",
        }
    }

    /// As in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vorbis => "vorbis",
            Self::Mp3 | Self::Aac | Self::Opus | Self::Flac => self.extension(),
        }
    }

    /// File name extension of a recording.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
            Self::Vorbis => "ogg",
            Self::Opus => "opus",
            Self::Flac => "flac",
        }
    }

    /// Whether Icecast can show "now playing" titles for the mount. Ogg
    /// streams carry their own tags and ignore the ones sent to the server.
    pub fn supports_metadata(self) -> bool {
        matches!(self, Self::Mp3 | Self::Aac)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// Joinable at any moment.
    Stream,
    /// A file played from its beginning.
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderSpec {
    pub format: AudioFormat,
    pub container: Container,
    /// Ignored by lossless formats.
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub channels: u32,
}

impl EncoderSpec {
    pub fn validate(&self) -> Result<(), AppError> {
        let bitrates = self.format.bitrates();
        let problem = if !bitrates.is_empty() && !bitrates.contains(&self.bitrate_kbps) {
            format!("bitrate {} kbit/s", self.bitrate_kbps)
        } else if !self.format.sample_rates().contains(&self.sample_rate) {
            format!("sample rate {} Hz", self.sample_rate)
        } else if !matches!(self.channels, 1 | 2) {
            format!("{} channels", self.channels)
        } else {
            return Ok(());
        };
        Err(AppError::bad_request(format!("{:?} does not support {problem}", self.format)).with_code("AUDIO_FORMAT_UNSUPPORTED"))
    }
}
