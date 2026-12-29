use std::collections::HashSet;

use chrono::NaiveDate;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::playlists::models::*;
use crate::playlists::sort::compare_file_names;
use crate::songs::artists::{artists_sql, by_artist_sql};
use crate::stations::repository::lock_all_queues;

pub async fn find_all_playlists(db: &PgPool) -> Result<Vec<Playlist>, AppError> {
    sqlx::query_as::<_, Playlist>("SELECT * FROM playlists ORDER BY created_at DESC")
        .fetch_all(db)
        .await
        .db_error("failed to list playlists")
}

pub async fn find_playlist_by_id(db: &PgPool, id: Uuid) -> Result<Option<Playlist>, AppError> {
    sqlx::query_as::<_, Playlist>("SELECT * FROM playlists WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .db_error("failed to get playlist")
}

/// What the id or slug stands for, the most likely one first. An id is not
/// looked up.
pub async fn find_playlist_ids(db: &PgPool, id_or_slug: &str) -> Result<Vec<Uuid>, AppError> {
    if let Ok(uuid) = Uuid::parse_str(id_or_slug) {
        return Ok(vec![uuid]);
    }
    // Demo copies retain the source slug; main-account links must prefer originals.
    // Inside a demo catalog view, only that demo's playlists are visible anyway.
    sqlx::query_scalar(
        "SELECT p.id FROM playlists p JOIN users u ON u.id=p.created_by WHERE p.slug=$1 ORDER BY (u.role='admin') DESC, p.created_at, p.id",
    )
    .bind(id_or_slug)
    .fetch_all(db)
    .await
    .db_error("failed to get playlist by slug")
}

pub async fn resolve_playlist_id(db: &PgPool, id_or_slug: &str) -> Result<Uuid, AppError> {
    let ids = find_playlist_ids(db, id_or_slug).await?;
    ids.first().copied().ok_or_else(|| AppError::not_found("Playlist not found".into()))
}

pub async fn insert_playlist(
    db: impl sqlx::PgExecutor<'_>,
    id: Uuid,
    name: &str,
    description: &str,
    slug: &str,
    created_by: Uuid,
    mode: PlaylistMode,
) -> Result<(), AppError> {
    sqlx::query("INSERT INTO playlists (id, name, description, slug, created_by, mode) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(name)
        .bind(description)
        .bind(slug)
        .bind(created_by)
        .bind(mode)
        .execute(db)
        .await
        .db_error("failed to create playlist")?;
    Ok(())
}

pub async fn update_playlist_fields(
    db: &PgPool,
    id: Uuid,
    name: &str,
    description: &str,
    slug: &str,
    mode: PlaylistMode,
) -> Result<(), AppError> {
    sqlx::query("UPDATE playlists SET name = $1, description = $2, slug = $3, mode = $4, updated_at = NOW() WHERE id = $5")
        .bind(name)
        .bind(description)
        .bind(slug)
        .bind(mode)
        .bind(id)
        .execute(db)
        .await
        .db_error("failed to update playlist")?;
    Ok(())
}

pub async fn update_show_settings(db: &PgPool, id: Uuid, settings: &ShowSettings) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE playlists SET record = $2, record_clean = $3, record_format = $4, record_bitrate_kbps = $5, tracklist = $6 WHERE id = $1",
    )
    .bind(id)
    .bind(settings.record)
    .bind(settings.record_clean)
    .bind(settings.record_format)
    .bind(settings.record_bitrate_kbps)
    .bind(settings.tracklist)
    .execute(db)
    .await
    .db_error("failed to save how a playlist is recorded")?;
    Ok(())
}

/// Songs queued from it stay, but their rows change, and blocks of its rules
/// go.
pub async fn delete_playlist(db: &PgPool, id: Uuid) -> Result<u64, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin playlist deletion")?;
    lock_all_queues(&mut tx).await?;
    let result = sqlx::query("DELETE FROM playlists WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .db_error("failed to delete playlist")?;
    tx.commit().await.db_error("failed to commit playlist deletion")?;
    Ok(result.rows_affected())
}

