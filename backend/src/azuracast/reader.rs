//! Turns the dump of any version of AzuraCast since November 2020 into a
//! [`Source`]. The tables come in alphabetical order, so rows are collected
//! first and put together at the end.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use chrono::{NaiveDate, NaiveTime};
use serde_json::Value;

use super::dump::{read_rows, Row};
use super::error::ImportError;
use super::source::{
    BackupSchedule, Broadcast, Crossfade, GroupMember, Live, MasterMe, Media, Mount, Order, Playback, Playlist, PlaylistSource,
    PlaylistType, Role, ScheduleItem, ServerSettings, Source, Station, Storage, Streamer, Unsupported, User, Webhook,
};

const TABLES: &[&str] = &[
    "api_keys",
    "custom_field",
    "podcast",
    "role",
    "role_permissions",
    "settings",
    "sftp_user",
    "song_history",
    "station",
    "station_hls_streams",
    "station_media",
    "station_mounts",
    "station_playlist_group",
    "station_playlist_media",
    "station_playlists",
    "station_remotes",
    "station_schedules",
    "station_streamer_broadcasts",
    "station_streamers",
    "station_webhooks",
    "storage_location",
    "user_has_role",
    "user_passkeys",
    "users",
];

/// The settings that are used, by the names of their columns.
const SETTINGS: &[&str] = &[
    "always_use_ssl",
    "backup_enabled",
    "backup_exclude_media",
    "backup_keep_copies",
    "backup_time_code",
    "base_url",
    "history_keep_days",
    "last_fm_api_key",
];

/// Columns of `station_media` in old versions, keys of `extra_metadata` in new
/// ones. The start of the next song had three names.
const CUES: &[&str] = &[
    "amplify",
    "cross_start_next",
    "cue_in",
    "cue_out",
    "fade_in",
    "fade_out",
    "fade_overlap",
    "fade_start_next",
];

// Defaults of `StationBackendConfiguration`.
const CROSSFADE_SECONDS: f64 = 2.0;
const MASTER_ME_TARGET: f32 = -16.0;
const QUEUE_LENGTH: i32 = 3;
const DUPLICATE_MINUTES: i32 = 120;
const DJ_BUFFER_SECONDS: i32 = 5;
const BITRATE: i32 = 128;
const PLAYLIST_WEIGHT: i32 = 3;

pub(super) fn read(dump: &Path) -> Result<Source, ImportError> {
    let mut found = Found::default();
    let tables = read_rows(dump, TABLES, &mut |table, row| {
        found.add(table, row);
        Ok(())
    })?;
    if !tables.contains("station") {
        return Err(ImportError::Invalid("the SQL dump has no stations".into()));
    }
    if !tables.contains("storage_location") {
        return Err(ImportError::TooOld);
    }
    Ok(found.into_source())
}

struct FoundStation {
    station: Station,
    podcasts_storage: Option<i64>,
    has_hls: bool,
}

struct FoundPlaylist {
    station_id: i64,
    playlist: Playlist,
    /// Older versions had this for the playlist, not for each time.
    loops_once: bool,
}

/// Songs and members of playlists, sorted by the first three.
struct Entry<T> {
    playlist_id: i64,
    weight: i64,
    id: i64,
    content: T,
}

impl<T> Entry<T> {
    fn place(&self) -> (i64, i64, i64) {
        (self.playlist_id, self.weight, self.id)
    }
}

/// Rows in the order of the dump. The first number is the one of the station
/// where nothing else is said.
#[derive(Default)]
struct Found {
    /// What needs nothing from other tables.
    source: Source,
    settings: HashMap<&'static str, String>,
    stations: BTreeMap<i64, FoundStation>,
    mounts: Vec<(i64, Mount)>,
    /// Stations with a mount that has Icecast settings of its own.
    custom_mounts: HashSet<i64>,
    playlists: BTreeMap<i64, FoundPlaylist>,
    songs: Vec<Entry<i64>>,
    members: Vec<Entry<GroupMember>>,
    /// By playlist.
    schedules: Vec<(i64, ScheduleItem)>,
    schedules_loop_once: bool,
    streamers: BTreeMap<i64, (i64, Streamer)>,
    /// By streamer.
    streamer_schedules: Vec<(i64, ScheduleItem)>,
    broadcasts: Vec<(i64, Broadcast)>,
    webhooks: Vec<(i64, Webhook)>,
    history: HashMap<i64, u64>,
    remotes: HashMap<i64, u64>,
    hls_streams: HashMap<i64, u64>,
    sftp_users: HashMap<i64, u64>,
    /// By storage.
    podcasts: HashMap<i64, u64>,
    roles: BTreeMap<i64, Role>,
    /// Role, station and name.
    permissions: Vec<(i64, Option<i64>, String)>,
    users: BTreeMap<i64, User>,
    /// User and role.
    user_roles: Vec<(i64, i64)>,
}

