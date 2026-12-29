//! Creates the new stations with their mounts, songs, DJs, past shows and
//! webhooks.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, NaiveDate, TimeDelta, Utc};
use master_me::{Preset, PRESETS};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::error::ImportError;
use super::job::{Files, Job, Saved};
use super::models::NoticeCode;
use super::source::{Crossfade, MasterMe, Mount, ScheduleItem, Station, Streamer, Webhook};
use crate::auth::passwords;
use crate::broadcast::format::AudioFormat;
use crate::errors::DbResult;
use crate::live;
use crate::live::models::{LiveSettings, SaveLiveSettings, ScheduleEntry};
use crate::live::repository::{StoredRecording, StreamerChanges};
use crate::mastering::{self, Scope};
use crate::mounts;
use crate::mounts::models::{validate_path, CreateMountRequest};
use crate::streamer::pipeline::TransitionMode;
use crate::util::slugify;
use crate::webhooks::{self, ConfigChanges, Kind, SaveWebhookRequest};

/// Rows saved with one statement.
const BATCH: usize = 1000;
const MAX_NAME_CHARS: usize = 255;
const MAX_USERNAME_CHARS: usize = 100;
/// Bytes of the two parts of a mount path. Together with a number they stay
/// below the limit of `mounts`; AzuraCast allows 100 characters for each.
const MAX_SHORT_NAME_BYTES: usize = 100;
const MAX_MOUNT_BYTES: usize = 140;
/// Of a new station, and the longest one that can be set.
const DEFAULT_FADE_MS: i32 = 3000;
const MAX_FADE_MS: f64 = 15_000.0;
/// What AzuraCast uses when a mount has none.
const DEFAULT_BITRATE_KBPS: i32 = 128;
/// Stored in place of a hash that cannot be checked. No password matches it.
const NO_PASSWORD: &str = "!";
const TELEGRAM_API: &str = "https://api.telegram.org";

/// Locks the songs of the import, so that nobody can delete them before it is
/// saved, and forgets those that are gone. In the order in which everybody
/// locks songs: the rows that refer to them come in another one.
pub(super) async fn keep_songs(conn: &mut PgConnection, files: &mut Files) -> Result<(), ImportError> {
    let ids: Vec<Uuid> = files.songs.values().copied().collect();
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM songs WHERE id = ANY($1) ORDER BY id FOR KEY SHARE")
        .bind(ids)
        .fetch_all(conn)
        .await
        .db_error("failed to lock the songs of an import")?;
    let left: HashSet<Uuid> = left.into_iter().collect();
    files.songs.retain(|_, id| left.contains(id));
    Ok(())
}

pub(super) async fn save(conn: &mut PgConnection, job: &Job, files: &Files, saved: &mut Saved) -> Result<(), ImportError> {
    for (station, choice, id) in job.stations() {
        job.monitor.check()?;
        let target = Target::create(&mut *conn, job, station, id, choice.settings).await?;
        saved.station_names.insert(station.id, target.name.clone());
        target.note_unsupported();
        if choice.settings {
            target.save_live_settings(&mut *conn).await?;
            target.save_mastering(&mut *conn).await?;
        }
        target.save_mounts(&mut *conn, saved).await?;
        target.save_library(&mut *conn, files).await?;
        if choice.streamers {
            target.save_streamers(&mut *conn, saved).await?;
        }
        if choice.recordings {
            target.save_shows(&mut *conn, files, saved).await?;
        }
        if choice.webhooks {
            target.save_webhooks(&mut *conn).await?;
        }
    }
    for notice in &files.notices {
        let Some(station) = saved.station_names.get(&notice.station) else {
            continue;
        };
        let name = notice.name.as_deref();
        match notice.count {
            Some(count) => job.monitor.notice_count(Some(station), notice.code, name, count),
            None => job.monitor.notice(Some(station), notice.code, name),
        }
    }
    Ok(())
}

/// A new station and the one it is made from.
struct Target<'a> {
    job: &'a Job,
    station: &'a Station,
    id: Uuid,
    name: String,
}

