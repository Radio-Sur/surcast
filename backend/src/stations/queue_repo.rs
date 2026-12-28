use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::blocks;
use crate::errors::{AppError, DbResult};
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::songs::artists::artists_sql;
use crate::stations::models::QueueItemResponse;
use crate::stations::repository;

/// Opens a transaction that owns the station's queue until it commits, so the
/// change cannot interleave with an AutoDJ fill or the block worker.
pub async fn begin_queue_change(db: &PgPool, station_id: Uuid) -> Result<Transaction<'static, Postgres>, AppError> {
    let mut tx = db.begin().await.db_error("failed to begin queue change")?;
    lock_station_queue(&mut tx, station_id).await?;
    Ok(tx)
}

/// Must follow every change that moves, inserts or deletes queue rows, inside
/// the same transaction: puts blocks back next to their songs and the
/// station cursor back on the current row's position.
pub async fn settle_queue(conn: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    blocks::queue::normalize(&mut *conn, station_id).await?;
    sync_current_song_index_after_renumber(conn, station_id).await
}

pub async fn queue_item_exists(conn: &mut PgConnection, station_id: Uuid, item_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM station_queue WHERE id = $1 AND station_id = $2)")
        .bind(item_id)
        .bind(station_id)
        .fetch_one(conn)
        .await
        .db_error("failed to check queue item")
}

/// Removes queue rows together with the blocks glued to them. Expects
/// `lock_station_queue`; the caller syncs the streamer after the commit.
pub async fn remove_queue_items(conn: &mut PgConnection, station_id: Uuid, item_ids: &[Uuid]) -> Result<(), AppError> {
    if item_ids.is_empty() {
        return Ok(());
    }
    blocks::queue::before_items_removed(&mut *conn, station_id, item_ids).await?;
    sqlx::query("DELETE FROM station_queue WHERE station_id = $1 AND id = ANY($2)")
        .bind(station_id)
        .bind(item_ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to remove queue items")?;
    settle_queue(conn, station_id).await
}

/// Takes a song out of the station's library and queue.
pub async fn remove_song_from_station(db: &PgPool, station_id: Uuid, song_id: Uuid) -> Result<(), AppError> {
    let mut tx = begin_queue_change(db, station_id).await?;
    let item_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND song_id = $2")
        .bind(station_id)
        .bind(song_id)
        .fetch_all(&mut *tx)
        .await
        .db_error("failed to find queued song")?;
    remove_queue_items(&mut tx, station_id, &item_ids).await?;
    repository::delete_station_song(&mut tx, station_id, song_id).await?;
    tx.commit().await.db_error("failed to remove song from station")
}

/// Appends songs in the given order. With a playlist they form one run of it.
pub async fn insert_queue_items_batch(
    db: &PgPool,
    station_id: Uuid,
    song_ids: &[Uuid],
    origin_playlist_id: Option<Uuid>,
) -> Result<(), AppError> {
    let mut tx = begin_queue_change(db, station_id).await?;
    sqlx::query(
        "INSERT INTO station_queue (station_id, song_id, position, origin_playlist_id, playlist_first, playlist_last)
         SELECT $1, item.song_id, tail.position + item.ord::int, $3,
                $3 IS NOT NULL AND item.ord = 1,
                $3 IS NOT NULL AND item.ord = cardinality($2)
         FROM unnest($2::uuid[]) WITH ORDINALITY AS item(song_id, ord)
         CROSS JOIN (SELECT COALESCE(MAX(position), -1) AS position FROM station_queue WHERE station_id = $1) AS tail",
    )
    .bind(station_id)
    .bind(song_ids)
    .bind(origin_playlist_id)
    .execute(&mut *tx)
    .await
    .db_error("failed to insert queue items")?;
    tx.commit().await.db_error("failed to insert queue items")
}

/// The songs in the order they have to be queued: a chart playlist dictates
/// its own, any other keeps the requested one.
pub async fn order_for_playlist(db: &PgPool, playlist_id: Uuid, song_ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT item.song_id
         FROM unnest($2::uuid[]) WITH ORDINALITY AS item(song_id, ord)
         LEFT JOIN playlists p ON p.id = $1 AND p.mode = 'chart'
         LEFT JOIN playlist_songs ps ON ps.playlist_id = p.id AND ps.song_id = item.song_id
         ORDER BY ps.position NULLS LAST, item.ord",
    )
    .bind(playlist_id)
    .bind(song_ids)
    .fetch_all(db)
    .await
    .db_error("failed to order playlist songs")
}

