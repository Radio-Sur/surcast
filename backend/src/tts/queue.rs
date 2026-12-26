//! TTS blocks inside `station_queue`: placement, gluing and rule evaluation.
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::models::{BlockStatus, InsertBlockRequest, Placement, Pregenerate, Trigger};
use super::plan::{role_heir, Block, Item, Kind, Queue, Song};
use crate::errors::{AppError, DbResult};
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::stations::queue_repo;

/// Rows of a block that has not started yet; `st` is its station.
const NOT_STARTED: &str = "sq.id IS DISTINCT FROM st.current_queue_item_id AND sq.id <> ALL(st.consumed_queue_item_ids)";

/// Inserts a manual block and returns its queue item id. The caller syncs the
/// streamer afterwards.
pub async fn insert_manual_block(db: &PgPool, station_id: Uuid, request: &InsertBlockRequest) -> Result<Uuid, AppError> {
    let mut tx = queue_repo::begin_queue_change(db, station_id).await?;
    // The share lock keeps the template from being deleted meanwhile.
    sqlx::query("SELECT 1 FROM tts_templates WHERE id = $1 FOR KEY SHARE")
        .bind(request.template_id)
        .fetch_optional(&mut *tx)
        .await
        .db_error("failed to find TTS template")?
        .ok_or_else(|| AppError::not_found("TTS template not found".into()))?;
    let mut queue = load(&mut tx, station_id).await?;

    let requested = match request.queue_item_id {
        Some(item_id) => {
            let index = queue
                .items
                .iter()
                .position(|item| item.id == item_id)
                .ok_or_else(|| AppError::not_found("Queue item not found".into()))?;
            match request.placement.unwrap_or(Placement::Before) {
                Placement::Before => (index, index),
                Placement::After => (index + 1, index),
            }
        }
        None => (queue.items.len(), queue.items.len().saturating_sub(1)),
    };
    // Nothing can be played before the current item any more.
    let earliest = match queue.current_index() {
        Some(current) => (current + 1, current),
        None => (queue.start(), queue.start()),
    };
    let (index, neighbour) = if requested.0 < earliest.0 { earliest } else { requested };
    let item = Item::new_block(Block::manual(request.template_id), queue.items.get(neighbour));
    let id = item.id;
    queue.items.insert(index, item);

    let orphans = queue.glue();
    queue.renumber();
    save(&mut tx, station_id, &queue, &orphans).await?;
    tx.commit().await.db_error("failed to commit TTS block")?;
    Ok(id)
}

/// Restores the block invariants after rows were moved or inserted: glued
/// blocks return to their anchor and positions become strictly increasing.
/// Returns whether anything changed. Expects `lock_station_queue`.
pub async fn normalize(conn: &mut PgConnection, station_id: Uuid) -> Result<bool, AppError> {
    let mut queue = load(&mut *conn, station_id).await?;
    let orphans = queue.glue();
    queue.renumber();
    save(conn, station_id, &queue, &orphans).await
}

/// Must run in the transaction that deletes the given queue rows, BEFORE the
/// delete: removes blocks glued to them, and hands the `playlist_first` /
/// `playlist_last` role (with its blocks) to the neighbour of the same run.
pub async fn before_items_removed(conn: &mut PgConnection, station_id: Uuid, item_ids: &[Uuid]) -> Result<(), AppError> {
    let queue = load(&mut *conn, station_id).await?;
    let removed: HashSet<Uuid> = item_ids.iter().copied().collect();

    for (index, item) in queue.items.iter().enumerate() {
        // Runs whose edge already played have nothing left to hand over.
        if !removed.contains(&item.id) || queue.consumed.contains(&item.id) {
            continue;
        }
        for (holds_role, trigger, forward) in [
            (item.playlist_first, Trigger::PlaylistStart, true),
            (item.playlist_last, Trigger::PlaylistEnd, false),
        ] {
            if !holds_role {
                continue;
            }
            if let Some(heir) = role_heir(&queue, index, &removed, forward) {
                hand_over(&mut *conn, &queue, item, &queue.items[heir], trigger).await?;
            }
        }
    }

    sqlx::query(&format!(
        "DELETE FROM station_queue sq USING tts_blocks b, stations st
         WHERE b.queue_item_id = sq.id AND st.id = sq.station_id
           AND sq.station_id = $1 AND b.anchor_item_id = ANY($2) AND {NOT_STARTED}"
    ))
    .bind(station_id)
    .bind(item_ids)
    .execute(conn)
    .await
    .db_error("failed to remove glued TTS blocks")?;
    Ok(())
}

