use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use super::models::{Broadcast, LiveSettings, Recording, SaveLiveSettings, ScheduleEntry, ShowKind, Streamer};
use super::recordings::is_interruption;
use crate::broadcast::format::AudioFormat;
use crate::errors::{AppError, DbResult};

/// Ends the name of a recording that is still being written.
pub(crate) const PARTIAL_SUFFIX: &str = ".part";

const SETTINGS_COLUMNS: &str = "enabled, buffer_ms, transition_before, transition_before_ms, transition_after, transition_after_ms, \
                                record, record_format, record_bitrate_kbps, dj_jingles";

pub async fn load_settings(db: &PgPool, station_id: Uuid) -> Result<LiveSettings, AppError> {
    sqlx::query_as(&format!(
        "SELECT {SETTINGS_COLUMNS} FROM station_live_settings WHERE station_id = $1"
    ))
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to load live settings")
    .map(Option::unwrap_or_default)
}

/// `dj_jingles` keeps its value when it is not given.
pub async fn save_settings(db: impl PgExecutor<'_>, station_id: Uuid, request: &SaveLiveSettings) -> Result<(), AppError> {
    let settings = &request.settings;
    sqlx::query(&format!(
        "INSERT INTO station_live_settings (station_id, {SETTINGS_COLUMNS}) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, COALESCE($11, true)) \
         ON CONFLICT (station_id) DO UPDATE SET (updated_at, {SETTINGS_COLUMNS}) = \
             (NOW(), $2, $3, $4, $5, $6, $7, $8, $9, $10, COALESCE($11, station_live_settings.dj_jingles))"
    ))
    .bind(station_id)
    .bind(settings.enabled)
    .bind(settings.buffer_ms)
    .bind(settings.transition_before)
    .bind(settings.transition_before_ms)
    .bind(settings.transition_after)
    .bind(settings.transition_after_ms)
    .bind(settings.record)
    .bind(settings.record_format)
    .bind(settings.record_bitrate_kbps)
    .bind(request.dj_jingles)
    .execute(db)
    .await
    .db_error("failed to save live settings")?;
    Ok(())
}

/// The mount DJs type in: the slug, or the id when the slug is empty or
/// shared with another station.
pub async fn connection_mount(db: &PgPool, station_id: Uuid) -> Result<String, AppError> {
    let slug: Option<String> = sqlx::query_scalar(
        "SELECT CASE WHEN slug = '' OR EXISTS (SELECT 1 FROM stations other WHERE other.slug = s.slug AND other.id <> s.id) \
                THEN s.id::text ELSE slug END \
         FROM stations s WHERE id = $1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to load the live mount")?;
    slug.map(|slug| format!("/{slug}"))
        .ok_or_else(|| AppError::not_found("Station not found".into()))
}

pub async fn station_exists(db: &PgPool, station_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM stations WHERE id = $1)")
        .bind(station_id)
        .fetch_one(db)
        .await
        .db_error("failed to look up a station")
}

const STREAMERS: &str = "SELECT id, username, display_name, comments, is_active, enforce_schedule, record_clean, tracklist, created_at, \
                         (SELECT MAX(started_at) FROM live_broadcasts b WHERE b.streamer_id = s.id) AS last_broadcast_at \
                         FROM station_streamers s";

pub async fn find_streamers(db: &PgPool, station_id: Uuid) -> Result<Vec<Streamer>, AppError> {
    let mut streamers: Vec<Streamer> = sqlx::query_as(&format!("{STREAMERS} WHERE station_id = $1 ORDER BY LOWER(username), username"))
        .bind(station_id)
        .fetch_all(db)
        .await
        .db_error("failed to list DJ accounts")?;
    #[derive(sqlx::FromRow)]
    struct Row {
        streamer_id: Uuid,
        #[sqlx(flatten)]
        entry: ScheduleEntry,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT e.streamer_id, e.day_of_week, e.start_time, e.end_time \
         FROM station_streamer_schedules e JOIN station_streamers s ON s.id = e.streamer_id \
         WHERE s.station_id = $1 ORDER BY e.day_of_week, e.start_time",
    )
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to list DJ schedules")?;
    let mut schedules: HashMap<Uuid, Vec<ScheduleEntry>> = HashMap::new();
    for row in rows {
        schedules.entry(row.streamer_id).or_default().push(row.entry);
    }
    for streamer in &mut streamers {
        streamer.schedule = schedules.remove(&streamer.id).unwrap_or_default();
    }
    Ok(streamers)
}

