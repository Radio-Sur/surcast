use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Song,
    Tts,
    Live,
    Jingle,
    /// A spot of a campaign.
    Ad,
}

/// Something that was on air.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct HistoryEntry {
    pub id: i64,
    pub kind: EntryKind,
    pub song_id: Option<Uuid>,
    pub broadcast_id: Option<Uuid>,
    pub title: String,
    /// The DJ's name for `live`, the advertiser for `ad`.
    pub artist: String,
    /// Empty for everything but songs.
    pub artists: Vec<String>,
    pub album: String,
    pub playlist_name: String,
    pub started_at: DateTime<Utc>,
    /// `None` while on air.
    pub ended_at: Option<DateTime<Utc>>,
    pub listeners_start: i32,
    pub listeners_end: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct HistoryFilter {
    pub kind: Option<EntryKind>,
    /// Part of the title, artist, album or playlist.
    pub q: Option<String>,
    /// Entries that started at `from` or later ...
    pub from: Option<DateTime<Utc>>,
    /// ... and before `to`.
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct PaginatedHistory {
    pub entries: Vec<HistoryEntry>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct TopSong {
    /// `None` once the song is deleted.
    pub song_id: Option<Uuid>,
    pub title: String,
    pub artist: String,
    pub artists: Json<Vec<String>>,
    pub plays: i64,
    pub avg_listeners: f64,
    /// Average change of the listener count while the song played.
    pub avg_change: f64,
}

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct TopArtist {
    pub artist: String,
    /// A song by two artists counts for both.
    pub plays: i64,
}

#[derive(Debug, Serialize)]
pub struct TopReport {
    pub songs: Vec<TopSong>,
    pub artists: Vec<TopArtist>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct PlayerSessions {
    pub name: String,
    pub sessions: i64,
}

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
pub struct MountSessions {
    /// `None` for all deleted mounts together, whose path is empty.
    pub mount_id: Option<Uuid>,
    pub path: String,
    pub sessions: i64,
}

#[derive(Debug, Serialize)]
pub struct ListenersReport {
    pub unique: i64,
    pub sessions: i64,
    pub avg_seconds: f64,
    pub peak: i32,
    pub players: Vec<PlayerSessions>,
    pub mounts: Vec<MountSessions>,
}
