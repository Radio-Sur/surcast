use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::broadcast::format::{AudioFormat, Container, EncoderSpec};
use crate::broadcast::output::{OutputState, OutputStatus};
use crate::errors::AppError;

/// Bytes after the leading slash.
const MAX_PATH_BYTES: usize = 254;
const MAX_NAME_CHARS: usize = 255;
/// Stored for lossless formats, which have no bitrate. Every other format
/// offers it, so a later change of the format alone is valid.
const LOSSLESS_BITRATE_KBPS: i32 = 128;

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Mount {
    pub id: Uuid,
    pub station_id: Uuid,
    /// Unencoded, with one leading slash. Unique across all stations.
    pub path: String,
    pub name: String,
    pub format: AudioFormat,
    pub bitrate_kbps: i32,
    pub sample_rate: i32,
    pub channels: i16,
    pub enabled: bool,
    pub is_default: bool,
    pub is_public: bool,
    pub position: i32,
    #[serde(skip)]
    pub created_at: DateTime<Utc>,
    #[serde(skip)]
    pub updated_at: DateTime<Utc>,
}

impl Mount {
    pub fn encoder(&self) -> EncoderSpec {
        encoder(self.format, self.bitrate_kbps, self.sample_rate, self.channels)
    }
}

fn encoder(format: AudioFormat, bitrate_kbps: i32, sample_rate: i32, channels: i16) -> EncoderSpec {
    EncoderSpec {
        format,
        container: Container::Stream,
        bitrate_kbps: bitrate_kbps as u32,
        sample_rate: sample_rate as u32,
        channels: channels as u32,
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateMountRequest {
    pub path: String,
    #[serde(default)]
    pub name: String,
    pub format: AudioFormat,
    pub bitrate_kbps: i32,
    pub sample_rate: i32,
    pub channels: i16,
    pub enabled: Option<bool>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_public: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateMountRequest {
    pub path: Option<String>,
    pub name: Option<String>,
    pub format: Option<AudioFormat>,
    pub bitrate_kbps: Option<i32>,
    pub sample_rate: Option<i32>,
    pub channels: Option<i16>,
    pub enabled: Option<bool>,
    pub is_default: Option<bool>,
    pub is_public: Option<bool>,
}

/// What the user decides about a mount, validated.
#[derive(Debug)]
pub struct MountSettings {
    pub path: String,
    pub name: String,
    pub format: AudioFormat,
    pub bitrate_kbps: i32,
    pub sample_rate: i32,
    pub channels: i16,
    pub enabled: bool,
    pub is_default: bool,
    pub is_public: bool,
}

impl CreateMountRequest {
    pub fn into_settings(self) -> Result<MountSettings, AppError> {
        MountSettings {
            path: validate_path(&self.path)?,
            name: self.name,
            format: self.format,
            bitrate_kbps: self.bitrate_kbps,
            sample_rate: self.sample_rate,
            channels: self.channels,
            enabled: self.enabled.unwrap_or(true),
            is_default: self.is_default,
            is_public: self.is_public,
        }
        .validated()
    }
}

impl UpdateMountRequest {
    pub fn into_settings(self, current: &Mount) -> Result<MountSettings, AppError> {
        if current.is_default && self.is_default == Some(false) {
            return Err(default_required());
        }
        let path = match self.path {
            // Addresses taken over from older versions may break today's
            // rules. They stay valid until somebody changes them.
            Some(path) if normalize_path(&path) != current.path => validate_path(&path)?,
            _ => current.path.clone(),
        };
        MountSettings {
            path,
            name: self.name.unwrap_or_else(|| current.name.clone()),
            format: self.format.unwrap_or(current.format),
            bitrate_kbps: self.bitrate_kbps.unwrap_or(current.bitrate_kbps),
            sample_rate: self.sample_rate.unwrap_or(current.sample_rate),
            channels: self.channels.unwrap_or(current.channels),
            enabled: self.enabled.unwrap_or(current.enabled),
            is_default: self.is_default.unwrap_or(current.is_default),
            is_public: self.is_public.unwrap_or(current.is_public),
        }
        .validated()
    }
}

impl MountSettings {
    fn validated(mut self) -> Result<Self, AppError> {
        self.name = self.name.trim().to_owned();
        if self.name.chars().count() > MAX_NAME_CHARS || self.name.chars().any(char::is_control) {
            return Err(invalid("Mount name is too long or contains control characters"));
        }
        encoder(self.format, self.bitrate_kbps, self.sample_rate, self.channels).validate()?;
        if self.format.bitrates().is_empty() {
            self.bitrate_kbps = LOSSLESS_BITRATE_KBPS;
        }
        if self.is_default && !self.enabled {
            return Err(default_required());
        }
        Ok(self)
    }
}

/// A mount as clients see it.
#[derive(Serialize)]
pub(crate) struct MountResponse {
    #[serde(flatten)]
    pub mount: Mount,
    /// `None` while the station is stopped or the mount is disabled.
    pub status: Option<MountStatus>,
    pub listeners: Option<i32>,
}

#[derive(Serialize)]
pub(crate) struct MountStatus {
    pub state: OutputState,
    pub since: DateTime<Utc>,
    pub error: Option<String>,
}

impl From<OutputStatus> for MountStatus {
    fn from(status: OutputStatus) -> Self {
        Self {
            state: status.state,
            since: status.since,
            error: status.error,
        }
    }
}

/// The parameters offered for one format.
#[derive(Serialize)]
pub struct FormatOptions {
    pub format: AudioFormat,
    pub bitrates: &'static [u32],
    pub sample_rates: &'static [u32],
    pub supports_metadata: bool,
}

impl From<AudioFormat> for FormatOptions {
    fn from(format: AudioFormat) -> Self {
        Self {
            format,
            bitrates: format.bitrates(),
            sample_rates: format.sample_rates(),
            supports_metadata: format.supports_metadata(),
        }
    }
}

fn invalid(message: &str) -> AppError {
    AppError::bad_request(message.into()).with_code("MOUNT_INVALID")
}

pub(super) fn default_required() -> AppError {
    AppError::conflict("The default mount must stay enabled; make another mount the default first".into())
        .with_code("MOUNT_DEFAULT_REQUIRED")
}

/// `radio.mp3`, `/radio.mp3` and `//radio.mp3/` are one mount.
pub fn normalize_path(raw: &str) -> String {
    let segments: Vec<&str> = raw.trim().split('/').filter(|segment| !segment.is_empty()).collect();
    format!("/{}", segments.join("/"))
}

/// The normalized path, if listeners and Icecast can use it.
pub fn validate_path(raw: &str) -> Result<String, AppError> {
    let path = normalize_path(raw);
    let name = &path[1..];
    if name.is_empty() {
        return Err(invalid("Mount path is empty"));
    }
    if name.len() > MAX_PATH_BYTES {
        return Err(invalid("Mount path is too long"));
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '?' | '#' | '\\')) {
        return Err(invalid("Mount path contains characters that are not allowed"));
    }
    // Clients resolve such segments before they send the request.
    if name.split('/').any(|segment| matches!(segment, "." | "..")) {
        return Err(invalid("Mount path contains relative segments"));
    }
    if is_reserved(name) {
        return Err(invalid("Mount path is reserved by Icecast"));
    }
    Ok(path)
}

/// Addresses Icecast answers itself.
fn is_reserved(name: &str) -> bool {
    matches!(name, "admin" | "admin.cgi" | "server_version.xsl" | "style.css")
        || name.starts_with("admin/")
        || (name.starts_with("status") && name.ends_with(".xsl") && !name.contains('/'))
}

/// The first mount of a station whose creator did not choose a path.
pub fn default_path(station_name: &str) -> String {
    const EXTENSION: &str = ".mp3";
    let mut name: String = station_name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, '/' | '?' | '#' | '\\') { '-' } else { c })
        .collect();
    let mut end = name.len().min(MAX_PATH_BYTES - EXTENSION.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    format!("/{}{EXTENSION}", name.trim())
}

/// The path as it appears in a URL.
pub fn encode_path(path: &str) -> String {
    path.split('/').map(crate::util::url_encode).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(raw: &str) -> &'static str {
        validate_path(raw).expect_err(raw).code()
    }

    #[test]
    fn spellings_of_one_path_are_equal() {
        for raw in ["radio.mp3", "/radio.mp3", "//radio.mp3/", "  /radio.mp3\n"] {
            assert_eq!(validate_path(raw).unwrap(), "/radio.mp3", "{raw:?}");
        }
        assert_eq!(validate_path("a//b.mp3").unwrap(), "/a/b.mp3");
    }

    #[test]
    fn unusable_paths_are_refused() {
        for raw in [
            "",
            " ",
            "///",
            "a?b",
            "a#b",
            "a\\b",
            "a\nb",
            "a\0b",
            "..",
            "../a.mp3",
            "a/../b.mp3",
            "a/./b.mp3",
        ] {
            assert_eq!(code(raw), "MOUNT_INVALID", "{raw:?}");
        }
    }

    #[test]
    fn length_is_limited_in_bytes() {
        assert_eq!(validate_path(&"a".repeat(254)).unwrap().len(), 255);
        assert_eq!(code(&"a".repeat(255)), "MOUNT_INVALID");
        assert!(validate_path(&"ż".repeat(127)).is_ok());
        assert_eq!(code(&"ż".repeat(128)), "MOUNT_INVALID");
    }

    #[test]
    fn addresses_of_icecast_are_reserved() {
        for raw in [
            "admin",
            "/admin/stats",
            "//admin//x",
            "status.xsl",
            "status-json.xsl",
            "status2.xsl",
            "server_version.xsl",
            "style.css",
        ] {
            assert_eq!(code(raw), "MOUNT_INVALID", "{raw}");
        }
        for raw in [
            "admin.mp3",
            "administration",
            "radio/admin",
            "status.mp3",
            "status/live.xsl",
            "my..mix.mp3",
        ] {
            assert!(validate_path(raw).is_ok(), "{raw}");
        }
    }

    #[test]
    fn every_station_name_gives_a_valid_first_mount() {
        assert_eq!(default_path("My Radio"), "/My Radio.mp3");
        assert_eq!(default_path("AC/DC?"), "/AC-DC-.mp3");
        for name in ["..", "admin", "status.xsl", "a\nb", "/", &"ż".repeat(255), &"x".repeat(255)] {
            let path = default_path(name);
            assert_eq!(validate_path(&path).unwrap(), path, "{name}");
        }
    }

    #[test]
    fn slashes_survive_url_encoding() {
        assert_eq!(encode_path("/My radio/50%.mp3"), "/My%20radio/50%25.mp3");
    }
}
