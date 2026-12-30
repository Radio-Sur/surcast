use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::blocks::models::{text_enum, Placement, PlaySettings, RuleSettings};
use crate::scheduling::validity::{Validity, ValidityChange};

text_enum!(
    /// How a set chooses its next jingle. `Shuffle` plays every jingle once
    /// before any is repeated.
    PlaybackOrder {
        Shuffle,
        Random,
        Sequential
    }
);

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct JingleSet {
    pub id: Uuid,
    pub station_id: Uuid,
    pub name: String,
    pub playback_order: PlaybackOrder,
    pub show_title: bool,
    /// Whether its jingles stay in recordings of shows without jingles and
    /// speech, however they are played.
    pub keep_in_recordings: bool,
    /// By position.
    #[sqlx(skip)]
    pub jingles: Vec<Jingle>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct SaveSetRequest {
    pub name: String,
    #[serde(default = "shuffle")]
    pub playback_order: PlaybackOrder,
    #[serde(default)]
    pub show_title: bool,
    #[serde(default)]
    pub keep_in_recordings: bool,
}

fn shuffle() -> PlaybackOrder {
    PlaybackOrder::Shuffle
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Jingle {
    pub id: Uuid,
    pub set_id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub position: i32,
    pub file_size: i64,
    pub mime_type: String,
    pub duration_ms: i32,
    pub loudness: Option<f32>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub validity: Validity,
    pub last_queued_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateJingleRequest {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    /// Moves the jingle to the end of another set of the station.
    pub set_id: Option<Uuid>,
    #[serde(flatten)]
    pub validity: ValidityChange,
}

#[derive(Debug, Deserialize)]
pub struct OrderRequest {
    pub jingle_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct UploadResponse {
    pub jingles: Vec<Jingle>,
    pub errors: Vec<UploadFailure>,
}

#[derive(Debug, Serialize)]
pub struct UploadFailure {
    pub file_name: String,
    pub code: &'static str,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct JingleRule {
    pub id: Uuid,
    pub station_id: Uuid,
    pub set_id: Uuid,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub settings: RuleSettings,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct SaveRuleRequest {
    pub set_id: Uuid,
    #[serde(flatten)]
    pub settings: RuleSettings,
}

/// Exactly one of `jingle_id` and `set_id` must be given. Without
/// `queue_item_id` the jingle goes to the end of the queue, or over the
/// program at once when it is an overlay.
#[derive(Debug, Deserialize)]
pub struct QueueJingleRequest {
    pub jingle_id: Option<Uuid>,
    pub set_id: Option<Uuid>,
    pub queue_item_id: Option<Uuid>,
    pub placement: Option<Placement>,
    #[serde(flatten)]
    pub play: PlaySettings,
}
