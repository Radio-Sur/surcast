use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::scheduling::validity::{Validity, ValidityChange};

#[derive(Debug, Deserialize)]
pub struct BatchDeleteSongsRequest {
    pub ids: Vec<Uuid>,
}

/// Where the song file came from. Serialized as-is (`api` | `directory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongOrigin {
    Api,
    Directory,
}

impl SongOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Directory => "directory",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "api" => Some(Self::Api),
            "directory" => Some(Self::Directory),
            _ => None,
        }
    }
}

/// Who made the list of artists of a song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ArtistsSource {
    /// Nobody yet. The credit counts as one artist until then.
    #[serde(rename = "text")]
    Pending,
    /// Split from the credit.
    Text,
    /// The file names them one by one.
    Tags,
    /// A user.
    Manual,
}

impl ArtistsSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Text => "text",
            Self::Tags => "tags",
            Self::Manual => "manual",
        }
    }
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct Song {
    pub id: Uuid,
    pub title: String,
    /// The credit as it is written.
    pub artist: String,
    /// Empty while it is pending. Read it through [`Song::artist_list`].
    pub artists: Vec<String>,
    pub artists_source: ArtistsSource,
    pub album: String,
    pub duration: i32,
    pub file_path: String,
    pub file_size: i64,
    pub mime_type: String,
    pub has_cover: bool,
    pub uploaded_by: Option<Uuid>,
    pub origin: String,
    pub audio_hash: Option<String>,
    pub missing_since: Option<DateTime<Utc>>,
    pub cue_in: f64,
    pub cue_out: f64,
    pub cross_start_next: f64,
    pub loudness: Option<f32>,
    pub loudness_range: Option<f32>,
    pub true_peak: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub amplify: Option<f32>,
    pub sustained_ending: bool,
    pub longtail: bool,
    pub analyzed_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub validity: Validity,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Song {
    /// Like [`artists_sql`](crate::songs::artists::artists_sql).
    pub fn artist_list(&self) -> Vec<String> {
        if self.artists.is_empty() && !self.artist.trim().is_empty() {
            vec![self.artist.clone()]
        } else {
            self.artists.clone()
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SongResponse {
    pub id: Uuid,
    pub title: String,
    pub artist: String,
    /// Everybody in the credit, the main artist first.
    pub artists: Vec<String>,
    pub artists_source: ArtistsSource,
    pub album: String,
    pub duration: i32,
    pub file_size: i64,
    pub mime_type: String,
    pub has_cover: bool,
    pub uploaded_by: Option<Uuid>,
    /// `api` for panel/API uploads, `directory` for files dropped straight
    /// into the music directory (e.g. over FTP).
    pub origin: String,
    /// Relative path inside the music directory (original filename kept).
    pub file_path: String,
    /// Set when the file is gone from disk; the row and its history stay.
    pub missing_since: Option<DateTime<Utc>>,
    pub cue_in: f64,
    pub cue_out: f64,
    pub cross_start_next: f64,
    pub loudness: Option<f32>,
    pub loudness_range: Option<f32>,
    pub true_peak: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub amplify: Option<f32>,
    pub sustained_ending: bool,
    pub longtail: bool,
    pub analyzed_at: Option<DateTime<Utc>>,
    #[serde(flatten)]
    pub validity: Validity,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub station_ids: Vec<Uuid>,
}

impl From<(Song, Vec<Uuid>)> for SongResponse {
    fn from((s, station_ids): (Song, Vec<Uuid>)) -> Self {
        Self {
            artists: s.artist_list(),
            artists_source: s.artists_source,
            id: s.id,
            title: s.title,
            artist: s.artist,
            album: s.album,
            duration: s.duration,
            file_size: s.file_size,
            mime_type: s.mime_type,
            has_cover: s.has_cover,
            uploaded_by: s.uploaded_by,
            origin: s.origin,
            file_path: s.file_path,
            missing_since: s.missing_since,
            cue_in: s.cue_in,
            cue_out: s.cue_out,
            cross_start_next: s.cross_start_next,
            loudness: s.loudness,
            loudness_range: s.loudness_range,
            true_peak: s.true_peak,
            true_peak_db: s.true_peak_db,
            amplify: s.amplify,
            sustained_ending: s.sustained_ending,
            longtail: s.longtail,
            analyzed_at: s.analyzed_at,
            validity: s.validity,
            created_at: s.created_at,
            updated_at: s.updated_at,
            station_ids,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct SongSearchParams {
    pub q: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct PaginatedSongs {
    pub songs: Vec<SongResponse>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Default, Deserialize)]
pub struct ArtistParams {
    pub q: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ArtistEntry {
    pub name: String,
    pub album_count: i64,
    pub song_count: i64,
}

#[derive(Debug, Serialize)]
pub struct PaginatedArtists {
    pub artists: Vec<ArtistEntry>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSongRequest {
    pub title: Option<String>,
    pub artist: Option<String>,
    /// The list as the user wants it. An empty one leaves it to the server.
    pub artists: Option<Vec<String>>,
    pub album: Option<String>,
    pub duration: Option<i32>,
    /// When automatic programs may play the song.
    #[serde(flatten)]
    pub validity: ValidityChange,
}

#[derive(Debug, Deserialize)]
pub struct AssignStationsRequest {
    pub station_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct AlbumSelector {
    pub artist: String,
    pub album: String,
}

#[derive(Debug, Deserialize)]
pub struct CountSongsRequest {
    #[serde(default)]
    pub artist_names: Vec<String>,
    #[serde(default)]
    pub album_selectors: Vec<AlbumSelector>,
    #[serde(default)]
    pub exclude_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct CountSongsResponse {
    pub count: i64,
}
