//! What a queue row remembers about being chosen automatically.
//!
//! Choosing a song moves progress forward (the place in a chart, the round of
//! a shuffle, the item of a clock). Songs are queued long before they air, so
//! when a slot drops them the progress has to go back, or a chart would lose a
//! few places every time the news cut in.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::errors::{AppError, DbResult};
use crate::scheduling::models::AutoDjMode;
use crate::stations::queue_repo;

/// `station_queue.auto_pick`
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct AutoPick {
    /// Run key of the slot the row was queued for, `None` outside slots.
    pub run: Option<String>,
    /// Queued by a rotation.
    #[serde(default)]
    pub rotation: bool,
    /// The playlist the station's own AutoDJ took the song from. Unless it is a
    /// chart, such rows are no run of it, so they have no origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist: Option<Uuid>,
    /// In the order the changes were made.
    pub undo: Vec<Undo>,
}

/// The state before a change; `None` where there was none.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum Undo {
    /// `cycle` of the row's own song.
    Shuffle {
        source: String,
        song_id: Uuid,
        cycle: Option<i32>,
    },
    Sequence {
        source: String,
        mode: AutoDjMode,
        last: Option<(Uuid, i32)>,
    },
    Chart {
        playlist_id: Uuid,
        last: Option<(String, Option<Uuid>, i32)>,
    },
    Clock {
        clock_id: Uuid,
        last: Option<(String, i32, i32)>,
    },
    Rotation {
        id: Uuid,
        songs_counter: i32,
        last_fired_at: Option<DateTime<Utc>>,
    },
    /// A regular song moved the counters of all rotations.
    RotationsCounted,
}

/// Rows chosen automatically that have not started. `$2` is an item on air
/// that the stored cursor may not know yet.
const UPCOMING_PICKS: &str = "sq.station_id = $1 AND sq.auto_pick IS NOT NULL AND sq.id IS DISTINCT FROM $2
     AND sq.id IS DISTINCT FROM st.current_queue_item_id AND sq.id <> ALL(st.consumed_queue_item_ids)";

type PickedRow = (Uuid, Json<AutoPick>);

async fn upcoming(connection: &mut PgConnection, station_id: Uuid, on_air: Option<Uuid>) -> Result<Vec<PickedRow>, AppError> {
    sqlx::query_as(&format!(
        "SELECT sq.id, sq.auto_pick FROM station_queue sq JOIN stations st ON st.id = sq.station_id
         WHERE {UPCOMING_PICKS} ORDER BY sq.position"
    ))
    .bind(station_id)
    .bind(on_air)
    .fetch_all(connection)
    .await
    .db_error("failed to find automatically queued songs")
}

/// Removes the rows, which have to be the last ones, and takes the choices
/// back.
async fn take_back(connection: &mut PgConnection, station_id: Uuid, rows: &[PickedRow]) -> Result<(), AppError> {
    for change in rows.iter().rev().flat_map(|(_, pick)| pick.undo.iter().rev()) {
        undo(&mut *connection, station_id, change).await?;
    }
    let item_ids: Vec<Uuid> = rows.iter().map(|(id, _)| *id).collect();
    queue_repo::remove_queue_items(connection, station_id, &item_ids).await
}

/// Removes the automatically chosen rows that have not started and takes the
/// choices back. Expects `lock_station_queue`.
pub(super) async fn drop_upcoming(connection: &mut PgConnection, station_id: Uuid, on_air: Option<Uuid>) -> Result<(), AppError> {
    let rows = upcoming(&mut *connection, station_id, on_air).await?;
    take_back(connection, station_id, &rows).await
}

/// [`drop_upcoming`] from the first of `item_ids` on. Returns whether one of
/// them was there.
pub(super) async fn drop_from_first_of(
    connection: &mut PgConnection,
    station_id: Uuid,
    on_air: Option<Uuid>,
    item_ids: &[Uuid],
) -> Result<bool, AppError> {
    if item_ids.is_empty() {
        return Ok(false);
    }
    let rows = upcoming(&mut *connection, station_id, on_air).await?;
    let Some(first) = rows.iter().position(|(id, _)| item_ids.contains(id)) else {
        return Ok(false);
    };
    take_back(connection, station_id, &rows[first..]).await?;
    Ok(true)
}

/// Whether a song chosen automatically that has not started may play on some
/// dates only.
pub(crate) async fn has_dated(db: impl sqlx::PgExecutor<'_>, station_id: Uuid, on_air: Option<Uuid>) -> Result<bool, AppError> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM station_queue sq JOIN stations st ON st.id = sq.station_id JOIN songs s ON s.id = sq.song_id
                        WHERE {UPCOMING_PICKS} AND (s.valid_from IS NOT NULL OR s.valid_until IS NOT NULL))"
    ))
    .bind(station_id)
    .bind(on_air)
    .fetch_one(db)
    .await
    .db_error("failed to look for queued songs with dates")
}

