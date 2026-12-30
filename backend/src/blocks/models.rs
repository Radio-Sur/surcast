use chrono::NaiveTime;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::scheduling::holidays::HolidayRule;
use crate::scheduling::validity::Validity;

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
    Trigger {
        Song,
        PlaylistStart,
        PlaylistEnd,
        Schedule,
        Interval
    }
);
text_enum!(Placement { Before, After });
text_enum!(
    /// Whether a block takes a turn in the queue, is heard over the program, or
    /// lies over the end of one item and the beginning of the next.
    Mode { Insert, Overlay, Bridge }
);
text_enum!(
    /// What an overlay beside a song lies over: the song, or the inserted
    /// block next to it (the song when there is none).
    OverlayTarget { Song, Block }
);

/// How a block is played. The other fields matter only for the modes they
/// name.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(default)]
pub struct PlaySettings {
    pub mode: Mode,
    /// For overlays: from the beginning (`before`) or to the end (`after`) of
    /// what it lies over.
    pub overlay_offset_ms: i32,
    /// For overlays and bridges: whether the program underneath is turned
    /// down.
    pub duck: bool,
    /// Volume of the program underneath. Kept while `duck` is off.
    pub duck_db: f32,
    pub overlay_target: OverlayTarget,
    /// For bridges: how long before the end of the first item it starts.
    pub lead_in_ms: i32,
    /// For bridges: how long before its end the second item starts.
    pub lead_out_ms: i32,
    /// Whether it stays in recordings of shows without jingles and speech.
    pub keep_in_recordings: bool,
}

impl Default for PlaySettings {
    /// A turn of its own in the queue.
    fn default() -> Self {
        Self {
            mode: Mode::Insert,
            overlay_offset_ms: 1_000,
            duck: true,
            duck_db: -12.0,
            overlay_target: OverlayTarget::Song,
            lead_in_ms: 5_000,
            lead_out_ms: 10_000,
            keep_in_recordings: false,
        }
    }
}

impl PlaySettings {
    /// Overlays and bridges are heard over what does.
    pub fn takes_turn(&self) -> bool {
        self.mode == Mode::Insert
    }

    pub fn is_overlay(&self) -> bool {
        self.mode == Mode::Overlay
    }

    pub fn is_bridge(&self) -> bool {
        self.mode == Mode::Bridge
    }

    /// Linear volume of the program underneath.
    pub fn duck_gain(&self) -> f32 {
        if self.duck {
            10.0f32.powf(self.duck_db / 20.0)
        } else {
            1.0
        }
    }

    /// The error says what is wrong.
    pub(crate) fn check(&self) -> Result<(), String> {
        if !(0..=60_000).contains(&self.overlay_offset_ms) {
            return Err("overlay_offset_ms must be 0-60000".into());
        }
        for (field, lead_ms) in [("lead_in_ms", self.lead_in_ms), ("lead_out_ms", self.lead_out_ms)] {
            if !(0..=60_000).contains(&lead_ms) {
                return Err(format!("{field} must be 0-60000"));
            }
        }
        if !(-40.0..=0.0).contains(&self.duck_db) {
            return Err("duck_db must be between -40 and 0".into());
        }
        Ok(())
    }
}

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
    /// The date a time window opens on counts.
    #[serde(default)]
    pub holiday_rule: HolidayRule,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub validity: Validity,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub play: PlaySettings,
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
        self.validity.check()?;
        self.play.check()
    }
}

pub(crate) fn trim(value: &mut String) {
    let trimmed = value.trim();
    if trimmed.len() != value.len() {
        *value = trimmed.to_owned();
    }
}
