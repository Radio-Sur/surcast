use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::mask::{is_secret_name, mask};

/// More of a single text is cut off. Bounds memory and the size of a line.
const MAX_TEXT: usize = 8 * 1024;

/// Fields that tell which station an entry is about.
pub const STATION_FIELD: &str = "station_id";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    App,
    IcecastError,
    IcecastAccess,
}

impl Source {
    pub const ALL: [Self; 3] = [Self::App, Self::IcecastError, Self::IcecastAccess];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::IcecastError => "icecast_error",
            Self::IcecastAccess => "icecast_access",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Grows with every entry of the server, also across restarts. First in
    /// the stored line, where [`super::files`] reads it without the rest.
    pub id: u64,
    pub time: DateTime<Utc>,
    pub level: Level,
    pub target: String,
    pub message: String,
    #[serde(default)]
    pub fields: Map<String, Value>,
}

impl Entry {
    /// The id follows when the entry is stored.
    pub fn new(level: Level, target: impl Into<String>, message: String, fields: Map<String, Value>) -> Self {
        Self {
            id: 0,
            time: Utc::now(),
            level,
            target: target.into(),
            message,
            fields,
        }
    }

    pub(super) fn remove_secrets(&mut self) {
        tidy(&mut self.message);
        for (name, value) in &mut self.fields {
            if is_secret_name(name) {
                *value = "***".into();
            } else if let Value::String(text) = value {
                tidy(text);
            }
        }
    }
}

fn tidy(text: &mut String) {
    if let std::borrow::Cow::Owned(masked) = mask(text) {
        *text = masked;
    }
    if text.len() > MAX_TEXT {
        text.truncate(text.floor_char_boundary(MAX_TEXT));
        text.push('…');
    }
}

/// What a reader wants to see. Everything set has to apply.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// This one and everything more severe.
    pub level: Option<Level>,
    text: Option<String>,
    target: Option<String>,
    station_id: Option<String>,
    pub(super) from: Option<DateTime<Utc>>,
    /// Not included.
    pub(super) to: Option<DateTime<Utc>>,
}

impl Filter {
    pub fn new(level: Option<Level>, text: Option<&str>, target: Option<&str>, station_id: Option<Uuid>) -> Self {
        let wanted = |text: Option<&str>| text.map(str::trim).filter(|text| !text.is_empty()).map(str::to_lowercase);
        Self {
            level,
            text: wanted(text),
            target: wanted(target),
            station_id: station_id.map(|id| id.to_string()),
            from: None,
            to: None,
        }
    }

    pub fn between(mut self, from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Self {
        self.from = from;
        self.to = to;
        self
    }

    pub fn matches(&self, entry: &Entry) -> bool {
        self.level.is_none_or(|level| entry.level >= level)
            && self.from.is_none_or(|from| entry.time >= from)
            && self.to.is_none_or(|to| entry.time < to)
            && self
                .station_id
                .as_ref()
                .is_none_or(|station| entry.fields.get(STATION_FIELD).and_then(Value::as_str) == Some(station))
            && self.target.as_ref().is_none_or(|target| contains(&entry.target, target))
            && self.text.as_ref().is_none_or(|text| {
                contains(&entry.message, text)
                    || contains(&entry.target, text)
                    || entry.fields.values().any(|value| match value {
                        Value::String(value) => contains(value, text),
                        value => contains(&value.to_string(), text),
                    })
            })
    }
}

fn contains(text: &str, lowercase: &str) -> bool {
    text.to_lowercase().contains(lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(fields: Value) -> Entry {
        let Value::Object(fields) = fields else { panic!("an object") };
        Entry::new(Level::Warn, "surcast_backend::live", "DJ Żaneta left".into(), fields)
    }

    #[test]
    fn a_filter_needs_everything_to_apply() {
        let station = Uuid::from_u128(7);
        let entry = entry(json!({ "station_id": station.to_string(), "count": 42 }));
        let matches = |level, text, target, station| Filter::new(level, text, target, station).matches(&entry);
        assert!(matches(None, None, None, None));
        assert!(matches(Some(Level::Warn), Some(" żaneta "), Some("LIVE"), Some(station)));
        assert!(!matches(Some(Level::Error), None, None, None));
        assert!(matches(None, Some("42"), None, None), "fields are searched too");
        assert!(!matches(None, Some("nobody"), None, None));
        assert!(!matches(None, None, Some("icecast"), None));
        assert!(!matches(None, None, None, Some(Uuid::from_u128(8))));

        let range = |from: i64, to: i64| Filter {
            from: Some(entry.time + chrono::Duration::seconds(from)),
            to: Some(entry.time + chrono::Duration::seconds(to)),
            ..Filter::default()
        };
        assert!(range(0, 1).matches(&entry));
        assert!(!range(-1, 0).matches(&entry), "the end is not included");
    }

    #[test]
    fn secrets_and_endless_texts_are_removed_from_all_parts() {
        let mut entry = entry(json!({ "token": 12, "url": "http://a:hunter2@b/", "long": "ż".repeat(MAX_TEXT) }));
        entry.message = "password=hunter2".into();
        entry.remove_secrets();
        assert_eq!(entry.message, "password=***");
        assert_eq!(entry.fields["token"], "***");
        assert_eq!(entry.fields["url"], "http://***@b/");
        assert!(entry.fields["long"].as_str().unwrap().len() <= MAX_TEXT + '…'.len_utf8());
    }
}