/// Moves a playlist edge from one song to another, together with the blocks
/// and the evaluation state of the rules listening for that edge.
async fn hand_over(conn: &mut PgConnection, queue: &Queue, from: &Item, to: &Item, trigger: Trigger) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE station_queue
         SET playlist_first = playlist_first OR $2,
             playlist_last = playlist_last OR $3,
             tts_rule_ids = tts_rule_ids || ARRAY(SELECT id FROM station_tts_rules WHERE id = ANY($4) AND trigger = $5)
         WHERE id = $1",
    )
    .bind(to.id)
    .bind(trigger == Trigger::PlaylistStart)
    .bind(trigger == Trigger::PlaylistEnd)
    .bind(&from.rule_ids)
    .bind(trigger)
    .execute(&mut *conn)
    .await
    .db_error("failed to hand over playlist edge")?;
    sqlx::query(
        "UPDATE tts_blocks b SET anchor_item_id = $2
         FROM station_tts_rules r
         WHERE r.id = b.rule_id AND r.trigger = $3 AND b.anchor_item_id = $1
           AND NOT ($4 AND b.placement = 'before')",
    )
    .bind(from.id)
    .bind(to.id)
    .bind(trigger)
    // Too late to announce a song that already plays.
    .bind(Some(to.id) == queue.current)
    .execute(conn)
    .await
    .db_error("failed to hand over TTS blocks")?;
    Ok(())
}

/// Removes the not yet played blocks of a rule and forgets which songs it was
/// evaluated against, so an edited rule is applied from scratch.
pub async fn reset_rule(conn: &mut PgConnection, rule_id: Uuid) -> Result<(), AppError> {
    let station_id: Option<Uuid> = sqlx::query_scalar("SELECT station_id FROM station_tts_rules WHERE id = $1")
        .bind(rule_id)
        .fetch_optional(&mut *conn)
        .await
        .db_error("failed to find TTS rule")?;
    let Some(station_id) = station_id else {
        return Ok(());
    };
    lock_station_queue(&mut *conn, station_id).await?;
    sqlx::query(&format!(
        "DELETE FROM station_queue sq USING tts_blocks b, stations st
         WHERE b.queue_item_id = sq.id AND st.id = sq.station_id AND b.rule_id = $1 AND {NOT_STARTED}"
    ))
    .bind(rule_id)
    .execute(&mut *conn)
    .await
    .db_error("failed to remove TTS blocks of a rule")?;
    sqlx::query(
        "UPDATE station_queue SET tts_rule_ids = array_remove(tts_rule_ids, $2)
         WHERE station_id = $1 AND $2 = ANY(tts_rule_ids)",
    )
    .bind(station_id)
    .bind(rule_id)
    .execute(&mut *conn)
    .await
    .db_error("failed to reset TTS rule evaluation")?;
    // Times that already passed stay silent, like those of a new rule.
    sqlx::query("UPDATE station_tts_rules SET songs_counter = 0, last_fired_at = NOW() WHERE id = $1")
        .bind(rule_id)
        .execute(conn)
        .await
        .db_error("failed to reset TTS rule state")?;
    Ok(())
}

/// Locks the queue of every station holding a block of the template. The
/// fixed order keeps two such callers from deadlocking.
async fn lock_template_stations(conn: &mut PgConnection, template_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let station_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT sq.station_id FROM tts_blocks b JOIN station_queue sq ON sq.id = b.queue_item_id
         WHERE b.template_id = $1 ORDER BY sq.station_id",
    )
    .bind(template_id)
    .fetch_all(&mut *conn)
    .await
    .db_error("failed to find stations using a TTS template")?;
    for &station_id in &station_ids {
        lock_station_queue(&mut *conn, station_id).await?;
    }
    Ok(station_ids)
}

/// Removes every queued block of a template; returns the affected stations.
pub async fn remove_template_blocks(conn: &mut PgConnection, template_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    let station_ids = lock_template_stations(&mut *conn, template_id).await?;
    sqlx::query("DELETE FROM station_queue sq USING tts_blocks b WHERE b.queue_item_id = sq.id AND b.template_id = $1")
        .bind(template_id)
        .execute(conn)
        .await
        .db_error("failed to remove TTS blocks of a template")?;
    Ok(station_ids)
}

/// Marks queued blocks of a template for re-rendering after an edit.
pub async fn invalidate_template_blocks(conn: &mut PgConnection, template_id: Uuid) -> Result<(), AppError> {
    lock_template_stations(&mut *conn, template_id).await?;
    sqlx::query(&format!(
        "UPDATE tts_blocks b
         SET context_key = '', planned_at = NULL, status = 'pending', text = NULL, clip_id = NULL,
             error = NULL, attempts = 0, next_attempt_at = NULL
         FROM station_queue sq JOIN stations st ON st.id = sq.station_id
         WHERE sq.id = b.queue_item_id AND b.template_id = $1 AND {NOT_STARTED}"
    ))
    .bind(template_id)
    .execute(conn)
    .await
    .db_error("failed to invalidate TTS blocks")?;
    Ok(())
}

