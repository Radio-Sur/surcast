use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use crate::blocks::models::{Placement, PlaySettings};
use crate::scheduling::validity::Validity;
use crate::tts::models::{BlockStatus, ProviderKind};
pub use crate::util::slugify;

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct Station {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub slug: String,
    /// Path of the default mount.
    #[sqlx(default)]
    pub default_mount: Option<String>,
    pub current_song_index: i32,
    pub prebuffer_bytes: i32,
    pub played_limit: i32,
    pub default_fade_ms: i32,
    pub transition_mode: String,
    pub autocue_fade_max_ms: i32,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The user's desired lifecycle state: `true` = the station should be
    /// broadcasting (and is restored after a backend restart). This is NOT
    /// the transient pipeline state.
    pub is_started: bool,
    pub loudness_enabled: bool,
    /// LUFS.
    pub loudness_target: f32,
}

#[derive(Debug, Deserialize)]
pub struct CreateStationRequest {
    pub name: String,
    pub description: Option<String>,
    /// Path of the first mount. Defaults to the station name.
    pub mount: Option<String>,
    pub prebuffer_bytes: Option<i32>,
    pub played_limit: Option<i32>,
    pub default_fade_ms: Option<i32>,
    pub transition_mode: Option<String>,
    pub autocue_fade_max_ms: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStationRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub prebuffer_bytes: Option<i32>,
    pub played_limit: Option<i32>,
    pub default_fade_ms: Option<i32>,
    pub transition_mode: Option<String>,
    pub autocue_fade_max_ms: Option<i32>,
    pub loudness_enabled: Option<bool>,
    pub loudness_target: Option<f32>,
}

#[derive(Debug, Serialize)]
pub struct StationResponse {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub slug: String,
    /// Path of the default mount.
    pub default_mount: Option<String>,
    pub current_song_index: i32,
    pub prebuffer_bytes: i32,
    pub played_limit: i32,
    pub default_fade_ms: i32,
    pub transition_mode: String,
    pub autocue_fade_max_ms: i32,
    pub loudness_enabled: bool,
    pub loudness_target: f32,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<Station> for StationResponse {
    fn from(s: Station) -> Self {
        Self {
            id: s.id,
            name: s.name,
            description: s.description,
            slug: s.slug,
            default_mount: s.default_mount,
            current_song_index: s.current_song_index,
            prebuffer_bytes: s.prebuffer_bytes,
            played_limit: s.played_limit,
            default_fade_ms: s.default_fade_ms,
            transition_mode: s.transition_mode,
            autocue_fade_max_ms: s.autocue_fade_max_ms,
            loudness_enabled: s.loudness_enabled,
            loudness_target: s.loudness_target,
            created_by: s.created_by,
            created_at: s.created_at,
            updated_at: s.updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct StationSongResponse {
    pub id: Uuid,
    pub song_id: Uuid,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration: i32,
    pub has_cover: bool,
    pub mime_type: String,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub validity: Validity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum QueueItemKind {
    Song,
    Tts,
    Jingle,
}

impl QueueItemKind {
    /// Songs come from the library; everything else is a block without one.
    pub fn is_song(self) -> bool {
        self == Self::Song
    }
}

/// The queue row as every client sees it (REST and WebSocket).
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct QueueItemResponse {
    pub id: Uuid,
    pub station_id: Uuid,
    pub kind: QueueItemKind,
    pub song_id: Option<Uuid>,
    pub position: i32,
    pub title: String,
    pub artist: String,
    /// Empty for blocks.
    pub artists: Vec<String>,
    pub album: String,
    pub duration: i32,
    pub has_cover: bool,
    pub mime_type: String,
    pub origin_playlist_id: Option<Uuid>,
    pub playlist_name: Option<String>,
    pub is_auto_dj: bool,
    /// Set for `tts` only.
    pub tts: Option<Json<QueueBlockResponse>>,
    /// Set for `jingle` only.
    pub jingle: Option<Json<QueueJingleResponse>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueJingleResponse {
    pub jingle_id: Uuid,
    pub set_id: Uuid,
    /// The name of the campaign for a spot.
    pub set_name: String,
    pub rule_id: Option<Uuid>,
    /// `None` for an overlay over whatever plays when it is due.
    pub anchor_item_id: Option<Uuid>,
    pub placement: Placement,
    #[serde(flatten)]
    pub play: PlaySettings,
    /// Whether it is a part of an ad break, whose rows stay together.
    pub ad_break: bool,
    /// Set for a spot.
    pub campaign: Option<QueueCampaign>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueCampaign {
    pub id: Uuid,
    pub advertiser: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueBlockResponse {
    pub template_id: Uuid,
    pub rule_id: Option<Uuid>,
    /// `None` for an overlay over whatever plays when it is due.
    pub anchor_item_id: Option<Uuid>,
    pub placement: Placement,
    #[serde(flatten)]
    pub play: PlaySettings,
    /// Whether it opens or closes an ad break, whose rows stay together.
    pub ad_break: bool,
    pub status: BlockStatus,
    pub text: Option<String>,
    pub provider: Option<ProviderKind>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PaginatedStationSongs {
    pub songs: Vec<StationSongResponse>,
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
pub struct AddToQueueRequest {
    pub song_ids: Vec<Uuid>,
    pub playlist_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct AlbumSelector {
    pub artist: String,
    pub album: String,
}

#[derive(Debug, Deserialize)]
pub struct AddStationSongsRequest {
    #[serde(default)]
    pub song_ids: Vec<Uuid>,
    #[serde(default)]
    pub artist_names: Vec<String>,
    #[serde(default)]
    pub album_selectors: Vec<AlbumSelector>,
}

#[derive(Debug, Deserialize)]
pub struct ReorderQueueRequest {
    pub queue_item_ids: Vec<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct InsertIntoQueueRequest {
    pub song_id: Uuid,
    pub position: i32,
}