pub async fn find_streamer(db: &PgPool, station_id: Uuid, id: Uuid) -> Result<Option<Streamer>, AppError> {
    let streamer: Option<Streamer> = sqlx::query_as(&format!("{STREAMERS} WHERE station_id = $1 AND id = $2"))
        .bind(station_id)
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to load a DJ account")?;
    let Some(mut streamer) = streamer else {
        return Ok(None);
    };
    streamer.schedule = find_schedule(db, id).await?;
    Ok(Some(streamer))
}

pub(super) async fn find_schedule(db: &PgPool, streamer_id: Uuid) -> Result<Vec<ScheduleEntry>, AppError> {
    sqlx::query_as(
        "SELECT day_of_week, start_time, end_time FROM station_streamer_schedules WHERE streamer_id = $1 ORDER BY day_of_week, start_time",
    )
    .bind(streamer_id)
    .fetch_all(db)
    .await
    .db_error("failed to load a DJ schedule")
}

/// The values of an account to write. `None` keeps what is stored.
pub struct StreamerChanges<'a> {
    pub username: Option<&'a str>,
    pub password_hash: Option<&'a str>,
    pub display_name: Option<&'a str>,
    pub comments: Option<&'a str>,
    pub is_active: Option<bool>,
    pub enforce_schedule: Option<bool>,
    pub record_clean: Option<bool>,
    pub tracklist: Option<bool>,
    pub schedule: Option<&'a [ScheduleEntry]>,
}

fn username_taken(error: sqlx::Error) -> AppError {
    match error.as_database_error() {
        Some(cause) if cause.is_unique_violation() => {
            AppError::conflict("This station already has a DJ with this username".into()).with_code("STREAMER_USERNAME_TAKEN")
        }
        _ => Err::<(), _>(error).db_error("failed to save a DJ account").unwrap_err(),
    }
}

/// `changes` must contain a username and a password.
pub async fn insert_streamer(db: &PgPool, station_id: Uuid, changes: &StreamerChanges<'_>) -> Result<Uuid, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin saving a DJ account")?;
    let id = insert_streamer_in(&mut tx, station_id, changes).await?;
    tx.commit().await.db_error("failed to save a DJ account")?;
    Ok(id)
}

/// [`insert_streamer`] for a transaction of the caller. A username that is
/// taken makes the transaction unusable.
pub(crate) async fn insert_streamer_in(conn: &mut PgConnection, station_id: Uuid, changes: &StreamerChanges<'_>) -> Result<Uuid, AppError> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO station_streamers \
             (station_id, username, password_hash, display_name, comments, is_active, enforce_schedule, record_clean, tracklist) \
         VALUES ($1, $2, $3, COALESCE($4, ''), COALESCE($5, ''), COALESCE($6, true), COALESCE($7, false), COALESCE($8, true), \
                 COALESCE($9, false)) RETURNING id",
    )
    .bind(station_id)
    .bind(changes.username)
    .bind(changes.password_hash)
    .bind(changes.display_name)
    .bind(changes.comments)
    .bind(changes.is_active)
    .bind(changes.enforce_schedule)
    .bind(changes.record_clean)
    .bind(changes.tracklist)
    .fetch_one(&mut *conn)
    .await
    .map_err(username_taken)?;
    insert_schedule(conn, id, changes.schedule.unwrap_or_default()).await?;
    Ok(id)
}

