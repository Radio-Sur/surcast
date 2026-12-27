use sqlx::PgPool;
use uuid::Uuid;

use super::{queue_state::QueueCursor, SongInfo};
use crate::errors::AppError;
use crate::stations::{queue_repo, repository};

pub struct QueueRepository {
    db: PgPool,
    station_id: Uuid,
    music_dir: String,
}

impl QueueRepository {
    pub fn new(db: PgPool, station_id: Uuid, music_dir: String) -> Self {
        Self { db, station_id, music_dir }
    }

    pub(crate) fn station_id(&self) -> Uuid {
        self.station_id
    }

    pub(crate) async fn load(&self) -> Result<Vec<SongInfo>, AppError> {
        repository::find_station_song_info(&self.db, self.station_id, &self.music_dir).await
    }

    pub(crate) async fn persist_cursor_if_current(
        &self,
        previous_current_queue_item_id: Option<Uuid>,
        cursor: &QueueCursor,
    ) -> Result<(), sqlx::Error> {
        let result = sqlx::query(
            "UPDATE stations
             SET current_queue_item_id = $1,
                 consumed_queue_item_ids = $2,
                 current_song_index = $3,
                 current_queue_cursor_format = 1
             WHERE id = $4
               AND (current_queue_cursor_format = 0
                    OR current_queue_item_id IS NOT DISTINCT FROM $5
                    OR current_queue_item_id IS NOT DISTINCT FROM $1)",
        )
        .bind(cursor.current_queue_item_id)
        .bind(&cursor.consumed_queue_item_ids)
        .bind(cursor.legacy_position)
        .bind(self.station_id)
        .bind(previous_current_queue_item_id)
        .execute(&self.db)
        .await?;
        if result.rows_affected() == 1 {
            Ok(())
        } else {
            // The guard failed: the stored cursor references an id that is
            // gone (queue cleared, song deleted while stopped) or was left
            // stale by an older session, so no previous/current id matches.
            // A single streamer owns this station's cursor (the streamer map
            // is keyed by station), so heal it unconditionally — a frozen
            // cursor would otherwise fail every later persist and suppress
            // the AutoDJ refill until the queue drains.
            sqlx::query(
                "UPDATE stations
                 SET current_queue_item_id = $1,
                     consumed_queue_item_ids = $2,
                     current_song_index = $3,
                     current_queue_cursor_format = 1
                 WHERE id = $4",
            )
            .bind(cursor.current_queue_item_id)
            .bind(&cursor.consumed_queue_item_ids)
            .bind(cursor.legacy_position)
            .bind(self.station_id)
            .execute(&self.db)
            .await?;
            Ok(())
        }
    }

