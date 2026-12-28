//! Blocks inside `station_queue`: placement, gluing and rule evaluation.
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use super::models::{BlockKind, Placement, PlaySettings, Trigger};
use super::plan::{role_heir, Block, Content, Item, Jingle, Kind, Queue, Song, Speech};
use crate::campaigns::breaks::{self, AdRow};
use crate::errors::{AppError, DbResult};
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::songs::artists::artists_sql;
use crate::stations::queue_repo;
use crate::tts::models::{BlockStatus, Pregenerate};

/// Rows that have not started yet; `st` is the station of the row `sq`.
pub(crate) const NOT_STARTED: &str = "sq.id IS DISTINCT FROM st.current_queue_item_id AND sq.id <> ALL(st.consumed_queue_item_ids)";

/// Blocks placed for a time of day or an interval, not for a song: those of
/// such rules, and ad breaks.
pub(crate) const CLOCK_BLOCKS: &str = "SELECT b.queue_item_id FROM tts_blocks b JOIN station_tts_rules r ON r.id = b.rule_id
     WHERE r.trigger IN ('schedule', 'interval')
     UNION ALL SELECT b.queue_item_id FROM jingle_blocks b JOIN station_jingle_rules r ON r.id = b.rule_id
     WHERE r.trigger IN ('schedule', 'interval')
     UNION ALL SELECT b.queue_item_id FROM jingle_blocks b WHERE b.ad_group IS NOT NULL
     UNION ALL SELECT b.queue_item_id FROM tts_blocks b WHERE b.ad_group IS NOT NULL";

/// Prepares the queue for ending the item on air at `now`, before its time.
///
/// Blocks about the song that is cut go. What `schedule` and `interval` rules
/// put behind it stays, but those were placed for the natural end of the song:
/// a time of day that is still to come is announced later instead.
/// Expects `lock_station_queue`.
pub(crate) async fn before_cut(conn: &mut PgConnection, station_id: Uuid, on_air: Uuid, now: DateTime<Utc>) -> Result<(), AppError> {
    for kind in BlockKind::ALL {
        let (rules, blocks) = (kind.rules_table(), kind.blocks_table());
        // The item on air can itself be a block behind the song.
        sqlx::query(&format!(
            "WITH behind AS (
                 SELECT sq.id, r.id AS rule_id, r.trigger IN ('schedule', 'interval') AS by_clock,
                        r.trigger = 'schedule' AS by_time, COALESCE(r.last_fired_at > $3, false) AS early
                 FROM station_queue sq
                 JOIN stations st ON st.id = sq.station_id
                 JOIN {blocks} b ON b.queue_item_id = sq.id
                 JOIN {rules} r ON r.id = b.rule_id
                 WHERE sq.station_id = $1 AND sq.id <> $2 AND {NOT_STARTED} AND b.placement = 'after'
                   AND b.anchor_item_id IN (
                       SELECT $2
                       UNION ALL SELECT anchor_item_id FROM tts_blocks WHERE queue_item_id = $2 AND placement = 'after'
                       UNION ALL SELECT anchor_item_id FROM jingle_blocks WHERE queue_item_id = $2 AND placement = 'after')
             ), rewound AS (
                 UPDATE {rules} r SET last_fired_at = $3 FROM behind WHERE r.id = behind.rule_id AND behind.by_clock AND behind.early
             )
             DELETE FROM station_queue WHERE id IN (SELECT id FROM behind WHERE NOT by_clock OR by_time AND early)"
        ))
        .bind(station_id)
        .bind(on_air)
        .bind(now)
        .execute(&mut *conn)
        .await
        .db_error("failed to drop the blocks of a cut song")?;
    }
    breaks::before_cut(conn, station_id, now).await
}