/// `false` when the station has no such account.
pub async fn update_streamer(db: &PgPool, station_id: Uuid, id: Uuid, changes: &StreamerChanges<'_>) -> Result<bool, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin saving a DJ account")?;
    let updated = sqlx::query(
        "UPDATE station_streamers SET username = COALESCE($3, username), password_hash = COALESCE($4, password_hash), \
         display_name = COALESCE($5, display_name), comments = COALESCE($6, comments), is_active = COALESCE($7, is_active), \
         enforce_schedule = COALESCE($8, enforce_schedule), record_clean = COALESCE($9, record_clean), \
         tracklist = COALESCE($10, tracklist), updated_at = NOW() \
         WHERE station_id = $1 AND id = $2",
    )
    .bind(station_id)
    .bind(id)
    .bind(changes.username)
    .bind(changes.password_hash)
    .bind(changes.display_name)
    .bind(changes.comments)
    .bind(changes.is_active)
    .bind(changes.enforce_schedule)
    .bind(changes.record_clean)
    .bind(changes.tracklist)
    .execute(&mut *tx)
    .await
    .map_err(username_taken)?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    if changes.password_hash.is_some() || changes.is_active == Some(false) {
        sqlx::query("DELETE FROM station_streamer_sessions WHERE streamer_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .db_error("failed to sign a DJ out")?;
    }
    if let Some(schedule) = changes.schedule {
        sqlx::query("DELETE FROM station_streamer_schedules WHERE streamer_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .db_error("failed to replace a DJ schedule")?;
        insert_schedule(&mut tx, id, schedule).await?;
    }
    tx.commit().await.db_error("failed to save a DJ account")?;
    Ok(true)
}

async fn insert_schedule(conn: &mut PgConnection, streamer_id: Uuid, schedule: &[ScheduleEntry]) -> Result<(), AppError> {
    if schedule.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO station_streamer_schedules (streamer_id, day_of_week, start_time, end_time) \
         SELECT $1, * FROM UNNEST($2::smallint[], $3::time[], $4::time[])",
    )
    .bind(streamer_id)
    .bind(schedule.iter().map(|entry| entry.day_of_week).collect::<Vec<_>>())
    .bind(schedule.iter().map(|entry| entry.start_time).collect::<Vec<_>>())
    .bind(schedule.iter().map(|entry| entry.end_time).collect::<Vec<_>>())
    .execute(conn)
    .await
    .db_error("failed to save a DJ schedule")?;
    Ok(())
}

pub async fn delete_streamer(db: &PgPool, station_id: Uuid, id: Uuid) -> Result<bool, AppError> {
    sqlx::query("DELETE FROM station_streamers WHERE station_id = $1 AND id = $2")
        .bind(station_id)
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to delete a DJ account")
        .map(|result| result.rows_affected() > 0)
}

/// What is needed to check a password.
#[derive(sqlx::FromRow)]
pub(super) struct Login {
    pub streamer_id: Uuid,
    pub station_id: Uuid,
    pub password_hash: String,
}

/// Finds the account by the station's slug or id and the DJ's name. Slugs are
/// not unique; the oldest station that has such a DJ wins.
pub(super) async fn find_login(db: &PgPool, station: &str, username: &str) -> Result<Option<Login>, AppError> {
    sqlx::query_as(
        "SELECT d.id AS streamer_id, d.station_id, d.password_hash \
         FROM station_streamers d JOIN stations s ON s.id = d.station_id \
         WHERE d.username = $1 AND (s.id = $2 OR ($2 IS NULL AND s.slug = $3)) \
         ORDER BY s.created_at, s.id LIMIT 1",
    )
    .bind(username)
    .bind(Uuid::parse_str(station).ok())
    .bind(station)
    .fetch_optional(db)
    .await
    .db_error("failed to look up a DJ login")
}

/// Stores the same password in another way, unless it was changed since
/// `login` was loaded; `false` then. Sessions go on.
pub(super) async fn replace_password_hash(db: &PgPool, login: &Login, password_hash: &str) -> Result<bool, AppError> {
    let result = sqlx::query("UPDATE station_streamers SET password_hash = $3 WHERE id = $1 AND password_hash = $2")
        .bind(login.streamer_id)
        .bind(&login.password_hash)
        .bind(password_hash)
        .execute(db)
        .await
        .db_error("failed to replace the password hash of a DJ")?;
    Ok(result.rows_affected() > 0)
}

/// A DJ account with everything that decides whether and how it goes on air.
#[derive(Clone)]
pub(super) struct Dj {
    pub id: Uuid,
    pub station_id: Uuid,
    /// The display name, or the username without one.
    pub name: String,
    /// Tells whether the password is still the one that was checked.
    pub password_hash: String,
    pub is_active: bool,
    pub enforce_schedule: bool,
    pub schedule: Vec<ScheduleEntry>,
    pub settings: LiveSettings,
}

pub(super) async fn find_dj(db: &PgPool, id: Uuid) -> Result<Option<Dj>, AppError> {
    let row: Option<(Uuid, String, String, bool, bool)> = sqlx::query_as(
        "SELECT station_id, COALESCE(NULLIF(display_name, ''), username), password_hash, is_active, enforce_schedule \
         FROM station_streamers WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .db_error("failed to load a DJ")?;
    let Some((station_id, name, password_hash, is_active, enforce_schedule)) = row else {
        return Ok(None);
    };
    Ok(Some(Dj {
        id,
        station_id,
        name,
        password_hash,
        is_active,
        enforce_schedule,
        schedule: if enforce_schedule {
            find_schedule(db, id).await?
        } else {
            Vec::new()
        },
        settings: load_settings(db, station_id).await?,
    }))
}

/// The station of the DJ that [`find_login`] would find, for the activity log.
pub(crate) async fn find_login_station(db: &PgPool, station: &str, username: &str) -> Result<Option<Uuid>, AppError> {
    Ok(find_login(db, station, username).await?.map(|login| login.station_id))
}

/// A DJ account as its owner sees it on the DJ page.
#[derive(Debug, sqlx::FromRow)]
pub(super) struct Account {
    pub id: Uuid,
    pub station_id: Uuid,
    pub station_name: String,
    pub username: String,
    /// The display name, or the username without one.
    pub name: String,
    pub is_active: bool,
    pub enforce_schedule: bool,
}

const ACCOUNTS: &str = "SELECT d.id, d.station_id, s.name AS station_name, d.username, \
                               COALESCE(NULLIF(d.display_name, ''), d.username) AS name, d.is_active, d.enforce_schedule \
                        FROM station_streamers d JOIN stations s ON s.id = d.station_id";

pub(super) async fn find_account(db: &PgPool, id: Uuid) -> Result<Option<Account>, AppError> {
    sqlx::query_as(&format!("{ACCOUNTS} WHERE d.id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to load a DJ account")
}

/// The account a session belongs to, as long as both are good.
pub(super) async fn find_signed_in(db: &PgPool, session_id: Uuid) -> Result<Option<Account>, AppError> {
    sqlx::query_as(&format!(
        "{ACCOUNTS} JOIN station_streamer_sessions t ON t.streamer_id = d.id WHERE t.id = $1 AND t.expires_at > NOW() AND d.is_active"
    ))
    .bind(session_id)
    .fetch_optional(db)
    .await
    .db_error("failed to load the session of a DJ")
}

/// Begins a session after the password was compared with `login`. `None` when
/// the account was changed since: such a change ends all sessions, and none may
/// begin behind its back.
pub(super) async fn start_session(db: &PgPool, login: &Login, expires_at: DateTime<Utc>) -> Result<Option<Uuid>, AppError> {
    sqlx::query("DELETE FROM station_streamer_sessions WHERE expires_at <= NOW()")
        .execute(db)
        .await
        .db_error("failed to remove expired sessions of DJs")?;
    // The lock waits for a change that is being saved.
    sqlx::query_scalar(
        "INSERT INTO station_streamer_sessions (streamer_id, expires_at) \
         SELECT id, $3 FROM station_streamers WHERE id = $1 AND password_hash = $2 AND is_active FOR SHARE \
         RETURNING id",
    )
    .bind(login.streamer_id)
    .bind(&login.password_hash)
    .bind(expires_at)
    .fetch_optional(db)
    .await
    .db_error("failed to start a session of a DJ")
}

/// Nothing happens when the session is over already.
pub(super) async fn end_session(db: &PgPool, session_id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM station_streamer_sessions WHERE id = $1")
        .bind(session_id)
        .execute(db)
        .await
        .db_error("failed to end a session of a DJ")?;
    Ok(())
}

/// The public address of the panel, empty when it is not set.
pub(super) async fn public_address(db: &PgPool) -> Result<String, AppError> {
    sqlx::query_scalar("SELECT public_url FROM web_settings WHERE id = 1")
        .fetch_one(db)
        .await
        .db_error("failed to read the public address")
}

/// The id and the beginning of the new broadcast.
pub(super) async fn start_broadcast(db: &PgPool, dj: &Dj) -> Result<(Uuid, DateTime<Utc>), AppError> {
    sqlx::query_as("INSERT INTO live_broadcasts (station_id, streamer_id, streamer_name) VALUES ($1, $2, $3) RETURNING id, started_at")
        .bind(dj.station_id)
        .bind(dj.id)
        .bind(&dj.name)
        .fetch_one(db)
        .await
        .db_error("failed to register a live broadcast")
}

/// Removes a broadcast that was refused before it began.
pub(super) async fn cancel_broadcast(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM live_broadcasts WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to remove a refused broadcast")?;
    Ok(())
}

/// Sets the end of a broadcast that has none yet.
pub(crate) async fn end_broadcast(db: &PgPool, id: Uuid, at: DateTime<Utc>) -> Result<(), AppError> {
    sqlx::query("UPDATE live_broadcasts SET ended_at = GREATEST(started_at, $2) WHERE id = $1 AND ended_at IS NULL")
        .bind(id)
        .bind(at)
        .execute(db)
        .await
        .db_error("failed to end a live broadcast")?;
    Ok(())
}

/// State of a recording as stored with its broadcast. `path` is relative to
/// the recordings directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredRecording {
    pub path: Option<String>,
    pub format: AudioFormat,
    pub bytes: i64,
    pub error: Option<String>,
    /// Length of a finished file.
    pub duration_ms: Option<i64>,
}

pub(crate) async fn save_recording(db: &PgPool, broadcast_id: Uuid, recording: &StoredRecording) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE live_broadcasts SET recording_path = $2, recording_format = $3, recording_bytes = $4, recording_error = $5, \
                recording_ms = $6 WHERE id = $1",
    )
    .bind(broadcast_id)
    .bind(&recording.path)
    .bind(recording.format)
    .bind(recording.bytes)
    .bind(&recording.error)
    .bind(recording.duration_ms)
    .execute(db)
    .await
    .db_error("failed to save the state of a recording")?;
    Ok(())
}