impl<'a> Target<'a> {
    async fn create(
        conn: &mut PgConnection,
        job: &'a Job,
        station: &'a Station,
        id: Uuid,
        with_settings: bool,
    ) -> Result<Target<'a>, ImportError> {
        let wanted = [&station.name, &station.short_name]
            .into_iter()
            .map(|name| one_line(name, MAX_NAME_CHARS))
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| "Station".to_owned());
        let name = free_name(&mut *conn, &wanted).await?;
        let slug = free_slug(&mut *conn, &short_name(station)).await?;
        let playback = &station.playback;
        let transition = match playback.crossfade {
            _ if !with_settings || playback.has_auto_cue => TransitionMode::AutoCue,
            Crossfade::Off => TransitionMode::Off,
            Crossfade::Normal | Crossfade::Smart => TransitionMode::Crossfade,
        };
        let fade_ms = if transition == TransitionMode::Crossfade {
            (playback.crossfade_seconds * 1000.0).clamp(0.0, MAX_FADE_MS).round() as i32
        } else {
            DEFAULT_FADE_MS
        };
        // The time of the statement keeps the order of the stations, which
        // are listed by it. NOW() is the same for the whole transaction.
        sqlx::query(
            "INSERT INTO stations (id, name, description, slug, transition_mode, default_fade_ms, created_by, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp())",
        )
        .bind(id)
        .bind(&name)
        .bind(one_line(&station.description, usize::MAX))
        .bind(slug)
        .bind(transition.as_str())
        .bind(fade_ms)
        .bind(job.user_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to create an imported station")?;
        sqlx::query("INSERT INTO station_auto_fill (station_id) VALUES ($1)")
            .bind(id)
            .execute(conn)
            .await
            .db_error("failed to create the AutoDJ of an imported station")?;

        let target = Self { job, station, id, name };
        if target.name != wanted {
            target.note(NoticeCode::StationRenamed, Some(&target.name));
        }
        Ok(target)
    }

    fn note(&self, code: NoticeCode, name: Option<&str>) {
        self.job.monitor.notice(Some(&self.name), code, name);
    }

    fn note_count(&self, code: NoticeCode, count: u64) {
        self.job.monitor.notice_count(Some(&self.name), code, None, count);
    }

    fn note_unsupported(&self) {
        let unsupported = &self.station.unsupported;
        for (code, count) in [
            (NoticeCode::RemoteRelays, unsupported.remote_relays),
            (NoticeCode::HlsStreams, unsupported.hls_streams),
            (NoticeCode::Podcasts, unsupported.podcasts),
            (NoticeCode::SftpUsers, unsupported.sftp_users),
        ] {
            self.note_count(code, count);
        }
        for (code, is_used) in [
            (NoticeCode::Requests, unsupported.requests),
            (NoticeCode::CustomConfig, unsupported.custom_config),
            (NoticeCode::FallbackFile, unsupported.fallback_file),
            (NoticeCode::Branding, unsupported.branding),
        ] {
            if is_used {
                self.note(code, None);
            }
        }
        if let Some(method) = &unsupported.audio_processing {
            self.note(NoticeCode::AudioProcessing, Some(method));
        }
    }

    /// The loudness is shared with "Even loudness", which is on for new stations.
    async fn save_mastering(&self, conn: &mut PgConnection) -> Result<(), ImportError> {
        let Some(MasterMe {
            preset,
            target,
            includes_live,
        }) = &self.station.master_me
        else {
            return Ok(());
        };
        let mut mastering = mastering::repository::find(&mut *conn, self.id).await?;
        let preset = Preset::find(preset).unwrap_or(&PRESETS[0]);
        mastering.enabled = true;
        mastering.scope = Scope::All;
        preset.id.clone_into(&mut mastering.preset);
        mastering::repository::save(&mut *conn, self.id, &mastering).await?;
        sqlx::query("UPDATE stations SET loudness_target = $2 WHERE id = $1")
            .bind(self.id)
            .bind(target.unwrap_or(preset.target()).clamp(-30.0, -8.0))
            .execute(conn)
            .await
            .db_error("failed to save the loudness of an imported station")?;
        if !includes_live {
            self.note(NoticeCode::MasteringLive, None);
        }
        Ok(())
    }

    async fn save_live_settings(&self, conn: &mut PgConnection) -> Result<(), ImportError> {
        let live = &self.station.live;
        let defaults = LiveSettings::default();
        let record_format = audio_format(&live.record_format).unwrap_or(defaults.record_format);
        let request = SaveLiveSettings {
            settings: LiveSettings {
                enabled: live.enabled,
                buffer_ms: live.buffer_seconds.saturating_mul(1000).clamp(200, 30_000),
                record: live.record,
                record_format,
                record_bitrate_kbps: nearest_bitrate(record_format, live.record_bitrate).unwrap_or(defaults.record_bitrate_kbps),
                ..defaults
            },
            dj_jingles: None,
        };
        live::repository::save_settings(conn, self.id, &request).await?;
        Ok(())
    }

    async fn save_mounts(&self, conn: &mut PgConnection, saved: &mut Saved) -> Result<(), ImportError> {
        let (mounts, relays): (Vec<&Mount>, Vec<&Mount>) = self.station.mounts.iter().partition(|mount| mount.has_auto_dj);
        self.note_count(NoticeCode::RemoteRelays, relays.len() as u64);
        self.note_count(
            NoticeCode::MountIntros,
            mounts.iter().filter(|mount| mount.has_intro).count() as u64,
        );

        // AzuraCast does not see to it that only one is the default.
        let default = mounts.iter().position(|mount| mount.is_default).unwrap_or(0);
        for (place, mount) in mounts.iter().enumerate() {
            let id = self.save_mount(&mut *conn, mount, place == default).await?;
            saved.mounts.insert(mount.id, id);
        }
        if mounts.is_empty() {
            let first = Mount {
                path: "/radio.mp3".into(),
                format: "mp3".into(),
                bitrate: DEFAULT_BITRATE_KBPS,
                ..Mount::default()
            };
            self.save_mount(conn, &first, true).await?;
        }
        Ok(())
    }

    async fn save_mount(&self, conn: &mut PgConnection, mount: &Mount, is_default: bool) -> Result<Uuid, ImportError> {
        let known_format = audio_format(&mount.format);
        let format = known_format.unwrap_or(AudioFormat::Mp3);
        let old_bitrate = if mount.bitrate > 0 { mount.bitrate } else { DEFAULT_BITRATE_KBPS };
        // Lossless formats have none.
        let bitrate = nearest_bitrate(format, old_bitrate).unwrap_or(old_bitrate);
        let path = self.free_path(&mut *conn, &mount.path).await?;
        if known_format.is_none() || bitrate != old_bitrate {
            self.note(NoticeCode::MountChanged, Some(&path));
        }
        let settings = CreateMountRequest {
            path,
            name: one_line(&mount.display_name, MAX_NAME_CHARS),
            format,
            bitrate_kbps: bitrate,
            sample_rate: format.sample_rates()[0] as i32,
            channels: 2,
            enabled: Some(true),
            is_default,
            is_public: mount.is_public,
        }
        .into_settings()?;
        let id = mounts::repository::insert_in(conn, self.id, &settings).await?.id;
        self.job.monitor.count(|counts| counts.mounts += 1);
        Ok(id)
    }

    /// `/<short name><path>`, which keeps the public address: both programs
    /// serve it below `/listen`. If another mount has it, the short name gets
    /// a number.
    async fn free_path(&self, conn: &mut PgConnection, path: &str) -> Result<String, ImportError> {
        let short_name = short_name(self.station);
        let path = path_part(path, MAX_MOUNT_BYTES);
        let mut number = 1;
        loop {
            let candidate = match number {
                1 => format!("/{short_name}/{path}"),
                _ => format!("/{short_name}-{number}/{path}"),
            };
            match validate_path(&candidate) {
                Ok(candidate) => {
                    if mounts::repository::path_owner(&mut *conn, &candidate).await?.is_none() {
                        return Ok(candidate);
                    }
                }
                // Icecast keeps `/admin/` for itself, but not `/admin-2/`.
                Err(_) if number == 1 => {}
                Err(error) => return Err(error.into()),
            }
            number += 1;
        }
    }

    /// The songs of the media storage, by path.
    async fn save_library(&self, conn: &mut PgConnection, files: &Files) -> Result<(), ImportError> {
        let Some(storage) = self.station.media_storage else {
            return Ok(());
        };
        let mut songs: Vec<(&str, Uuid)> = files
            .songs
            .iter()
            .filter_map(|(id, song)| {
                let media = self.job.source.media.get(id)?;
                (media.storage_id == storage).then_some((media.path.as_str(), *song))
            })
            .collect();
        songs.sort_unstable();
        for (batch, songs) in songs.chunks(BATCH).enumerate() {
            self.job.monitor.check()?;
            // Two files can be the same song.
            sqlx::query(
                "INSERT INTO station_songs (station_id, song_id, position)
                 SELECT $1, song, $3 + place::int - 1 FROM UNNEST($2::uuid[]) WITH ORDINALITY AS songs(song, place) ORDER BY place
                 ON CONFLICT DO NOTHING",
            )
            .bind(self.id)
            .bind(songs.iter().map(|(_, song)| *song).collect::<Vec<_>>())
            .bind((batch * BATCH) as i32)
            .execute(&mut *conn)
            .await
            .db_error("failed to fill the library of an imported station")?;
        }
        Ok(())
    }

    async fn save_streamers(&self, conn: &mut PgConnection, saved: &mut Saved) -> Result<(), ImportError> {
        let today = Local::now().date_naive();
        let mut usernames = HashSet::new();
        for streamer in &self.station.streamers {
            let username = username(streamer);
            if username.is_empty() || !usernames.insert(username.clone()) {
                continue;
            }
            let has_password = passwords::is_usable(&streamer.password_hash);
            if !has_password {
                self.note(NoticeCode::StreamerPassword, Some(&username));
            }
            let (schedule, had_dates) = weekly_slots(&streamer.schedule, today);
            if had_dates {
                self.note(NoticeCode::ScheduleDatesDropped, Some(&username));
            }
            let password_hash = if has_password {
                streamer.password_hash.as_str()
            } else {
                NO_PASSWORD
            };
            let display_name = one_line(&streamer.display_name, MAX_NAME_CHARS);
            let comments = paragraphs(&streamer.comments);
            let changes = StreamerChanges {
                username: Some(&username),
                password_hash: Some(password_hash),
                display_name: Some(&display_name),
                comments: Some(&comments),
                is_active: Some(streamer.is_active && has_password),
                // Also without a slot that is left: then the DJ may not go
                // on air at all, instead of at any time.
                enforce_schedule: Some(streamer.enforce_schedule),
                record_clean: None,
                tracklist: None,
                schedule: Some(&schedule),
            };
            let id = live::repository::insert_streamer_in(&mut *conn, self.id, &changes).await?;
            saved.streamers.insert(streamer.id, id);
            self.job.monitor.count(|counts| counts.streamers += 1);
        }
        Ok(())
    }

    async fn save_shows(&self, conn: &mut PgConnection, files: &Files, saved: &Saved) -> Result<(), ImportError> {
        let names: HashMap<i64, String> = self
            .station
            .streamers
            .iter()
            .map(|streamer| {
                let name = one_line(&streamer.display_name, MAX_NAME_CHARS);
                (streamer.id, if name.is_empty() { username(streamer) } else { name })
            })
            .collect();
        let mut shows = Vec::with_capacity(self.station.broadcasts.len());
        for broadcast in &self.station.broadcasts {
            let recording = files.recordings.get(&broadcast.id).filter(|recording| recording.path.is_some());
            // Nothing says how long a show without end and recording was.
            if broadcast.ended_at.is_none() && broadcast.recording_path.is_none() {
                continue;
            }
            let ended_at = broadcast
                .ended_at
                .unwrap_or_else(|| recorded_until(broadcast.started_at, recording));
            shows.push(Show {
                streamer_id: broadcast.streamer_id.and_then(|id| saved.streamers.get(&id).copied()),
                streamer_name: broadcast.streamer_id.and_then(|id| names.get(&id)).map_or("", String::as_str),
                started_at: broadcast.started_at,
                ended_at: ended_at.max(broadcast.started_at),
                recording,
            });
        }

        for shows in shows.chunks(BATCH) {
            self.job.monitor.check()?;
            insert_shows(&mut *conn, self.id, shows).await?;
            let recordings = shows.iter().filter(|show| show.recording.is_some()).count() as u64;
            self.job.monitor.count(|counts| counts.recordings += recordings);
        }
        Ok(())
    }

    async fn save_webhooks(&self, conn: &mut PgConnection) -> Result<(), ImportError> {
        for webhook in &self.station.webhooks {
            let mut name = one_line(&webhook.name, MAX_NAME_CHARS);
            if name.is_empty() {
                name = one_line(&webhook.kind, MAX_NAME_CHARS);
            }
            let Some((kind, config)) = webhook_target(webhook) else {
                self.note(NoticeCode::WebhookUnsupported, Some(&name));
                continue;
            };
            let has_basic_auth = kind == Kind::Generic && config_text(webhook, "basic_auth_username").is_some();
            let request = SaveWebhookRequest {
                name: Some(name.clone()),
                kind: Some(kind),
                enabled: Some(webhook.enabled && !has_basic_auth),
                events: Some(webhook_events(&webhook.triggers)),
                config,
                message: None,
            };
            // An administrator imports, who may use private addresses.
            let Ok(settings) = request.into_settings(None, false, true) else {
                self.note(NoticeCode::WebhookInvalid, Some(&name));
                continue;
            };
            webhooks::insert(&mut *conn, Some(self.id), &settings).await?;
            self.job.monitor.count(|counts| counts.webhooks += 1);
            if has_basic_auth {
                self.note(NoticeCode::WebhookBasicAuth, Some(&name));
            }
            let texts: &[&str] = match kind {
                Kind::Discord => &["content", "title", "description", "author", "footer"],
                Kind::Telegram => &["text"],
                Kind::Generic | Kind::Slack | Kind::Tunein => &[],
            };
            if texts.iter().any(|key| config_text(webhook, key).is_some()) {
                self.note(NoticeCode::WebhookMessage, Some(&name));
            }
        }
        Ok(())
    }
}

