//! What the panel sees and sends.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ImportStatus {
    /// Archives may also be put here by hand, which is easier for large ones.
    pub directory: String,
    pub free_bytes: u64,
    /// Newest first.
    pub archives: Vec<ArchiveInfo>,
    pub running: Option<Progress>,
    pub last_import: Option<Report>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveState {
    /// Its contents are being read, or wait for their turn.
    Reading,
    /// It can be imported.
    Ready,
    /// See `error_code`.
    Unusable,
}

#[derive(Clone, Debug, Serialize)]
pub struct ArchiveInfo {
    pub file_name: String,
    pub bytes: u64,
    pub modified_at: DateTime<Utc>,
    pub state: ArchiveState,
    pub error: Option<String>,
    pub error_code: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    pub file_name: String,
}

/// What an archive contains, as far as Surcast can take it over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub accounts: u64,
    pub roles: u64,
    pub stations: Vec<StationInventory>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StationInventory {
    /// The number of the station in AzuraCast.
    pub id: i64,
    pub name: String,
    pub short_name: String,
    pub timezone: String,
    pub mounts: u64,
    pub media: MediaInventory,
    pub playlists: Vec<PlaylistInventory>,
    pub streamers: u64,
    /// Recordings of shows whose file is in the archive.
    pub recordings: u64,
    pub recordings_bytes: u64,
    pub webhooks: u64,
    /// Entries of the play history.
    pub history: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaInventory {
    pub songs: u64,
    /// Songs whose file is in the archive. Backups can be made without media.
    pub files: u64,
    /// Of the files in the archive.
    pub bytes: u64,
    /// By name. Subfolders count for the first folder of their path; songs in
    /// none are in the one with the empty path.
    pub folders: Vec<FolderInventory>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderInventory {
    pub path: String,
    pub songs: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistKind {
    Songs,
    /// Becomes a set of jingles with its rules.
    Jingles,
    /// A playlist of playlists; becomes a clock.
    Group,
    /// A stream or a list on another server. Cannot be imported.
    Remote,
    /// Plays requests of listeners. Cannot be imported.
    Requests,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistInventory {
    pub id: i64,
    pub name: String,
    pub kind: PlaylistKind,
    pub enabled: bool,
    /// Whether it has times of its own.
    pub scheduled: bool,
    /// Songs, or the playlists of a group.
    pub items: u64,
}

/// What to import. Everything imported is new: nothing that exists in Surcast
/// is changed, apart from the settings of the server if they are chosen.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// Accounts and roles.
    pub accounts: bool,
    /// Settings of the server: public address, retention and the schedule of
    /// backups. They replace those of Surcast.
    pub settings: bool,
    pub stations: Vec<StationSelection>,
}

/// A chosen station becomes a new, stopped station with its name, its
/// description and its mounts.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StationSelection {
    pub id: i64,
    pub media: MediaChoice,
    /// Numbers of the playlists to import, with their songs, schedules and
    /// rules. Files of jingles come with their playlist whatever `media` says.
    pub playlists: Vec<i64>,
    /// AutoDJ, transitions and live shows.
    pub settings: bool,
    /// DJs with their passwords and schedules.
    pub streamers: bool,
    /// Past shows with their recordings.
    pub recordings: bool,
    pub webhooks: bool,
    /// Play history and listener statistics.
    pub history: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MediaChoice {
    /// No files. Songs that are in the library already are still found by
    /// their path, so files can be copied there by other means.
    None,
    All,
    /// Songs in the chosen playlists only.
    Playlists,
    /// Songs in these folders, see [`FolderInventory`].
    Folders {
        folders: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Reading the database of AzuraCast.
    Reading,
    /// Unpacking music, jingles and recordings.
    Files,
    /// Saving everything but the statistics. All of it appears at once.
    Saving,
    /// Saving the statistics. The stations are there already and stay,
    /// whatever happens.
    Statistics,
}

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub id: Uuid,
    pub file_name: String,
    pub started_at: DateTime<Utc>,
    pub phase: Phase,
    /// Bytes while files are unpacked, otherwise rows. `total` is 0 while it
    /// is not known.
    pub done: u64,
    pub total: u64,
    /// The file that is being unpacked.
    pub current: Option<String>,
    pub cancelling: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportState {
    Completed,
    Failed,
    Cancelled,
}

/// The outcome of an import. Songs that were added stay in the library even
/// when it failed or was cancelled, so another attempt is faster.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub id: Uuid,
    pub file_name: String,
    pub state: ReportState,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub counts: Counts,
    pub stations: Vec<ImportedStation>,
    pub notices: Vec<Notice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedStation {
    pub id: Uuid,
    pub name: String,
}

/// How many of each were created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub songs: u64,
    /// Songs that were in the library already and are used from there.
    pub known_songs: u64,
    pub playlists: u64,
    pub jingles: u64,
    /// Schedules, events, rotations, clocks and rules.
    pub program: u64,
    pub mounts: u64,
    pub streamers: u64,
    pub recordings: u64,
    pub webhooks: u64,
    pub accounts: u64,
    pub roles: u64,
    pub history: u64,
    pub listeners: u64,
}

/// Something that could not be taken over as it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub code: NoticeCode,
    /// The name of the station it is about.
    pub station: Option<String>,
    /// The playlist, account, mount, ... it is about.
    pub name: Option<String>,
    pub count: Option<u64>,
}

/// The panel has a text for each of them, with `{{name}}` and `{{count}}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeCode {
    // Files.
    /// `count` songs are in no archive and not in the library.
    MediaMissing,
    /// The media are on S3, Dropbox or SFTP, which backups leave out.
    MediaRemoteStorage,
    /// `count` files could not be read or are no audio.
    MediaUnusable,
    /// `count` songs had cue points or fades set by hand. Surcast finds its own.
    ManualCuePoints,
    /// `count` covers could not be written into their files.
    CoversFailed,
    /// `count` files of the jingle playlist `name` cannot be played.
    JinglesUnplayable,
    /// `count` recordings of shows are not in the archive.
    RecordingsMissing,
    /// `count` recordings are older than the server keeps recordings.
    RecordingsExpired,

    // Playlists and the program.
    PlaylistRemote,
    PlaylistRequests,
    /// "Advanced" playlists are used by custom Liquidsoap code only. It was
    /// imported, but nothing plays it.
    PlaylistAdvanced,
    /// It was switched off. It was imported, but nothing plays it.
    PlaylistDisabled,
    /// It cut into the song on air. It waits for the end of the song now.
    PlaylistInterrupts,
    /// Its files played as one block. They play one by one now.
    PlaylistMerged,
    /// A group plays its members in random order; the clock keeps one order.
    GroupOrder,
    /// Groups within the group were left out.
    GroupNested,
    /// The clock was made, but nothing plays it: AutoDJ either plays a clock
    /// or mixes playlists.
    GroupUnused,
    /// The playlist played in a group, but only at its own times or
    /// intervals. It was left out of the group's clock, and nothing plays it.
    GroupMemberTimes,
    /// The playlists of AutoDJ had different orders. All are shuffled now.
    OrdersMixed,
    /// A jingle playlist that was mixed in by weight plays after every
    /// `count` songs now.
    JingleWeight,
    /// `count` times at which another playlist is on were left out.
    ScheduleOverlap,
    /// `count` times are in the past.
    ScheduleExpired,
    /// Rotations have no first and last day, so it plays from now on.
    ScheduleDatesDropped,
    /// Play once within the time slot is not possible; it repeats.
    ScheduleLoopOnce,
    /// The times are those of the zone `name`, Surcast uses the clock of the
    /// server.
    ScheduleTimezone,

    // Stations.
    /// The name was taken. It is called `name` now.
    StationRenamed,
    /// Other format or bitrate, because Surcast does not offer the old one.
    MountChanged,
    /// `count` mounts had an intro file, which backups leave out.
    MountIntros,
    RemoteRelays,
    HlsStreams,
    Podcasts,
    SftpUsers,
    /// Listeners could request songs.
    Requests,
    /// Custom configuration of Liquidsoap or Icecast.
    CustomConfig,
    /// `name` is the kind of audio processing.
    AudioProcessing,
    /// master_me left DJs out. Here it masters them, too.
    MasteringLive,
    /// The audio for failures is not part of backups.
    FallbackFile,
    /// Own style, script or cover for the public pages.
    Branding,

    // DJs, webhooks, accounts.
    /// The password cannot be taken over. The DJ is inactive until it is set.
    StreamerPassword,
    WebhookUnsupported,
    /// The text of the message was replaced by the default one.
    WebhookMessage,
    /// The user and password of the address were left out; it is switched off.
    WebhookBasicAuth,
    WebhookInvalid,
    /// There is an account with this name already. It was not changed.
    AccountExists,
    /// The password cannot be taken over. The account is disabled until it
    /// gets a new one.
    AccountPassword,
    /// The second step of signing in has to be set up again.
    TwoFactorDropped,
    /// The name was taken. It is called `name` now.
    RoleRenamed,
    /// Some permissions of the role `name` have no counterpart.
    RoleReduced,
    ApiKeys,
    Passkeys,

    // Everything else.
    CustomFields,
    /// `count` entries are older than the retention of Surcast.
    HistoryExpired,
    /// `count` samples and sessions of listeners are older than the retention
    /// of Surcast.
    ListenersExpired,
    /// Saving the statistics was cancelled or failed. A part is missing.
    StatisticsIncomplete,
    /// The key is set with `LASTFM_API_KEY`.
    LastfmKey,
}