/// Forces one block to be rendered again (e.g. after it failed). Blocks that
/// already started are left alone.
pub async fn regenerate_block(db: &PgPool, station_id: Uuid, item_id: Uuid) -> Result<(), AppError> {
    let found: Option<bool> = sqlx::query_scalar(&format!(
        "WITH block AS (
             SELECT sq.id, ({NOT_STARTED}) AS upcoming
             FROM station_queue sq JOIN stations st ON st.id = sq.station_id JOIN tts_blocks b ON b.queue_item_id = sq.id
             WHERE sq.id = $1 AND sq.station_id = $2
         ), reset AS (
             UPDATE tts_blocks b
             SET context_key = '', planned_at = NULL, status = 'pending', text = NULL, clip_id = NULL,
                 error = NULL, attempts = 0, next_attempt_at = NULL
             FROM block WHERE b.queue_item_id = block.id AND block.upcoming
         )
         SELECT upcoming FROM block"
    ))
    .bind(item_id)
    .bind(station_id)
    .fetch_optional(db)
    .await
    .db_error("failed to reset TTS block")?;
    found.map(drop).ok_or_else(|| AppError::not_found("TTS block not found".into()))
}

#[derive(sqlx::FromRow)]
struct QueueRow {
    id: Uuid,
    position: i32,
    origin_playlist_id: Option<Uuid>,
    is_auto_dj: bool,
    playlist_first: bool,
    playlist_last: bool,
    tts_rule_ids: Vec<Uuid>,
    #[sqlx(flatten)]
    song: SongColumns,
    #[sqlx(flatten)]
    block: BlockColumns,
}

#[derive(sqlx::FromRow)]
struct SongColumns {
    song_id: Option<Uuid>,
    title: String,
    artist: String,
    album: String,
    duration: i32,
    file_path: String,
    missing: bool,
}

#[derive(sqlx::FromRow)]
struct BlockColumns {
    template_id: Option<Uuid>,
    rule_id: Option<Uuid>,
    rule_created_at: Option<DateTime<Utc>>,
    anchor_item_id: Option<Uuid>,
    placement: Placement,
    pregenerate: Pregenerate,
    pregenerate_songs: i32,
    status: BlockStatus,
    context_key: String,
    planned_at: Option<DateTime<Utc>>,
    clip_id: Option<Uuid>,
    clip_ms: i32,
    error: Option<String>,
    next_attempt_at: Option<DateTime<Utc>>,
}

impl QueueRow {
    fn into_item(self) -> Option<Item> {
        let kind = match self.song.song_id {
            Some(id) => Kind::Song(Song {
                id,
                title: self.song.title,
                artist: self.song.artist,
                album: self.song.album,
                duration: self.song.duration,
                file_path: self.song.file_path,
                missing: self.song.missing,
            }),
            None => Kind::Block(Block {
                template_id: self.block.template_id?,
                rule_id: self.block.rule_id,
                rule_created_at: self.block.rule_created_at,
                anchor_item_id: self.block.anchor_item_id,
                placement: self.block.placement,
                pregenerate: self.block.pregenerate,
                pregenerate_songs: self.block.pregenerate_songs,
                status: self.block.status,
                context_key: self.block.context_key,
                planned_at: self.block.planned_at,
                clip_id: self.block.clip_id,
                clip_ms: self.block.clip_ms,
                error: self.block.error,
                next_attempt_at: self.block.next_attempt_at,
            }),
        };
        Some(Item {
            id: self.id,
            position: self.position,
            stored_position: Some(self.position),
            origin_playlist_id: self.origin_playlist_id,
            is_auto_dj: self.is_auto_dj,
            playlist_first: self.playlist_first,
            playlist_last: self.playlist_last,
            rule_ids: self.tts_rule_ids,
            kind,
        })
    }
}