impl Found {
    /// Rows without the numbers they need are left out.
    fn add(&mut self, table: &str, row: &Row<'_>) -> Option<()> {
        match table {
            "api_keys" => self.source.api_keys += 1,
            "custom_field" => self.source.custom_fields += 1,
            "user_passkeys" => self.source.passkeys += 1,
            "podcast" => count(&mut self.podcasts, row.int("storage_location_id")?),
            "sftp_user" => count(&mut self.sftp_users, row.int("station_id")?),
            "song_history" => count(&mut self.history, row.int("station_id")?),
            "station_hls_streams" => count(&mut self.hls_streams, row.int("station_id")?),
            "station_remotes" => count(&mut self.remotes, row.int("station_id")?),
            "settings" => self.add_settings(row),
            "storage_location" => {
                self.source.storages.insert(
                    row.int("id")?,
                    Storage {
                        is_local: row.text("adapter") == Some("local"),
                        path: row.text("path").unwrap_or_default().trim_matches('/').to_owned(),
                    },
                );
            }
            "station" => {
                self.stations.insert(row.int("id")?, station(row)?);
            }
            "station_media" => {
                let media = media(row)?;
                self.source.media.insert(media.id, media);
            }
            "station_mounts" => {
                let station_id = row.int("station_id")?;
                if filled(row, "frontend_config").is_some() {
                    self.custom_mounts.insert(station_id);
                }
                self.mounts.push((station_id, mount(row)?));
            }
            "station_playlists" => {
                self.playlists.insert(row.int("id")?, playlist(row)?);
            }
            "station_playlist_media" => self.songs.push(Entry {
                playlist_id: row.int("playlist_id")?,
                weight: row.int("weight").unwrap_or_default(),
                id: row.int("id").unwrap_or_default(),
                content: row.int("media_id")?,
            }),
            "station_playlist_group" => self.members.push(Entry {
                playlist_id: row.int("playlist_group_id")?,
                weight: row.int("weight").unwrap_or_default(),
                id: row.int("id").unwrap_or_default(),
                content: GroupMember {
                    playlist_id: row.int("playlist_id")?,
                    count: number(row, "consecutive_plays").unwrap_or_default().max(1),
                    full_cycle: row.flag("play_full_cycle"),
                },
            }),
            "station_schedules" => self.add_schedule(row),
            "station_streamers" => {
                self.streamers.insert(row.int("id")?, (row.int("station_id")?, streamer(row)?));
            }
            "station_streamer_broadcasts" => self.broadcasts.push((row.int("station_id")?, broadcast(row)?)),
            "station_webhooks" => self.webhooks.push((row.int("station_id")?, webhook(row)?)),
            "role" => {
                let id = row.int("id")?;
                let role = Role {
                    id,
                    name: owned(row, "name"),
                    global: Vec::new(),
                    stations: HashMap::new(),
                };
                self.roles.insert(id, role);
            }
            "role_permissions" => {
                self.permissions
                    .push((row.int("role_id")?, row.int("station_id"), filled(row, "action_name")?.to_owned()));
            }
            "users" => {
                let user = User {
                    email: filled(row, "email")?.to_owned(),
                    name: owned(row, "name"),
                    password_hash: owned(row, "auth_password"),
                    two_factor: filled(row, "two_factor_secret").map(str::to_owned),
                    role_ids: Vec::new(),
                };
                // Called `uid` until May 2021.
                self.users.insert(row.int("id").or_else(|| row.int("uid"))?, user);
            }
            "user_has_role" => self.user_roles.push((row.int("user_id")?, row.int("role_id")?)),
            _ => {}
        }
        Some(())
    }

    /// One row with a column for each setting. Until April 2021 there was a
    /// row for each, with its value as JSON.
    fn add_settings(&mut self, row: &Row<'_>) {
        if !row.has("setting_key") {
            for name in SETTINGS {
                if let Some(text) = row.text(name) {
                    self.settings.insert(name, text.to_owned());
                }
            }
            return;
        }
        let key = snake_case(row.text("setting_key").unwrap_or_default());
        let key = if key == "backup_time" { "backup_time_code" } else { key.as_str() };
        let Some(name) = SETTINGS.iter().find(|name| **name == key) else {
            return;
        };
        let text = match row.json("setting_value") {
            Some(Value::String(text)) => text,
            Some(Value::Bool(is_on)) => u8::from(is_on).to_string(),
            Some(value) => value.to_string(),
            None => return,
        };
        self.settings.insert(name, text);
    }

    fn add_schedule(&mut self, row: &Row<'_>) {
        self.schedules_loop_once |= row.has("loop_once");
        let item = ScheduleItem {
            start: clock(row.int("start_time").unwrap_or_default()),
            end: clock(row.int("end_time").unwrap_or_default()),
            start_date: date(row, "start_date"),
            end_date: date(row, "end_date"),
            days: days(row.text("days").unwrap_or_default()),
            loop_once: row.flag("loop_once"),
            restarts: row.flag("reset_queue_at_start"),
            only_in_groups: row.flag("play_only_via_groups"),
        };
        if let Some(playlist_id) = row.int("playlist_id") {
            self.schedules.push((playlist_id, item));
        } else if let Some(streamer_id) = row.int("streamer_id") {
            let item = ScheduleItem {
                only_in_groups: false,
                ..item
            };
            self.streamer_schedules.push((streamer_id, item));
        }
    }

    fn into_source(mut self) -> Source {
        self.source.settings = server_settings(&self.settings);
        self.fill_playlists();
        self.fill_groups();
        self.fill_schedules();
        self.fill_accounts();
        self.fill_stations();
        self.source.stations = self.stations.into_values().map(|found| found.station).collect();
        self.source
    }

    fn fill_playlists(&mut self) {
        self.songs.sort_unstable_by_key(Entry::place);
        let mut known = HashSet::new();
        for songs in self.songs.chunk_by(|a, b| a.playlist_id == b.playlist_id) {
            let Some(found) = self.playlists.get_mut(&songs[0].playlist_id) else {
                continue;
            };
            known.clear();
            found.playlist.media = songs
                .iter()
                .map(|song| song.content)
                .filter(|media_id| self.source.media.contains_key(media_id) && known.insert(*media_id))
                .collect();
        }
        self.songs = Vec::new();
    }

    fn fill_groups(&mut self) {
        self.members.sort_unstable_by_key(Entry::place);
        for entry in &self.members {
            let mut member = entry.content;
            let Some(found) = self.playlists.get(&member.playlist_id) else {
                continue;
            };
            // The setting stays when the playlist changes to a kind without it.
            member.full_cycle &= match found.playlist.source {
                PlaylistSource::Requests => true,
                PlaylistSource::Songs => !found.playlist.is_merged && found.playlist.order != Order::Random,
                PlaylistSource::Playlists | PlaylistSource::Remote => false,
            };
            if let Some(group) = self.playlists.get_mut(&entry.playlist_id) {
                group.playlist.members.push(member);
            }
        }
    }

