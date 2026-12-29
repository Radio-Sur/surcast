use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::db::limit_lock_waits;
use crate::errors::{AppError, DbResult};
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::songs::artists::{artists_sql, by_artist_sql};
use crate::stations::models::*;
use crate::streamer::SongInfo;

/// Every column plus the address the station is advertised under.
const STATION_COLUMNS: &str = "s.*, (SELECT m.path FROM station_mounts m WHERE m.station_id = s.id AND m.is_default) AS default_mount";

pub async fn find_all_stations(db: &PgPool) -> Result<Vec<Station>, AppError> {
    sqlx::query_as::<_, Station>(&format!("SELECT {STATION_COLUMNS} FROM stations s ORDER BY s.created_at DESC"))
        .fetch_all(db)
        .await
        .db_error("failed to list stations")
}

pub async fn find_station_by_id(db: &PgPool, id: Uuid) -> Result<Option<Station>, AppError> {
    sqlx::query_as::<_, Station>(&format!("SELECT {STATION_COLUMNS} FROM stations s WHERE s.id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to find station")
}

#[derive(sqlx::FromRow)]
pub struct PlaybackSettings {
    pub transition_mode: String,
    pub default_fade_ms: i32,
    pub autocue_fade_max_ms: i32,
    pub loudness_enabled: bool,
    pub loudness_target: f32,
}

pub async fn find_playback_settings(db: &PgPool, station_id: Uuid) -> Result<Option<PlaybackSettings>, AppError> {
    sqlx::query_as(
        "SELECT transition_mode, default_fade_ms, autocue_fade_max_ms, loudness_enabled, loudness_target FROM stations WHERE id = $1",
    )
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to find station playback settings")
}

pub struct CreateStationParams {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub slug: String,
    /// Path of the default mount, normalized.
    pub mount: String,
    pub prebuffer_bytes: i32,
    pub played_limit: i32,
    pub default_fade_ms: i32,
    pub transition_mode: String,
    pub autocue_fade_max_ms: i32,
    pub created_by: Uuid,
}

pub async fn insert_station(db: &PgPool, params: &CreateStationParams) -> Result<(), AppError> {
    let mut transaction = db.begin().await.db_error("failed to begin station creation")?;
    sqlx::query(
        "INSERT INTO stations (id, name, description, slug, prebuffer_bytes, played_limit, default_fade_ms, transition_mode, autocue_fade_max_ms, created_by) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(params.id)
    .bind(&params.name)
    .bind(&params.description)
    .bind(&params.slug)
    .bind(params.prebuffer_bytes)
    .bind(params.played_limit)
    .bind(params.default_fade_ms)
    .bind(&params.transition_mode)
    .bind(params.autocue_fade_max_ms)
    .bind(params.created_by)
    .execute(&mut *transaction)
    .await
    .db_error("failed to create station")?;

    sqlx::query("INSERT INTO station_auto_fill (station_id) VALUES ($1)")
        .bind(params.id)
        .execute(&mut *transaction)
        .await
        .db_error("failed to create default AutoDJ configuration")?;

    crate::mounts::repository::insert_first(&mut transaction, params.id, &params.mount).await?;

    transaction.commit().await.db_error("failed to create station")?;
    Ok(())
}

/// Takes the queue lock of every station, for changes that can reach into any
/// queue: which ones is only certain once they are locked. Must come before
/// the locks of songs, playlists and stations, because whoever fills a queue
/// has its lock while the foreign keys wait for those. The order keeps two
/// such changes from blocking each other.
///
/// Every station waits until the transaction ends, so its own waits are
/// limited from here on.
pub(crate) async fn lock_all_queues(conn: &mut PgConnection) -> Result<(), AppError> {
    limit_lock_waits(&mut *conn).await?;
    // Sandboxes of demo accounts have a view of this name with one station.
    let stations: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM public.stations ORDER BY id")
        .fetch_all(&mut *conn)
        .await
        .db_error("failed to list stations to lock their queues")?;
    for station_id in stations {
        lock_station_queue(&mut *conn, station_id).await?;
    }
    Ok(())
}

/// Fails like [`delete_station`] while others hold what it has to lock, but
/// changes nothing.
pub(crate) async fn check_station_deletion(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("failed to begin the check of a station deletion")?;
    limit_lock_waits(&mut tx).await?;
    lock_station_queue(&mut tx, id).await?;
    sqlx::query("SELECT 1 FROM stations WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .db_error("failed to lock a station for its deletion")?;
    tx.rollback().await.db_error("failed to end the check of a station deletion")
}

pub async fn delete_station(db: &PgPool, id: Uuid) -> Result<(), AppError> {
    let mut tx = db.begin().await.db_error("failed to begin station deletion")?;
    limit_lock_waits(&mut tx).await?;
    lock_station_queue(&mut tx, id).await?;
    sqlx::query("DELETE FROM stations WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .db_error("failed to delete station")?;
    tx.commit().await.db_error("failed to commit station deletion")
}

pub struct UpdateStationParams {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub slug: String,
    pub prebuffer_bytes: i32,
    pub played_limit: i32,
    pub default_fade_ms: i32,
    pub transition_mode: String,
    pub autocue_fade_max_ms: i32,
    pub loudness_enabled: bool,
    pub loudness_target: f32,
}

/// Persists the user's desired lifecycle state. Fails with `NotFound` when
/// the station does not exist, so command endpoints keep their 404
/// semantics even for raw UUID paths.
pub async fn set_station_started(db: &PgPool, id: Uuid, started: bool) -> Result<(), AppError> {
    let result = sqlx::query("UPDATE stations SET is_started = $1, updated_at = NOW() WHERE id = $2")
        .bind(started)
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to update station desired state")?;
    if result.rows_affected() == 0 {
        return Err(AppError::not_found("Station not found".into()));
    }
    Ok(())
}

/// Stations the user wants broadcasting; used by the startup restore.
pub async fn find_started_stations(db: &PgPool) -> Result<Vec<Station>, AppError> {
    sqlx::query_as::<_, Station>(&format!(
        "SELECT {STATION_COLUMNS} FROM stations s WHERE s.is_started = TRUE ORDER BY s.name"
    ))
    .fetch_all(db)
    .await
    .db_error("failed to list started stations")
}

/// The current desired state of one station (`None` when the row no longer
/// exists); the startup restore re-checks it under the per-station lifecycle
/// lock, because its earlier snapshot may be stale.
pub async fn find_station_started(db: &PgPool, id: Uuid) -> Result<Option<bool>, AppError> {
    sqlx::query_scalar("SELECT is_started FROM stations WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to read station desired state")
}

pub async fn update_station_fields(db: &PgPool, params: &UpdateStationParams) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE stations SET name = $1, description = $2, slug = $3, prebuffer_bytes = $4, played_limit = $5, default_fade_ms = $6, transition_mode = $7, autocue_fade_max_ms = $8, loudness_enabled = $9, loudness_target = $10, updated_at = NOW() WHERE id = $11",
    )
    .bind(&params.name)
    .bind(&params.description)
    .bind(&params.slug)
    .bind(params.prebuffer_bytes)
    .bind(params.played_limit)
    .bind(params.default_fade_ms)
    .bind(&params.transition_mode)
    .bind(params.autocue_fade_max_ms)
    .bind(params.loudness_enabled)
    .bind(params.loudness_target)
    .bind(params.id)
    .execute(db)
    .await
    .db_error("failed to update station")?;
    Ok(())
}

fn library_columns() -> String {
    format!(
        "ss.id, ss.song_id, s.title, s.artist, {} AS artists, s.album, s.duration, s.mime_type, s.has_cover, s.valid_from, s.valid_until",
        artists_sql("s")
    )
}

pub async fn find_station_songs_joined(conn: &mut PgConnection, station_id: Uuid) -> Result<Vec<StationSongResponse>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {}
           FROM station_songs ss
           JOIN songs s ON s.id = ss.song_id
           WHERE ss.station_id = $1
           ORDER BY s.title",
        library_columns()
    ))
    .bind(station_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to list station library")
}