/// A broadcast that was not finished properly, because the server stopped.
#[derive(sqlx::FromRow)]
pub(super) struct Unfinished {
    pub id: Uuid,
    pub recording_path: Option<String>,
    pub recording_format: Option<AudioFormat>,
}

pub(super) async fn find_unfinished(db: &PgPool) -> Result<Vec<Unfinished>, AppError> {
    sqlx::query_as(
        "SELECT id, recording_path, recording_format FROM live_broadcasts \
         WHERE ended_at IS NULL OR right(recording_path, length($1)) = $1",
    )
    .bind(PARTIAL_SUFFIX)
    .fetch_all(db)
    .await
    .db_error("failed to list unfinished broadcasts")
}

/// When something of this broadcast was last known to be on air: the DJ, or
/// for a playlist whatever its station played before the next show began. The
/// history of the previous run must be closed already.
pub(super) async fn last_heard(db: &PgPool, broadcast_id: Uuid) -> Result<Option<DateTime<Utc>>, AppError> {
    sqlx::query_scalar(
        "SELECT MAX(h.ended_at) FROM live_broadcasts b \
         JOIN play_history h ON h.station_id = b.station_id AND h.ended_at >= b.started_at \
              AND CASE b.kind WHEN 'live' THEN h.broadcast_id = b.id \
                  ELSE h.started_at < COALESCE((SELECT MIN(n.started_at) FROM live_broadcasts n \
                                                WHERE n.station_id = b.station_id AND n.started_at > b.started_at), 'infinity') END \
         WHERE b.id = $1",
    )
    .bind(broadcast_id)
    .fetch_one(db)
    .await
    .db_error("failed to find the end of a broadcast")
}