    /// Adds a row to the consumed ones without moving the cursor.
    pub(crate) async fn consume(&self, queue_item_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE stations SET consumed_queue_item_ids = array_append(consumed_queue_item_ids, $2)
             WHERE id = $1 AND $2 <> ALL(consumed_queue_item_ids)",
        )
        .bind(self.station_id)
        .bind(queue_item_id)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    pub async fn commit_cursor_and_refill(
        &self,
        previous_current_queue_item_id: Option<Uuid>,
        cursor: &QueueCursor,
    ) -> Result<(), sqlx::Error> {
        // Retries wrap the whole atomic unit (advisory lock + cursor persist +
        // trim + refill) in a fresh transaction every attempt. A failed
        // statement inside a PostgreSQL transaction aborts it — retrying on
        // the same handle is not a retry at all. Rolling the transaction back
        // also undoes any partial inserts a failed fill already made, so the
        // next attempt starts from a clean state.
        let mut attempt = 0u32;
        loop {
            match self.commit_cursor_and_refill_once(previous_current_queue_item_id, cursor).await {
                Ok(()) => return Ok(()),
                Err(error) if attempt < 2 => {
                    attempt += 1;
                    tracing::warn!(station_id = %self.station_id, %error, "queue cursor commit failed; retrying on a fresh transaction");
                    tokio::time::sleep(std::time::Duration::from_millis(100 * u64::from(attempt))).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn commit_cursor_and_refill_once(
        &self,
        previous_current_queue_item_id: Option<Uuid>,
        cursor: &QueueCursor,
    ) -> Result<(), sqlx::Error> {
        // The cursor persist and the AutoDJ refill share one transaction and
        // one advisory lock, so a concurrent fill (manual trigger, idle tick)
        // can never count the upcoming window from a stale cursor state:
        // without the lock the persist could land between another fill's
        // count and insert, over- or under-filling the window.
        let mut transaction = self.db.begin().await?;
        let outcome: Result<Vec<Uuid>, sqlx::Error> = async {
            crate::scheduling::service::auto_fill::lock_station_queue(&mut transaction, self.station_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            let result = sqlx::query(
                "UPDATE stations
                 SET current_queue_item_id = $1,
                     consumed_queue_item_ids = $2,
                     current_song_index = $3,
                     current_queue_cursor_format = 1
                 WHERE id = $4
                   AND (current_queue_cursor_format = 0
                        OR current_queue_item_id IS NOT DISTINCT FROM $5
                        OR current_queue_item_id IS NOT DISTINCT FROM $1)",
            )
            .bind(cursor.current_queue_item_id)
            .bind(&cursor.consumed_queue_item_ids)
            .bind(cursor.legacy_position)
            .bind(self.station_id)
            .bind(previous_current_queue_item_id)
            .execute(&mut *transaction)
            .await?;
            if result.rows_affected() != 1 {
                // The guard failed: the stored cursor references an id that is
                // gone (queue cleared, song deleted while stopped) or was left
                // stale by an older session, so no previous/current id matches.
                // A single streamer owns this station's cursor (the streamer map
                // is keyed by station), so heal it unconditionally — a frozen
                // cursor would otherwise fail every later persist and suppress
                // the AutoDJ refill until the queue drains.
                sqlx::query(
                    "UPDATE stations
                     SET current_queue_item_id = $1,
                         consumed_queue_item_ids = $2,
                         current_song_index = $3,
                         current_queue_cursor_format = 1
                     WHERE id = $4",
                )
                .bind(cursor.current_queue_item_id)
                .bind(&cursor.consumed_queue_item_ids)
                .bind(cursor.legacy_position)
                .bind(self.station_id)
                .execute(&mut *transaction)
                .await?;
            }
            self.trim_played_items_on(&mut transaction).await?;
            // Refill from the locked database state; the in-memory queue can lag
            // rows added or removed by other clients. Runs inside the same
            // transaction so the fill's upcoming count sees the persisted cursor.
            // Newly queued songs are only collected here: their analysis is a
            // side effect that cannot be rolled back, so it must wait for the
            // commit below (a rolled-back attempt must not analyze songs that
            // never made it into the queue, and a retry must not analyze the
            // same song repeatedly).
            crate::scheduling::service::fill_queue_from_schedule_locked(&mut transaction, self.station_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))
        }
        .await;
        match outcome {
            Ok(analyze) => {
                transaction.commit().await?;
                for song_id in analyze {
                    crate::songs::analysis::spawn_analysis(&self.db, song_id, self.station_id, &self.music_dir);
                }
                Ok(())
            }
            Err(error) => {
                // Best effort: the transaction may already be aborted, in
                // which case the rollback itself fails — dropping the
                // transaction rolls back either way.
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    async fn trim_played_items_on(&self, connection: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
        let row: Option<(i32, Vec<Uuid>)> = sqlx::query_as("SELECT played_limit, consumed_queue_item_ids FROM stations WHERE id = $1")
            .bind(self.station_id)
            .fetch_optional(&mut *connection)
            .await?;
        let Some((played_limit, consumed_queue_item_ids)) = row else {
            return Ok(());
        };
        if played_limit <= 0 || consumed_queue_item_ids.is_empty() {
            return Ok(());
        }

        // Queue positions are mutable: insert, reorder, and playlist removal
        // can all renumber them while a live track is playing. Only durable
        // cursor identities establish that a row has been played.
        let played_items: Vec<PlayedItem> = sqlx::query_as(
            "SELECT sq.id, sq.origin_playlist_id, sq.playlist_first, sq.song_id IS NULL AS is_block,
                    COALESCE(b.mode, jb.mode, 'insert') <> 'insert' AS is_overlay
                 FROM station_queue sq
                 LEFT JOIN tts_blocks b ON b.queue_item_id = sq.id
                 LEFT JOIN jingle_blocks jb ON jb.queue_item_id = sq.id
                 WHERE sq.station_id = $1 AND sq.id = ANY($2)
                 ORDER BY sq.position",
        )
        .bind(self.station_id)
        .bind(&consumed_queue_item_ids)
        .fetch_all(&mut *connection)
        .await?;

        let starts = visible_item_starts(&played_items);
        let Some(&kept_from) = starts
            .len()
            .checked_sub(played_limit as usize)
            .and_then(|excess| starts.get(excess))
        else {
            return Ok(());
        };
        let delete_ids: Vec<Uuid> = played_items[..kept_from].iter().map(|item| item.id).collect();
        if delete_ids.is_empty() {
            return Ok(());
        }

        // Errors propagate: a failed DELETE (or the cursor UPDATE below)
        // aborts the surrounding transaction, so swallowing them here would
        // leave the caller running further SQL on an aborted transaction.
        // The caller (commit_cursor_and_refill) rolls back and retries the
        // whole atomic unit on a fresh transaction.
        let deleted_ids: Vec<Uuid> = sqlx::query_scalar("DELETE FROM station_queue WHERE station_id = $1 AND id = ANY($2) RETURNING id")
            .bind(self.station_id)
            .bind(&delete_ids)
            .fetch_all(&mut *connection)
            .await?;
        if deleted_ids.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE stations
             SET consumed_queue_item_ids = ARRAY(
                 SELECT queue_item_id
                 FROM unnest(consumed_queue_item_ids) AS queue_item_id
                 WHERE NOT (queue_item_id = ANY($1))
             )
             WHERE id = $2",
        )
        .bind(&deleted_ids)
        .bind(self.station_id)
        .execute(&mut *connection)
        .await?;
        Ok(())
    }

    /// Runs the AutoDJ / schedule fill. Returns `true` when the fill call
    /// completed, `false` when it failed (DB error, lock timeout, ...) — a
    /// failed fill must be retried by the caller, an empty successful fill
    /// means AutoDJ genuinely had nothing to add.
    pub(crate) async fn refill(&self) -> bool {
        match crate::scheduling::service::fill_queue_from_schedule(&self.db, self.station_id, &self.music_dir).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(station_id = %self.station_id, %error, "AutoDJ successor refill error");
                false
            }
        }
    }

    pub(crate) async fn trim_played_items(&self) {
        let trimmed: Result<(), sqlx::Error> = async {
            let mut transaction = self.db.begin().await?;
            crate::scheduling::service::auto_fill::lock_station_queue(&mut transaction, self.station_id)
                .await
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            self.trim_played_items_on(&mut transaction).await?;
            transaction.commit().await
        }
        .await;
        if let Err(error) = trimmed {
            tracing::warn!(station_id = %self.station_id, %error, "failed to clean up queue items");
        }
    }

    pub(crate) async fn queue_json(&self) -> Result<String, AppError> {
        let items = queue_repo::find_queue_items(&self.db, self.station_id, None).await?;
        serde_json::to_string(&items).map_err(|error| AppError::internal(error.to_string()))
    }
}

#[derive(sqlx::FromRow)]
struct PlayedItem {
    id: Uuid,
    origin_playlist_id: Option<Uuid>,
    playlist_first: bool,
    is_block: bool,
    is_overlay: bool,
}

/// Start indices of the items the panel shows: a playlist run collapses into
/// one, everything else stands alone. A chart queued twice is two runs, and
/// a block between the songs of a run belongs to it whatever its origin is.
/// Overlays are part of the item beside them.
fn visible_item_starts(rows: &[PlayedItem]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut run: Option<Uuid> = None;
    let mut run_has_song = false;
    for (index, row) in rows.iter().enumerate().filter(|(_, row)| !row.is_overlay) {
        let continues = run.is_some()
            && if row.is_block && row.origin_playlist_id != run {
                let next_song = rows[index + 1..].iter().find(|next| !next.is_block);
                next_song.is_some_and(|next| next.origin_playlist_id == run && !next.playlist_first)
            } else {
                // Blocks introducing the run precede its first song.
                row.origin_playlist_id == run && !(row.playlist_first && run_has_song)
            };
        if !continues {
            starts.push(index);
            run = row.origin_playlist_id;
            run_has_song = false;
        }
        run_has_song |= !row.is_block;
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(origin: Option<Uuid>, playlist_first: bool, is_block: bool) -> PlayedItem {
        PlayedItem {
            id: Uuid::new_v4(),
            origin_playlist_id: origin,
            playlist_first,
            is_block,
            is_overlay: false,
        }
    }

    #[test]
    fn chart_passes_and_their_blocks_are_separate_visible_items() {
        let chart = Some(Uuid::new_v4());
        let rows = [
            played(chart, false, true),
            played(chart, true, false),
            played(None, false, true),
            played(chart, false, false),
            played(chart, true, false),
            played(chart, false, false),
            played(None, false, false),
        ];
        assert_eq!(visible_item_starts(&rows), vec![0, 4, 6]);
    }

    #[test]
    fn block_after_a_playlist_run_does_not_join_it() {
        let playlist = Some(Uuid::new_v4());
        let rows = [played(playlist, true, false), played(None, false, true), played(None, false, false)];
        assert_eq!(visible_item_starts(&rows), vec![0, 1, 2]);
    }

    #[test]
    fn overlays_do_not_count_as_visible_items() {
        let playlist = Some(Uuid::new_v4());
        let overlay = |origin| PlayedItem {
            is_overlay: true,
            ..played(origin, false, true)
        };
        let rows = [
            overlay(None),
            played(None, false, false),
            overlay(None),
            played(playlist, true, false),
            overlay(None),
            played(playlist, false, false),
        ];
        assert_eq!(visible_item_starts(&rows), vec![1, 3]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn queue_snapshot_preserves_rows_and_boolean_covers(db: PgPool) {
        let user: Uuid = sqlx::query_scalar("INSERT INTO users (username, password_hash) VALUES ('queue-snapshot', 'hash') RETURNING id")
            .fetch_one(&db)
            .await
            .unwrap();
        let station: Uuid = sqlx::query_scalar("INSERT INTO stations (name, created_by) VALUES ('Snapshot', $1) RETURNING id")
            .bind(user)
            .fetch_one(&db)
            .await
            .unwrap();
        for (position, has_cover) in [(0, true), (1, false)] {
            let song: Uuid = sqlx::query_scalar("INSERT INTO songs (title, file_path, has_cover) VALUES ($1, 'test.mp3', $2) RETURNING id")
                .bind(format!("Song {position}"))
                .bind(has_cover)
                .fetch_one(&db)
                .await
                .unwrap();
            sqlx::query("INSERT INTO station_queue (station_id, song_id, position, is_auto_dj) VALUES ($1, $2, $3, true)")
                .bind(station)
                .bind(song)
                .bind(position)
                .execute(&db)
                .await
                .unwrap();
        }
        let repository = QueueRepository::new(db, station, String::new());
        let queue: serde_json::Value = serde_json::from_str(&repository.queue_json().await.unwrap()).unwrap();
        assert_eq!(queue.as_array().unwrap().len(), 2);
        assert_eq!(queue[0]["title"], "Song 0");
        assert_eq!(queue[0]["has_cover"], true);
        assert_eq!(queue[1]["has_cover"], false);
        assert_eq!(queue[0]["is_auto_dj"], true);
    }

    #[tokio::test]
    async fn queue_snapshot_does_not_turn_database_errors_into_an_empty_queue() {
        let db = crate::streamer::testsupport::unavailable_db();
        db.close().await;
        let repository = QueueRepository::new(db, Uuid::new_v4(), String::new());
        assert!(repository.queue_json().await.is_err());
    }
}
