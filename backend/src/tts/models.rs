use std::collections::BTreeMap;

use chrono::{DateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, sqlx::Type)]
        #[sqlx(type_name = "text", rename_all = "snake_case")]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}

text_enum!(TemplateKind { Handlebars, Python });
text_enum!(ProviderKind { Elevenlabs, Edge, Gtts });
text_enum!(
    /// What makes a rule insert a block.
    Trigger { Song, PlaylistStart, PlaylistEnd, Schedule }
);
text_enum!(Placement { Before, After });
text_enum!(
    /// `None` renders just in time (the block is due after the current or the
    /// following song). The other modes render earlier, so they accept only
    /// templates whose tags are known in advance.
    Pregenerate { None, SongsAhead, Playlist }
);
text_enum!(BlockStatus {
    Pending,
    Rendering,
    Ready,
    Failed
});

impl ProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Elevenlabs => "elevenlabs",
            Self::Edge => "edge",
            Self::Gtts => "gtts",
        }
    }
}

/// Per-provider voice overrides.
pub type Voices = BTreeMap<ProviderKind, String>;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TtsTemplate {
    pub id: Uuid,
    pub name: String,
    pub kind: TemplateKind,
    pub content: String,
    pub language: String,
    pub voices: Json<Voices>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveTemplateRequest {
    pub name: String,
    pub kind: TemplateKind,
    pub content: String,
    pub language: String,
    #[serde(default)]
    pub voices: Voices,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TtsRule {
    pub id: Uuid,
    pub station_id: Uuid,
    pub template_id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,
    pub placement: Placement,
    pub playlist_id: Option<Uuid>,
    pub match_title: String,
    pub match_artist: String,
    pub match_album: String,
    pub every_n: i32,
    pub days: Vec<i16>,
    pub times: Vec<NaiveTime>,
    pub window_start: Option<NaiveTime>,
    pub window_end: Option<NaiveTime>,
    pub pregenerate: Pregenerate,
    pub pregenerate_songs: i32,
    #[serde(skip)]
    pub songs_counter: i32,
    #[serde(skip)]
    pub last_fired_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn enabled_by_default() -> bool {
    true
}
fn every_song() -> i32 {
    1
}
fn default_pregenerate_songs() -> i32 {
    5
}
fn just_in_time() -> Pregenerate {
    Pregenerate::None
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveRuleRequest {
    pub template_id: Uuid,
    #[serde(default)]
    pub name: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    pub trigger: Trigger,
    pub placement: Placement,
    pub playlist_id: Option<Uuid>,
    #[serde(default)]
    pub match_title: String,
    #[serde(default)]
    pub match_artist: String,
    #[serde(default)]
    pub match_album: String,
    #[serde(default = "every_song")]
    pub every_n: i32,
    #[serde(default)]
    pub days: Vec<i16>,
    #[serde(default)]
    pub times: Vec<NaiveTime>,
    pub window_start: Option<NaiveTime>,
    pub window_end: Option<NaiveTime>,
    #[serde(default = "just_in_time")]
    pub pregenerate: Pregenerate,
    #[serde(default = "default_pregenerate_songs")]
    pub pregenerate_songs: i32,
}

/// Inserts a block by hand. Without `queue_item_id` it goes to the end of
/// the queue. Manual blocks are not glued: the user moves them freely.
#[derive(Debug, Clone, Deserialize)]
pub struct InsertBlockRequest {
    pub template_id: Uuid,
    pub queue_item_id: Option<Uuid>,
    pub placement: Option<Placement>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TtsClip {
    pub id: Uuid,
    pub cache_key: String,
    pub provider: ProviderKind,
    pub voice: String,
    pub text: String,
    /// Absolute path below `TtsService::clips_dir()`.
    pub file_path: String,
    pub duration_ms: i32,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct TtsSettings {
    pub retention_hours: i32,
    pub script_timeout_seconds: i32,
}

/// Internal row; holds the API key and is therefore not `Serialize`.
#[derive(Clone, sqlx::FromRow)]
pub struct ProviderSettings {
    pub provider: ProviderKind,
    pub priority: i32,
    pub enabled: bool,
    pub api_key: String,
    pub voice: String,
    pub model: String,
}

#[derive(Debug, Serialize)]
pub struct ProviderSettingsResponse {
    pub provider: ProviderKind,
    pub enabled: bool,
    pub has_api_key: bool,
    pub voice: String,
    pub model: String,
}

/// `providers` is ordered: first entry is tried first.
#[derive(Debug, Serialize)]
pub struct TtsSettingsResponse {
    pub retention_hours: i32,
    pub script_timeout_seconds: i32,
    pub providers: Vec<ProviderSettingsResponse>,
}

#[derive(Debug, Deserialize)]
pub struct SaveProviderRequest {
    pub provider: ProviderKind,
    pub enabled: bool,
    #[serde(default)]
    pub voice: String,
    #[serde(default)]
    pub model: String,
    /// Absent keeps the stored key, an empty string removes it.
    pub api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SaveSettingsRequest {
    pub retention_hours: i32,
    pub script_timeout_seconds: i32,
    pub providers: Vec<SaveProviderRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Voice {
    pub id: String,
    pub name: String,
    /// BCP-47 tag or bare language code; empty when the provider has none.
    pub language: String,
}

/// Why one provider of the fallback chain did not deliver.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderFailure {
    pub provider: ProviderKind,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct PreviewRequest {
    pub kind: TemplateKind,
    pub content: String,
    pub language: String,
    #[serde(default)]
    pub voices: Voices,
    /// Also synthesize audio, not just the text.
    #[serde(default)]
    pub synthesize: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct PreviewResponse {
    pub text: Option<String>,
    /// Template or script error, shown verbatim to the admin.
    pub error: Option<String>,
    pub provider: Option<ProviderKind>,
    /// `data:audio/mpeg;base64,...`
    pub audio: Option<String>,
    pub failures: Vec<ProviderFailure>,
}

#[derive(Debug, Deserialize)]
pub struct ConflictRequest {
    pub template_id: Uuid,
    pub trigger: Trigger,
    pub placement: Placement,
    pub playlist_id: Option<Uuid>,
    pub pregenerate: Pregenerate,
}

#[derive(Debug, Serialize)]
pub struct ConflictResponse {
    /// Offending tags (`prev.title`, `time`) or the markers `python`,
    /// `schedule`, `playlist`. Empty when pregeneration is possible.
    pub conflicts: Vec<String>,
}