/// Ends the tracks of broadcasts that are over.
pub(super) async fn end_abandoned_tracks(db: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE broadcast_tracks t SET ended_at = GREATEST(t.started_at, b.ended_at) \
         FROM live_broadcasts b WHERE b.id = t.broadcast_id AND t.ended_at IS NULL AND b.ended_at IS NOT NULL",
    )
    .execute(db)
    .await
    .db_error("failed to close abandoned tracks")?;
    Ok(())
}

/// Shows with the number of their tracks.
const BROADCASTS: &str = "SELECT b.*, CASE WHEN b.tracklist \
                              THEN (SELECT COUNT(*) FROM broadcast_tracks t WHERE t.broadcast_id = b.id) END AS track_count \
                          FROM live_broadcasts b";

#[derive(sqlx::FromRow)]
struct BroadcastRow {
    id: Uuid,
    kind: ShowKind,
    playlist_id: Option<Uuid>,
    streamer_id: Option<Uuid>,
    streamer_name: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    recording_path: Option<String>,
    recording_format: Option<AudioFormat>,
    recording_bytes: i64,
    recording_error: Option<String>,
    recording_ms: Option<i64>,
    recording_clean: bool,
    track_count: Option<i64>,
}

impl From<BroadcastRow> for Broadcast {
    fn from(row: BroadcastRow) -> Self {
        let available = row.recording_path.is_some_and(|path| !path.ends_with(PARTIAL_SUFFIX));
        Self {
            id: row.id,
            kind: row.kind,
            playlist_id: row.playlist_id,
            streamer_id: row.streamer_id,
            streamer_name: row.streamer_name,
            started_at: row.started_at,
            ended_at: row.ended_at,
            recording_clean: row.recording_clean,
            track_count: row.track_count,
            recording: row.recording_format.map(|format| Recording {
                format,
                bytes: row.recording_bytes,
                interrupted: is_interruption(row.recording_error.as_deref()),
                error: row.recording_error,
                available,
                duration_ms: row.recording_ms,
            }),
        }
    }
}