/// Everything that refers to the playlist on any station, except for songs
/// queued from it, which stay.
pub async fn find_playlist_uses(db: &PgPool, playlist_id: Uuid) -> Result<Vec<PlaylistUse>, AppError> {
    sqlx::query_as(
        "SELECT uses.kind, uses.name, uses.day_of_week, s.id AS station_id, s.name::text AS station_name, uses.deleted
         FROM (
             SELECT station_id, 'schedule'::text AS kind, left(start_time::text, 5) || '-' || left(end_time::text, 5) AS name,
                    day_of_week, false AS deleted
             FROM station_schedules WHERE playlist_id = $1 AND source_type = 'playlist'
             UNION ALL
             SELECT station_id, 'schedule_event', COALESCE(NULLIF(title, ''), start_date::text || ' ' || left(start_time::text, 5)),
                    NULL, false
             FROM station_schedule_events WHERE playlist_id = $1 AND source_type = 'playlist'
             UNION ALL
             SELECT id, 'auto_dj', '', NULL, false FROM stations
             WHERE id IN (SELECT station_id FROM station_auto_fill WHERE source_playlist_id = $1 AND source_type = 'playlist')
                OR id IN (SELECT station_id FROM station_auto_fill_playlists WHERE playlist_id = $1)
             UNION ALL
             SELECT station_id, 'clock', name::text, NULL, false FROM station_clocks c
             WHERE EXISTS (SELECT 1 FROM station_clock_items WHERE clock_id = c.id AND playlist_id = $1)
             UNION ALL
             SELECT station_id, 'emergency', '', NULL, false FROM station_emergency WHERE playlist_id = $1
             UNION ALL
             SELECT station_id, 'rotation', name::text, NULL, true FROM station_rotations WHERE playlist_id = $1
             UNION ALL
             SELECT r.station_id, 'tts_rule', COALESCE(NULLIF(r.name, ''), t.name)::text, NULL, true
             FROM station_tts_rules r JOIN tts_templates t ON t.id = r.template_id WHERE r.playlist_id = $1
             UNION ALL
             SELECT r.station_id, 'jingle_rule', COALESCE(NULLIF(r.name, ''), js.name)::text, NULL, true
             FROM station_jingle_rules r JOIN station_jingle_sets js ON js.id = r.set_id WHERE r.playlist_id = $1
         ) uses
         JOIN stations s ON s.id = uses.station_id
         ORDER BY LOWER(s.name), s.id, uses.deleted DESC, uses.kind, uses.day_of_week, uses.name",
    )
    .bind(playlist_id)
    .fetch_all(db)
    .await
    .db_error("failed to find what uses a playlist")
}

/// Stations that use the playlist, or still have songs from it in their queue.
pub async fn find_stations_playing(db: &PgPool, playlist_id: Uuid) -> Result<HashSet<Uuid>, AppError> {
    let queued: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT sq.station_id FROM station_queue sq JOIN stations st ON st.id = sq.station_id
         WHERE sq.origin_playlist_id = $1 AND sq.id <> ALL(st.consumed_queue_item_ids)",
    )
    .bind(playlist_id)
    .fetch_all(db)
    .await
    .db_error("failed to find queues with a playlist")?;
    let uses = find_playlist_uses(db, playlist_id).await?;
    Ok(uses.into_iter().map(|used| used.station_id).chain(queued).collect())
}

pub async fn playlist_exists(db: &PgPool, playlist_id: Uuid) -> Result<bool, AppError> {
    let exists: (bool,) = sqlx::query_as("SELECT EXISTS(SELECT 1 FROM playlists WHERE id = $1)")
        .bind(playlist_id)
        .fetch_one(db)
        .await
        .db_error("failed to check playlist exists")?;
    Ok(exists.0)
}

pub async fn compute_max_playlist_position(conn: &mut PgConnection, playlist_id: Uuid) -> Result<i32, AppError> {
    let max_pos: (Option<i32>,) = sqlx::query_as("SELECT MAX(position) FROM playlist_songs WHERE playlist_id = $1")
        .bind(playlist_id)
        .fetch_one(&mut *conn)
        .await
        .db_error("failed to compute max position")?;
    Ok(max_pos.0.unwrap_or(-1) + 1)
}

pub async fn playlist_song_stats(db: &PgPool, playlist_id: Uuid) -> Result<(i64, i64), AppError> {
    sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT COUNT(*), COALESCE(SUM(s.duration), 0) FROM playlist_songs ps LEFT JOIN songs s ON s.id = ps.song_id WHERE ps.playlist_id = $1",
    )
    .bind(playlist_id)
    .fetch_one(db)
    .await
    .map(|(count, duration)| (count, duration.unwrap_or(0)))
    .db_error("failed to compute playlist stats")
}

pub async fn find_playlist_song_ids(db: &PgPool, playlist_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let songs = sqlx::query_as::<_, (Uuid,)>(
        r#"SELECT ps.song_id
           FROM playlist_songs ps
           WHERE ps.playlist_id = $1
           ORDER BY ps.position"#,
    )
    .bind(playlist_id)
    .fetch_all(db)
    .await
    .db_error("failed to query playlist song IDs")?;
    Ok(songs.into_iter().map(|(id,)| id).collect())
}