/// The not yet played songs of chart playlists as (playlist, queue item)
/// pairs in play order. Their relative order must survive a reorder.
pub async fn chart_sequences(conn: &mut PgConnection, station_id: Uuid) -> Result<Vec<(Uuid, Uuid)>, AppError> {
    sqlx::query_as(
        "SELECT p.id, sq.id
         FROM station_queue sq
         JOIN stations st ON st.id = sq.station_id
         JOIN playlists p ON p.id = sq.origin_playlist_id AND p.mode = 'chart'
         WHERE sq.station_id = $1
           AND sq.song_id IS NOT NULL
           AND sq.id <> ALL(st.consumed_queue_item_ids)
         ORDER BY p.id, sq.position",
    )
    .bind(station_id)
    .fetch_all(conn)
    .await
    .db_error("failed to read chart order")
}

/// Remove rows that have already been played, so the queue table holds only the
/// current track and upcoming ones. Stale played rows (e.g. from previous adds
/// of the same playlist) would otherwise inflate the "Song X of Y" counters
/// whenever new content is enqueued.
///
/// Trim is identity-based only: exactly the rows named in the durable format-1
/// cursor's `consumed_queue_item_ids`. A positional cutoff such as
/// `position < current_song_index` must never be used here: reorder/insert
/// handlers renumber queue positions from 0 without moving the station cursor,
/// so a stale index would delete unplayed current/upcoming tracks.
pub async fn trim_consumed_queue_items(db: &PgPool, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM station_queue sq
         WHERE sq.station_id = $1
           AND EXISTS (
             SELECT 1 FROM stations st
             WHERE st.id = $1
               AND sq.id = ANY(st.consumed_queue_item_ids)
           )",
    )
    .bind(station_id)
    .execute(db)
    .await
    .db_error("failed to trim consumed queue items")?;
    Ok(())
}

/// Re-anchor the legacy `stations.current_song_index` to the current track's
/// new position after an operation that renumbered queue positions (reorder,
/// insert-at-position, playlist removal). Positional consumers — legacy
/// format-0 load, the played-window trim and AutoDJ demand counting — rely on
/// the index matching the current row's position; left stale after a renumber
/// they would treat upcoming rows as played and delete/over-count them.
pub async fn sync_current_song_index_after_renumber(conn: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE stations st
         SET current_song_index = sq.position
         FROM station_queue sq
         WHERE st.id = $1
           AND st.current_queue_item_id IS NOT NULL
           AND sq.id = st.current_queue_item_id",
    )
    .bind(station_id)
    .execute(conn)
    .await
    .db_error("failed to sync current song index after renumber")?;
    Ok(())
}