/// What stands for the station in addresses. Surcast's own slugs are made of
/// the name; programs that read `/api/nowplaying` know this one.
fn short_name(station: &Station) -> String {
    [&station.short_name, &slugify(&station.name)]
        .into_iter()
        .map(|name| path_part(&name.replace('/', "-"), MAX_SHORT_NAME_BYTES))
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "station".to_owned())
}

/// The name, or the first free one with a number behind it. Stations made
/// earlier in this transaction count as well.
async fn free_name(conn: &mut PgConnection, wanted: &str) -> Result<String, ImportError> {
    let mut name = wanted.to_owned();
    let mut number = 1;
    loop {
        let is_taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM stations WHERE LOWER(name) = LOWER($1))")
            .bind(&name)
            .fetch_one(&mut *conn)
            .await
            .db_error("failed to look for a station with the same name")?;
        if !is_taken {
            return Ok(name);
        }
        number += 1;
        let suffix = format!(" ({number})");
        name = one_line(wanted, MAX_NAME_CHARS - suffix.len()) + &suffix;
    }
}

async fn free_slug(conn: &mut PgConnection, wanted: &str) -> Result<String, ImportError> {
    let mut slug = wanted.to_owned();
    let mut number = 1;
    loop {
        let is_taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM stations WHERE LOWER(slug) = LOWER($1))")
            .bind(&slug)
            .fetch_one(&mut *conn)
            .await
            .db_error("failed to look for a station with the same slug")?;
        if !is_taken {
            return Ok(slug);
        }
        number += 1;
        slug = format!("{wanted}-{number}");
    }
}

/// Without line breaks and other control characters.
pub(super) fn one_line(text: &str, max_chars: usize) -> String {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut line: String = line.trim().chars().take(max_chars).collect();
    line.truncate(line.trim_end().len());
    line
}

pub(super) fn paragraphs(text: &str) -> String {
    let text: String = text.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    text.trim().to_owned()
}