/// Id, playlist, song, position, title, artist, album, seconds, whether it has a
/// cover, path, the dates it is valid from and until, and its artists.
pub type PlaylistSongRow = (
    Uuid,
    Uuid,
    Uuid,
    i32,
    String,
    String,
    String,
    i32,
    bool,
    String,
    Option<NaiveDate>,
    Option<NaiveDate>,
    Vec<String>,
);

fn playlist_song_columns() -> String {
    format!(
        "ps.id, ps.playlist_id, ps.song_id, ps.position, \
         s.title, s.artist, s.album, s.duration, s.has_cover, s.file_path, s.valid_from, s.valid_until, {}",
        artists_sql("s")
    )
}

pub async fn find_playlist_songs_with_details(conn: &mut PgConnection, playlist_id: Uuid) -> Result<Vec<PlaylistSongRow>, AppError> {
    sqlx::query_as(&format!(
        r#"SELECT {}
           FROM playlist_songs ps
           JOIN songs s ON s.id = ps.song_id
           WHERE ps.playlist_id = $1
           ORDER BY ps.position"#,
        playlist_song_columns()
    ))
    .bind(playlist_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to query playlist songs")
}

pub async fn find_playlist_songs_with_details_paginated(
    conn: &mut PgConnection,
    playlist_id: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<PlaylistSongRow>, AppError> {
    sqlx::query_as(&format!(
        r#"SELECT {}
           FROM playlist_songs ps
           JOIN songs s ON s.id = ps.song_id
           WHERE ps.playlist_id = $1
           ORDER BY ps.position
           LIMIT $2 OFFSET $3"#,
        playlist_song_columns()
    ))
    .bind(playlist_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to query paginated playlist songs")
}

pub async fn count_playlist_songs(conn: &mut PgConnection, playlist_id: Uuid) -> Result<i64, AppError> {
    let result: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM playlist_songs WHERE playlist_id = $1")
        .bind(playlist_id)
        .fetch_one(&mut *conn)
        .await
        .db_error("failed to count playlist songs")?;
    Ok(result.0)
}

pub async fn insert_playlist_song(conn: &mut PgConnection, playlist_id: Uuid, song_id: Uuid, position: i32) -> Result<(), AppError> {
    sqlx::query("INSERT INTO playlist_songs (playlist_id, song_id, position) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
        .bind(playlist_id)
        .bind(song_id)
        .bind(position)
        .execute(&mut *conn)
        .await
        .db_error("failed to add song to playlist")?;
    Ok(())
}

pub async fn insert_playlist_songs_by_artist(
    conn: &mut PgConnection,
    playlist_id: Uuid,
    artist: &str,
    start_pos: i32,
) -> Result<i32, AppError> {
    let result = sqlx::query(&format!(
        r#"INSERT INTO playlist_songs (playlist_id, song_id, position)
           SELECT $1, s.id, $2 + ROW_NUMBER() OVER (ORDER BY s.album, s.title) - 1
           FROM songs s
           WHERE {}
             AND NOT EXISTS (
               SELECT 1 FROM playlist_songs ps WHERE ps.playlist_id = $1 AND ps.song_id = s.id
             )"#,
        by_artist_sql("s", "$3")
    ))
    .bind(playlist_id)
    .bind(start_pos)
    .bind(artist)
    .execute(&mut *conn)
    .await
    .db_error("failed to add artist songs to playlist")?;
    Ok(result.rows_affected() as i32)
}

pub async fn insert_playlist_songs_by_album(
    conn: &mut PgConnection,
    playlist_id: Uuid,
    artist: &str,
    album: &str,
    start_pos: i32,
) -> Result<i32, AppError> {
    let result = sqlx::query(&format!(
        r#"INSERT INTO playlist_songs (playlist_id, song_id, position)
           SELECT $1, s.id, $2 + ROW_NUMBER() OVER (ORDER BY s.title) - 1
           FROM songs s
           WHERE {} AND s.album = $4
             AND NOT EXISTS (
               SELECT 1 FROM playlist_songs ps WHERE ps.playlist_id = $1 AND ps.song_id = s.id
             )"#,
        by_artist_sql("s", "$3")
    ))
    .bind(playlist_id)
    .bind(start_pos)
    .bind(artist)
    .bind(album)
    .execute(&mut *conn)
    .await
    .db_error("failed to add album songs to playlist")?;
    Ok(result.rows_affected() as i32)
}
pub async fn delete_playlist_song(conn: &mut PgConnection, playlist_id: Uuid, song_id: Uuid) -> Result<(), AppError> {
    sqlx::query("DELETE FROM playlist_songs WHERE playlist_id = $1 AND song_id = $2")
        .bind(playlist_id)
        .bind(song_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to remove song from playlist")?;
    Ok(())
}

pub async fn delete_playlist_songs_batch(conn: &mut PgConnection, playlist_id: Uuid, song_ids: &[Uuid]) -> Result<(), AppError> {
    sqlx::query("DELETE FROM playlist_songs WHERE playlist_id = $1 AND song_id = ANY($2)")
        .bind(playlist_id)
        .bind(song_ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to batch remove songs from playlist")?;
    Ok(())
}

pub async fn reorder_playlist_songs(conn: &mut PgConnection, playlist_id: Uuid, song_ids: &[Uuid]) -> Result<(), AppError> {
    if song_ids.iter().collect::<std::collections::HashSet<_>>().len() != song_ids.len() {
        return Err(AppError::bad_request("Duplicate song IDs in reorder".into()));
    }
    let positions: Vec<i32> =
        sqlx::query_scalar("SELECT position FROM playlist_songs WHERE playlist_id=$1 AND song_id=ANY($2) ORDER BY position FOR UPDATE")
            .bind(playlist_id)
            .bind(song_ids)
            .fetch_all(&mut *conn)
            .await
            .db_error("lock playlist positions")?;
    if positions.len() != song_ids.len() {
        return Err(AppError::bad_request("Reordered songs must belong to the playlist".into()));
    }
    for (&position, &song_id) in positions.iter().zip(song_ids) {
        sqlx::query("UPDATE playlist_songs SET position = $1 WHERE playlist_id = $2 AND song_id = $3")
            .bind(position)
            .bind(playlist_id)
            .bind(song_id)
            .execute(&mut *conn)
            .await
            .db_error("failed to update song position")?;
    }
    Ok(())
}

pub async fn sort_playlist_songs_by_file_name(conn: &mut PgConnection, playlist_id: Uuid, order: SortOrder) -> Result<(), AppError> {
    let mut songs: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT ps.song_id, s.file_path
         FROM playlist_songs ps
         JOIN songs s ON s.id = ps.song_id
         WHERE ps.playlist_id = $1
         ORDER BY ps.position
         FOR UPDATE OF ps",
    )
    .bind(playlist_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to lock playlist songs for sorting")?;
    songs.sort_unstable_by(|(_, a), (_, b)| match order {
        SortOrder::Asc => compare_file_names(a, b),
        SortOrder::Desc => compare_file_names(b, a),
    });
    let song_ids: Vec<Uuid> = songs.into_iter().map(|(song_id, _)| song_id).collect();
    sqlx::query(
        "UPDATE playlist_songs ps
         SET position = (sorted.number - 1)::int
         FROM unnest($2::uuid[]) WITH ORDINALITY AS sorted(song_id, number)
         WHERE ps.playlist_id = $1 AND ps.song_id = sorted.song_id",
    )
    .bind(playlist_id)
    .bind(&song_ids)
    .execute(conn)
    .await
    .db_error("failed to save sorted playlist")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::impatient;
    use crate::scheduling::service::auto_fill::lock_station_queue;
    use crate::test_db::run_with_test_db;

    #[tokio::test]
    async fn a_playlist_is_not_deleted_while_a_queue_changes() {
        run_with_test_db(async |db| {
            let (station, playlist): (Uuid, Uuid) = sqlx::query_as(
                "WITH u AS (INSERT INTO users (username, password_hash) VALUES ('owner', 'x') RETURNING id),
                      p AS (INSERT INTO playlists (name, created_by) SELECT 'Hits', id FROM u RETURNING id),
                      s AS (INSERT INTO stations (name, created_by) SELECT 'Radio', id FROM u RETURNING id)
                 SELECT s.id, p.id FROM s, p",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            let pool = impatient(&db.pool).await;

            let mut refill = db.pool.begin().await.unwrap();
            lock_station_queue(&mut refill, station).await.unwrap();
            let error = delete_playlist(&pool, playlist).await.unwrap_err();
            assert_eq!(error.code(), "CONFLICT");
            assert!(playlist_exists(&db.pool, playlist).await.unwrap());

            refill.rollback().await.unwrap();
            assert_eq!(delete_playlist(&pool, playlist).await.unwrap(), 1);
            pool.close().await;
        })
        .await;
    }
}