    fn fill_schedules(&mut self) {
        // For playlists in no group the setting means nothing.
        let grouped: HashSet<i64> = self.members.iter().map(|entry| entry.content.playlist_id).collect();
        for (playlist_id, mut item) in std::mem::take(&mut self.schedules) {
            if let Some(found) = self.playlists.get_mut(&playlist_id) {
                item.only_in_groups &= grouped.contains(&playlist_id);
                if !self.schedules_loop_once {
                    item.loop_once = found.loops_once;
                }
                found.playlist.schedule.push(item);
            }
        }
        for (streamer_id, item) in std::mem::take(&mut self.streamer_schedules) {
            if let Some((_, streamer)) = self.streamers.get_mut(&streamer_id) {
                streamer.schedule.push(item);
            }
        }
    }

    fn fill_accounts(&mut self) {
        for (role_id, station_id, name) in std::mem::take(&mut self.permissions) {
            let Some(role) = self.roles.get_mut(&role_id) else { continue };
            match station_id {
                Some(station_id) => role.stations.entry(station_id).or_default().push(name),
                None => role.global.push(name),
            }
        }
        for (user_id, role_id) in std::mem::take(&mut self.user_roles) {
            if let Some(user) = self.users.get_mut(&user_id) {
                user.role_ids.push(role_id);
            }
        }
        self.source.roles = std::mem::take(&mut self.roles).into_values().collect();
        self.source.users = std::mem::take(&mut self.users).into_values().collect();
    }

    fn fill_stations(&mut self) {
        for (id, found) in &mut self.stations {
            found.station.unsupported.custom_config |= self.custom_mounts.contains(id);
            let count = |counts: &HashMap<i64, u64>, id: &i64| counts.get(id).copied().unwrap_or_default();
            let unsupported = &mut found.station.unsupported;
            unsupported.remote_relays = count(&self.remotes, id);
            unsupported.sftp_users = count(&self.sftp_users, id);
            if found.has_hls {
                unsupported.hls_streams = count(&self.hls_streams, id);
            }
            if let Some(storage_id) = found.podcasts_storage {
                unsupported.podcasts = count(&self.podcasts, &storage_id);
            }
            found.station.history = count(&self.history, id);
        }
        for (station_id, mount) in std::mem::take(&mut self.mounts) {
            let Some(found) = self.stations.get_mut(&station_id) else {
                continue;
            };
            let mounts = &mut found.station.mounts;
            // The table allows a path twice, but only one of them can be on air.
            match mounts.iter_mut().find(|known| known.path == mount.path) {
                Some(known) => {
                    let is_default = known.is_default || mount.is_default;
                    *known = Mount { is_default, ..mount };
                }
                None => mounts.push(mount),
            }
        }
        for found in std::mem::take(&mut self.playlists).into_values() {
            if let Some(FoundStation { station, .. }) = self.stations.get_mut(&found.station_id) {
                station.playlists.push(found.playlist);
            }
        }
        for (station_id, streamer) in std::mem::take(&mut self.streamers).into_values() {
            if let Some(FoundStation { station, .. }) = self.stations.get_mut(&station_id) {
                station.streamers.push(streamer);
            }
        }
        for (station_id, broadcast) in std::mem::take(&mut self.broadcasts) {
            if let Some(FoundStation { station, .. }) = self.stations.get_mut(&station_id) {
                station.broadcasts.push(broadcast);
            }
        }
        for (station_id, webhook) in std::mem::take(&mut self.webhooks) {
            if let Some(FoundStation { station, .. }) = self.stations.get_mut(&station_id) {
                station.webhooks.push(webhook);
            }
        }
        for FoundStation { station, .. } in self.stations.values_mut() {
            // They are sorted by number already.
            station.playlists.sort_by_key(|playlist| Reverse(playlist.weight));
        }
    }
}

fn count(counts: &mut HashMap<i64, u64>, id: i64) {
    *counts.entry(id).or_default() += 1;
}

/// The text of a column without white space around it, `None` when it is empty.
fn filled<'a>(row: &'a Row<'_>, column: &str) -> Option<&'a str> {
    row.text(column).map(str::trim).filter(|text| !text.is_empty())
}

fn owned(row: &Row<'_>, column: &str) -> String {
    row.text(column).unwrap_or_default().to_owned()
}

fn number(row: &Row<'_>, column: &str) -> Option<i32> {
    row.int(column).and_then(|value| i32::try_from(value).ok())
}

/// `historyKeepDays` to `history_keep_days`.
fn snake_case(key: &str) -> String {
    let mut snake = String::with_capacity(key.len() + 4);
    for character in key.chars() {
        if character.is_ascii_uppercase() {
            snake.push('_');
        }
        snake.push(character.to_ascii_lowercase());
    }
    snake
}

/// Reads 930 as half past nine. Too large numbers go on the next day, as they
/// do in AzuraCast.
fn clock(code: i64) -> NaiveTime {
    let code = code.clamp(0, 9999);
    let minutes = (code / 100 * 60 + code % 100) % (24 * 60);
    NaiveTime::from_num_seconds_from_midnight_opt(minutes as u32 * 60, 0).unwrap_or(NaiveTime::MIN)
}

fn date(row: &Row<'_>, column: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(filled(row, column)?, "%Y-%m-%d").ok()
}

/// Turns `1,2,3` with 1 = Monday into days that begin with 0.
fn days(text: &str) -> Vec<i16> {
    let days: BTreeSet<i16> = text
        .split(',')
        .filter_map(|day| day.trim().parse::<i16>().ok())
        .filter(|day| (1..=7).contains(day))
        .map(|day| day - 1)
        .collect();
    if days.len() == 7 {
        Vec::new()
    } else {
        days.into_iter().collect()
    }
}

/// The backend and the frontend of a station are configured with JSON. Old
/// versions stored numbers and switches as texts now and then.
struct Config(Value);

impl Config {
    fn new(row: &Row<'_>, column: &str) -> Self {
        Self(row.json(column).unwrap_or_default())
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_str().map(str::trim).filter(|text| !text.is_empty())
    }

