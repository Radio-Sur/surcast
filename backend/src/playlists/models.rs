use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::scheduling::validity::Validity;
pub use crate::util::slugify;

/// `Chart` ("Lista przebojów") forces playback in playlist order, whatever
/// AutoDJ mode picks it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PlaylistMode {
    #[default]
    Standard,
    Chart,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize)]
pub struct Playlist {
    pub id: Uuid,
    #[sqlx(default)]
    pub mode: PlaylistMode,
    pub name: String,
    pub description: String,
    pub slug: Option<String>,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What plays a playlist, or waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PlaylistUseKind {
    Schedule,
    ScheduleEvent,
    AutoDj,
    Clock,
    Emergency,
    Rotation,
    TtsRule,
    JingleRule,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct PlaylistUse {
    pub kind: PlaylistUseKind,
    /// Empty for what has no name.
    pub name: String,
    /// Of a weekly schedule, 0 = Monday.
    pub day_of_week: Option<i16>,
    pub station_id: Uuid,
    pub station_name: String,
    /// Whether it is deleted together with the playlist. Everything else stays
    /// without it.
    pub deleted: bool,
}

#[derive(Debug, Serialize)]
pub struct PlaylistUsage {
    pub uses: Vec<PlaylistUse>,
    /// More stations that use it, which the account may not see.
    pub hidden_stations: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaylistResponse {
    pub id: Uuid,
    pub mode: PlaylistMode,
    pub name: String,
    pub description: String,
    pub slug: String,
    pub song_count: i64,
    pub total_duration_seconds: i64,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreatePlaylistRequest {
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub mode: PlaylistMode,
}

#[derive(Debug, Deserialize)]
pub struct UpdatePlaylistRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub mode: Option<PlaylistMode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaylistSongResponse {
    pub id: Uuid,
    pub playlist_id: Uuid,
    pub song_id: Uuid,
    pub position: i32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: i32,
    pub has_cover: bool,
    pub mime_type: String,
    pub file_name: String,
    #[serde(flatten)]
    pub validity: Validity,
}

#[derive(Debug, Deserialize)]
pub struct AlbumSelector {
    pub artist: String,
    pub album: String,
}

#[derive(Debug, Deserialize)]
pub struct AddPlaylistSongsRequest {
    #[serde(default)]
    pub song_ids: Vec<Uuid>,
    #[serde(default)]
    pub artist_names: Vec<String>,
    #[serde(default)]
    pub album_selectors: Vec<AlbumSelector>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PaginatedPlaylistSongs {
    pub songs: Vec<PlaylistSongResponse>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Default, Deserialize)]
pub struct PaginationParams {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct BatchRemovePlaylistSongsRequest {
    pub song_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct ReorderPlaylistSongsRequest {
    pub song_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistSortKey {
    FileName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    Asc,
    Desc,
}

#[derive(Debug, Deserialize)]
pub struct SortPlaylistSongsRequest {
    pub by: PlaylistSortKey,
    pub order: SortOrder,
}