/// Inserts a block that belongs to no rule and returns its queue item id.
/// Without `beside` it goes to the end of the queue. Expects
/// `lock_station_queue`; the caller syncs the streamer after the commit.
pub(crate) async fn insert_manual(
    conn: &mut PgConnection,
    station_id: Uuid,
    beside: Option<Uuid>,
    placement: Option<Placement>,
    play: PlaySettings,
    content: Content,
) -> Result<Uuid, AppError> {
    if !play.takes_turn() {
        return insert_overlay(conn, station_id, beside, placement, play, content).await;
    }
    let mut queue = load(&mut *conn, station_id).await?;
    let requested = match beside {
        Some(item_id) => {
            let index = queue
                .items
                .iter()
                .position(|item| item.id == item_id)
                .ok_or_else(|| AppError::not_found("Queue item not found".into()))?;
            match placement.unwrap_or(Placement::Before) {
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
    let block = Block {
        play,
        ..Block::manual(content)
    };
    let item = Item::new_block(block, queue.items.get(neighbour));
    let id = item.id;
    queue.items.insert(index, item);

    let orphans = queue.glue();
    queue.renumber();
    save(conn, station_id, &queue, &orphans).await?;
    Ok(id)
}

/// [`insert_manual`] for overlays and bridges. Without `over` an overlay airs
/// as soon as it is ready, over whatever plays then.
async fn insert_overlay(
    conn: &mut PgConnection,
    station_id: Uuid,
    over: Option<Uuid>,
    placement: Option<Placement>,
    play: PlaySettings,
    content: Content,
) -> Result<Uuid, AppError> {
    let mut queue = load(&mut *conn, station_id).await?;
    let anchor = match over {
        Some(item_id) => Some(
            queue
                .overlay_anchor(item_id)
                .ok_or_else(|| AppError::not_found("Queue item not found".into()))?,
        ),
        None => None,
    };
    let placement = match placement {
        // The boundary in front of the current item has passed; the next one
        // is behind it.
        _ if play.is_bridge() && anchor.is_some() && anchor == queue.current_index() => Placement::After,
        placement => placement.unwrap_or(Placement::Before),
    };
    let (anchor, placement) = match anchor.filter(|_| play.is_bridge()) {
        Some(index) => {
            let (index, placement) = queue.outside_break(index, placement);
            (Some(index), placement)
        }
        None => (anchor, placement),
    };
    let block = Block {
        anchor_item_id: anchor.map(|index| queue.items[index].id),
        placement,
        play,
        airs_at: anchor.is_none().then(Utc::now),
        ..Block::manual(content)
    };
    let neighbour = anchor.or_else(|| queue.current_index());
    let item = Item::new_block(block, neighbour.map(|index| &queue.items[index]));
    let id = item.id;
    queue.items.push(item);

    let orphans = queue.glue();
    queue.renumber();
    save(conn, station_id, &queue, &orphans).await?;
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

    for kind in BlockKind::ALL {
        sqlx::query(&format!(
            "DELETE FROM station_queue sq USING {} b, stations st
             WHERE b.queue_item_id = sq.id AND st.id = sq.station_id
               AND sq.station_id = $1 AND b.anchor_item_id = ANY($2) AND {NOT_STARTED}",
            kind.blocks_table()
        ))
        .bind(station_id)
        .bind(item_ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to remove glued blocks")?;
    }
    Ok(())
}

/// Moves a playlist edge from one song to another, together with the blocks
/// and the evaluation state of the rules listening for that edge.
async fn hand_over(conn: &mut PgConnection, queue: &Queue, from: &Item, to: &Item, trigger: Trigger) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE station_queue
         SET playlist_first = playlist_first OR $2, playlist_last = playlist_last OR $3
         WHERE id = $1",
    )
    .bind(to.id)
    .bind(trigger == Trigger::PlaylistStart)
    .bind(trigger == Trigger::PlaylistEnd)
    .execute(&mut *conn)
    .await
    .db_error("failed to hand over playlist edge")?;
    for kind in BlockKind::ALL {
        let (rules, blocks) = (kind.rules_table(), kind.blocks_table());
        sqlx::query(&format!(
            "UPDATE station_queue SET rule_ids = rule_ids || ARRAY(SELECT id FROM {rules} WHERE id = ANY($2) AND trigger = $3)
             WHERE id = $1"
        ))
        .bind(to.id)
        .bind(&from.rule_ids)
        .bind(trigger)
        .execute(&mut *conn)
        .await
        .db_error("failed to hand over evaluated rules")?;
        sqlx::query(&format!(
            "UPDATE {blocks} b SET anchor_item_id = $2
             FROM {rules} r
             WHERE r.id = b.rule_id AND r.trigger = $3 AND b.anchor_item_id = $1
               AND NOT ($4 AND b.placement = 'before')"
        ))
        .bind(from.id)
        .bind(to.id)
        .bind(trigger)
        // Too late to announce a song that already plays.
        .bind(Some(to.id) == queue.current)
        .execute(&mut *conn)
        .await
        .db_error("failed to hand over blocks")?;
    }
    Ok(())
}

/// Removes the not yet played blocks of a rule and forgets which songs it was
/// evaluated against, so an edited rule is applied from scratch.
pub async fn reset_rule(conn: &mut PgConnection, kind: BlockKind, rule_id: Uuid) -> Result<(), AppError> {
    let (rules, blocks) = (kind.rules_table(), kind.blocks_table());
    let station_id: Option<Uuid> = sqlx::query_scalar(&format!("SELECT station_id FROM {rules} WHERE id = $1"))
        .bind(rule_id)
        .fetch_optional(&mut *conn)
        .await
        .db_error("failed to find a rule")?;
    let Some(station_id) = station_id else {
        return Ok(());
    };
    lock_station_queue(&mut *conn, station_id).await?;
    sqlx::query(&format!(
        "DELETE FROM station_queue sq USING {blocks} b, stations st
         WHERE b.queue_item_id = sq.id AND st.id = sq.station_id AND b.rule_id = $1 AND {NOT_STARTED}"
    ))
    .bind(rule_id)
    .execute(&mut *conn)
    .await
    .db_error("failed to remove the blocks of a rule")?;
    sqlx::query("UPDATE station_queue SET rule_ids = array_remove(rule_ids, $2) WHERE station_id = $1 AND $2 = ANY(rule_ids)")
        .bind(station_id)
        .bind(rule_id)
        .execute(&mut *conn)
        .await
        .db_error("failed to reset the evaluation of a rule")?;
    // Times that already passed stay silent, like those of a new rule.
    sqlx::query(&format!(
        "UPDATE {rules} SET songs_counter = 0, last_fired_at = NOW() WHERE id = $1"
    ))
    .bind(rule_id)
    .execute(conn)
    .await
    .db_error("failed to reset the state of a rule")?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct QueueRow {
    id: Uuid,
    position: i32,
    origin_playlist_id: Option<Uuid>,
    is_auto_dj: bool,
    playlist_first: bool,
    playlist_last: bool,
    rule_ids: Vec<Uuid>,
    #[sqlx(flatten)]
    song: SongColumns,
    #[sqlx(flatten)]
    block: BlockColumns,
    #[sqlx(flatten)]
    speech: SpeechColumns,
    jingle_id: Option<Uuid>,
    jingle_ms: i32,
    #[sqlx(flatten)]
    ad: AdColumns,
}

#[derive(sqlx::FromRow)]
struct SongColumns {
    song_id: Option<Uuid>,
    title: String,
    artist: String,
    artists: Vec<String>,
    album: String,
    duration: i32,
    file_path: String,
    missing: bool,
}

#[derive(sqlx::FromRow)]
struct BlockColumns {
    rule_id: Option<Uuid>,
    rule_created_at: Option<DateTime<Utc>>,
    anchor_item_id: Option<Uuid>,
    placement: Placement,
    #[sqlx(flatten)]
    play: PlaySettings,
    airs_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct AdColumns {
    ad_break_id: Option<Uuid>,
    ad_group: Option<Uuid>,
    ad_order: Option<i16>,
    ad_airs_at: Option<DateTime<Utc>>,
    campaign_id: Option<Uuid>,
}

impl AdColumns {
    fn into_row(self) -> Option<AdRow> {
        Some(AdRow {
            break_id: self.ad_break_id,
            group: self.ad_group?,
            order: self.ad_order?,
            airs_at: self.ad_airs_at?,
            campaign_id: self.campaign_id,
        })
    }
}

#[derive(sqlx::FromRow)]
struct SpeechColumns {
    template_id: Option<Uuid>,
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

impl SpeechColumns {
    fn into_speech(self) -> Option<Speech> {
        Some(Speech {
            template_id: self.template_id?,
            pregenerate: self.pregenerate,
            pregenerate_songs: self.pregenerate_songs,
            status: self.status,
            context_key: self.context_key,
            planned_at: self.planned_at,
            clip_id: self.clip_id,
            clip_ms: self.clip_ms,
            error: self.error,
            next_attempt_at: self.next_attempt_at,
        })
    }
}

impl QueueRow {
    fn into_item(self) -> Option<Item> {
        let kind = match self.song.song_id {
            Some(id) => Kind::Song(Song {
                id,
                title: self.song.title,
                artist: self.song.artist,
                artists: self.song.artists,
                album: self.song.album,
                duration: self.song.duration,
                file_path: self.song.file_path,
                missing: self.song.missing,
            }),
            None => Kind::Block(Block {
                rule_id: self.block.rule_id,
                rule_created_at: self.block.rule_created_at,
                anchor_item_id: self.block.anchor_item_id,
                placement: self.block.placement,
                play: self.block.play,
                airs_at: self.block.airs_at,
                ad: self.ad.into_row(),
                content: match self.jingle_id {
                    Some(id) => Content::Jingle(Jingle {
                        id,
                        duration_ms: self.jingle_ms,
                    }),
                    None => Content::Speech(self.speech.into_speech()?),
                },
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
            rule_ids: self.rule_ids,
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
    let rows = sqlx::query_as::<_, QueueRow>(&format!(
        "SELECT sq.id, sq.position, sq.origin_playlist_id, sq.is_auto_dj, sq.playlist_first, sq.playlist_last, sq.rule_ids,
                sq.song_id, COALESCE(s.title, '') AS title, COALESCE(s.artist, '') AS artist, COALESCE(s.album, '') AS album,
                COALESCE({artists}, '{{}}') AS artists,
                COALESCE(s.duration, 0) AS duration, COALESCE(s.file_path, '') AS file_path,
                s.missing_since IS NOT NULL AS missing,
                COALESCE(b.rule_id, jb.rule_id) AS rule_id, COALESCE(r.created_at, jr.created_at) AS rule_created_at,
                COALESCE(b.anchor_item_id, jb.anchor_item_id) AS anchor_item_id,
                COALESCE(b.placement, jb.placement, 'before') AS placement,
                COALESCE(b.mode, jb.mode, 'insert') AS mode, COALESCE(b.overlay_offset_ms, jb.overlay_offset_ms, 0) AS overlay_offset_ms,
                COALESCE(b.duck, jb.duck, true) AS duck, COALESCE(b.duck_db, jb.duck_db, 0) AS duck_db,
                COALESCE(b.overlay_target, jb.overlay_target, 'song') AS overlay_target,
                COALESCE(b.lead_in_ms, jb.lead_in_ms, 0) AS lead_in_ms, COALESCE(b.lead_out_ms, jb.lead_out_ms, 0) AS lead_out_ms,
                COALESCE(b.keep_in_recordings, jb.keep_in_recordings, false) AS keep_in_recordings,
                COALESCE(b.airs_at, jb.airs_at) AS airs_at,
                b.template_id, COALESCE(b.pregenerate, 'none') AS pregenerate,
                COALESCE(b.pregenerate_songs, 5) AS pregenerate_songs, COALESCE(b.status, 'pending') AS status,
                COALESCE(b.context_key, '') AS context_key, b.planned_at, b.clip_id, COALESCE(c.duration_ms, 0) AS clip_ms,
                b.error, b.next_attempt_at,
                jb.jingle_id,
                CASE WHEN jb.mode = 'bridge' AND j.id IS NOT NULL
                     THEN ROUND((COALESCE(NULLIF(j.cue_out, 0), j.duration_ms / 1000.0::float8) - j.cue_in) * 1000)::int
                     ELSE COALESCE(j.duration_ms, 0) END AS jingle_ms,
                COALESCE(b.ad_break_id, jb.ad_break_id) AS ad_break_id, COALESCE(b.ad_group, jb.ad_group) AS ad_group,
                COALESCE(b.ad_order, jb.ad_order) AS ad_order, COALESCE(b.ad_airs_at, jb.ad_airs_at) AS ad_airs_at, js.campaign_id
         FROM station_queue sq
         LEFT JOIN songs s ON s.id = sq.song_id
         LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
         LEFT JOIN station_tts_rules r ON r.id = b.rule_id
         LEFT JOIN tts_clips c ON c.id = b.clip_id
         LEFT JOIN jingle_blocks jb ON jb.queue_item_id = sq.id
         LEFT JOIN station_jingle_rules jr ON jr.id = jb.rule_id
         LEFT JOIN station_jingles j ON j.id = jb.jingle_id
         LEFT JOIN station_jingle_sets js ON js.id = j.set_id
         WHERE sq.station_id = $1
         ORDER BY sq.position, sq.created_at, sq.id",
        artists = artists_sql("s"),
    ))
    .bind(station_id)
    .fetch_all(conn)
    .await
    .db_error("failed to load station queue")?;
    let items: Vec<Item> = rows.into_iter().filter_map(QueueRow::into_item).collect();

    // Before the first handover of a station only the position to begin at is
    // stored, and the overlays that were heard.
    let (current, consumed) = if cursor_format == 0 {
        let played = items.iter().filter(|item| item.position < legacy_position);
        (None, played.map(|item| item.id).chain(consumed).collect())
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
            .db_error("failed to remove blocks")?;
        sqlx::query(
            "UPDATE stations SET consumed_queue_item_ids = ARRAY(
                 SELECT id FROM unnest(consumed_queue_item_ids) AS id WHERE id <> ALL($2))
             WHERE id = $1 AND consumed_queue_item_ids && $2",
        )
        .bind(station_id)
        .bind(&ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to forget removed blocks")?;
    }

    let mut inserted = false;
    for item in &queue.items {
        let (Kind::Block(block), None) = (&item.kind, item.stored_position) else {
            continue;
        };
        inserted = true;
        insert_block(&mut *conn, station_id, item, block).await?;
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

async fn insert_block(conn: &mut PgConnection, station_id: Uuid, item: &Item, block: &Block) -> Result<(), AppError> {
    sqlx::query("INSERT INTO station_queue (id, station_id, position, origin_playlist_id, is_auto_dj) VALUES ($1, $2, $3, $4, $5)")
        .bind(item.id)
        .bind(station_id)
        .bind(item.position)
        .bind(item.origin_playlist_id)
        .bind(item.is_auto_dj)
        .execute(&mut *conn)
        .await
        .db_error("failed to queue a block")?;
    let query = match &block.content {
        Content::Speech(speech) => sqlx::query(
            "INSERT INTO tts_blocks (queue_item_id, rule_id, anchor_item_id, placement, mode, overlay_offset_ms, duck_db, overlay_target,
                                     duck, lead_in_ms, lead_out_ms, airs_at, keep_in_recordings, template_id, pregenerate, pregenerate_songs)
             VALUES ($4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $1, $2, $3)",
        )
        .bind(speech.template_id)
        .bind(speech.pregenerate)
        .bind(speech.pregenerate_songs),
        Content::Jingle(jingle) => sqlx::query(
            "INSERT INTO jingle_blocks (queue_item_id, rule_id, anchor_item_id, placement, mode, overlay_offset_ms, duck_db, overlay_target,
                                        duck, lead_in_ms, lead_out_ms, airs_at, keep_in_recordings, jingle_id)
             VALUES ($2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $1)",
        )
        .bind(jingle.id),
    };
    query
        .bind(item.id)
        .bind(block.rule_id)
        .bind(block.anchor_item_id)
        .bind(block.placement)
        .bind(block.play.mode)
        .bind(block.play.overlay_offset_ms)
        .bind(block.play.duck_db)
        .bind(block.play.overlay_target)
        .bind(block.play.duck)
        .bind(block.play.lead_in_ms)
        .bind(block.play.lead_out_ms)
        .bind(block.airs_at)
        .bind(block.play.keep_in_recordings)
        .execute(&mut *conn)
        .await
        .db_error("failed to insert a block")?;
    let Some(ad) = &block.ad else {
        return Ok(());
    };
    let kind = match block.content {
        Content::Speech(_) => BlockKind::Tts,
        Content::Jingle(_) => BlockKind::Jingle,
    };
    breaks::save_row(conn, item.id, kind, ad).await
}