    fn float(&self, key: &str) -> Option<f64> {
        match self.0.get(key)? {
            Value::String(text) => text.trim().parse().ok(),
            value => value.as_f64(),
        }
        .filter(|value| value.is_finite())
    }

    fn int(&self, key: &str) -> Option<i32> {
        self.float(key).map(|value| value as i32)
    }

    fn flag(&self, key: &str) -> bool {
        match self.0.get(key) {
            Some(Value::Bool(is_on)) => *is_on,
            Some(Value::Number(value)) => value.as_f64() != Some(0.0),
            Some(Value::String(text)) => matches!(text.trim().to_ascii_lowercase().as_str(), "1" | "true" | "y" | "yes"),
            _ => false,
        }
    }

    /// Whether any value whose key is `wanted` was filled in.
    fn has(&self, wanted: impl Fn(&str) -> bool) -> bool {
        let is_set = |value: &Value| match value {
            Value::Null => false,
            Value::Bool(is_on) => *is_on,
            Value::Number(_) => true,
            Value::String(text) => !text.trim().is_empty(),
            Value::Array(values) => !values.is_empty(),
            Value::Object(values) => !values.is_empty(),
        };
        self.0
            .as_object()
            .is_some_and(|values| values.iter().any(|(key, value)| wanted(key) && is_set(value)))
    }
}

fn station(row: &Row<'_>) -> Option<FoundStation> {
    let backend = Config::new(row, "backend_config");
    let frontend = Config::new(row, "frontend_config");
    let name = owned(row, "name");
    let short_name = match filled(row, "short_name") {
        Some(short_name) => short_name.to_owned(),
        None => crate::util::slugify(&name).replace('-', "_"),
    };
    let is_custom = |key: &str| key.starts_with("custom_config");
    let station = Station {
        id: row.int("id")?,
        name,
        short_name,
        description: owned(row, "description"),
        timezone: filled(row, "timezone").unwrap_or("UTC").to_owned(),
        media_storage: row.int("media_storage_location_id"),
        recordings_storage: row.int("recordings_storage_location_id"),
        playback: playback(row, &backend),
        live: Live {
            enabled: row.flag("enable_streamers"),
            buffer_seconds: backend.int("dj_buffer").unwrap_or(DJ_BUFFER_SECONDS),
            record: backend.flag("record_streams"),
            record_format: backend.text("record_streams_format").unwrap_or("mp3").to_ascii_lowercase(),
            record_bitrate: backend.int("record_streams_bitrate").unwrap_or(BITRATE),
        },
        master_me: master_me(&backend),
        unsupported: Unsupported {
            requests: row.flag("enable_requests"),
            custom_config: backend.has(is_custom) || frontend.has(is_custom),
            audio_processing: audio_processing(&backend),
            fallback_file: filled(row, "fallback_path").is_some(),
            // The cover had a column of its own until January 2023.
            branding: Config::new(row, "branding_config").has(|_| true) || filled(row, "default_album_art_url").is_some(),
            // Counted in other tables.
            ..Unsupported::default()
        },
        ..Station::default()
    };
    Some(FoundStation {
        station,
        podcasts_storage: row.int("podcasts_storage_location_id"),
        has_hls: row.flag("enable_hls"),
    })
}

fn playback(row: &Row<'_>, backend: &Config) -> Playback {
    let crossfade_seconds = backend.float("crossfade").unwrap_or(CROSSFADE_SECONDS);
    Playback {
        // Without a value it was Liquidsoap as well.
        has_auto_dj: filled(row, "backend_type").is_none_or(|kind| kind == "liquidsoap") && !backend.flag("use_manual_autodj"),
        crossfade: match backend.text("crossfade_type") {
            _ if crossfade_seconds <= 0.0 => Crossfade::Off,
            Some("none") => Crossfade::Off,
            Some("smart") => Crossfade::Smart,
            _ => Crossfade::Normal,
        },
        crossfade_seconds,
        has_auto_cue: backend.flag("enable_auto_cue"),
        queue_length: backend.int("autodj_queue_length").unwrap_or(QUEUE_LENGTH),
        duplicate_minutes: backend.int("duplicate_prevention_time_range").unwrap_or(DUPLICATE_MINUTES),
        duplicate_artist_minutes: backend.int("duplicate_prevention_artist_time_range"),
    }
}

fn master_me(backend: &Config) -> Option<MasterMe> {
    let method = backend.text("audio_processing_method")?;
    method.eq_ignore_ascii_case("master_me").then(|| MasterMe {
        preset: backend.text("master_me_preset").unwrap_or("music_general").to_ascii_lowercase(),
        target: match backend.int("master_me_loudness_target") {
            None => Some(MASTER_ME_TARGET),
            Some(0) => None,
            Some(target) => Some(target as f32),
        },
        includes_live: backend.flag("post_processing_include_live"),
    })
}

fn audio_processing(backend: &Config) -> Option<String> {
    match backend.text("audio_processing_method") {
        Some(method) => Some(method.to_ascii_lowercase()).filter(|method| matches!(method.as_str(), "nrj" | "stereo_tool")),
        // Before there were several kinds, this one could be switched on.
        None => backend.flag("nrj").then(|| "nrj".to_owned()),
    }
}

fn media(row: &Row<'_>) -> Option<Media> {
    let path = row.text("path")?.trim_start_matches('/');
    let artist = filled(row, "artist").unwrap_or_default();
    // `text` is "artist - title", so it is only a title when both are missing.
    let text = || filled(row, "text").filter(|text| artist.is_empty() && text.contains(char::is_alphanumeric));
    let file_name = || Path::new(path).file_stem().and_then(|name| name.to_str()).unwrap_or(path);
    Some(Media {
        id: row.int("id")?,
        storage_id: row.int("storage_location_id")?,
        unique_id: owned(row, "unique_id"),
        title: filled(row, "title").or_else(text).unwrap_or_else(file_name).to_owned(),
        artist: artist.to_owned(),
        album: filled(row, "album").unwrap_or_default().to_owned(),
        path: path.to_owned(),
        seconds: row.float("length").unwrap_or_default(),
        has_manual_cues: CUES.iter().any(|column| row.text(column).is_some())
            // Some versions wrote `liq_cue_in` for `cue_in`.
            || Config::new(row, "extra_metadata").has(|key| CUES.contains(&key.strip_prefix("liq_").unwrap_or(key))),
    })
}