/// A part of a mount path as `validate_path` accepts it, without slashes
/// around it.
fn path_part(raw: &str, max_bytes: usize) -> String {
    let mut end = raw.len().min(max_bytes);
    while !raw.is_char_boundary(end) {
        end -= 1;
    }
    let text: String = raw[..end]
        .chars()
        .map(|c| if c.is_control() || matches!(c, '?' | '#' | '\\') { '-' } else { c })
        .collect();
    let segments: Vec<&str> = text
        .split('/')
        .map(str::trim)
        .filter(|segment| !matches!(*segment, "" | "." | ".."))
        .collect();
    segments.join("/")
}

/// From the name in AzuraCast.
fn audio_format(name: &str) -> Option<AudioFormat> {
    match name {
        "mp3" => Some(AudioFormat::Mp3),
        "aac" => Some(AudioFormat::Aac),
        "ogg" => Some(AudioFormat::Vorbis),
        "opus" => Some(AudioFormat::Opus),
        "flac" => Some(AudioFormat::Flac),
        _ => None,
    }
}

/// Of two that are equally near the higher one. `None` for lossless formats.
fn nearest_bitrate(format: AudioFormat, kbps: i32) -> Option<i32> {
    let offered = format.bitrates().iter().rev().map(|offered| *offered as i32);
    offered.min_by_key(|offered| offered.abs_diff(kbps))
}

/// AzuraCast ignores slashes in it.
fn username(streamer: &Streamer) -> String {
    one_line(&streamer.username.replace(['/', '\\'], ""), MAX_USERNAME_CHARS)
}

/// The schedule of a DJ without its dates, and whether it had any. What is
/// over is left out.
fn weekly_slots(items: &[ScheduleItem], today: NaiveDate) -> (Vec<ScheduleEntry>, bool) {
    const EVERY_DAY: [i16; 7] = [0, 1, 2, 3, 4, 5, 6];
    let mut slots = Vec::new();
    let mut had_dates = false;
    for item in items.iter().filter(|item| item.end_date.is_none_or(|last| last >= today)) {
        had_dates |= item.start_date.is_some() || item.end_date.is_some();
        let end_time = if item.start == item.end {
            item.start.overflowing_add_signed(TimeDelta::hours(1)).0
        } else {
            item.end
        };
        let days: &[i16] = if item.days.is_empty() { &EVERY_DAY } else { &item.days };
        slots.extend(days.iter().map(|day| ScheduleEntry {
            day_of_week: *day,
            start_time: item.start,
            end_time,
        }));
    }
    (slots, had_dates)
}

/// A past broadcast of a DJ.
struct Show<'a> {
    streamer_id: Option<Uuid>,
    streamer_name: &'a str,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    recording: Option<&'a StoredRecording>,
}

/// The end of a show that was not noted. When the length of its recording is
/// unknown, or the file was left out, the beginning is all there is.
fn recorded_until(started_at: DateTime<Utc>, recording: Option<&StoredRecording>) -> DateTime<Utc> {
    recording
        .and_then(|recording| TimeDelta::try_milliseconds(recording.duration_ms?))
        .and_then(|length| started_at.checked_add_signed(length))
        .unwrap_or(started_at)
}

