use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use uuid::Uuid;

use crate::blocks::models::{text_enum, Placement, PlaySettings, RuleSettings, Trigger};

text_enum!(TemplateKind { Handlebars, Python });
text_enum!(ProviderKind { Elevenlabs, Edge, Gtts });
text_enum!(
    /// `None` renders just in time (the block is due after the current or the
    /// following song). The other modes render earlier, so they accept only
    /// templates whose tags are known in advance.
    Pregenerate {
        None,
        SongsAhead,
        Playlist
    }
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
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub settings: RuleSettings,
    pub pregenerate: Pregenerate,
    pub pregenerate_songs: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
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
    #[serde(flatten)]
    pub settings: RuleSettings,
    #[serde(default = "just_in_time")]
    pub pregenerate: Pregenerate,
    #[serde(default = "default_pregenerate_songs")]
    pub pregenerate_songs: i32,
}

/// A template for one block alone.
#[derive(Debug, Clone, Deserialize)]
pub struct OneOffTemplate {
    /// Shown while it is read. Without one it is the beginning of the text.
    #[serde(default)]
    pub name: String,
    #[serde(default = "handlebars")]
    pub kind: TemplateKind,
    pub content: String,
    pub language: String,
    #[serde(default)]
    pub voices: Voices,
}

fn handlebars() -> TemplateKind {
    TemplateKind::Handlebars
}

impl From<OneOffTemplate> for SaveTemplateRequest {
    fn from(template: OneOffTemplate) -> Self {
        let name = match template.kind {
            _ if !template.name.trim().is_empty() => template.name,
            TemplateKind::Handlebars => title_of(&template.content),
            TemplateKind::Python => UNTITLED.to_owned(),
        };
        Self {
            name,
            kind: template.kind,
            content: template.content,
            language: template.language,
            voices: template.voices,
        }
    }
}

const UNTITLED: &str = "TTS";
const MAX_TITLE_CHARS: usize = 60;

/// The beginning of a text, with `…` in the place of its tags.
fn title_of(content: &str) -> String {
    let mut text = String::new();
    let mut rest = content;
    while let Some((before, tag)) = rest.split_once("{{") {
        text.push_str(before);
        text.push('…');
        rest = tag.split_once("}}").map_or("", |(_, after)| after.trim_start_matches('}'));
    }
    text.push_str(rest);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = match text.char_indices().nth(MAX_TITLE_CHARS) {
        None => text,
        Some((end, _)) => {
            let beginning = &text[..end];
            let words = beginning.rsplit_once(' ').map_or(beginning, |(words, _)| words);
            format!("{}…", words.trim_end_matches('…'))
        }
    };
    if title.contains(char::is_alphanumeric) {
        title
    } else {
        UNTITLED.to_owned()
    }
}

/// What a block inserted by hand reads.
#[derive(Debug, Clone)]
pub enum BlockText {
    Template(Uuid),
    OneOff(SaveTemplateRequest),
}

/// Inserts a block by hand. Without `queue_item_id` it goes to the end of
/// the queue. Manual blocks are not glued: the user moves them freely. An
/// overlay lies over that item instead, or without one over the program as
/// soon as it is ready.
#[derive(Debug, Clone, Deserialize)]
pub struct InsertBlockRequest {
    /// Exactly one of this and `one_off` says what is read.
    pub template_id: Option<Uuid>,
    pub one_off: Option<OneOffTemplate>,
    pub queue_item_id: Option<Uuid>,
    pub placement: Option<Placement>,
    #[serde(flatten)]
    pub play: PlaySettings,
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
    /// LUFS; `None` until measured.
    pub loudness: Option<f32>,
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
    /// `schedule` (also for `interval`), `playlist`. Empty when pregeneration
    /// is possible.
    pub conflicts: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_without_a_name_is_called_by_its_beginning() {
        let long = "word ".repeat(30);
        for (content, expected) in [
            ("  The concert\n starts at eight. ", "The concert starts at eight."),
            ("Coming up: {{next.title}} by {{{next.artist}}}!", "Coming up: … by …!"),
            ("{{time}}", "TTS"),
            ("Broken {{tag", "Broken …"),
            (&long, "word word word word word word word word word word word word…"),
            (&"ż".repeat(61), &format!("{}…", "ż".repeat(60))),
        ] {
            assert_eq!(title_of(content), expected, "{content}");
        }
    }

    #[test]
    fn a_script_is_not_called_by_its_code() {
        let name = |name: &str| {
            let template = serde_json::json!({"kind": "python", "content": "print(1)", "language": "en", "name": name});
            SaveTemplateRequest::from(serde_json::from_value::<OneOffTemplate>(template).unwrap()).name
        };
        assert_eq!((name(" "), name("News")), ("TTS".to_owned(), "News".to_owned()));
    }
}