fn mount(row: &Row<'_>) -> Option<Mount> {
    Some(Mount {
        id: row.int("id")?,
        path: format!("/{}", filled(row, "name")?.trim_start_matches('/')),
        display_name: owned(row, "display_name"),
        is_default: row.flag("is_default"),
        is_public: row.flag("is_public"),
        has_auto_dj: row.flag("enable_autodj"),
        format: filled(row, "autodj_format").unwrap_or("mp3").to_ascii_lowercase(),
        bitrate: number(row, "autodj_bitrate").unwrap_or(BITRATE),
        has_intro: filled(row, "intro_path").is_some(),
    })
}

fn playlist(row: &Row<'_>) -> Option<FoundPlaylist> {
    let options = row.text("backend_options").unwrap_or_default();
    let has_option = |wanted: &str| options.split(',').any(|option| option.trim() == wanted);
    let playlist = Playlist {
        id: row.int("id")?,
        name: owned(row, "name"),
        description: owned(row, "description"),
        source: match row.text("source") {
            Some("playlists") => PlaylistSource::Playlists,
            Some("remote_url") => PlaylistSource::Remote,
            Some("requests") => PlaylistSource::Requests,
            _ => PlaylistSource::Songs,
        },
        kind: match row.text("type") {
            Some("once_per_x_songs") => PlaylistType::EverySongs(number(row, "play_per_songs").unwrap_or_default()),
            Some("once_per_x_minutes") => PlaylistType::EveryMinutes(number(row, "play_per_minutes").unwrap_or_default()),
            Some("once_per_hour") => {
                let minute = row.int("play_per_hour_minute").filter(|minute| (0..60).contains(minute));
                PlaylistType::Hourly(minute.unwrap_or_default() as i16)
            }
            Some("custom") => PlaylistType::Advanced,
            _ => PlaylistType::Standard,
        },
        order: match row.text("playback_order") {
            Some("random") => Order::Random,
            Some("sequential") => Order::Sequential,
            _ => Order::Shuffle,
        },
        enabled: row.flag("is_enabled"),
        is_jingle: row.flag("is_jingle"),
        weight: number(row, "weight").filter(|weight| *weight >= 1).unwrap_or(PLAYLIST_WEIGHT),
        interrupts: has_option("interrupt"),
        is_merged: has_option("merge"),
        single_track: has_option("single_track"),
        media: Vec::new(),
        schedule: Vec::new(),
        members: Vec::new(),
    };
    Some(FoundPlaylist {
        station_id: row.int("station_id")?,
        playlist,
        loops_once: has_option("loop_once"),
    })
}

fn streamer(row: &Row<'_>) -> Option<Streamer> {
    let username = filled(row, "streamer_username")?.replace(['/', '\\'], "");
    Some(Streamer {
        id: row.int("id")?,
        password_hash: owned(row, "streamer_password"),
        display_name: filled(row, "display_name").unwrap_or(&username).to_owned(),
        username,
        comments: owned(row, "comments"),
        // Someone who was disconnected is locked out until that time only.
        is_active: row.flag("is_active") || row.flag("reactivate_at"),
        enforce_schedule: row.flag("enforce_schedule"),
        schedule: Vec::new(),
    })
}

fn broadcast(row: &Row<'_>) -> Option<Broadcast> {
    Some(Broadcast {
        id: row.int("id")?,
        streamer_id: row.int("streamer_id"),
        started_at: row.time("timestamp_start")?,
        ended_at: row.time("timestamp_end"),
        recording_path: row
            .text("recording_path")
            .map(|path| path.trim_start_matches('/'))
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
    })
}

fn webhook(row: &Row<'_>) -> Option<Webhook> {
    let kind = filled(row, "type")?;
    let triggers = match row.json("triggers") {
        Some(Value::Array(triggers)) => triggers,
        _ => Vec::new(),
    };
    Some(Webhook {
        name: filled(row, "name").unwrap_or(kind).to_owned(),
        kind: kind.to_owned(),
        enabled: row.flag("is_enabled"),
        triggers: triggers.iter().filter_map(|trigger| trigger.as_str().map(str::to_owned)).collect(),
        // PHP writes an empty object as `[]`.
        config: row
            .json("config")
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
    })
}

