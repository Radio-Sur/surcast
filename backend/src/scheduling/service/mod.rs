pub mod auto_fill;
mod chart;
mod overlap;
mod picks;
pub mod recurrence;
mod rotation;
mod selection;
mod slots;
mod song_merge;

pub(crate) use overlap::{Series, WeeklyHours};
pub use recurrence::*;
pub(crate) use slots::{has_begun, ActiveSlot, Slots};
pub(crate) use song_merge::ProgressMerge;

use chrono::{DateTime, Local};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use self::auto_fill::{Fill, Filled};
use crate::blocks::queue::CLOCK_BLOCKS;
use crate::errors::{AppError, DbResult};
use crate::stations::queue_repo;

pub async fn fill_queue_from_schedule(db: &PgPool, station_id: Uuid, music_dir: &str) -> Result<(), AppError> {
    // One advisory lock for the whole fill, so a manual trigger and a
    // streamer commit-fill can never count the queue from interleaved
    // cursor states (which used to over- and under-fill the window).
    let mut transaction = db.begin().await.db_error("failed to begin AutoDJ queue transaction")?;
    self::auto_fill::lock_station_queue(&mut transaction, station_id).await?;
    let analyze = fill_queue_from_schedule_locked(&mut transaction, station_id).await?;
    transaction.commit().await.db_error("failed to commit AutoDJ queue fill")?;
    spawn_pending_analyses(db, station_id, music_dir, &analyze);
    Ok(())
}

/// Song analysis is a side effect that cannot be rolled back: it must only
/// run after the fill transaction committed, never for rows a failed attempt
/// rolled back (a retry would otherwise analyze the same song repeatedly).
pub(crate) fn spawn_pending_analyses(db: &PgPool, station_id: Uuid, music_dir: &str, analyze: &[Uuid]) {
    for song_id in analyze {
        crate::songs::analysis::spawn_analysis(db, *song_id, station_id, music_dir);
    }
}

/// Fill variant that runs inside an already locked transaction. The caller
/// owns the advisory lock; no nested transaction is opened.
pub(crate) async fn fill_queue_from_schedule_locked(connection: &mut PgConnection, station_id: Uuid) -> Result<Vec<Uuid>, AppError> {
    fill_queue_at(connection, station_id, Local::now()).await
}

pub(crate) async fn fill_queue_at(connection: &mut PgConnection, station_id: Uuid, now: DateTime<Local>) -> Result<Vec<Uuid>, AppError> {
    let slots = Slots::load(&mut *connection, station_id).await?;
    let (slot, now) = slots.on_queue(&mut *connection, station_id, now).await?;
    let mut fill = Fill::new(&mut *connection, station_id, slot.as_ref(), now, false, None).await?;
    fill.drop_out_of_date(&mut *connection).await?;
    Ok(fill.run(connection).await?.song_ids)
}

/// Chooses again what was chosen automatically and will be outside its dates
/// when it airs, because time went on or the dates were changed. `on_air` is
/// the item the runtime plays, which the stored cursor may not know yet.
/// Returns whether anything had to go; the caller syncs the streamer then.
pub(crate) async fn replace_out_of_date(
    db: &PgPool,
    station_id: Uuid,
    on_air: Option<Uuid>,
    now: DateTime<Local>,
    music_dir: &str,
) -> Result<bool, AppError> {
    // Hardly any station has some, and this is asked every few seconds.
    if !picks::has_dated(db, station_id, on_air).await? {
        return Ok(false);
    }
    let mut transaction = queue_repo::begin_queue_change(db, station_id).await?;
    let slots = Slots::load(&mut transaction, station_id).await?;
    let (slot, now) = slots.on_queue(&mut transaction, station_id, now).await?;
    let mut fill = Fill::new(&mut transaction, station_id, slot.as_ref(), now, false, on_air).await?;
    if !fill.drop_out_of_date(&mut transaction).await? {
        return Ok(false);
    }
    let filled = fill.run(&mut transaction).await?;
    transaction.commit().await.db_error("failed to commit the replacement of songs")?;
    spawn_pending_analyses(db, station_id, music_dir, &filled.song_ids);
    Ok(true)
}

/// What a slot that took over the queue put there.
pub(crate) struct Takeover {
    /// Rows that had started before, the one on air among them.
    pub started: Vec<Uuid>,
    pub song_ids: Vec<Uuid>,
}

/// Lets `slot` begin right after the item on air: songs chosen automatically
/// that have not started are dropped, and the slot fills the queue. `on_air` is
/// the item the runtime plays, which the stored cursor may not know yet.
///
/// Rows queued by hand stay. They follow the first song of the slot: the slot
/// begins on time, and a request is not put off until a long playlist or a
/// chart is over. Announcements and jingles that a time of day or an interval
/// has already put into the queue are due now and play before the slot.
///
/// `None` when the slot itself has nothing to play: what is queued must not be
/// given up for nothing, so the caller has to roll back then.
/// Expects `lock_station_queue`.
pub(crate) async fn take_over_queue(
    connection: &mut PgConnection,
    station_id: Uuid,
    slot: &ActiveSlot,
    on_air: Option<Uuid>,
    now: DateTime<Local>,
) -> Result<Option<Takeover>, AppError> {
    picks::drop_upcoming(&mut *connection, station_id, on_air).await?;
    let Filled { song_ids, by_slot } = Fill::new(&mut *connection, station_id, Some(slot), now, true, on_air)
        .await?
        .run(&mut *connection)
        .await?;
    if !by_slot {
        return Ok(None);
    }

    let rows = picks::upcoming_of_run(&mut *connection, station_id, on_air, &slot.run_key).await?;
    let opening = rows.iter().position(|(_, is_song)| *is_song).map_or(rows.len(), |index| index + 1);
    let item_ids: Vec<Uuid> = rows.into_iter().map(|(id, _)| id).collect();
    let others: Vec<(Uuid, bool, bool)> = sqlx::query_as(&format!(
        "SELECT sq.id, sq.id = ANY(st.consumed_queue_item_ids) OR sq.id IS NOT DISTINCT FROM st.current_queue_item_id
                       OR sq.id IS NOT DISTINCT FROM $3,
                sq.id IN ({CLOCK_BLOCKS})
         FROM station_queue sq JOIN stations st ON st.id = sq.station_id
         WHERE sq.station_id = $1 AND sq.id <> ALL($2) ORDER BY sq.position",
    ))
    .bind(station_id)
    .bind(&item_ids)
    .bind(on_air)
    .fetch_all(&mut *connection)
    .await
    .db_error("failed to load the queue")?;
    let (mut started, mut due, mut by_hand) = (Vec::new(), Vec::new(), Vec::new());
    for (id, has_started, is_clock_block) in others {
        if has_started {
            started.push(id);
        } else if is_clock_block {
            due.push(id);
        } else {
            by_hand.push(id);
        }
    }
    let order = [&started, &due, &item_ids[..opening], &by_hand, &item_ids[opening..]].concat();
    queue_repo::reorder_queue_items(&mut *connection, station_id, &order).await?;
    queue_repo::settle_queue(connection, station_id).await?;
    Ok(Some(Takeover { started, song_ids }))
}