/// AzuraCast records what the DJ sends, which is what `recording_clean`, the
/// default of its column, means.
async fn insert_shows(conn: &mut PgConnection, station_id: Uuid, shows: &[Show<'_>]) -> Result<(), ImportError> {
    let recordings = || shows.iter().map(|show| show.recording);
    sqlx::query(
        "INSERT INTO live_broadcasts
             (station_id, streamer_id, streamer_name, started_at, ended_at, recording_path, recording_format, recording_bytes, recording_ms)
         SELECT $1, * FROM UNNEST($2::uuid[], $3::text[], $4::timestamptz[], $5::timestamptz[], $6::text[], $7::text[], $8::bigint[],
                                  $9::bigint[])",
    )
    .bind(station_id)
    .bind(shows.iter().map(|show| show.streamer_id).collect::<Vec<_>>())
    .bind(shows.iter().map(|show| show.streamer_name).collect::<Vec<_>>())
    .bind(shows.iter().map(|show| show.started_at).collect::<Vec<_>>())
    .bind(shows.iter().map(|show| show.ended_at).collect::<Vec<_>>())
    .bind(recordings().map(|recording| recording?.path.as_deref()).collect::<Vec<_>>())
    .bind(recordings().map(|recording| Some(recording?.format.as_str())).collect::<Vec<_>>())
    .bind(
        recordings()
            .map(|recording| recording.map_or(0, |recording| recording.bytes))
            .collect::<Vec<_>>(),
    )
    .bind(recordings().map(|recording| recording?.duration_ms).collect::<Vec<_>>())
    .execute(conn)
    .await
    .db_error("failed to save imported shows")?;
    Ok(())
}

/// A setting of a webhook that is filled in.
fn config_text(webhook: &Webhook, key: &str) -> Option<String> {
    match webhook.config.get(key)? {
        Value::String(text) => Some(text.trim()).filter(|text| !text.is_empty()).map(str::to_owned),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// `None` for services Surcast does not know.
fn webhook_target(webhook: &Webhook) -> Option<(Kind, ConfigChanges)> {
    let text = |key: &str| config_text(webhook, key);
    let none = ConfigChanges::default();
    Some(match webhook.kind.as_str() {
        "generic" => (
            Kind::Generic,
            ConfigChanges {
                url: text("webhook_url"),
                ..none
            },
        ),
        "discord" => (
            Kind::Discord,
            ConfigChanges {
                url: text("webhook_url"),
                ..none
            },
        ),
        "telegram" if text("api").is_none_or(|api| api.trim_end_matches('/') == TELEGRAM_API) => (
            Kind::Telegram,
            ConfigChanges {
                token: text("bot_token"),
                chat_id: text("chat_id"),
                ..none
            },
        ),
        "tunein" => (
            Kind::Tunein,
            ConfigChanges {
                partner_id: text("partner_id"),
                partner_key: text("partner_key"),
                // TuneIn takes it in every spelling, Surcast wants `s123`.
                station_key_id: text("station_id").map(|id| format!("s{}", id.trim_start_matches(['s', 'S']))),
                ..none
            },
        ),
        _ => return None,
    })
}

/// Surcast sorts them and removes duplicates when it validates them.
fn webhook_events(triggers: &[String]) -> Vec<String> {
    let mut events: Vec<String> = triggers
        .iter()
        .filter_map(|trigger| match trigger.as_str() {
            "song_changed" | "song_changed_live" => Some("song.changed"),
            "listener_gained" | "listener_lost" => Some("listeners.changed"),
            "live_connect" => Some("live.started"),
            "live_disconnect" => Some("live.ended"),
            "station_offline" => Some("station.stopped"),
            "station_online" => Some("station.started"),
            _ => None,
        })
        .map(str::to_owned)
        .collect();
    if events.is_empty() {
        events.push("song.changed".to_owned());
    }
    events
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use chrono::{NaiveTime, TimeZone};
    use serde_json::json;
    use sqlx::PgPool;

    use super::super::job::FileNotice;
    use super::super::models::StationSelection;
    use super::super::source::{Broadcast, Live, Playback, Source, Unsupported};
    use super::super::testsupport::{self, media, source, station};
    use super::*;
    use crate::test_db::run_with_test_db;

    const ARGON2: &str = "$argon2id$v=19$m=65536,t=4,p=1$QWJubDlSVnB4cU1HOHN2bA$UnEVAzItY+0HTNydP0Ikidy9afUZ2zZpiWgEsOZ2q4A";
    const BCRYPT: &str = "$2y$12$abcdefghijklmnopqrstuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuu";

    async fn administrator(db: &PgPool) -> Uuid {
        sqlx::query_scalar("INSERT INTO users (username, password_hash, role) VALUES ('importer', 'x', 'admin') RETURNING id")
            .fetch_one(db)
            .await
            .unwrap()
    }

    /// Everything but what `choose` takes away.
    async fn import(db: &PgPool, user: Uuid, source: Source, files: &Files, choose: impl Fn(&mut StationSelection)) -> (Job, Saved) {
        let mut selection = testsupport::everything(&source);
        selection.stations.iter_mut().for_each(choose);
        let job = testsupport::job(source, selection, testsupport::config(Path::new("/nowhere")), user);
        let mut saved = Saved::default();
        let mut tx = db.begin().await.unwrap();
        save(&mut tx, &job, files, &mut saved).await.unwrap();
        tx.commit().await.unwrap();
        let without_default: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM stations s
             WHERE (SELECT COUNT(*) FROM station_mounts m WHERE m.station_id = s.id AND m.is_default AND m.enabled) <> 1",
        )
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(without_default, 0, "every station has exactly one default mount");
        (job, saved)
    }

    /// Names and numbers of the notices with this code.
    fn noted(job: &Job, code: NoticeCode) -> Vec<(Option<String>, Option<u64>)> {
        let notices = job.monitor.notices().into_iter().filter(|notice| notice.code == code);
        notices.map(|notice| (notice.name, notice.count)).collect()
    }

    fn named(names: &[&str]) -> Vec<(Option<String>, Option<u64>)> {
        names.iter().map(|name| (Some((*name).to_owned()), None)).collect()
    }

    fn mount(id: i64, path: &str, format: &str, bitrate: i32) -> Mount {
        Mount {
            id,
            path: path.into(),
            has_auto_dj: true,
            format: format.into(),
            bitrate,
            ..Mount::default()
        }
    }

    async fn paths(db: &PgPool, station: Uuid) -> Vec<String> {
        let mounts = mounts::repository::find_by_station(db, station).await.unwrap();
        mounts.into_iter().map(|mount| mount.path).collect()
    }

    #[tokio::test]
    async fn taken_names_and_mounts_get_numbers_and_the_old_station_keeps_its_own() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let old: Uuid = sqlx::query_scalar("INSERT INTO stations (name, slug, created_by) VALUES ('RADIO', 'radio', $1) RETURNING id")
                .bind(user)
                .fetch_one(&db.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO station_mounts (station_id, path, is_default) VALUES ($1, '/radio/radio.mp3', true)")
                .bind(old)
                .execute(&db.pool)
                .await
                .unwrap();
            let snapshot = async || -> String {
                sqlx::query_scalar(
                    "SELECT to_jsonb(s)::text || (SELECT jsonb_agg(to_jsonb(m))::text FROM station_mounts m WHERE m.station_id = s.id)
                     FROM stations s WHERE s.id = $1",
                )
                .bind(old)
                .fetch_one(&db.pool)
                .await
                .unwrap()
            };
            let before = snapshot().await;

            let mut stations = vec![station(1, "Radio"), station(2, "radio")];
            for (station, first) in stations.iter_mut().zip([10, 20]) {
                station.mounts = vec![mount(first, "/radio.mp3", "mp3", 128), mount(first + 1, "/mobile.mp3", "mp3", 64)];
            }
            let notice = |station, name: Option<&str>, count| FileNotice {
                station,
                code: NoticeCode::JinglesUnplayable,
                name: name.map(str::to_owned),
                count,
            };
            let files = Files {
                notices: vec![
                    notice(1, Some("Jingles"), Some(3)),
                    notice(2, None, None),
                    notice(99, None, Some(1)),
                ],
                ..Files::default()
            };
            let (job, saved) = import(&db.pool, user, source(stations, Vec::new()), &files, |_| {}).await;

            let rows: Vec<(Uuid, String, String, bool, Uuid)> =
                sqlx::query_as("SELECT id, name, slug, is_started, created_by FROM stations WHERE id <> $1 ORDER BY created_at")
                    .bind(old)
                    .fetch_all(&db.pool)
                    .await
                    .unwrap();
            let expected = [
                (job.station_ids[&1], "Radio (2)".to_owned(), "radio-2".to_owned(), false, user),
                (job.station_ids[&2], "radio (3)".to_owned(), "radio-3".to_owned(), false, user),
            ];
            assert_eq!(rows, expected);
            assert_eq!(saved.station_names[&2], "radio (3)");
            assert_eq!(noted(&job, NoticeCode::StationRenamed), named(&["Radio (2)", "radio (3)"]));
            // What was found out about files has the new names, too.
            let notices = job
                .monitor
                .notices()
                .into_iter()
                .filter(|notice| notice.code == NoticeCode::JinglesUnplayable);
            let notices: Vec<_> = notices.map(|notice| (notice.station.unwrap(), notice.name, notice.count)).collect();
            let expected = [
                ("Radio (2)".to_owned(), Some("Jingles".to_owned()), Some(3)),
                ("radio (3)".to_owned(), None, None),
            ];
            assert_eq!(notices, expected);
            // Only addresses that are taken change.
            assert_eq!(
                paths(&db.pool, job.station_ids[&1]).await,
                ["/radio-2/radio.mp3", "/radio/mobile.mp3"]
            );
            assert_eq!(
                paths(&db.pool, job.station_ids[&2]).await,
                ["/radio-3/radio.mp3", "/radio-2/mobile.mp3"]
            );
            assert_eq!(saved.mounts.len(), 4);
            assert_eq!(job.monitor.counts().mounts, 4);
            assert_eq!(snapshot().await, before);
        })
        .await;
    }

    #[tokio::test]
    async fn players_find_a_station_by_its_short_name() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            for expected in ["zolw", "zolw-2"] {
                let mut owl = station(1, "Radio Żółw");
                owl.short_name = "zolw".into();
                let (job, _) = import(&db.pool, user, source(vec![owl], Vec::new()), &Files::default(), |_| {}).await;
                let slug: String = sqlx::query_scalar("SELECT slug FROM stations WHERE id = $1")
                    .bind(job.station_ids[&1])
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
                assert_eq!(slug, expected);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn mounts_get_the_nearest_format_and_one_default() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let relay = Mount {
                is_default: true,
                has_auto_dj: false,
                ..mount(1, "/relay", "mp3", 128)
            };
            // Icecast answers /admin/ itself.
            let mut odd = station(1, "Admin");
            odd.unsupported = Unsupported {
                remote_relays: 2,
                audio_processing: Some("nrj".into()),
                ..Unsupported::default()
            };
            odd.mounts = vec![
                relay.clone(),
                Mount {
                    has_intro: true,
                    ..mount(2, "/hi.ogg", "ogg", 100)
                },
                Mount {
                    is_default: true,
                    is_public: true,
                    ..mount(3, "/opus", "opus", 96)
                },
                // AzuraCast allows a path twice, and two defaults.
                Mount {
                    is_default: true,
                    ..mount(4, "/opus", "flac", 900)
                },
                mount(5, "/what?", "wma", 128),
            ];
            let mut relayed = station(2, "Relayed");
            relayed.mounts = vec![relay];
            let source = source(vec![odd, relayed, station(3, "Silent")], Vec::new());
            let (job, saved) = import(&db.pool, user, source, &Files::default(), |_| {}).await;

            let mounts = mounts::repository::find_by_station(&db.pool, job.station_ids[&1]).await.unwrap();
            let found: Vec<_> = mounts
                .iter()
                .map(|mount| {
                    (
                        mount.path.as_str(),
                        mount.format,
                        mount.bitrate_kbps,
                        mount.sample_rate,
                        mount.is_default,
                    )
                })
                .collect();
            let expected = [
                ("/admin-2/hi.ogg", AudioFormat::Vorbis, 96, 44_100, false),
                ("/admin-2/opus", AudioFormat::Opus, 96, 48_000, true),
                ("/admin-3/opus", AudioFormat::Flac, 128, 44_100, false),
                ("/admin-2/what-", AudioFormat::Mp3, 128, 44_100, false),
            ];
            assert_eq!(found, expected);
            assert!(mounts[1].is_public && !mounts[0].is_public);
            assert_eq!(saved.mounts[&3], mounts[1].id);
            assert_eq!(noted(&job, NoticeCode::MountChanged), named(&["/admin-2/hi.ogg", "/admin-2/what-"]));
            assert_eq!(noted(&job, NoticeCode::MountIntros), [(None, Some(1))]);
            assert_eq!(noted(&job, NoticeCode::RemoteRelays), [(None, Some(3)), (None, Some(1))]);
            assert_eq!(noted(&job, NoticeCode::AudioProcessing), named(&["nrj"]));
            assert_eq!(paths(&db.pool, job.station_ids[&2]).await, ["/relayed/radio.mp3"]);
            assert_eq!(paths(&db.pool, job.station_ids[&3]).await, ["/silent/radio.mp3"]);
        })
        .await;
    }

    #[tokio::test]
    async fn settings_are_taken_over_only_when_chosen() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let playback = |crossfade, crossfade_seconds, has_auto_cue| Playback {
                crossfade,
                crossfade_seconds,
                has_auto_cue,
                ..Playback::default()
            };
            let mut stations = vec![station(1, "Fades"), station(2, "Cuts"), station(3, "Cues"), station(4, "Left out")];
            stations[0].playback = playback(Crossfade::Smart, 3.5, false);
            stations[1].playback = playback(Crossfade::Off, 2.0, false);
            stations[2].playback = playback(Crossfade::Off, 2.0, true);
            stations[3].playback = playback(Crossfade::Off, 2.0, false);
            for (station, (preset, target)) in stations.iter_mut().zip([
                ("youtube", None),
                ("ebu_r128", Some(-40.0)),
                ("later", Some(-18.0)),
                ("youtube", None),
            ]) {
                station.master_me = Some(MasterMe {
                    preset: preset.into(),
                    target,
                    includes_live: preset == "ebu_r128",
                });
                station.live = Live {
                    enabled: true,
                    buffer_seconds: 60,
                    record: true,
                    record_format: "ogg".into(),
                    record_bitrate: 100,
                };
            }
            let (job, _) = import(&db.pool, user, source(stations, Vec::new()), &Files::default(), |choice| {
                choice.settings = choice.id != 4;
            })
            .await;

            let rows: Vec<(String, i32)> = sqlx::query_as("SELECT transition_mode, default_fade_ms FROM stations ORDER BY created_at")
                .fetch_all(&db.pool)
                .await
                .unwrap();
            let expected = [("crossfade", 3500), ("off", 3000), ("autocue", 3000), ("autocue", 3000)];
            assert_eq!(rows, expected.map(|(mode, fade)| (mode.to_owned(), fade)));
            let live = live::repository::load_settings(&db.pool, job.station_ids[&1]).await.unwrap();
            live.validate().unwrap();
            let expected = LiveSettings {
                enabled: true,
                buffer_ms: 30_000,
                record: true,
                record_format: AudioFormat::Vorbis,
                record_bitrate_kbps: 96,
                ..LiveSettings::default()
            };
            assert_eq!(live, expected);
            let (settings, auto_dj): (i64, i64) =
                sqlx::query_as("SELECT (SELECT COUNT(*) FROM station_live_settings), (SELECT COUNT(*) FROM station_auto_fill)")
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
            assert_eq!((settings, auto_dj), (3, 4));
            let mastering: Vec<(String, Option<bool>, Option<String>, Option<String>, f32)> = sqlx::query_as(
                "SELECT s.name, m.enabled, m.preset, m.scope, s.loudness_target
                 FROM stations s LEFT JOIN station_master_me m ON m.station_id = s.id ORDER BY s.created_at",
            )
            .fetch_all(&db.pool)
            .await
            .unwrap();
            let on =
                |name: &str, preset: &str, target| (name.to_owned(), Some(true), Some(preset.to_owned()), Some("all".to_owned()), target);
            let expected = [
                on("Fades", "youtube", -14.0),
                on("Cuts", "ebu_r128", -30.0),
                on("Cues", "music_general", -18.0),
                ("Left out".to_owned(), None, None, None, -16.0),
            ];
            assert_eq!(mastering, expected);
            assert_eq!(noted(&job, NoticeCode::MasteringLive), [(None, None), (None, None)]);
        })
        .await;
    }

    #[tokio::test]
    async fn the_library_has_the_songs_of_its_storage_by_path() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let songs: Vec<Uuid> = sqlx::query_scalar(
                "INSERT INTO songs (title, duration, file_path)
                 SELECT title, 180, title FROM unnest(ARRAY['a', 'b', 'c']) title RETURNING id",
            )
            .fetch_all(&db.pool)
            .await
            .unwrap();
            let mut media = vec![media(1, "z.mp3"), media(2, "a.mp3"), media(3, "m.mp3"), media(4, "b.mp3")];
            media[3].storage_id = 99;
            let files = Files {
                // The first two files are the same song.
                songs: HashMap::from([(1, songs[0]), (2, songs[0]), (3, songs[1]), (4, songs[2])]),
                ..Files::default()
            };
            let (job, _) = import(&db.pool, user, source(vec![station(1, "Radio")], media), &files, |_| {}).await;
            let library: Vec<Uuid> = sqlx::query_scalar("SELECT song_id FROM station_songs WHERE station_id = $1 ORDER BY position")
                .bind(job.station_ids[&1])
                .fetch_all(&db.pool)
                .await
                .unwrap();
            assert_eq!(library, [songs[0], songs[1]]);
        })
        .await;
    }

    fn time(hour: u32, minute: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
    }

    fn slot(start: NaiveTime, end: NaiveTime, days: &[i16]) -> ScheduleItem {
        ScheduleItem {
            start,
            end,
            start_date: None,
            end_date: None,
            days: days.to_vec(),
            loop_once: false,
            restarts: false,
            only_in_groups: false,
        }
    }

    fn streamer(id: i64, username: &str, password_hash: &str) -> Streamer {
        Streamer {
            id,
            username: username.into(),
            password_hash: password_hash.into(),
            display_name: String::new(),
            comments: String::new(),
            is_active: true,
            enforce_schedule: false,
            schedule: Vec::new(),
        }
    }

    #[tokio::test]
    async fn djs_keep_their_passwords_and_weekly_slots() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let today = Local::now().date_naive();
            let mut ania = streamer(1, "ania", ARGON2);
            ania.display_name = "DJ Ania".into();
            ania.comments = "nights\nonly\0".into();
            ania.enforce_schedule = true;
            ania.schedule = vec![
                slot(time(22, 0), time(2, 0), &[4, 6]),
                ScheduleItem {
                    start_date: Some(today),
                    ..slot(time(23, 30), time(23, 30), &[0])
                },
            ];
            let mut expired = streamer(2, "expired", BCRYPT);
            expired.enforce_schedule = true;
            expired.schedule = vec![ScheduleItem {
                end_date: today.pred_opt(),
                ..slot(time(8, 0), time(10, 0), &[])
            }];
            let mut inactive = streamer(5, "inactive", BCRYPT);
            inactive.is_active = false;
            inactive.schedule = vec![slot(time(8, 0), time(10, 0), &[])];
            let mut radio = station(1, "Radio");
            radio.streamers = vec![
                ania,
                expired,
                streamer(3, "md5", "$1$abcdefgh$0123456789012345678901"),
                streamer(4, "none", ""),
                inactive,
                streamer(6, "ania", BCRYPT),
            ];
            let (job, saved) = import(&db.pool, user, source(vec![radio], Vec::new()), &Files::default(), |_| {}).await;

            let djs = live::repository::find_streamers(&db.pool, job.station_ids[&1]).await.unwrap();
            let found: Vec<_> = djs
                .iter()
                .map(|dj| (dj.username.as_str(), dj.is_active, dj.enforce_schedule))
                .collect();
            let expected = [
                ("ania", true, true),
                ("expired", true, true),
                ("inactive", false, false),
                ("md5", false, false),
                ("none", false, false),
            ];
            assert_eq!(found, expected);
            assert_eq!(
                (djs[0].display_name.as_str(), djs[0].comments.as_str()),
                ("DJ Ania", "nights\nonly")
            );
            let entry = |day_of_week, start_time, end_time| ScheduleEntry {
                day_of_week,
                start_time,
                end_time,
            };
            let slots = [
                entry(0, time(23, 30), time(0, 30)),
                entry(4, time(22, 0), time(2, 0)),
                entry(6, time(22, 0), time(2, 0)),
            ];
            assert_eq!(djs[0].schedule, slots);
            assert!(djs[1].schedule.is_empty());
            assert_eq!(djs[2].schedule.len(), 7);
            let hashes: Vec<String> = sqlx::query_scalar("SELECT password_hash FROM station_streamers ORDER BY username")
                .fetch_all(&db.pool)
                .await
                .unwrap();
            assert_eq!(hashes, [ARGON2, BCRYPT, BCRYPT, NO_PASSWORD, NO_PASSWORD]);
            assert_eq!(noted(&job, NoticeCode::StreamerPassword), named(&["md5", "none"]));
            assert_eq!(noted(&job, NoticeCode::ScheduleDatesDropped), named(&["ania"]));
            assert_eq!(saved.streamers[&1], djs[0].id);
            assert!(!saved.streamers.contains_key(&6));
            assert_eq!(job.monitor.counts().streamers, 5);
        })
        .await;
    }

    #[tokio::test]
    async fn past_shows_come_with_and_without_their_djs() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let start = |hour| Utc.with_ymd_and_hms(2026, 11, 20, hour, 0, 0).unwrap();
            let broadcast = |id, hour, ended_at, recording_path: Option<&str>| Broadcast {
                id,
                streamer_id: Some(1),
                started_at: start(hour),
                ended_at,
                recording_path: recording_path.map(str::to_owned),
            };
            let recording = |name: &str, duration_ms| StoredRecording {
                path: Some(name.to_owned()),
                format: AudioFormat::Vorbis,
                bytes: 1234,
                error: None,
                duration_ms,
            };
            let build = |name: &str| {
                let mut radio = station(1, name);
                radio.streamers = vec![Streamer {
                    display_name: "DJ Ania".into(),
                    ..streamer(1, "ania", BCRYPT)
                }];
                radio.broadcasts = vec![
                    broadcast(1, 1, Some(start(2)), Some("ania/1.ogg")),
                    broadcast(2, 2, Some(start(3)), Some("ania/gone.ogg")),
                    broadcast(3, 3, Some(start(4)), None),
                    broadcast(4, 4, None, Some("ania/4.ogg")),
                    broadcast(5, 5, None, None),
                    broadcast(6, 6, None, Some("ania/6.ogg")),
                    // Its file was left out.
                    broadcast(7, 7, None, Some("ania/old.ogg")),
                ];
                source(vec![radio], Vec::new())
            };
            let files = Files {
                recordings: HashMap::from([
                    (1, recording("1.ogg", Some(3_600_000))),
                    (4, recording("4.ogg", Some(60_000))),
                    (6, recording("6.ogg", None)),
                ]),
                ..Files::default()
            };
            for with_djs in [true, false] {
                let source = build(if with_djs { "With" } else { "Without" });
                let (job, saved) = import(&db.pool, user, source, &files, |choice| choice.streamers = with_djs).await;
                let shows = live::repository::find_broadcasts(&db.pool, job.station_ids[&1], None, None, 50, 0)
                    .await
                    .unwrap();
                let ends: Vec<_> = shows.iter().rev().map(|show| (show.started_at, show.ended_at.unwrap())).collect();
                let expected = [
                    (start(1), start(2)),
                    (start(2), start(3)),
                    (start(3), start(4)),
                    (start(4), start(4) + TimeDelta::minutes(1)),
                    (start(6), start(6)),
                    (start(7), start(7)),
                ];
                assert_eq!(ends, expected);
                for show in &shows {
                    assert_eq!(show.streamer_name, "DJ Ania");
                    assert_eq!(show.streamer_id, saved.streamers.get(&1).copied());
                    assert_eq!(show.streamer_id.is_some(), with_djs);
                    assert!(show.recording_clean);
                }
                let recorded: Vec<bool> = shows.iter().rev().map(|show| show.recording.is_some()).collect();
                assert_eq!(recorded, [true, false, false, true, true, false]);
                let first = shows.last().unwrap().recording.as_ref().unwrap();
                assert!(first.available);
                assert_eq!(
                    (first.format, first.bytes, first.duration_ms),
                    (AudioFormat::Vorbis, 1234, Some(3_600_000))
                );
                assert_eq!(job.monitor.counts().recordings, 3);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn webhooks_of_known_services_are_translated() {
        run_with_test_db(async |db| {
            let user = administrator(&db.pool).await;
            let webhook = |name: &str, kind: &str, triggers: &[&str], config: Value| Webhook {
                name: name.into(),
                kind: kind.into(),
                enabled: true,
                triggers: triggers.iter().map(|trigger| (*trigger).to_owned()).collect(),
                config,
            };
            let mut radio = station(1, "Radio");
            radio.webhooks = vec![
                webhook(
                    "a",
                    "generic",
                    &[],
                    json!({ "webhook_url": "http://192.168.1.5/hook", "basic_auth_username": "" }),
                ),
                webhook(
                    "b",
                    "generic",
                    &["live_connect"],
                    json!({ "webhook_url": "https://example.com/", "basic_auth_username": "me", "basic_auth_password": "pw" }),
                ),
                webhook(
                    "c",
                    "discord",
                    &["song_changed", "song_changed_live", "listener_lost", "live_disconnect"],
                    json!({ "webhook_url": "https://discord.com/api/webhooks/1/abc", "content": "Now: {{ now_playing.song.text }}" }),
                ),
                webhook(
                    "d",
                    "telegram",
                    &["station_online", "station_offline"],
                    json!({ "bot_token": "123:ABC", "chat_id": -100, "text": "" }),
                ),
                webhook(
                    "e",
                    "telegram",
                    &[],
                    json!({ "bot_token": "123:ABC", "chat_id": "@a", "api": "https://bots.example" }),
                ),
                webhook(
                    "f",
                    "tunein",
                    &[],
                    json!({ "partner_id": 7, "partner_key": "key", "station_id": "S123" }),
                ),
                webhook("g", "mastodon", &["song_changed"], json!([])),
                webhook("", "discord", &[], json!({})),
            ];
            let (job, _) = import(&db.pool, user, source(vec![radio], Vec::new()), &Files::default(), |_| {}).await;

            let mut rows: Vec<(String, String, bool, Vec<String>, Value, String)> = sqlx::query_as(
                "SELECT name, kind, enabled, events, config, message FROM webhooks
                 WHERE station_id = $1 AND allow_private_targets ORDER BY name",
            )
            .bind(job.station_ids[&1])
            .fetch_all(&db.pool)
            .await
            .unwrap();
            for row in &mut rows {
                row.3.sort_unstable();
            }
            let found: Vec<_> = rows
                .iter()
                .map(|(name, kind, enabled, events, config, message)| {
                    let events = events.join(" ");
                    (name.as_str(), kind.as_str(), *enabled, events, config.clone(), message.as_str())
                })
                .collect();
            let row = |name, kind, enabled, events: &str, config| (name, kind, enabled, events.to_owned(), config, "");
            let expected = [
                row("a", "generic", true, "song.changed", json!({ "url": "http://192.168.1.5/hook" })),
                row("b", "generic", false, "live.started", json!({ "url": "https://example.com/" })),
                row(
                    "c",
                    "discord",
                    true,
                    "listeners.changed live.ended song.changed",
                    json!({ "url": "https://discord.com/api/webhooks/1/abc" }),
                ),
                row(
                    "d",
                    "telegram",
                    true,
                    "station.started station.stopped",
                    json!({ "chat_id": "-100", "token": "123:ABC" }),
                ),
                row(
                    "f",
                    "tunein",
                    true,
                    "song.changed",
                    json!({ "partner_id": "7", "partner_key": "key", "station_key_id": "s123" }),
                ),
            ];
            assert_eq!(found, expected);
            assert_eq!(noted(&job, NoticeCode::WebhookBasicAuth), named(&["b"]));
            assert_eq!(noted(&job, NoticeCode::WebhookMessage), named(&["c"]));
            assert_eq!(noted(&job, NoticeCode::WebhookUnsupported), named(&["e", "g"]));
            assert_eq!(noted(&job, NoticeCode::WebhookInvalid), named(&["discord"]));
            assert_eq!(job.monitor.counts().webhooks, 5);
        })
        .await;
    }

    #[tokio::test]
    async fn songs_deleted_meanwhile_are_left_out_and_the_others_stay() {
        run_with_test_db(async |db| {
            let kept: Uuid = sqlx::query_scalar("INSERT INTO songs (title, file_path) VALUES ('Song', 'song.mp3') RETURNING id")
                .fetch_one(&db.pool)
                .await
                .unwrap();
            let mut files = Files {
                songs: HashMap::from([(1, Uuid::new_v4()), (2, kept), (3, kept)]),
                ..Files::default()
            };
            let mut tx = db.pool.begin().await.unwrap();
            keep_songs(&mut tx, &mut files).await.unwrap();
            assert_eq!(files.songs, HashMap::from([(2, kept), (3, kept)]));
            let deletable: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM songs FOR UPDATE SKIP LOCKED")
                .fetch_all(&db.pool)
                .await
                .unwrap();
            assert!(deletable.is_empty(), "the song can be deleted before the import is saved");
        })
        .await;
    }

    #[test]
    fn strange_texts_fit_their_columns() {
        assert_eq!(one_line(" a\nb\0 ", 10), "a b");
        assert_eq!(one_line("ab cd", 3), "ab");
        assert_eq!(path_part("//a/../b?.mp3/", 100), "a/b-.mp3");
        assert_eq!(path_part("żż", 3), "ż");
        // Longest parts with a number.
        let path = format!(
            "/{}-10000/{}",
            path_part(&"ż".repeat(100), MAX_SHORT_NAME_BYTES),
            path_part(&"ż".repeat(100), MAX_MOUNT_BYTES)
        );
        assert!(validate_path(&path).is_ok());
    }
}