/// The queue as clients see it, optionally only the rows of some songs.
pub async fn find_queue_items(db: &PgPool, station_id: Uuid, song_ids: Option<&[Uuid]>) -> Result<Vec<QueueItemResponse>, AppError> {
    sqlx::query_as(&format!(
        r#"SELECT sq.id, sq.station_id, sq.song_id, sq.position,
                  CASE WHEN sq.song_id IS NOT NULL THEN 'song' WHEN jb.queue_item_id IS NOT NULL THEN 'jingle' ELSE 'tts' END AS kind,
                  COALESCE(s.title, t.name, j.name, '') AS title,
                  COALESCE(s.artist, '') AS artist,
                  COALESCE({artists}, '{{}}') AS artists,
                  COALESCE(s.album, '') AS album,
                  COALESCE(s.duration, CEIL(COALESCE(c.duration_ms, j.duration_ms) / 1000.0)::int, 0) AS duration,
                  COALESCE(s.mime_type, j.mime_type, 'audio/mpeg') AS mime_type,
                  COALESCE(s.has_cover, false) AS has_cover,
                  sq.origin_playlist_id, p.name AS playlist_name, sq.is_auto_dj,
                  CASE WHEN b.queue_item_id IS NOT NULL THEN jsonb_build_object(
                      'template_id', b.template_id,
                      'rule_id', b.rule_id,
                      'anchor_item_id', b.anchor_item_id,
                      'placement', b.placement,
                      'mode', b.mode,
                      'overlay_offset_ms', b.overlay_offset_ms,
                      'duck', b.duck,
                      'duck_db', b.duck_db,
                      'overlay_target', b.overlay_target,
                      'lead_in_ms', b.lead_in_ms,
                      'lead_out_ms', b.lead_out_ms,
                      'keep_in_recordings', b.keep_in_recordings,
                      'ad_break', b.ad_group IS NOT NULL,
                      'status', b.status,
                      'text', b.text,
                      'provider', c.provider,
                      'error', b.error
                  ) END AS tts,
                  CASE WHEN jb.queue_item_id IS NOT NULL THEN jsonb_build_object(
                      'jingle_id', j.id,
                      'set_id', js.id,
                      'set_name', js.name,
                      'rule_id', jb.rule_id,
                      'anchor_item_id', jb.anchor_item_id,
                      'placement', jb.placement,
                      'mode', jb.mode,
                      'overlay_offset_ms', jb.overlay_offset_ms,
                      'duck', jb.duck,
                      'duck_db', jb.duck_db,
                      'overlay_target', jb.overlay_target,
                      'lead_in_ms', jb.lead_in_ms,
                      'lead_out_ms', jb.lead_out_ms,
                      'keep_in_recordings', jb.keep_in_recordings,
                      'ad_break', jb.ad_group IS NOT NULL,
                      'campaign', CASE WHEN ca.id IS NOT NULL THEN jsonb_build_object('id', ca.id, 'advertiser', ca.advertiser) END
                  ) END AS jingle
           FROM station_queue sq
           LEFT JOIN songs s ON s.id = sq.song_id
           LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
           LEFT JOIN tts_templates t ON t.id = b.template_id
           LEFT JOIN tts_clips c ON c.id = b.clip_id
           LEFT JOIN jingle_blocks jb ON jb.queue_item_id = sq.id
           LEFT JOIN station_jingles j ON j.id = jb.jingle_id
           LEFT JOIN station_jingle_sets js ON js.id = j.set_id
           LEFT JOIN station_campaigns ca ON ca.id = js.campaign_id
           LEFT JOIN playlists p ON p.id = sq.origin_playlist_id
           WHERE sq.station_id = $1 AND ($2::uuid[] IS NULL OR sq.song_id = ANY($2))
           ORDER BY sq.position"#,
        artists = artists_sql("s"),
    ))
    .bind(station_id)
    .bind(song_ids)
    .fetch_all(db)
    .await
    .db_error("failed to fetch queue items")
}

/// Moves the listed rows to the front of the position space in that order.
pub async fn reorder_queue_items(conn: &mut PgConnection, station_id: Uuid, item_ids: &[Uuid]) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE station_queue sq SET position = item.ord::int - 1
         FROM unnest($2::uuid[]) WITH ORDINALITY AS item(id, ord)
         WHERE sq.id = item.id AND sq.station_id = $1",
    )
    .bind(station_id)
    .bind(item_ids)
    .execute(conn)
    .await
    .db_error("failed to reorder queue items")?;
    Ok(())
}

/// Inserts a song at `position`, moving that row and the following ones back.
pub async fn insert_queue_item_at(conn: &mut PgConnection, station_id: Uuid, song_id: Uuid, position: i32) -> Result<(), AppError> {
    sqlx::query("UPDATE station_queue SET position = position + 1 WHERE station_id = $1 AND position >= $2")
        .bind(station_id)
        .bind(position)
        .execute(&mut *conn)
        .await
        .db_error("failed to shift queue positions")?;
    sqlx::query("INSERT INTO station_queue (station_id, song_id, position) VALUES ($1, $2, $3)")
        .bind(station_id)
        .bind(song_id)
        .bind(position)
        .execute(conn)
        .await
        .db_error("failed to insert queue item")?;
    Ok(())
}

pub async fn find_playlist_queue_ids(conn: &mut PgConnection, station_id: Uuid, playlist_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    sqlx::query_scalar("SELECT id FROM station_queue WHERE station_id = $1 AND origin_playlist_id = $2")
        .bind(station_id)
        .bind(playlist_id)
        .fetch_all(conn)
        .await
        .db_error("failed to find queued playlist songs")
}

/// Closes the gaps removed rows left in the positions.
pub async fn renumber_queue(conn: &mut PgConnection, station_id: Uuid) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE station_queue sq SET position = numbered.position
         FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY position)::int - 1 AS position
               FROM station_queue WHERE station_id = $1) AS numbered
         WHERE sq.id = numbered.id",
    )
    .bind(station_id)
    .execute(conn)
    .await
    .db_error("failed to renumber queue")?;
    Ok(())
}