pub async fn find_broadcasts(
    db: &PgPool,
    station_id: Uuid,
    streamer_id: Option<Uuid>,
    kind: Option<ShowKind>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Broadcast>, AppError> {
    let rows: Vec<BroadcastRow> = sqlx::query_as(&format!(
        "{BROADCASTS} WHERE b.station_id = $1 AND ($2::uuid IS NULL OR b.streamer_id = $2) AND ($3::text IS NULL OR b.kind = $3) \
         ORDER BY b.started_at DESC, b.id LIMIT $4 OFFSET $5"
    ))
    .bind(station_id)
    .bind(streamer_id)
    .bind(kind)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .db_error("failed to list broadcasts")?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub async fn count_broadcasts(db: &PgPool, station_id: Uuid, streamer_id: Option<Uuid>, kind: Option<ShowKind>) -> Result<i64, AppError> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM live_broadcasts \
         WHERE station_id = $1 AND ($2::uuid IS NULL OR streamer_id = $2) AND ($3::text IS NULL OR kind = $3)",
    )
    .bind(station_id)
    .bind(streamer_id)
    .bind(kind)
    .fetch_one(db)
    .await
    .db_error("failed to count broadcasts")
}

/// Recordings of one DJ that exist or are being made, newest first.
pub(super) async fn find_own_recordings(db: &PgPool, streamer_id: Uuid, limit: i64, offset: i64) -> Result<Vec<Broadcast>, AppError> {
    let rows: Vec<BroadcastRow> = sqlx::query_as(&format!(
        "{BROADCASTS} WHERE b.streamer_id = $1 AND b.recording_path IS NOT NULL \
         ORDER BY b.started_at DESC, b.id LIMIT $2 OFFSET $3"
    ))
    .bind(streamer_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
    .db_error("failed to list the recordings of a DJ")?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub(super) async fn count_own_recordings(db: &PgPool, streamer_id: Uuid) -> Result<i64, AppError> {
    sqlx::query_scalar("SELECT COUNT(*) FROM live_broadcasts WHERE streamer_id = $1 AND recording_path IS NOT NULL")
        .bind(streamer_id)
        .fetch_one(db)
        .await
        .db_error("failed to count the recordings of a DJ")
}

#[derive(sqlx::FromRow)]
pub(super) struct RecordingFile {
    pub recording_path: Option<String>,
    pub recording_format: Option<AudioFormat>,
}

impl RecordingFile {
    pub fn in_progress(&self) -> bool {
        self.recording_path.as_deref().is_some_and(|path| path.ends_with(PARTIAL_SUFFIX))
    }
}

pub(super) async fn find_recording(db: &PgPool, station_id: Uuid, broadcast_id: Uuid) -> Result<Option<RecordingFile>, AppError> {
    sqlx::query_as("SELECT recording_path, recording_format FROM live_broadcasts WHERE station_id = $1 AND id = $2")
        .bind(station_id)
        .bind(broadcast_id)
        .fetch_optional(db)
        .await
        .db_error("failed to look up a recording")
}

/// Like [`find_recording`], for a broadcast of this DJ.
pub(super) async fn find_own_recording(db: &PgPool, streamer_id: Uuid, broadcast_id: Uuid) -> Result<Option<RecordingFile>, AppError> {
    sqlx::query_as("SELECT recording_path, recording_format FROM live_broadcasts WHERE streamer_id = $1 AND id = $2")
        .bind(streamer_id)
        .bind(broadcast_id)
        .fetch_optional(db)
        .await
        .db_error("failed to look up a recording of a DJ")
}

/// Forgets the file and what was wrong with it; the broadcast and the format of
/// its recording stay.
pub(super) async fn clear_recording(db: &PgPool, broadcast_id: Uuid) -> Result<(), AppError> {
    sqlx::query("UPDATE live_broadcasts SET recording_path = NULL, recording_bytes = 0, recording_error = NULL WHERE id = $1")
        .bind(broadcast_id)
        .execute(db)
        .await
        .db_error("failed to clear a recording")?;
    Ok(())
}

/// Finished recordings of broadcasts that ended more than `days` ago.
pub(super) async fn find_expired_recordings(db: &PgPool, days: i32) -> Result<Vec<(Uuid, String)>, AppError> {
    sqlx::query_as(
        "SELECT id, recording_path FROM live_broadcasts \
         WHERE recording_path IS NOT NULL AND right(recording_path, length($2)) <> $2 AND ended_at < NOW() - make_interval(days => $1)",
    )
    .bind(days)
    .bind(PARTIAL_SUFFIX)
    .fetch_all(db)
    .await
    .db_error("failed to list expired recordings")
}