pub async fn find_station_songs_joined_paginated(
    conn: &mut PgConnection,
    station_id: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<StationSongResponse>, AppError> {
    sqlx::query_as(&format!(
        "SELECT {}
           FROM station_songs ss
           JOIN songs s ON s.id = ss.song_id
           WHERE ss.station_id = $1
           ORDER BY s.title
           LIMIT $2 OFFSET $3",
        library_columns()
    ))
    .bind(station_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to list paginated station library")
}

pub async fn count_station_songs(conn: &mut PgConnection, station_id: Uuid) -> Result<i64, AppError> {
    let result: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM station_songs WHERE station_id = $1")
        .bind(station_id)
        .fetch_one(&mut *conn)
        .await
        .db_error("failed to count station library songs")?;
    Ok(result.0)
}

pub async fn find_station_songs_joined_by_ids(
    db: &PgPool,
    station_id: Uuid,
    song_ids: &[Uuid],
) -> Result<Vec<(Uuid, Uuid, String, String, String, i32, String, bool)>, AppError> {
    sqlx::query_as::<_, (Uuid, Uuid, String, String, String, i32, String, bool)>(
        r#"SELECT ss.id, ss.song_id, s.title, s.artist, s.album, s.duration, s.mime_type, s.has_cover
           FROM station_songs ss
           JOIN songs s ON s.id = ss.song_id
           WHERE ss.station_id = $1 AND ss.song_id = ANY($2)
           ORDER BY s.title"#,
    )
    .bind(station_id)
    .bind(song_ids)
    .fetch_all(db)
    .await
    .db_error("failed to query added songs")
}

pub async fn insert_station_song(conn: &mut PgConnection, station_id: Uuid, song_id: Uuid) -> Result<(), AppError> {
    sqlx::query("INSERT INTO station_songs (station_id, song_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(station_id)
        .bind(song_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to add song to station")?;
    Ok(())
}

pub async fn delete_station_song(conn: &mut PgConnection, station_id: Uuid, song_id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM station_songs WHERE station_id = $1 AND song_id = $2")
        .bind(station_id)
        .bind(song_id)
        .execute(conn)
        .await
        .db_error("failed to remove from station library")?;
    Ok(())
}

pub async fn check_song_in_library(db: &PgPool, station_id: Uuid, song_id: Uuid) -> Result<bool, AppError> {
    let in_library: (bool,) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM station_songs WHERE station_id = $1 AND song_id = $2)")
        .bind(station_id)
        .bind(song_id)
        .fetch_one(db)
        .await
        .db_error("failed to verify song in library")?;
    Ok(in_library.0)
}

pub async fn verify_station_exists(db: &PgPool, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM stations WHERE id = $1)")
        .bind(station_id)
        .fetch_one(db)
        .await
        .db_error("failed to verify station existence")?
        .then_some(())
        .ok_or_else(|| AppError::not_found("Station not found".into()))
}

/// Every queue row in play order, including TTS blocks without audio: clients
/// address the current item by its index in this list. A block is cued to its
/// whole clip, with the overlap window at the very end.
pub async fn find_station_song_info(db: &PgPool, station_id: Uuid, music_dir: &str) -> Result<Vec<SongInfo>, AppError> {
    let mut items = sqlx::query_as::<_, SongInfo>(&format!(
        r#"SELECT sq.id AS queue_item_id, COALESCE(sq.song_id, sq.id) AS song_id, sq.position,
                  COALESCE(s.title, t.name, j.name, '') AS title,
                  COALESCE(s.artist, '') AS artist,
                  COALESCE({artists}, '{{}}') AS artists,
                  COALESCE(s.duration, CEIL(COALESCE(c.duration_ms, j.duration_ms) / 1000.0)::int, 0) AS duration,
                  COALESCE(s.file_path, c.file_path, j.file_path, '') AS file_path,
                  COALESCE(s.cue_in, j.cue_in, 0) AS cue_in,
                  COALESCE(s.cue_out, clip.ends_at, 0) AS cue_out,
                  COALESCE(s.cross_start_next, GREATEST(clip.ends_at - 0.25, 0), 0) AS cross_start_next,
                  (sq.song_id IS NULL OR s.analyzed_at IS NOT NULL) AS analyzed,
                  CASE WHEN sq.song_id IS NOT NULL THEN 'song' WHEN jb.queue_item_id IS NOT NULL THEN 'jingle' ELSE 'tts' END AS kind,
                  (b.queue_item_id IS NOT NULL OR jb.ad_group IS NOT NULL) AS is_spoken,
                  COALESCE(js.show_title, true) AS show_title,
                  (sq.song_id IS NOT NULL OR COALESCE(b.ad_group, jb.ad_group) IS NULL
                      AND (COALESCE(b.keep_in_recordings, jb.keep_in_recordings, false) OR COALESCE(js.keep_in_recordings, false))
                  ) AS keep_in_recordings,
                  COALESCE(s.loudness, c.loudness, j.loudness) AS loudness,
                  COALESCE(s.true_peak_db, c.true_peak_db, j.true_peak_db) AS true_peak_db,
                  audio.is_ready AND COALESCE(b.mode, jb.mode, 'insert') = 'insert' AS playable,
                  CASE WHEN COALESCE(b.mode, jb.mode, 'insert') <> 'insert' THEN jsonb_build_object(
                      'anchor_item_id', COALESCE(b.anchor_item_id, jb.anchor_item_id),
                      'placement', COALESCE(b.placement, jb.placement),
                      'mode', COALESCE(b.mode, jb.mode),
                      'overlay_offset_ms', COALESCE(b.overlay_offset_ms, jb.overlay_offset_ms),
                      'duck', COALESCE(b.duck, jb.duck),
                      'duck_db', COALESCE(b.duck_db, jb.duck_db),
                      'overlay_target', COALESCE(b.overlay_target, jb.overlay_target),
                      'lead_in_ms', COALESCE(b.lead_in_ms, jb.lead_in_ms),
                      'lead_out_ms', COALESCE(b.lead_out_ms, jb.lead_out_ms),
                      'keep_in_recordings', COALESCE(b.keep_in_recordings, jb.keep_in_recordings),
                      'airs_at', COALESCE(b.airs_at, jb.airs_at),
                      'by_rule', COALESCE(b.rule_id, jb.rule_id) IS NOT NULL,
                      'ready', audio.is_ready
                  ) END AS overlay
           FROM station_queue sq
           LEFT JOIN songs s ON s.id = sq.song_id
           LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
           LEFT JOIN tts_templates t ON t.id = b.template_id
           LEFT JOIN tts_clips c ON c.id = b.clip_id
           LEFT JOIN jingle_blocks jb ON jb.queue_item_id = sq.id
           LEFT JOIN station_jingles j ON j.id = jb.jingle_id
           LEFT JOIN station_jingle_sets js ON js.id = j.set_id
           CROSS JOIN LATERAL (
               SELECT COALESCE(c.duration_ms / 1000.0::float8, NULLIF(j.cue_out, 0), j.duration_ms / 1000.0::float8) AS ends_at
           ) clip
           CROSS JOIN LATERAL (
               SELECT sq.song_id IS NOT NULL OR j.id IS NOT NULL OR COALESCE(b.status = 'ready' AND c.id IS NOT NULL, false) AS is_ready
           ) audio
           WHERE sq.station_id = $1
           ORDER BY sq.position"#,
        artists = artists_sql("s"),
    ))
    .bind(station_id)
    .fetch_all(db)
    .await
    .db_error("failed to load station songs")?;
    for item in &mut items {
        item.file_path = crate::songs::handlers::resolve_audio_path(music_dir, &item.file_path);
    }
    Ok(items)
}

pub async fn resolve_station_id_from_slug(db: &PgPool, slug: &str) -> Result<Uuid, AppError> {
    sqlx::query_scalar::<_, Uuid>("SELECT id FROM stations WHERE slug = $1")
        .bind(slug)
        .fetch_optional(db)
        .await
        .db_error("failed to resolve station ID")?
        .ok_or_else(|| AppError::not_found("Station not found".into()))
}

/// Songs by this artist, alone or with others.
pub async fn insert_station_songs_by_artist(conn: &mut PgConnection, station_id: Uuid, artist: &str) -> Result<i32, AppError> {
    let result = sqlx::query(&format!(
        r#"INSERT INTO station_songs (station_id, song_id)
           SELECT $1, s.id
           FROM songs s
           WHERE {}
             AND NOT EXISTS (
               SELECT 1 FROM station_songs ss WHERE ss.station_id = $1 AND ss.song_id = s.id
             )"#,
        by_artist_sql("s", "$2")
    ))
    .bind(station_id)
    .bind(artist)
    .execute(&mut *conn)
    .await
    .db_error("failed to add artist songs to station")?;
    Ok(result.rows_affected() as i32)
}

pub async fn insert_station_songs_by_album(conn: &mut PgConnection, station_id: Uuid, artist: &str, album: &str) -> Result<i32, AppError> {
    let result = sqlx::query(&format!(
        r#"INSERT INTO station_songs (station_id, song_id)
           SELECT $1, s.id
           FROM songs s
           WHERE {} AND s.album = $3
             AND NOT EXISTS (
               SELECT 1 FROM station_songs ss WHERE ss.station_id = $1 AND ss.song_id = s.id
             )"#,
        by_artist_sql("s", "$2")
    ))
    .bind(station_id)
    .bind(artist)
    .bind(album)
    .execute(&mut *conn)
    .await
    .db_error("failed to add album songs to station")?;
    Ok(result.rows_affected() as i32)
}

pub async fn find_all_station_ids(db: &PgPool) -> Result<Vec<(Uuid,)>, AppError> {
    sqlx::query_as("SELECT id FROM stations")
        .fetch_all(db)
        .await
        .db_error("failed to query all stations")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::impatient;
    use crate::test_db::run_with_test_db;

    #[tokio::test]
    async fn a_station_whose_queue_changes_is_not_deleted() {
        run_with_test_db(async |db| {
            let station: Uuid = sqlx::query_scalar(
                "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('owner', 'x') RETURNING id)
                 INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM u RETURNING id",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            let pool = impatient(&db.pool).await;

            let mut tick = db.pool.begin().await.unwrap();
            lock_station_queue(&mut tick, station).await.unwrap();
            let error = delete_station(&pool, station).await.unwrap_err();
            assert_eq!(error.code(), "CONFLICT");
            assert!(find_station_by_id(&db.pool, station).await.unwrap().is_some());

            tick.rollback().await.unwrap();
            delete_station(&pool, station).await.unwrap();
            assert!(find_station_by_id(&db.pool, station).await.unwrap().is_none());
            pool.close().await;
        })
        .await;
    }
}
