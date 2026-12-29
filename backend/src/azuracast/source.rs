//! The data of an AzuraCast installation, as far as it is imported. Filled by
//! [`super::reader`] from dumps of different versions, so nothing after it has
//! to know about them.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde_json::Value;

/// Everything but the tables with a row for each song or listener, which are
/// read when they are saved ([`super::statistics`]).
#[derive(Debug, Default)]
pub(super) struct Source {
    pub settings: ServerSettings,
    pub storages: HashMap<i64, Storage>,
    pub media: HashMap<i64, Media>,
    /// By number.
    pub stations: Vec<Station>,
    pub roles: Vec<Role>,
    pub users: Vec<User>,
    pub custom_fields: u64,
    pub api_keys: u64,
    pub passkeys: u64,
}

#[derive(Debug, Default)]
pub(super) struct ServerSettings {
    pub base_url: String,
    /// 0 keeps it forever.
    pub history_days: Option<i32>,
    pub has_lastfm_key: bool,
    pub backup: Option<BackupSchedule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BackupSchedule {
    pub time: NaiveTime,
    pub with_media: bool,
    /// 0 keeps all.
    pub keep: i32,
}

/// Where a station keeps its media or its recordings. Stations can share one.
#[derive(Debug, Clone)]
pub(super) struct Storage {
    /// False for S3, Dropbox and SFTP, whose files are in no backup.
    pub is_local: bool,
    /// Path of the folder in the archive: without slashes around it.
    pub path: String,
}

#[derive(Debug, Clone)]
pub(super) struct Media {
    pub id: i64,
    pub storage_id: i64,
    /// Names the cover: `.albumart/<unique_id>.jpg` in the storage.
    pub unique_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Below the storage, without a slash in front.
    pub path: String,
    pub seconds: f64,
    /// Cue points, fades or gain set by hand.
    pub has_manual_cues: bool,
}

#[derive(Debug, Default)]
pub(super) struct Station {
    pub id: i64,
    pub name: String,
    pub short_name: String,
    pub description: String,
    /// Name of the zone all times of its schedules are in.
    pub timezone: String,
    pub media_storage: Option<i64>,
    pub recordings_storage: Option<i64>,
    pub playback: Playback,
    pub live: Live,
    pub master_me: Option<MasterMe>,
    pub mounts: Vec<Mount>,
    /// In the order of AzuraCast: by weight, the heaviest first, then by id.
    pub playlists: Vec<Playlist>,
    pub streamers: Vec<Streamer>,
    pub broadcasts: Vec<Broadcast>,
    pub webhooks: Vec<Webhook>,
    /// Entries of the play history, which are not read.
    pub history: u64,
    pub unsupported: Unsupported,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Crossfade {
    #[default]
    Normal,
    Smart,
    Off,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Playback {
    /// False for stations without Liquidsoap or with "manual AutoDJ".
    pub has_auto_dj: bool,
    pub crossfade: Crossfade,
    pub crossfade_seconds: f64,
    pub has_auto_cue: bool,
    /// Songs that AzuraCast queues ahead.
    pub queue_length: i32,
    /// How long it avoids the same song, title or artist, in minutes.
    pub duplicate_minutes: i32,
    /// Another time for artists, `None` when it is the same.
    pub duplicate_artist_minutes: Option<i32>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Live {
    pub enabled: bool,
    pub buffer_seconds: i32,
    pub record: bool,
    /// As AzuraCast names it: `mp3`, `ogg` (Vorbis), `opus`, `aac`, `flac`.
    pub record_format: String,
    pub record_bitrate: i32,
}

/// The settings of master_me, for a station that uses it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MasterMe {
    pub preset: String,
    /// LUFS. `None` keeps that of the preset.
    pub target: Option<f32>,
    /// Whether it processed DJs as well.
    pub includes_live: bool,
}

/// What a station had that Surcast has no place for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Unsupported {
    pub remote_relays: u64,
    pub hls_streams: u64,
    pub podcasts: u64,
    pub sftp_users: u64,
    pub requests: bool,
    pub custom_config: bool,
    /// `nrj` or `stereo_tool`.
    pub audio_processing: Option<String>,
    pub fallback_file: bool,
    pub branding: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Mount {
    pub id: i64,
    /// With a slash in front, unique in its station only.
    pub path: String,
    pub display_name: String,
    pub is_default: bool,
    pub is_public: bool,
    /// False for mounts that only relay another stream.
    pub has_auto_dj: bool,
    pub format: String,
    pub bitrate: i32,
    pub has_intro: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaylistSource {
    Songs,
    /// A group of other playlists.
    Playlists,
    Remote,
    Requests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaylistType {
    /// Mixed into the program by weight, or alone while its schedule says so.
    Standard,
    EverySongs(i32),
    EveryMinutes(i32),
    /// Once an hour at this minute.
    Hourly(i16),
    Advanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    Shuffle,
    Random,
    Sequential,
}

#[derive(Debug, Clone)]
pub(super) struct Playlist {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub source: PlaylistSource,
    pub kind: PlaylistType,
    pub order: Order,
    pub enabled: bool,
    pub is_jingle: bool,
    pub weight: i32,
    /// Cuts off the song on air when it is due.
    pub interrupts: bool,
    /// Its files play as one block, without anything between them.
    pub is_merged: bool,
    /// One track each time it is due, not one after the other.
    pub single_track: bool,
    /// Numbers of the media in the order of the playlist, each once.
    pub media: Vec<i64>,
    pub schedule: Vec<ScheduleItem>,
    /// Of a group, in their order.
    pub members: Vec<GroupMember>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GroupMember {
    pub playlist_id: i64,
    /// Songs in a row before it is the next one's turn, at least 1.
    pub count: i32,
    /// All of its songs before it is the next one's turn.
    pub full_cycle: bool,
}

/// An end that is not after the start is on the next day. The same start and
/// end mean "once, within 15 minutes of that time".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScheduleItem {
    pub start: NaiveTime,
    pub end: NaiveTime,
    /// Both included; they limit the day on which it starts.
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    /// 0 = Monday ... 6 = Sunday, sorted; empty = every day.
    pub days: Vec<i16>,
    /// The playlist plays once, not again and again until the end.
    pub loop_once: bool,
    /// Each time begins with the first track, not where the last one ended.
    pub restarts: bool,
    /// The playlist takes its turns in its groups then, but does not play on
    /// its own. Always false for playlists in no group and for DJs.
    pub only_in_groups: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Streamer {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub display_name: String,
    pub comments: String,
    pub is_active: bool,
    pub enforce_schedule: bool,
    pub schedule: Vec<ScheduleItem>,
}

#[derive(Debug, Clone)]
pub(super) struct Broadcast {
    pub id: i64,
    pub streamer_id: Option<i64>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    /// Below the storage for recordings, without a slash in front.
    pub recording_path: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct Webhook {
    pub name: String,
    /// As AzuraCast names it, for example `discord`.
    pub kind: String,
    pub enabled: bool,
    pub triggers: Vec<String>,
    /// The JSON object as it is stored.
    pub config: Value,
}

#[derive(Debug, Clone)]
pub(super) struct Role {
    pub id: i64,
    pub name: String,
    /// Names as in AzuraCast, for example `administer all`.
    pub global: Vec<String>,
    pub stations: HashMap<i64, Vec<String>>,
}

#[derive(Debug, Clone)]
pub(super) struct User {
    pub email: String,
    pub name: String,
    pub password_hash: String,
    /// An `otpauth://` address.
    pub two_factor: Option<String>,
    pub role_ids: Vec<i64>,
}

impl Source {
    pub fn station(&self, id: i64) -> Option<&Station> {
        self.stations.iter().find(|station| station.id == id)
    }

    /// Where the file of a song is in the archive. `None` when its storage is
    /// not a local one.
    pub fn archive_path(&self, media: &Media) -> Option<String> {
        self.path_in(media.storage_id, &media.path)
    }

    /// Path in the archive of a file below a storage.
    pub fn path_in(&self, storage_id: i64, path: &str) -> Option<String> {
        let storage = self.storages.get(&storage_id).filter(|storage| storage.is_local)?;
        Some(format!("{}/{}", storage.path, path.trim_start_matches('/')))
    }
}
