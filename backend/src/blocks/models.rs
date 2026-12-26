use chrono::NaiveTime;
use serde::{Deserialize, Serialize};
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
pub(crate) use text_enum;

text_enum!(
    /// What makes a rule insert a block.
    Trigger { Song, PlaylistStart, PlaylistEnd, Schedule, Interval }
);
text_enum!(Placement { Before, After });

/// Names the tables of a kind of block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Tts,
    Jingle,
}

impl BlockKind {
    pub(crate) const ALL: [Self; 2] = [Self::Tts, Self::Jingle];

    pub(crate) fn rules_table(self) -> &'static str {
        match self {
            Self::Tts => "station_tts_rules",
            Self::Jingle => "station_jingle_rules",
        }
    }

    pub(crate) fn blocks_table(self) -> &'static str {
        match self {
            Self::Tts => "tts_blocks",
            Self::Jingle => "jingle_blocks",
        }
    }

    /// Column of the rules table that says what the blocks are made of.
    pub(crate) fn content_column(self) -> &'static str {
        match self {
            Self::Tts => "template_id",
            Self::Jingle => "set_id",
        }
    }
}

/// What rules of every kind have in common: when they insert a block, and
/// where.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RuleSettings {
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
    /// For `interval`.
    #[serde(default = "every_hour")]
    pub every_minutes: i32,
    #[serde(default)]
    pub days: Vec<i16>,
    /// For `schedule`.
    #[serde(default)]
    pub times: Vec<NaiveTime>,
    pub window_start: Option<NaiveTime>,
    pub window_end: Option<NaiveTime>,
}

fn enabled_by_default() -> bool {
    true
}
fn every_song() -> i32 {
    1
}
fn every_hour() -> i32 {
    60
}

pub(crate) const MAX_NAME_CHARS: usize = 255;

impl RuleSettings {
    /// Trims the texts and checks everything that needs no database. The
    /// error says what is wrong.
    pub(crate) fn normalize(&mut self) -> Result<(), String> {
        for (field, value) in [
            ("name", &mut self.name),
            ("match_title", &mut self.match_title),
            ("match_artist", &mut self.match_artist),
            ("match_album", &mut self.match_album),
        ] {
            trim(value);
            if value.chars().count() > MAX_NAME_CHARS {
                return Err(format!("{field} must not exceed 255 characters"));
            }
        }
        match self.trigger {
            Trigger::Song => {}
            Trigger::PlaylistStart | Trigger::PlaylistEnd => {
                if self.playlist_id.is_none() {
                    return Err("playlist_id is required for playlist triggers".into());
                }
            }
            Trigger::Schedule | Trigger::Interval => {
                if self.trigger == Trigger::Schedule && self.times.is_empty() {
                    return Err("times must not be empty for the schedule trigger".into());
                }
                if self.playlist_id.is_some()
                    || !self.match_title.is_empty()
                    || !self.match_artist.is_empty()
                    || !self.match_album.is_empty()
                {
                    return Err("the schedule and interval triggers accept no playlist or song conditions".into());
                }
            }
        }
        let mut seen = [false; 7];
        for &day in &self.days {
            let slot = usize::try_from(day).ok().and_then(|day| seen.get_mut(day));
            match slot {
                Some(slot) if !*slot => *slot = true,
                _ => return Err("days must be unique numbers 0-6".into()),
            }
        }
        if self.window_start.is_some() != self.window_end.is_some() {
            return Err("window_start and window_end must be set together".into());
        }
        if !(1..=1000).contains(&self.every_n) {
            return Err("every_n must be 1-1000".into());
        }
        if !(1..=1440).contains(&self.every_minutes) {
            return Err("every_minutes must be 1-1440".into());
        }
        Ok(())
    }
}

pub(crate) fn trim(value: &mut String) {
    let trimmed = value.trim();
    if trimmed.len() != value.len() {
        *value = trimmed.to_owned();
    }
}