fn server_settings(found: &HashMap<&'static str, String>) -> ServerSettings {
    let text = |name: &str| found.get(name).map(|text| text.trim()).filter(|text| !text.is_empty());
    let int = |name: &str| text(name).and_then(|text| text.parse::<i32>().ok());
    let flag = |name: &str| int(name).is_some_and(|value| value != 0);
    let base_url = text("base_url").unwrap_or_default();
    ServerSettings {
        // Old versions kept the name of the host only.
        base_url: if base_url.is_empty() || base_url.contains("://") {
            base_url.to_owned()
        } else {
            format!("{}://{base_url}", if flag("always_use_ssl") { "https" } else { "http" })
        },
        history_days: int("history_keep_days"),
        has_lastfm_key: text("last_fm_api_key").is_some(),
        backup: flag("backup_enabled").then(|| BackupSchedule {
            // In UTC, whatever the zone of the server is.
            time: clock(int("backup_time_code").unwrap_or_default().into()),
            with_media: !flag("backup_exclude_media"),
            keep: int("backup_keep_copies").unwrap_or_default(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table with the columns named in `columns`, as `mariadb-dump` writes it.
    fn table(name: &str, columns: &str, rows: &str) -> String {
        let columns: Vec<String> = columns
            .split_whitespace()
            .map(|column| format!("  `{column}` text DEFAULT NULL"))
            .collect();
        let rows = if rows.is_empty() {
            String::new()
        } else {
            format!("INSERT INTO `{name}` VALUES\n{rows};\n")
        };
        format!(
            "DROP TABLE IF EXISTS `{name}`;\nCREATE TABLE `{name}` (\n{}\n) ENGINE=InnoDB;\n{rows}",
            columns.join(",\n")
        )
    }

    fn read_text(tables: &[String]) -> Result<Source, ImportError> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), tables.concat()).unwrap();
        read(file.path())
    }

    /// Everything in a fixed order.
    fn describe(source: &Source) -> String {
        let storages: BTreeMap<_, _> = source.storages.iter().collect();
        let media: BTreeMap<_, _> = source.media.iter().collect();
        format!(
            "{:#?}\n{storages:#?}\n{media:#?}\n{:#?}\n{:#?}\n{:#?}\n{:?}",
            source.settings,
            source.stations,
            source.roles,
            source.users,
            (source.custom_fields, source.api_keys, source.passkeys)
        )
    }

    fn minutes(hour: u32, minute: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
    }

    /// Tables that did not change.
    fn common() -> Vec<String> {
        vec![
            table("api_keys", "id user_id", "('a',1)"),
            table("custom_field", "id name", ""),
            table("role", "id name", "(1,'Super Administrator'),(2,'Redaktor')"),
            table(
                "role_permissions",
                "id role_id station_id action_name",
                "(1,1,NULL,'administer all'),(2,2,1,'manage station media'),(3,2,1,'view station reports')",
            ),
            table("song_history", "id station_id text", r"(1,1,'It\'s'),(2,1,NULL),(3,9,NULL)"),
            table(
                "station_playlist_media",
                "id playlist_id media_id weight",
                "(1,20,11,2),(2,20,10,1),(3,20,11,3),(4,20,99,4),(5,21,10,0)",
            ),
            table(
                "station_webhooks",
                "id station_id name type is_enabled triggers config",
                r#"(1,1,'Dyskord','discord',1,'[\"song_changed\"]','{\"webhook_url\":\"https:\\/\\/example.com\"}'),
(2,1,NULL,'mastodon',0,NULL,'[]')"#,
            ),
            table(
                "storage_location",
                "id type adapter path",
                "(3,'station_media','local','/var/azuracast/stations/zolw/media'),(4,'station_recordings','s3','recordings/')",
            ),
            table("user_has_role", "user_id role_id", "(1,1),(1,2)"),
        ]
    }

    fn today() -> Vec<String> {
        let mut tables = common();
        tables.extend([
            table(
                "settings",
                "app_unique_identifier base_url history_keep_days always_use_ssl last_fm_api_key backup_enabled backup_time_code \
                 backup_exclude_media backup_keep_copies",
                "('1f20','https://radio.example.com',60,1,'key',1,'430',1,3)",
            ),
            table(
                "station",
                "id name short_name description timezone backend_type backend_config frontend_config branding_config enable_requests \
                 enable_streamers enable_hls fallback_path media_storage_location_id recordings_storage_location_id \
                 podcasts_storage_location_id",
                r#"(1,'Radio Żółw','zolw','Druga\nstacja','UTC','liquidsoap','{\"crossfade\":3.5,\"crossfade_type\":\"smart\",\"autodj_queue_length\":5,\"dj_buffer\":7,\"record_streams\":true,\"record_streams_format\":\"ogg\",\"record_streams_bitrate\":192,\"duplicate_prevention_time_range\":90,\"duplicate_prevention_artist_time_range\":null,\"audio_processing_method\":\"\",\"custom_config\":\"x\"}','{\"custom_config\":null}','{\"offline_text\":null}',1,1,0,NULL,3,4,5)"#,
            ),
            table(
                "station_media",
                "id title artist album text length path unique_id storage_location_id extra_metadata",
                r#"(10,'Rock One','AC/DC',NULL,'AC/DC - Rock One',12.04,'Rock/one.mp3','e7e3',3,'{\"cue_in\":1.5,\"amplify\":null}'),
(11,NULL,NULL,NULL,NULL,10,'Rock/Sub/two.mp3','df2a',3,'{\"cue_in\":null}')"#,
            ),
            table(
                "station_mounts",
                "id station_id name display_name is_default is_public enable_autodj autodj_format autodj_bitrate intro_path",
                "(1,1,'/radio.mp3','',1,0,1,'mp3',192,NULL),(2,1,'/radio.mp3','Main',0,1,1,'mp3',192,NULL),(3,1,'/relay','',0,0,0,NULL,NULL,NULL)",
            ),
            table(
                "station_playlists",
                "id station_id name description type is_enabled play_per_songs play_per_minutes play_per_hour_minute weight source \
                 playback_order is_jingle backend_options",
                "(20,1,'Rock',NULL,'default',1,0,0,0,5,'songs','sequential',0,'interrupt,single_track'),
(21,1,'Identy',NULL,'once_per_x_songs',1,2,0,0,0,'songs','shuffle',1,''),
(22,1,'Co godzinę',NULL,'once_per_hour',0,0,0,15,5,'songs','random',0,NULL)",
            ),
            table(
                "station_schedules",
                "id playlist_id streamer_id start_time end_time start_date end_date days loop_once",
                "(1,20,NULL,2200,200,NULL,NULL,'7,1',1),(2,NULL,30,930,1000,'2027-12-24','2027-12-26','1,2,3,4,5,6,7',0)",
            ),
            table(
                "station_streamer_broadcasts",
                "id station_id streamer_id timestamp_start timestamp_end recording_path",
                "(1,1,30,'2020-12-20 22:00:00.000000','2020-12-20 23:00:00.000000','ania/stream.ogg'),
(2,1,30,'2020-12-20 23:00:00.000000',NULL,NULL)",
            ),
            table(
                "station_streamers",
                "id station_id streamer_username streamer_password display_name comments is_active reactivate_at enforce_schedule",
                "(30,1,'ania','$argon2id$x','',NULL,0,1608501600,1)",
            ),
            table(
                "users",
                "id email auth_password name two_factor_secret",
                "(1,'admin@example.com','$argon2id$y',NULL,'otpauth://totp/x')",
            ),
        ]);
        tables
    }

    fn early_2021() -> Vec<String> {
        let mut tables = common();
        tables.extend([
            table(
                "settings",
                "setting_key setting_value",
                r#"('baseUrl','\"radio.example.com\"'),('alwaysUseSsl','true'),('historyKeepDays','60'),('lastFmApiKey','\"key\"'),
('backupEnabled','true'),('backupTimeCode','\"430\"'),('backupExcludeMedia','true'),('backupKeepCopies','\"3\"'),('nowplaying','[{\"a\":1}]')"#,
            ),
            table(
                "station",
                "id name short_name description timezone backend_type backend_config frontend_config default_album_art_url enable_requests \
                 enable_streamers media_storage_location_id recordings_storage_location_id",
                r#"(1,'Radio Żółw','zolw','Druga\nstacja',NULL,NULL,'{\"crossfade\":\"3.5\",\"crossfade_type\":\"smart\",\"autodj_queue_length\":\"5\",\"dj_buffer\":\"7\",\"record_streams\":\"1\",\"record_streams_format\":\"ogg\",\"record_streams_bitrate\":\"192\",\"duplicate_prevention_time_range\":90,\"custom_config\":\"x\"}','[]',NULL,1,1,3,4)"#,
            ),
            table(
                "station_media",
                "id title artist album text length path unique_id storage_location_id amplify fade_overlap fade_in fade_out cue_in cue_out",
                "(10,'Rock One','AC/DC',NULL,'AC/DC - Rock One',12.04,'Rock/one.mp3','e7e3',3,NULL,NULL,NULL,NULL,1.5,NULL),
(11,'','',NULL,' - ',10.00,'Rock/Sub/two.mp3','df2a',3,NULL,NULL,NULL,NULL,NULL,NULL)",
            ),
            table(
                "station_mounts",
                "id station_id name display_name is_default is_public enable_autodj autodj_format autodj_bitrate",
                "(1,1,'/radio.mp3',NULL,1,0,1,'mp3',192),(2,1,'/radio.mp3','Main',0,1,1,'mp3',192),(3,1,'/relay',NULL,0,0,0,NULL,NULL)",
            ),
            table(
                "station_playlists",
                "id station_id name type is_enabled play_per_songs play_per_minutes play_per_hour_minute weight source playback_order \
                 is_jingle backend_options",
                "(20,1,'Rock','default',1,0,0,0,5,'songs','sequential',0,'interrupt,loop_once,single_track'),
(21,1,'Identy','once_per_x_songs',1,2,0,0,0,'songs','shuffle',1,''),
(22,1,'Co godzinę','once_per_hour',0,0,0,15,5,'songs','random',0,NULL)",
            ),
            table(
                "station_schedules",
                "id playlist_id streamer_id start_time end_time start_date end_date days",
                "(1,20,NULL,2200,200,NULL,NULL,'7,1'),(2,NULL,30,930,1000,'2027-12-24','2027-12-26',NULL)",
            ),
            table(
                "station_streamer_broadcasts",
                "id station_id streamer_id timestamp_start timestamp_end recording_path",
                "(1,1,30,1608501600,1608505200,'ania/stream.ogg'),(2,1,30,1608505200,0,NULL)",
            ),
            table(
                "station_streamers",
                "id station_id streamer_username streamer_password display_name comments is_active reactivate_at enforce_schedule",
                "(30,1,'ania','$argon2id$x',NULL,NULL,0,1608501600,1)",
            ),
            table(
                "users",
                "uid email auth_password name two_factor_secret",
                "(1,'admin@example.com','$argon2id$y',NULL,'otpauth://totp/x')",
            ),
        ]);
        tables
    }

    #[test]
    fn old_and_new_versions_give_the_same() {
        let source = read_text(&today()).unwrap();
        assert_eq!(describe(&read_text(&early_2021()).unwrap()), describe(&source));

        assert_eq!(source.settings.base_url, "https://radio.example.com");
        assert_eq!(source.settings.history_days, Some(60));
        assert!(source.settings.has_lastfm_key);
        let backup = BackupSchedule {
            time: minutes(4, 30),
            with_media: false,
            keep: 3,
        };
        assert_eq!(source.settings.backup, Some(backup));

        assert_eq!(source.storages[&3].path, "var/azuracast/stations/zolw/media");
        assert!(source.storages[&3].is_local && !source.storages[&4].is_local);
        assert_eq!(
            (source.media[&10].title.as_str(), source.media[&10].has_manual_cues),
            ("Rock One", true)
        );
        assert_eq!(
            (source.media[&11].title.as_str(), source.media[&11].has_manual_cues),
            ("two", false)
        );

        let station = &source.stations[0];
        assert_eq!((station.description.as_str(), station.history), ("Druga\nstacja", 2));
        assert!(station.playback.has_auto_dj);
        assert_eq!(
            (station.playback.crossfade, station.playback.crossfade_seconds),
            (Crossfade::Smart, 3.5)
        );
        assert_eq!(
            (station.playback.duplicate_minutes, station.playback.duplicate_artist_minutes),
            (90, None)
        );
        assert_eq!((station.live.record_format.as_str(), station.live.record_bitrate), ("ogg", 192));
        let unsupported = Unsupported {
            requests: true,
            custom_config: true,
            ..Unsupported::default()
        };
        assert_eq!(station.unsupported, unsupported);

        let mounts: Vec<_> = station.mounts.iter().map(|mount| (mount.id, mount.is_default)).collect();
        assert_eq!(mounts, [(2, true), (3, false)]);

        let playlists: Vec<_> = station.playlists.iter().map(|playlist| (playlist.id, playlist.kind)).collect();
        let expected = [
            (20, PlaylistType::Standard),
            (22, PlaylistType::Hourly(15)),
            (21, PlaylistType::EverySongs(2)),
        ];
        assert_eq!(playlists, expected);
        let rock = &station.playlists[0];
        assert_eq!(rock.media, [10, 11]);
        assert!(rock.interrupts && rock.single_track);
        let night = ScheduleItem {
            start: minutes(22, 0),
            end: minutes(2, 0),
            start_date: None,
            end_date: None,
            days: vec![0, 6],
            loop_once: true,
            restarts: false,
            only_in_groups: false,
        };
        assert_eq!(rock.schedule, [night]);

        let streamer = &station.streamers[0];
        assert_eq!((streamer.display_name.as_str(), streamer.is_active), ("ania", true));
        assert_eq!(streamer.schedule[0].days, Vec::<i16>::new());
        assert_eq!(streamer.schedule[0].start_date, NaiveDate::from_ymd_opt(2027, 12, 24));
        assert_eq!(station.broadcasts[0].started_at.timestamp(), 1_608_501_600);
        assert_eq!(station.broadcasts[1].ended_at, None);

        assert_eq!(source.roles[0].global, ["administer all"]);
        assert_eq!(source.roles[1].stations[&1], ["manage station media", "view station reports"]);
        assert_eq!(source.users[0].role_ids, [1, 2]);
    }

    #[test]
    fn reads_groups_and_what_surcast_has_no_place_for() {
        let source = read_text(&[
            table("podcast", "id storage_location_id", "('x',5),('y',6)"),
            table("sftp_user", "id station_id", "(1,1)"),
            table(
                "station",
                "id name short_name backend_type backend_config frontend_config branding_config enable_hls fallback_path \
                 podcasts_storage_location_id",
                r#"(1,'One','one','none','{\"audio_processing_method\":\"stereo_tool\"}','{\"custom_config\":\"<x/>\"}','{\"public_custom_css\":\"a{}\"}',1,'fallback.mp3',5),
(2,'Two','two','liquidsoap','{\"audio_processing_method\":\"master_me\",\"master_me_preset\":\"youtube\",\"master_me_loudness_target\":-14,\"post_processing_include_live\":true,\"use_manual_autodj\":true,\"crossfade\":0}',NULL,NULL,0,'',7)"#,
            ),
            table("station_hls_streams", "id station_id", "(1,1),(2,1),(3,2)"),
            table(
                "station_mounts",
                "id station_id name frontend_config",
                "(1,1,'/radio.mp3',NULL),(2,2,'/radio.mp3','<burst-size>65535</burst-size>')",
            ),
            table(
                "station_playlist_group",
                "playlist_id playlist_group_id weight id consecutive_plays play_full_cycle",
                "(2,1,2,1,4,0),(3,1,1,2,0,1),(4,1,3,3,0,1),(99,1,4,4,1,0),(2,99,1,5,1,0)",
            ),
            table(
                "station_playlists",
                "id station_id name type is_enabled weight source playback_order backend_options",
                "(1,1,'Group','default',1,3,'playlists','sequential',''),(2,1,'A','default',1,3,'songs','shuffle',''),
(3,1,'B','default',1,3,'songs','shuffle',''),(4,1,'C','custom',1,3,'songs','shuffle','merge'),
(5,1,'D','default',1,3,'songs','shuffle','')",
            ),
            table("station_remotes", "id station_id", "(1,1)"),
            table(
                "station_schedules",
                "id playlist_id streamer_id start_time end_time days loop_once reset_queue_at_start play_only_via_groups",
                "(1,2,NULL,600,700,'',0,0,1),(2,2,NULL,800,900,'',0,1,0),(3,3,NULL,1000,1100,'',0,0,1),(4,5,NULL,1200,1300,'',0,0,1)",
            ),
            table("storage_location", "id adapter path", ""),
        ])
        .unwrap();

        let [one, two] = source.stations.as_slice() else {
            panic!("two stations expected")
        };
        let everything = Unsupported {
            remote_relays: 1,
            hls_streams: 2,
            podcasts: 1,
            sftp_users: 1,
            requests: false,
            custom_config: true,
            audio_processing: Some("stereo_tool".into()),
            fallback_file: true,
            branding: true,
        };
        assert_eq!(one.unsupported, everything);
        // Of its mount.
        let custom_config = Unsupported {
            custom_config: true,
            ..Unsupported::default()
        };
        assert_eq!(two.unsupported, custom_config);
        let youtube = MasterMe {
            preset: "youtube".into(),
            target: Some(-14.0),
            includes_live: true,
        };
        assert_eq!((&one.master_me, &two.master_me), (&None, &Some(youtube)));
        assert!(!one.playback.has_auto_dj && !two.playback.has_auto_dj);
        assert_eq!(two.playback.crossfade, Crossfade::Off);

        let member = |playlist_id, count, full_cycle| GroupMember {
            playlist_id,
            count,
            full_cycle,
        };
        assert_eq!(
            one.playlists[0].members,
            [member(3, 1, true), member(2, 4, false), member(4, 1, false)]
        );
        let merged: Vec<bool> = one.playlists.iter().map(|playlist| playlist.is_merged).collect();
        assert_eq!(merged, [false, false, false, true, false]);
        // Start, whether it begins with the first song, and whether it is for groups only.
        let times = |index: usize| -> Vec<(NaiveTime, bool, bool)> {
            let schedule = &one.playlists[index].schedule;
            schedule
                .iter()
                .map(|item| (item.start, item.restarts, item.only_in_groups))
                .collect()
        };
        assert_eq!(times(1), [(minutes(6, 0), false, true), (minutes(8, 0), true, false)]);
        assert_eq!(times(2), [(minutes(10, 0), false, true)]);
        // It is in no group.
        assert_eq!(times(4), [(minutes(12, 0), false, false)]);
    }

    #[test]
    fn tells_old_backups_from_other_dumps() {
        let station = table("station", "id name", "(1,'One')");
        assert!(matches!(read_text(&[station]), Err(ImportError::TooOld)));
        assert!(matches!(read_text(&[table("posts", "id", "(1)")]), Err(ImportError::Invalid(_))));
    }
}