/// The not started rows of a slot, in queue order, and whether each is a song.
pub(super) async fn upcoming_of_run(
    connection: &mut PgConnection,
    station_id: Uuid,
    on_air: Option<Uuid>,
    run_key: &str,
) -> Result<Vec<(Uuid, bool)>, AppError> {
    sqlx::query_as(&format!(
        "SELECT sq.id, sq.song_id IS NOT NULL FROM station_queue sq JOIN stations st ON st.id = sq.station_id
         WHERE {UPCOMING_PICKS} AND sq.auto_pick->>'run' = $3 ORDER BY sq.position"
    ))
    .bind(station_id)
    .bind(on_air)
    .bind(run_key)
    .fetch_all(connection)
    .await
    .db_error("failed to find the songs of a slot")
}

/// Progress of something deleted meanwhile is gone with it, so nothing is ever
/// inserted here.
async fn undo(connection: &mut PgConnection, station_id: Uuid, change: &Undo) -> Result<(), AppError> {
    let query = match change {
        Undo::Shuffle {
            source,
            song_id,
            cycle: Some(cycle),
        } => sqlx::query("UPDATE station_shuffle_played SET cycle = $4 WHERE station_id = $1 AND source_key = $2 AND song_id = $3")
            .bind(station_id)
            .bind(source)
            .bind(song_id)
            .bind(cycle),
        Undo::Shuffle {
            source,
            song_id,
            cycle: None,
        } => sqlx::query("DELETE FROM station_shuffle_played WHERE station_id = $1 AND source_key = $2 AND song_id = $3")
            .bind(station_id)
            .bind(source)
            .bind(song_id),
        Undo::Sequence {
            source,
            mode,
            last: Some((song_id, index)),
        } => sqlx::query(
            "UPDATE station_sequence_progress SET last_song_id = $4, last_index = $5
             WHERE station_id = $1 AND source_key = $2 AND mode = $3",
        )
        .bind(station_id)
        .bind(source)
        .bind(*mode)
        .bind(song_id)
        .bind(index),
        Undo::Sequence { source, mode, last: None } => {
            sqlx::query("DELETE FROM station_sequence_progress WHERE station_id = $1 AND source_key = $2 AND mode = $3")
                .bind(station_id)
                .bind(source)
                .bind(*mode)
        }
        Undo::Chart {
            playlist_id,
            last: Some((run_key, song_id, position)),
        } => sqlx::query(
            "UPDATE station_chart_progress SET run_key = $3, last_song_id = $4, last_position = $5, updated_at = NOW()
             WHERE station_id = $1 AND playlist_id = $2",
        )
        .bind(station_id)
        .bind(playlist_id)
        .bind(run_key)
        .bind(song_id)
        .bind(position),
        Undo::Chart { playlist_id, last: None } => {
            sqlx::query("DELETE FROM station_chart_progress WHERE station_id = $1 AND playlist_id = $2")
                .bind(station_id)
                .bind(playlist_id)
        }
        Undo::Clock {
            clock_id,
            last: Some((run_key, item_position, taken)),
        } => sqlx::query(
            "UPDATE station_clock_progress SET run_key = $3, item_position = $4, taken = $5, updated_at = NOW()
             WHERE station_id = $1 AND clock_id = $2",
        )
        .bind(station_id)
        .bind(clock_id)
        .bind(run_key)
        .bind(item_position)
        .bind(taken),
        Undo::Clock { clock_id, last: None } => sqlx::query("DELETE FROM station_clock_progress WHERE station_id = $1 AND clock_id = $2")
            .bind(station_id)
            .bind(clock_id),
        Undo::Rotation {
            id,
            songs_counter,
            last_fired_at,
        } => sqlx::query("UPDATE station_rotations SET songs_counter = $3, last_fired_at = $4 WHERE station_id = $1 AND id = $2")
            .bind(station_id)
            .bind(id)
            .bind(songs_counter)
            .bind(last_fired_at),
        // A rotation may be younger than the song.
        Undo::RotationsCounted => {
            sqlx::query("UPDATE station_rotations SET songs_counter = GREATEST(songs_counter - 1, 0) WHERE station_id = $1")
                .bind(station_id)
        }
    };
    query
        .execute(connection)
        .await
        .db_error("failed to take back an automatic choice")?;
    Ok(())
}