/// The station's queue with its cursor; empty when the station is gone.
pub(super) async fn load(conn: &mut PgConnection, station_id: Uuid) -> Result<Queue, AppError> {
    let cursor = sqlx::query_as::<_, (Option<Uuid>, Vec<Uuid>, i32, i16)>(
        "SELECT current_queue_item_id, consumed_queue_item_ids, current_song_index, current_queue_cursor_format
         FROM stations WHERE id = $1",
    )
    .bind(station_id)
    .fetch_optional(&mut *conn)
    .await
    .db_error("failed to load queue cursor")?;
    let Some((current, consumed, legacy_position, cursor_format)) = cursor else {
        return Ok(Queue::default());
    };
    let rows = sqlx::query_as::<_, QueueRow>(
        "SELECT sq.id, sq.position, sq.origin_playlist_id, sq.is_auto_dj, sq.playlist_first, sq.playlist_last, sq.tts_rule_ids,
                sq.song_id, COALESCE(s.title, '') AS title, COALESCE(s.artist, '') AS artist, COALESCE(s.album, '') AS album,
                COALESCE(s.duration, 0) AS duration, COALESCE(s.file_path, '') AS file_path,
                s.missing_since IS NOT NULL AS missing,
                b.template_id, b.rule_id, r.created_at AS rule_created_at, b.anchor_item_id,
                COALESCE(b.placement, 'before') AS placement, COALESCE(b.pregenerate, 'none') AS pregenerate,
                COALESCE(b.pregenerate_songs, 5) AS pregenerate_songs, COALESCE(b.status, 'pending') AS status,
                COALESCE(b.context_key, '') AS context_key, b.planned_at, b.clip_id, COALESCE(c.duration_ms, 0) AS clip_ms,
                b.error, b.next_attempt_at
         FROM station_queue sq
         LEFT JOIN songs s ON s.id = sq.song_id
         LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
         LEFT JOIN station_tts_rules r ON r.id = b.rule_id
         LEFT JOIN tts_clips c ON c.id = b.clip_id
         WHERE sq.station_id = $1
         ORDER BY sq.position, sq.created_at, sq.id",
    )
    .bind(station_id)
    .fetch_all(conn)
    .await
    .db_error("failed to load station queue")?;
    let items: Vec<Item> = rows.into_iter().filter_map(QueueRow::into_item).collect();

    // Before its first start a station only knows the position to begin at.
    let (current, consumed) = if cursor_format == 0 {
        let played = items.iter().filter(|item| item.position < legacy_position);
        (None, played.map(|item| item.id).collect())
    } else {
        (current, consumed.into_iter().collect())
    };
    Ok(Queue { items, current, consumed })
}

/// Writes the rows that differ from what [`load`] returned and deletes the
/// `removed` ones. Returns whether anything changed.
pub(super) async fn save(conn: &mut PgConnection, station_id: Uuid, queue: &Queue, removed: &[Item]) -> Result<bool, AppError> {
    if !removed.is_empty() {
        let ids: Vec<Uuid> = removed.iter().map(|item| item.id).collect();
        sqlx::query("DELETE FROM station_queue WHERE station_id = $1 AND id = ANY($2)")
            .bind(station_id)
            .bind(&ids)
            .execute(&mut *conn)
            .await
            .db_error("failed to remove TTS blocks")?;
        sqlx::query(
            "UPDATE stations SET consumed_queue_item_ids = ARRAY(
                 SELECT id FROM unnest(consumed_queue_item_ids) AS id WHERE id <> ALL($2))
             WHERE id = $1 AND consumed_queue_item_ids && $2",
        )
        .bind(station_id)
        .bind(&ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to forget removed TTS blocks")?;
    }

    let mut inserted = false;
    for item in &queue.items {
        let (Kind::Block(block), None) = (&item.kind, item.stored_position) else {
            continue;
        };
        inserted = true;
        sqlx::query(
            "WITH item AS (
                 INSERT INTO station_queue (id, station_id, position, origin_playlist_id, is_auto_dj) VALUES ($1, $2, $3, $4, $5)
                 RETURNING id
             )
             INSERT INTO tts_blocks (queue_item_id, template_id, rule_id, anchor_item_id, placement, pregenerate, pregenerate_songs)
             SELECT id, $6, $7, $8, $9, $10, $11 FROM item",
        )
        .bind(item.id)
        .bind(station_id)
        .bind(item.position)
        .bind(item.origin_playlist_id)
        .bind(item.is_auto_dj)
        .bind(block.template_id)
        .bind(block.rule_id)
        .bind(block.anchor_item_id)
        .bind(block.placement)
        .bind(block.pregenerate)
        .bind(block.pregenerate_songs)
        .execute(&mut *conn)
        .await
        .db_error("failed to insert TTS block")?;
    }

    let (ids, positions): (Vec<Uuid>, Vec<i32>) = queue
        .items
        .iter()
        .filter(|item| item.stored_position.is_some_and(|stored| stored != item.position))
        .map(|item| (item.id, item.position))
        .unzip();
    if !ids.is_empty() {
        sqlx::query(
            "UPDATE station_queue sq SET position = moved.position
             FROM unnest($1::uuid[], $2::int[]) AS moved(id, position) WHERE sq.id = moved.id",
        )
        .bind(&ids)
        .bind(&positions)
        .execute(&mut *conn)
        .await
        .db_error("failed to renumber queue")?;
        queue_repo::sync_current_song_index_after_renumber(conn, station_id).await?;
    }
    Ok(inserted || !removed.is_empty() || !ids.is_empty())
}
