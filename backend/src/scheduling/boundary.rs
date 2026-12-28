//! Starts schedule slots on time: slots with `start_mode` 'next' or 'exact' do
//! not wait for what is already queued.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, TimeDelta};
use sqlx::{Acquire, PgConnection, PgPool};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use uuid::Uuid;

use crate::api::StreamersMap;
use crate::blocks::plan::Playback;
use crate::blocks::queue::{before_cut, CLOCK_BLOCKS, NOT_STARTED};
use crate::blocks::worker::{Planned, Worker};
use crate::errors::{AppError, DbResult};
use crate::scheduling::models::StartMode;
use crate::scheduling::service::auto_fill::lock_station_queue;
use crate::scheduling::service::{has_begun, replace_out_of_date, spawn_pending_analyses, take_over_queue, ActiveSlot, Slots, Takeover};
use crate::streamer::{Outlook, StationStreamer, StatusEvent};

/// How soon a changed schedule is noticed.
const RECHECK: TimeDelta = TimeDelta::seconds(5);

/// A slot whose start was missed by more than this begins like any other. It
/// covers a restart of the backend.
const GRACE: TimeDelta = TimeDelta::minutes(3);

/// Long enough that an occurrence cannot be active any more.
const KEEP_STARTS: &str = "7 days";

/// Later than this, a rehearsal could delay the start itself.
const LAST_REHEARSAL: TimeDelta = TimeDelta::seconds(2);

/// How long an announcement of the slot that is not rendered yet is waited
/// for. Without it the slot begins with what follows.
const SPEECH_WAIT: Duration = Duration::from_secs(2);
const SPEECH_POLL: Duration = Duration::from_millis(100);

/// How long before the cut an `exact` slot is given the queue. Leaves time for
/// [`SPEECH_WAIT`].
const PREPARATION: Duration = Duration::from_millis(2_500);

/// When the item on air ends this close to the start by itself, it is not cut.
const TOLERANCE: TimeDelta = TimeDelta::milliseconds(500);

/// How long it can take until the pipeline knows the new queue.
const REACTION: Duration = Duration::from_secs(1);

/// How often the end of an item is looked for that is due.
const HANDOVER_POLL: Duration = Duration::from_millis(200);

/// A cut fails when the item on air changes at the same moment.
const CUT_ATTEMPTS: usize = 5;
const CUT_PAUSE: Duration = Duration::from_millis(200);

struct Watcher {
    db: PgPool,
    streamers: StreamersMap,
    music_dir: String,
    blocks: Arc<Worker>,
}

/// What the task of a station remembers between two looks.
#[derive(Default)]
struct Memory {
    /// The occurrence and the item on air, which the first announcement may
    /// name.
    rehearsed: Option<(String, Option<Uuid>)>,
    /// The occurrence that this task started, or found started.
    begun: Option<String>,
}

/// The time by which a slot is started; moves on with the steps of the start.
struct Clock {
    now: DateTime<Local>,
    since: Instant,
}

impl Clock {
    fn now(&self) -> DateTime<Local> {
        self.now + self.since.elapsed()
    }
}

/// The queue item that plays or is paused. There is none while a DJ is on air:
/// the next one has not started.
struct OnAir {
    item: Option<Uuid>,
    /// `None` unless listeners hear the item.
    playback: Option<Playback>,
    /// Playback broke down, and would begin again with the item.
    is_recovering: bool,
}

/// A slot that was given the queue.
struct Beginning {
    takeover: Takeover,
    planned: Planned,
}

/// Watches the schedules of running stations for the lifetime of the process.
pub fn spawn(blocks: Arc<Worker>) {
    let watcher = Arc::new(Watcher::new(blocks));
    tokio::spawn(async move {
        // One task per station: a station that is slow to answer must not make
        // the others late.
        let mut tasks: HashMap<Uuid, JoinHandle<()>> = HashMap::new();
        let mut interval = tokio::time::interval(RECHECK.to_std().unwrap_or_default());
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            tasks.retain(|_, task| !task.is_finished());
            for station_id in watcher.running() {
                tasks.entry(station_id).or_insert_with(|| {
                    let watcher = watcher.clone();
                    tokio::spawn(async move { watcher.watch(station_id).await })
                });
            }
        }
    });
}

/// Whether the slot takes over the queue now, unless it already did.
fn is_due(slot: &ActiveSlot, now: NaiveDateTime) -> bool {
    slot.program.start_mode != StartMode::Queue && now - slot.starts_at <= GRACE
}

impl Watcher {
    fn new(blocks: Arc<Worker>) -> Self {
        Self {
            db: blocks.context.db.clone(),
            streamers: blocks.context.streamers.clone(),
            music_dir: blocks.context.music_dir.clone(),
            blocks,
        }
    }

    fn running(&self) -> Vec<Uuid> {
        let map = self.streamers.lock().unwrap_or_else(|error| error.into_inner());
        map.keys().copied().collect()
    }

    fn streamer(&self, station_id: Uuid) -> Option<Arc<StationStreamer>> {
        let map = self.streamers.lock().unwrap_or_else(|error| error.into_inner());
        map.get(&station_id).cloned()
    }

    /// Follows the schedule of one station until it stops.
    async fn watch(&self, station_id: Uuid) {
        let mut memory = Memory::default();
        while let Some(streamer) = self.streamer(station_id) {
            let now = Local::now();
            let looked = self.look(station_id, &streamer, now, &mut memory).await;
            let wake_at = looked.unwrap_or_else(|error| {
                tracing::warn!(%station_id, %error, "a schedule slot could not take over");
                now + RECHECK
            });
            drop(streamer);
            // The clock may have been changed meanwhile.
            let pause = (wake_at - Local::now()).clamp(TimeDelta::milliseconds(1), RECHECK);
            tokio::time::sleep(pause.to_std().unwrap_or_default()).await;
        }
    }

    /// Starts the slot that is due and rehearses the one that soon will be.
    /// Returns when to look again.
    async fn look(
        &self,
        station_id: Uuid,
        streamer: &StationStreamer,
        now: DateTime<Local>,
        memory: &mut Memory,
    ) -> Result<DateTime<Local>, AppError> {
        let clock = Clock {
            now,
            since: Instant::now(),
        };
        let slots = {
            let mut connection = self.db.acquire().await.db_error("failed to check the schedule")?;
            Slots::load(&mut connection, station_id).await?
        };
        if let Some(slot) = slots.active(now.naive_local()).filter(|slot| is_due(slot, now.naive_local())) {
            self.start(station_id, streamer, &slot, now, &clock, memory).await?;
        }
        let recheck = now + RECHECK;
        let Some((slot, starts_at)) = slots.next_takeover(now.naive_local()) else {
            // A slot that takes over chooses everything again anyway.
            if let Err(error) = self.replace_out_of_date(station_id, streamer, now).await {
                tracing::warn!(%station_id, %error, "songs outside their dates could not be replaced");
            }
            return Ok(recheck);
        };
        let prepare_at = prepare_at(streamer, &slot, starts_at).await?;
        if prepare_at <= now {
            self.start(station_id, streamer, &slot, starts_at, &clock, memory).await?;
            return Ok(starts_at.min(recheck));
        }
        if prepare_at - now > LAST_REHEARSAL {
            if let Err(error) = self.rehearse(station_id, streamer, &slot, now, starts_at, memory).await {
                tracing::warn!(%station_id, %error, "the announcements of a schedule slot could not be prepared");
            }
        }
        Ok(prepare_at.min(recheck))
    }

    /// Replaces queued songs whose dates no longer fit, unless one of them is
    /// about to be heard already.
    async fn replace_out_of_date(&self, station_id: Uuid, streamer: &StationStreamer, now: DateTime<Local>) -> Result<(), AppError> {
        if outlook(streamer).await?.is_some_and(|outlook| outlook.next_is_mixed(REACTION)) {
            return Ok(());
        }
        let on_air = item_on_air(streamer).await?;
        if replace_out_of_date(&self.db, station_id, on_air.item, now, &self.music_dir).await? {
            self.blocks.sync_changed(station_id).await?;
        }
        Ok(())
    }

    /// Renders what will be said when the slot begins, unless that was done
    /// for the item on air. The start is played through and undone: until then
    /// the queue belongs to the program before.
    async fn rehearse(
        &self,
        station_id: Uuid,
        streamer: &StationStreamer,
        slot: &ActiveSlot,
        now: DateTime<Local>,
        starts_at: DateTime<Local>,
        memory: &mut Memory,
    ) -> Result<(), AppError> {
        let mut on_air = item_on_air(streamer).await?;
        let rehearsal = Some((slot.run_key.clone(), on_air.item));
        if memory.rehearsed == rehearsal {
            return Ok(());
        }
        memory.rehearsed = rehearsal;
        let speaks: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM station_tts_rules WHERE station_id = $1 AND enabled)
                 OR EXISTS (SELECT 1 FROM station_ad_breaks
                            WHERE station_id = $1 AND enabled AND COALESCE(opening_template_id, closing_template_id) IS NOT NULL)",
        )
        .bind(station_id)
        .fetch_one(&self.db)
        .await
        .db_error("failed to look for announcements")?;
        if !speaks {
            return Ok(());
        }
        if let Some(playback) = &mut on_air.playback {
            playback.elapsed += starts_at - now;
        }
        let cuts = self.cuts(slot, &on_air).await?;
        let mut transaction = self.db.begin().await.db_error("failed to begin slot rehearsal")?;
        lock_station_queue(&mut transaction, station_id).await?;
        let beginning = self
            .give_queue(&mut transaction, station_id, slot, &on_air, cuts, starts_at)
            .await?;
        transaction.rollback().await.db_error("failed to undo slot rehearsal")?;
        if let Some(beginning) = beginning {
            self.blocks.rehearse(beginning.planned);
        }
        Ok(())
    }

    /// Puts the slot at the front of the queue. An `exact` one also ends the
    /// item on air so that the slot is heard from `begins_at` on, but never a
    /// DJ, and a paused station stays paused. Everything about the slot is
    /// judged at `begins_at`.
    async fn start(
        &self,
        station_id: Uuid,
        streamer: &StationStreamer,
        slot: &ActiveSlot,
        begins_at: DateTime<Local>,
        clock: &Clock,
        memory: &mut Memory,
    ) -> Result<(), AppError> {
        let exact = slot.program.start_mode == StartMode::Exact;
        let is_new = memory.begun.as_ref() != Some(&slot.run_key);
        let has_begun = {
            let mut connection = self.db.acquire().await.db_error("failed to check slot start")?;
            has_begun(&mut connection, station_id, &slot.run_key).await?
        };
        if has_begun {
            memory.begun = Some(slot.run_key.clone());
            if exact && is_new {
                self.resume(station_id, streamer, slot, begins_at, clock).await?;
            }
            return Ok(());
        }

        if exact {
            wait_for_last_item(streamer, begins_at, clock).await?;
        }
        let (on_air, cuts) = self.wait_for_staged_item(streamer, slot).await?;
        let _hold = self.blocks.hold(station_id);
        memory.begun = Some(slot.run_key.clone());
        let Some(beginning) = self.prepare(station_id, slot, &on_air, cuts, begins_at).await? else {
            return Ok(());
        };
        self.blocks.deliver(station_id, beginning.planned).await?;
        if cuts {
            let started = &beginning.takeover.started;
            let wait = match outlook(streamer).await? {
                Some(outlook) if begins_at > clock.now() => (begins_at - outlook.lead() - clock.now()).to_std().unwrap_or_default(),
                _ => SPEECH_WAIT,
            };
            self.wait_for_speech(station_id, started, wait).await?;
            self.cut(streamer, started, begins_at, clock).await?;
        }
        Ok(())
    }

    /// The slot has the queue some seconds before it cuts the song on air. When
    /// the station was started again in between, that song is back, or will be
    /// once playback works, and is cut now.
    async fn resume(
        &self,
        station_id: Uuid,
        streamer: &StationStreamer,
        slot: &ActiveSlot,
        begins_at: DateTime<Local>,
        clock: &Clock,
    ) -> Result<(), AppError> {
        let item = match outlook(streamer).await? {
            Some(outlook) => outlook.item,
            None => {
                let on_air = item_on_air(streamer).await?;
                let Some(item) = on_air.item.filter(|_| on_air.is_recovering) else {
                    return Ok(());
                };
                item
            }
        };
        let was_cut_off: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS (SELECT 1 FROM station_queue WHERE id = $2 AND song_id IS NOT NULL AND auto_pick->>'run' IS DISTINCT FROM $3)
                AND COALESCE(BOOL_AND({NOT_STARTED}), false)
             FROM station_queue sq JOIN stations st ON st.id = sq.station_id
             WHERE sq.station_id = $1 AND sq.auto_pick->>'run' = $3"
        ))
        .bind(station_id)
        .bind(item)
        .bind(&slot.run_key)
        .fetch_one(&self.db)
        .await
        .db_error("failed to check whether a slot is on air")?;
        if was_cut_off {
            self.cut(streamer, &[item], begins_at, clock).await?;
        }
        Ok(())
    }

    /// Records the start and gives the slot the queue, in one transaction.
    /// `None` when there is nothing left to do for this occurrence.
    async fn prepare(
        &self,
        station_id: Uuid,
        slot: &ActiveSlot,
        on_air: &OnAir,
        cuts: bool,
        now: DateTime<Local>,
    ) -> Result<Option<Beginning>, AppError> {
        let mut transaction = self.db.begin().await.db_error("failed to begin slot start")?;
        lock_station_queue(&mut transaction, station_id).await?;
        let first_time = sqlx::query("INSERT INTO station_slot_starts (station_id, run_key) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(station_id)
            .bind(&slot.run_key)
            .execute(&mut *transaction)
            .await
            .db_error("failed to record slot start")?;
        if first_time.rows_affected() == 0 {
            return Ok(None);
        }
        sqlx::query(&format!(
            "DELETE FROM station_slot_starts WHERE station_id = $1 AND started_at < NOW() - INTERVAL '{KEEP_STARTS}'"
        ))
        .bind(station_id)
        .execute(&mut *transaction)
        .await
        .db_error("failed to forget old slot starts")?;

        // The queue ran out just after the start time: the slot is on already.
        let on_already: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM station_queue WHERE id = $1 AND auto_pick->>'run' = $2)")
            .bind(on_air.item)
            .bind(&slot.run_key)
            .fetch_one(&mut *transaction)
            .await
            .db_error("failed to check the item on air")?;
        if on_already {
            transaction.commit().await.db_error("failed to commit slot start")?;
            return Ok(None);
        }

        let mut fill = transaction.begin().await.db_error("failed to begin slot fill")?;
        let beginning = self.give_queue(&mut fill, station_id, slot, on_air, cuts, now).await?;
        match &beginning {
            Some(_) => fill.commit().await.db_error("failed to commit slot fill")?,
            None => {
                tracing::warn!(%station_id, run_key = %slot.run_key, "a schedule slot has nothing to play; the queue stays");
                fill.rollback().await.db_error("failed to undo slot fill")?;
            }
        }
        transaction.commit().await.db_error("failed to commit slot start")?;
        if let Some(beginning) = &beginning {
            spawn_pending_analyses(&self.db, station_id, &self.music_dir, &beginning.takeover.song_ids);
        }
        Ok(beginning)
    }

    /// The item on air, and whether it has to end for the slot. A slot that does
    /// not cut can follow the item on air only while nothing else is mixed
    /// behind it. After that it follows the staged item, and waits here until
    /// that is on air.
    async fn wait_for_staged_item(&self, streamer: &StationStreamer, slot: &ActiveSlot) -> Result<(OnAir, bool), AppError> {
        loop {
            let on_air = item_on_air(streamer).await?;
            let cuts = self.cuts(slot, &on_air).await?;
            match outlook(streamer).await? {
                Some(outlook) if !cuts && outlook.next_is_mixed(REACTION) => {
                    tokio::time::sleep(outlook.ends_in.to_std().unwrap_or_default().max(HANDOVER_POLL)).await;
                }
                _ => return Ok((on_air, cuts)),
            }
        }
    }

    /// Whether the slot ends the item on air, also one that would only come
    /// back after a failure. What a rule announces at this time is not cut off.
    async fn cuts(&self, slot: &ActiveSlot, on_air: &OnAir) -> Result<bool, AppError> {
        let is_on = on_air.playback.is_some() || on_air.is_recovering;
        let Some(item_id) = on_air.item.filter(|_| is_on && slot.program.start_mode == StartMode::Exact) else {
            return Ok(false);
        };
        sqlx::query_scalar(&format!("SELECT $1 NOT IN ({CLOCK_BLOCKS})"))
            .bind(item_id)
            .fetch_one(&self.db)
            .await
            .db_error("failed to check the item on air")
    }

    /// Rebuilds the queue for a slot that begins at `now`, with its blocks;
    /// with `cuts` the item on air ends then. When it returns `None` the caller has to roll back. Expects
    /// `lock_station_queue`.
    async fn give_queue(
        &self,
        connection: &mut PgConnection,
        station_id: Uuid,
        slot: &ActiveSlot,
        on_air: &OnAir,
        cuts: bool,
        now: DateTime<Local>,
    ) -> Result<Option<Beginning>, AppError> {
        if let Some(item_id) = on_air.item.filter(|_| cuts) {
            before_cut(&mut *connection, station_id, item_id, now.to_utc()).await?;
        }
        let Some(takeover) = take_over_queue(&mut *connection, station_id, slot, on_air.item, now).await? else {
            return Ok(None);
        };
        let planned = self
            .blocks
            .plan_slot(connection, station_id, on_air.item, on_air.playback, cuts, now)
            .await?;
        Ok(Some(Beginning { takeover, planned }))
    }

    /// Waits until the announcements before the first song are rendered, but
    /// not longer than `at_most`. `started` are the rows before the slot.
    async fn wait_for_speech(&self, station_id: Uuid, started: &[Uuid], at_most: Duration) -> Result<(), AppError> {
        let deadline = Instant::now() + at_most;
        loop {
            // NULL without any announcement.
            let rendering: Option<bool> = sqlx::query_scalar(
                "SELECT BOOL_OR(b.status IN ('pending', 'rendering'))
                 FROM station_queue sq JOIN tts_blocks b ON b.queue_item_id = sq.id
                 WHERE sq.station_id = $1 AND b.mode = 'insert' AND sq.id <> ALL($2)
                   AND sq.position < (SELECT MIN(position) FROM station_queue
                                      WHERE station_id = $1 AND song_id IS NOT NULL AND id <> ALL($2))",
            )
            .bind(station_id)
            .bind(started)
            .fetch_one(&self.db)
            .await
            .db_error("failed to check the announcements of a slot")?;
            match rendering {
                None => return Ok(()),
                Some(false) => break,
                Some(true) if Instant::now() >= deadline => {
                    tracing::warn!(%station_id, "a schedule slot begins without its announcement, which is not rendered yet");
                    break;
                }
                Some(true) => tokio::time::sleep(SPEECH_POLL).await,
            }
        }
        // The renderer does so too, but maybe not before the cut.
        self.blocks.sync_changed(station_id).await
    }

    /// Ends what is on air of the program before the slot, so that the slot is
    /// heard from `begins_at` on, or as soon as possible. Nothing is cut that
    /// ends by itself until then. While playback is down, it goes on with the
    /// slot.
    async fn cut(&self, streamer: &StationStreamer, started: &[Uuid], begins_at: DateTime<Local>, clock: &Clock) -> Result<(), AppError> {
        let mut attempt = 1;
        loop {
            let outlook = outlook(streamer).await?;
            let now = clock.now();
            let skipped = match outlook {
                Some(outlook) => {
                    if !self.is_outdated(outlook.item, started).await? {
                        break;
                    }
                    let after_cut = now + outlook.lead();
                    let ends_at = now + outlook.ends_in;
                    if ends_at <= begins_at.max(after_cut) + TOLERANCE {
                        if let Some(next) = outlook.next {
                            if !self.is_outdated(next, started).await? {
                                // Reported in the middle of a crossfade.
                                tokio::time::sleep((ends_at - now).to_std().unwrap_or_default().max(HANDOVER_POLL)).await;
                                continue;
                            }
                        }
                    }
                    if after_cut < begins_at {
                        tokio::time::sleep((begins_at - after_cut).to_std().unwrap_or_default()).await;
                        continue;
                    }
                    streamer.skip_with_fade().await
                }
                None if !self.would_come_back(streamer, started).await? => break,
                None if now < begins_at => {
                    tokio::time::sleep((begins_at - now).to_std().unwrap_or_default()).await;
                    continue;
                }
                // When the slot does not start either, its first item is the
                // one that is tried again.
                None => streamer.skip().await,
            };
            match skipped {
                Ok(()) => break,
                Err(error) if attempt == CUT_ATTEMPTS => {
                    return Err(AppError::from_pipeline(&error, "Cutting to a schedule slot failed".to_string()));
                }
                Err(error) => tracing::debug!(%error, attempt, "cutting to a schedule slot again"),
            }
            attempt += 1;
            tokio::time::sleep(CUT_PAUSE).await;
        }
        Ok(())
    }

    /// Whether playback is down and would begin again with an item from before
    /// the slot. Otherwise nothing is heard because the item has ended, the
    /// station is paused, or a DJ has connected.
    async fn would_come_back(&self, streamer: &StationStreamer, started: &[Uuid]) -> Result<bool, AppError> {
        let on_air = item_on_air(streamer).await?;
        match on_air.item.filter(|_| on_air.is_recovering) {
            Some(item) => self.is_outdated(item, started).await,
            None => Ok(false),
        }
    }

    /// Whether an item is from before the slot: one that had started, or one
    /// that has been dropped from the queue but was already lined up in the
    /// pipeline.
    async fn is_outdated(&self, item_id: Uuid, started: &[Uuid]) -> Result<bool, AppError> {
        if started.contains(&item_id) {
            return Ok(true);
        }
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM station_queue WHERE id = $1)")
            .bind(item_id)
            .fetch_one(&self.db)
            .await
            .db_error("failed to check the item on air")
    }
}

/// When a slot has to be given the queue to be heard at its start. What
/// follows the item on air by itself can only be changed before it is mixed.
async fn prepare_at(streamer: &StationStreamer, slot: &ActiveSlot, starts_at: DateTime<Local>) -> Result<DateTime<Local>, AppError> {
    if slot.program.start_mode != StartMode::Exact {
        return Ok(starts_at);
    }
    let outlook = outlook(streamer).await?;
    Ok(outlook.map_or(starts_at, |outlook| starts_at - outlook.lead() - outlook.ahead - PREPARATION))
}

/// Waits while items end by themselves before the slot has to cut: only the
/// last one makes room for it.
async fn wait_for_last_item(streamer: &StationStreamer, begins_at: DateTime<Local>, clock: &Clock) -> Result<(), AppError> {
    while let Some(outlook) = outlook(streamer).await? {
        let now = clock.now();
        let cut_at = begins_at - outlook.lead();
        let ends_at = now + outlook.ends_in;
        if cut_at <= now || cut_at <= ends_at {
            break;
        }
        tokio::time::sleep((ends_at - now).to_std().unwrap_or_default().max(HANDOVER_POLL)).await;
    }
    Ok(())
}

async fn outlook(streamer: &StationStreamer) -> Result<Option<Outlook>, AppError> {
    let outlook = streamer.outlook().await;
    outlook.map_err(|error| AppError::from_pipeline(&error, "Stream status failed".to_string()))
}

async fn item_on_air(streamer: &StationStreamer) -> Result<OnAir, AppError> {
    let status = streamer
        .status()
        .await
        .map_err(|error| AppError::from_pipeline(&error, "Stream status failed".to_string()))?;
    Ok(match status {
        StatusEvent::State {
            playing,
            queue_item_id,
            elapsed,
            duration,
            live: None,
            recovering,
            ..
        } => OnAir {
            item: queue_item_id,
            playback: playing.then(|| Playback {
                elapsed: TimeDelta::seconds(elapsed as i64),
                duration: TimeDelta::seconds(duration.into()),
            }),
            is_recovering: recovering,
        },
        _ => OnAir {
            item: None,
            playback: None,
            is_recovering: false,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use async_trait::async_trait;
    use axum::routing::post;
    use axum::Router;
    use chrono::TimeZone;
    use tokio::sync::mpsc;

    use super::*;
    use crate::blocks::worker::WorkerContext;
    use crate::broadcast::engine::LiveSession;
    use crate::broadcast::mixer::{Label, LiveTransition, PcmSource};
    use crate::broadcast::overlay::Place;
    use crate::events::{EventBus, StationEvents};
    use crate::listeners::ListenersState;
    use crate::scheduling::service::{fill_queue_at, fill_queue_from_schedule};
    use crate::stations::handlers::stream::tests::recording_streamer;
    use crate::streamer::gstreamer::GStreamerPipelineFactory;
    use crate::streamer::pipeline::{
        LoudnessConfig, PipelineConfig, PipelineError, PipelineEvent, PipelineInstance, PlaybackPipelineFactory, RollingChange,
        StationPlaybackConfig, TrackKey,
    };
    use crate::streamer::testsupport::{wait_for, wait_for_timeout, write_wav, Call, RecordingPipeline};
    use crate::tts::TtsService;

    /// Monday, 7 January 2030. The slot is not on while the test runs, so what
    /// the runtime queues by itself comes from AutoDJ.
    fn at(hour: u32, minute: u32, second: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2030, 1, 7, hour, minute, second).unwrap()
    }

    /// A station that plays the chart `c1`-`c9` with three songs ahead, `c1`
    /// being on air. The song `wish` was queued by hand.
    struct Station {
        id: Uuid,
        db: PgPool,
        watcher: Watcher,
        streamer: Arc<StationStreamer>,
        pipeline: Arc<RecordingPipeline>,
        events: mpsc::UnboundedSender<PipelineEvent>,
        /// While set, the TTS provider does not answer.
        mute: Arc<AtomicBool>,
        /// Also holds the audio of bridges.
        dir: tempfile::TempDir,
    }

    async fn playlist(db: &PgPool, mode: &str, titles: &[String]) -> Uuid {
        let id: Uuid =
            sqlx::query_scalar("INSERT INTO playlists (name, mode, created_by) VALUES ('List', $1, (SELECT id FROM users)) RETURNING id")
                .bind(mode)
                .fetch_one(db)
                .await
                .unwrap();
        sqlx::query(
            "WITH added AS (INSERT INTO songs (title, file_path) SELECT title, title FROM unnest($2::text[]) title RETURNING id, title)
             INSERT INTO playlist_songs (playlist_id, song_id, position)
             SELECT $1, id, array_position($2, title::text) FROM added",
        )
        .bind(id)
        .bind(titles)
        .execute(db)
        .await
        .unwrap();
        id
    }

    /// Serves ElevenLabs with one second of silence.
    async fn tts_provider(db: &PgPool, mute: Arc<AtomicBool>) -> String {
        sqlx::query("UPDATE tts_providers SET enabled = provider = 'elevenlabs', api_key = 'key', voice = 'anna'")
            .execute(db)
            .await
            .unwrap();
        let mut wav = b"RIFF\xa4\x3e\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend_from_slice(&8_000u32.to_le_bytes());
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(b"\x02\0\x10\0data");
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.resize(44 + 16_000, 0);
        let speak = move || async move {
            if mute.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            wav
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route("/v1/text-to-speech/{voice}", post(speak));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    impl Station {
        /// With a slot of `news` songs from 12:00 to 13:00.
        async fn new(db: PgPool, start_mode: &str, news: usize) -> Self {
            sqlx::query("INSERT INTO users (username, password_hash) VALUES ('dj', 'hash')")
                .execute(&db)
                .await
                .unwrap();
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO stations (name, is_started, created_by) VALUES ('Radio', true, (SELECT id FROM users)) RETURNING id",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            let chart = playlist(&db, "chart", &(1..=9).map(|n| format!("c{n}")).collect::<Vec<_>>()).await;
            let news = playlist(&db, "standard", &(1..=news).map(|n| format!("n{n}")).collect::<Vec<_>>()).await;
            sqlx::query(
                "INSERT INTO station_auto_fill (station_id, source_type, source_playlist_id, songs_ahead) VALUES ($1, 'playlist', $2, 3)",
            )
            .bind(id)
            .bind(chart)
            .execute(&db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO station_schedule_events
                     (station_id, start_date, start_time, end_time, source_type, playlist_id, start_mode, auto_dj_songs_ahead)
                 VALUES ($1, '2030-01-07', '12:00', '13:00', 'playlist', $2, $3, 3)",
            )
            .bind(id)
            .bind(news)
            .bind(start_mode)
            .execute(&db)
            .await
            .unwrap();

            let pipeline = Arc::new(RecordingPipeline::new());
            let (streamer, events) = recording_streamer(&db, id, pipeline.clone()).await;
            let events = events.lock().unwrap()[0].clone();
            let streamers: StreamersMap = Default::default();
            streamers.lock().unwrap().insert(id, streamer.clone());
            let mute = Arc::new(AtomicBool::new(false));
            let url = tts_provider(&db, mute.clone()).await;
            let tts_dir = tempfile::tempdir().unwrap();
            let watcher = Watcher::new(Worker::new(WorkerContext {
                db: db.clone(),
                streamers,
                lifecycle: Arc::default(),
                listeners: ListenersState::new(),
                music_dir: "/tmp".into(),
                tts: TtsService::with_elevenlabs_url(tts_dir.path(), &url),
            }));
            streamer.play().await.unwrap();
            let station = Self {
                id,
                db,
                watcher,
                streamer,
                pipeline,
                events,
                mute,
                dir: tts_dir,
            };
            assert_eq!(station.on_air(), "c1");
            sqlx::query("INSERT INTO songs (title, file_path) VALUES ('wish', 'wish')")
                .execute(&station.db)
                .await
                .unwrap();
            sqlx::query("INSERT INTO station_queue (station_id, song_id, position) SELECT $1, id, 99 FROM songs WHERE title = 'wish'")
                .bind(id)
                .execute(&station.db)
                .await
                .unwrap();
            assert_eq!(station.queue().await, ["c1", "c2", "c3", "c4", "wish"]);
            station
        }

        async fn check(&self, now: DateTime<Local>) -> DateTime<Local> {
            self.watcher
                .look(self.id, &self.streamer, now, &mut Memory::default())
                .await
                .unwrap()
        }

        fn on_air(&self) -> String {
            self.streamer.current_song_info().map(|song| song.title).unwrap_or_default()
        }

        /// Songs by title, jingles by name and announcements as `*`.
        async fn queue(&self) -> Vec<String> {
            let rows = self.rows().await;
            rows.into_iter().map(|(_, name)| name).collect()
        }

        async fn rows(&self) -> Vec<(Uuid, String)> {
            sqlx::query_as(
                "SELECT sq.id, COALESCE(s.title, j.name, '*') FROM station_queue sq
                 LEFT JOIN songs s ON s.id = sq.song_id
                 LEFT JOIN jingle_blocks b ON b.queue_item_id = sq.id
                 LEFT JOIN station_jingles j ON j.id = b.jingle_id
                 WHERE sq.station_id = $1 ORDER BY sq.position",
            )
            .bind(self.id)
            .fetch_all(&self.db)
            .await
            .unwrap()
        }

        /// Like `on_air`, but by the names of `queue`.
        async fn item(&self) -> String {
            let on_air = item_on_air(&self.streamer).await.unwrap().item;
            let rows = self.rows().await;
            rows.into_iter().find(|(id, _)| Some(*id) == on_air).unwrap().1
        }

        /// A rule with one jingle named `name`, for all songs of the slot's
        /// playlist if it is about one. `fired_at` as after its last block.
        async fn jingle(&self, name: &str, trigger: &str, placement: &str, fired_at: Option<DateTime<Local>>) -> Uuid {
            sqlx::query_scalar(
                "WITH added AS (INSERT INTO station_jingle_sets (station_id, name) VALUES ($1, $2) RETURNING id),
                      clip AS (INSERT INTO station_jingles (set_id, name, file_path, duration_ms) SELECT id, $2, $2, 4000 FROM added)
                 INSERT INTO station_jingle_rules (station_id, set_id, trigger, placement, playlist_id, times, last_fired_at)
                 SELECT $1, id, $3, $4, CASE WHEN $3 LIKE 'playlist%' THEN (SELECT playlist_id FROM station_schedule_events) END,
                        CASE WHEN $3 = 'schedule' THEN ARRAY[$5::timestamp::time] ELSE '{}' END, $6 FROM added RETURNING id",
            )
            .bind(self.id)
            .bind(name)
            .bind(trigger)
            .bind(placement)
            .bind(fired_at.map(|at| at.naive_local()))
            .bind(fired_at)
            .fetch_one(&self.db)
            .await
            .unwrap()
        }

        /// The rule already put its jingle behind the song on air.
        async fn jingle_behind(&self, name: &str, trigger: &str, fired_at: Option<DateTime<Local>>) -> Uuid {
            let rule = self.jingle(name, trigger, "after", fired_at).await;
            sqlx::query(
                "UPDATE station_queue SET position = position + 1, rule_ids = rule_ids || $2 WHERE station_id = $1 AND position > 0",
            )
            .bind(self.id)
            .bind(rule)
            .execute(&self.db)
            .await
            .unwrap();
            sqlx::query(
                "WITH song AS (UPDATE station_queue SET rule_ids = rule_ids || $2 WHERE station_id = $1 AND position = 0 RETURNING id),
                      row AS (INSERT INTO station_queue (station_id, position) VALUES ($1, 1) RETURNING id)
                 INSERT INTO jingle_blocks (queue_item_id, jingle_id, rule_id, anchor_item_id, placement)
                 SELECT row.id, (SELECT id FROM station_jingles WHERE name = $3), $2, song.id, 'after' FROM song, row",
            )
            .bind(self.id)
            .bind(rule)
            .bind(name)
            .execute(&self.db)
            .await
            .unwrap();
            rule
        }

        /// Like [`Self::jingle_behind`], but over the end of the song on air.
        /// Without leads the next song waits for all of it, 4 s.
        async fn bridge_behind(&self, name: &str, trigger: &str, fired_at: Option<DateTime<Local>>) -> Uuid {
            // The engine decodes it.
            let path = self.dir.path().join(format!("{name}.wav"));
            write_wav(&path, Duration::from_secs(4), 1_000);
            let rule = self.jingle_behind(name, trigger, fired_at).await;
            sqlx::query("UPDATE station_jingles SET file_path = $2 WHERE name = $1")
                .bind(name)
                .bind(path.to_str().unwrap())
                .execute(&self.db)
                .await
                .unwrap();
            for (table, column) in [("station_jingle_rules", "id"), ("jingle_blocks", "rule_id")] {
                sqlx::query(&format!(
                    "UPDATE {table} SET mode = 'bridge', lead_in_ms = 0, lead_out_ms = 0 WHERE {column} = $1"
                ))
                .bind(rule)
                .execute(&self.db)
                .await
                .unwrap();
            }
            rule
        }

        async fn last_fired_at(&self, rule: Uuid) -> DateTime<Local> {
            let fired_at: DateTime<chrono::Utc> = sqlx::query_scalar("SELECT last_fired_at FROM station_jingle_rules WHERE id = $1")
                .bind(rule)
                .fetch_one(&self.db)
                .await
                .unwrap();
            fired_at.with_timezone(&Local)
        }

        /// How long `song` was to wait, for each time it was staged.
        fn waits_of(&self, song: &str) -> Vec<Duration> {
            let rolls = self.pipeline.rolls();
            let next = rolls.iter().filter_map(|roll| match &roll.change {
                RollingChange::Attach(next)
                | RollingChange::ReplaceNext {
                    replacement: Some(next), ..
                } => Some(&next.track),
                RollingChange::ReplaceNext { replacement: None, .. } => None,
            });
            next.filter(|track| track.path.file_name().is_some_and(|name| name == song))
                .map(|track| track.wait)
                .collect()
        }

        /// Announces the first song of the slot by its title.
        async fn announce(&self) {
            sqlx::query(
                "WITH template AS (INSERT INTO tts_templates (name, kind, content) VALUES ('t', 'handlebars', 'Now {{next.title}}') RETURNING id)
                 INSERT INTO station_tts_rules (station_id, template_id, trigger, placement, playlist_id)
                 SELECT $1, id, 'playlist_start', 'before', (SELECT playlist_id FROM station_schedule_events) FROM template",
            )
            .bind(self.id)
            .execute(&self.db)
            .await
            .unwrap();
        }

        /// The slot shuffles its playlist, so that rotations mix into it.
        async fn shuffle(&self) {
            sqlx::query("UPDATE station_schedule_events SET auto_dj_mode = 'shuffle'")
                .execute(&self.db)
                .await
                .unwrap();
        }

        /// A song `r1` that is due before every other one.
        async fn due_rotation(&self) {
            let songs = playlist(&self.db, "standard", &["r1".into()]).await;
            sqlx::query(
                "INSERT INTO station_rotations (station_id, playlist_id, position, pace, every, mode, songs_counter)
                 VALUES ($1, $2, 0, 'songs', 1, 'sequential', 1)",
            )
            .bind(self.id)
            .bind(songs)
            .execute(&self.db)
            .await
            .unwrap();
        }

        /// The song the pipeline was told to play after the one on air.
        fn staged(&self) -> String {
            match self.pipeline.rolls().pop().map(|plan| plan.change) {
                Some(RollingChange::ReplaceNext {
                    replacement: Some(next), ..
                }) => next.track.path.file_name().unwrap().to_string_lossy().into_owned(),
                other => panic!("no song is staged: {other:?}"),
            }
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn an_exact_slot_replaces_the_song_on_air_once(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let noon = at(12, 0, 0);
        // Two seconds of fade, and the preparation.
        assert_eq!(station.check(at(11, 59, 55)).await, noon - Duration::from_millis(4_500));
        assert_eq!(station.on_air(), "c1");

        station.check(noon).await;
        assert_eq!(station.on_air(), "n1");
        // The wish waits for one song only. Behind the slot the chart goes on
        // where it was: c2 to c4 were never on air.
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2", "c2"]);

        // Neither the next look nor a restart cuts again.
        let replaced = station.pipeline.count(Call::Replace);
        station.streamer.skip().await.unwrap();
        assert_eq!(station.on_air(), "wish");
        station.check(at(12, 0, 30)).await;
        assert_eq!(station.on_air(), "wish");
        assert_eq!(station.pipeline.count(Call::Replace), replaced + 1);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_next_slot_waits_for_the_song_on_air(db: PgPool) {
        let station = Station::new(db, "next", 5).await;
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "c1");
        assert_eq!(station.pipeline.count(Call::Replace), 1, "only the start of the station");
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2"]);
        wait_for("the slot to be staged", || station.pipeline.count(Call::Roll) > 0).await;
        assert_eq!(station.staged(), "n1");

        let plan = station.pipeline.rolls().pop().unwrap();
        let RollingChange::ReplaceNext {
            replacement: Some(next), ..
        } = plan.change
        else {
            panic!("checked above");
        };
        station
            .events
            .send(PipelineEvent::Handover {
                generation: plan.generation,
                current: next.track.key,
            })
            .unwrap();
        wait_for("the slot to begin", || station.on_air() == "n1").await;
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_follows_the_song_that_is_mixed_already(db: PgPool) {
        let station = Station::new(db, "next", 5).await;
        let c2 = station.streamer.song_info(station.rows().await[1].0).unwrap();
        // Heard in a second, and nothing can stop it any more.
        let starts_in = TimeDelta::seconds(1);
        station
            .pipeline
            .set_outlook(Duration::from_secs(2), Some((c2.queue_item_id, starts_in)));
        let generation = 1;
        let ends = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(station.queue().await, ["c1", "c2", "c3", "c4", "wish"], "the slot waits");
            station.pipeline.set_outlook(Duration::from_secs(2), None);
            let current = TrackKey {
                queue_item_id: c2.queue_item_id,
                song_id: c2.song_id,
            };
            station.events.send(PipelineEvent::Handover { generation, current }).unwrap();
        };
        tokio::join!(station.check(at(12, 0, 0)), ends);
        assert_eq!(station.on_air(), "c2");
        assert_eq!(station.queue().await, ["c1", "c2", "n1", "wish", "n2"]);

        // The chart goes on behind the song that was heard.
        sqlx::query("DELETE FROM station_schedule_events")
            .execute(&station.db)
            .await
            .unwrap();
        sqlx::query("UPDATE station_auto_fill SET songs_ahead = 4")
            .execute(&station.db)
            .await
            .unwrap();
        fill_queue_from_schedule(&station.db, station.id, "/tmp").await.unwrap();
        assert_eq!(station.queue().await, ["c1", "c2", "n1", "wish", "n2", "c3"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn an_exact_slot_has_the_queue_before_it_begins(db: PgPool) {
        let station = Station::new(db, "exact", 9).await;
        station.pipeline.set_outlook(Duration::from_millis(400), None);
        // Fades of two seconds: the cut is at 11:59:57.6.
        let begun = Instant::now();
        station.check(at(11, 59, 56)).await;
        assert!((1_600..2_300).contains(&begun.elapsed().as_millis()), "{:?}", begun.elapsed());
        assert_eq!(station.on_air(), "n1");
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2", "c2"]);

        // Until noon the queue is not filled for the program before.
        sqlx::query("UPDATE station_schedule_events SET auto_dj_songs_ahead = 4")
            .execute(&station.db)
            .await
            .unwrap();
        let mut connection = station.db.acquire().await.unwrap();
        fill_queue_at(&mut connection, station.id, at(11, 59, 58)).await.unwrap();
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2", "c2", "n3"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_restart_before_the_cut_does_not_lose_the_slot(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        // The first one was the start of the station.
        for attempt in 1..=CUT_ATTEMPTS {
            station.pipeline.fail_nth(Call::Replace, attempt);
        }
        let mut memory = Memory::default();
        let looked = station.watcher.look(station.id, &station.streamer, at(12, 0, 0), &mut memory).await;
        assert!(looked.is_err());
        assert_eq!(station.on_air(), "c1");
        assert_eq!(station.queue().await[..2], ["c1", "n1"]);

        station.check(at(12, 0, 5)).await;
        assert_eq!(station.on_air(), "n1");
        assert_eq!(station.queue().await[..3], ["c1", "n1", "wish"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_restart_before_the_cut_that_fails_does_not_lose_the_slot(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        for attempt in 1..=CUT_ATTEMPTS {
            station.pipeline.fail_nth(Call::Replace, attempt);
        }
        let mut memory = Memory::default();
        let looked = station.watcher.look(station.id, &station.streamer, at(12, 0, 0), &mut memory).await;
        assert!(looked.is_err());
        let message = "mixer crashed".into();
        station
            .events
            .send(PipelineEvent::FatalPipeline {
                pipeline_epoch: 1,
                message,
            })
            .unwrap();
        wait_for("the pipeline to be torn down", || station.pipeline.count(Call::Stop) > 0).await;

        // Another task, which finds the slot started and nothing on air.
        station.check(at(12, 0, 5)).await;
        assert_eq!(station.on_air(), "n1");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn an_exact_slot_begins_at_once_while_playback_is_down(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let message = "mixer crashed".into();
        station
            .events
            .send(PipelineEvent::FatalPipeline {
                pipeline_epoch: 1,
                message,
            })
            .unwrap();
        wait_for("the pipeline to be torn down", || station.pipeline.count(Call::Stop) > 0).await;
        assert!(item_on_air(&station.streamer).await.unwrap().is_recovering);

        // Before the first attempt to bring c1 back.
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "n1");
        assert_eq!(station.queue().await[..4], ["c1", "n1", "wish", "n2"]);
        tokio::time::sleep(Duration::from_millis(1_400)).await;
        assert_eq!(station.on_air(), "n1");
        assert_eq!(station.pipeline.count(Call::Replace), 2, "c1, and n1 instead of it");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_that_does_not_start_either_is_what_playback_goes_on_with(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let message = "mixer crashed".into();
        station
            .events
            .send(PipelineEvent::FatalPipeline {
                pipeline_epoch: 1,
                message,
            })
            .unwrap();
        wait_for("the pipeline to be torn down", || station.pipeline.count(Call::Stop) > 0).await;
        station.pipeline.fail_nth(Call::Replace, 1);
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "n1", "no item of the slot is lost");
        wait_for_timeout(Duration::from_secs(5), "the next attempt", || {
            station.pipeline.count(Call::Replace) == 3
        })
        .await;
        assert_eq!(station.on_air(), "n1");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_paused_station_stays_paused_with_the_slot_next(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.streamer.pause().await.unwrap();
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "c1");
        assert_eq!(station.pipeline.count(Call::Replace), 1);
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_that_begins_during_a_live_show_plays_after_it(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let input = station
            .streamer
            .connect_live(LiveSession {
                broadcast_id: Uuid::new_v4(),
                streamer_id: Uuid::new_v4(),
                streamer_name: "Ana".into(),
                transition: LiveTransition {
                    buffer: Duration::from_millis(20),
                    before: None,
                    after: None,
                },
            })
            .await
            .unwrap();
        input.push(&[0; 200 * crate::broadcast::BLOCK_SAMPLES]);
        wait_for("the DJ to be heard", || station.streamer.live_status().is_some()).await;
        wait_for("the song on air to end", || station.on_air() == "c2").await;

        station.check(at(12, 0, 0)).await;
        assert!(station.streamer.live_status().is_some());
        assert_eq!(station.pipeline.count(Call::Replace), 1);
        assert_eq!(station.on_air(), "n1", "the first song after the show");

        drop(input);
        wait_for("the slot to begin", || station.pipeline.count(Call::Replace) == 2).await;
        assert_eq!(station.on_air(), "n1");
        let queue = station.queue().await;
        assert_eq!(queue[..3], ["c1", "n1", "wish"], "{queue:?}");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn late_and_empty_slots_leave_the_song_alone(db: PgPool) {
        let station = Station::new(db, "exact", 0).await;
        let before = station.queue().await;
        // Nothing to cut to.
        station.check(at(12, 0, 0)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before.clone()));

        // The slot has songs, but began before this backend did.
        sqlx::query("DELETE FROM station_slot_starts").execute(&station.db).await.unwrap();
        sqlx::query(
            "INSERT INTO playlist_songs (playlist_id, song_id)
             SELECT playlist_id, (SELECT id FROM songs WHERE title = 'c9') FROM station_schedule_events",
        )
        .execute(&station.db)
        .await
        .unwrap();
        station.check(at(12, 3, 1)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before));
        station.check(at(12, 2, 59)).await;
        assert_eq!(station.on_air(), "c9");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn songs_whose_dates_were_changed_are_replaced(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        sqlx::query("UPDATE songs SET valid_until = '2030-01-06' WHERE title IN ('c1', 'c2', 'wish')")
            .execute(&station.db)
            .await
            .unwrap();
        // c2 is about to be heard, whatever happens to the queue.
        let c2 = station.rows().await[1].0;
        station
            .pipeline
            .set_outlook(Duration::from_secs(2), Some((c2, TimeDelta::seconds(1))));
        station.check(at(9, 0, 0)).await;
        assert_eq!(station.queue().await, ["c1", "c2", "c3", "c4", "wish"]);

        station.pipeline.set_outlook(Duration::from_secs(2), None);
        station.check(at(9, 0, 0)).await;
        // What is on air and what a person queued stay.
        assert_eq!(station.on_air(), "c1");
        assert_eq!(station.queue().await, ["c1", "wish", "c3", "c4"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn the_time_a_song_will_air_decides_about_its_dates(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        sqlx::query(
            "UPDATE songs SET duration = 600, valid_until = CASE WHEN title IN ('c2', 'c4') THEN '2030-01-07'::date END,
                              valid_from = CASE title WHEN 'c5' THEN '2030-01-08'::date END",
        )
        .execute(&station.db)
        .await
        .unwrap();
        // c2 begins at 23:20 and c4 at 23:40.
        station.check(at(23, 10, 0)).await;
        assert_eq!(station.queue().await, ["c1", "c2", "c3", "c4", "wish"]);
        // Now c2 would begin after midnight.
        station.check(at(23, 55, 0)).await;
        assert_eq!(station.queue().await, ["c1", "wish", "c3", "c5"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn the_first_song_of_a_slot_is_judged_by_its_start(db: PgPool) {
        let station = Station::new(db, "next", 5).await;
        // The wish lasts until the next day, but comes behind n1.
        sqlx::query(
            "UPDATE songs SET duration = CASE title WHEN 'wish' THEN 50000 ELSE duration END,
                              valid_until = CASE title WHEN 'n1' THEN '2030-01-07'::date END",
        )
        .execute(&station.db)
        .await
        .unwrap();
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.queue().await, ["c1", "n1", "wish", "n2"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn the_first_song_of_a_slot_fits_between_its_neighbours(db: PgPool) {
        let station = Station::new(db, "next", 3).await;
        sqlx::query("UPDATE station_schedule_events SET auto_dj_mode = 'sequential', auto_dj_avoid_repeat = true, auto_dj_min_gap = 1")
            .execute(&station.db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE songs SET artist = CASE WHEN title IN ('c1', 'n1') THEN 'Ana' WHEN title IN ('wish', 'n2') THEN 'Bob' ELSE 'Cid' END",
        )
        .execute(&station.db)
        .await
        .unwrap();
        station.check(at(12, 0, 0)).await;
        // Not n1 behind Ana, nor n2 before Bob.
        assert_eq!(station.queue().await, ["c1", "n3", "wish", "n1"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_cut_keeps_what_the_clock_announces(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        // Placed for the natural end of the song, some minutes after noon.
        let later = station.jingle_behind("later", "schedule", Some(at(12, 2, 0))).await;
        station.jingle_behind("about", "song", None).await;
        station.jingle_behind("noon", "schedule", Some(at(12, 0, 0))).await;
        station.jingle_behind("hourly", "interval", Some(at(12, 3, 0))).await;
        assert_eq!(station.queue().await[..5], ["c1", "hourly", "noon", "about", "later"]);

        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "noon");
        let queue = station.queue().await;
        // "about" speaks of the new songs only.
        assert_eq!(queue, ["c1", "noon", "hourly", "n1", "about", "wish", "n2", "about"]);
        let due_again: bool = sqlx::query_scalar("SELECT last_fired_at = $2 FROM station_jingle_rules WHERE id = $1")
            .bind(later)
            .bind(at(12, 0, 0))
            .fetch_one(&station.db)
            .await
            .unwrap();
        assert!(due_again, "two past twelve is still to come");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_cut_drops_a_bridge_that_has_not_begun(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let noon = at(12, 0, 0);
        let later = station.bridge_behind("later", "schedule", Some(at(12, 2, 0))).await;
        station.bridge_behind("about", "song", None).await;
        let signal = station.bridge_behind("noon", "schedule", Some(noon)).await;
        let about_c1 = station.rows().await[2].0;
        assert_eq!(station.queue().await[..5], ["c1", "noon", "about", "later", "c2"]);
        station.watcher.blocks.sync_changed(station.id).await.unwrap();
        // One after the other.
        wait_for("c2 to wait", || station.waits_of("c2").contains(&Duration::from_secs(12))).await;

        station.check(noon).await;
        assert_eq!(station.on_air(), "n1");
        let queue = station.queue().await;
        assert_eq!(queue[..5], ["c1", "n1", "about", "wish", "n2"], "{queue:?}");
        assert!(!queue.contains(&"noon".to_owned()) && !queue.contains(&"later".to_owned()));
        assert!(station.rows().await.iter().all(|(id, _)| *id != about_c1), "it is about n1 now");
        assert!(station.waits_of("n1").iter().all(Duration::is_zero));
        // Both still have to be heard, over the end of a song of the slot.
        assert!(station.last_fired_at(signal).await < noon);
        assert_eq!(station.last_fired_at(later).await, noon);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_cut_while_a_bridge_is_heard_does_not_repeat_it(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        let noon = at(12, 0, 0);
        let rule = station.bridge_behind("voice", "schedule", Some(noon)).await;
        let voice = station.rows().await[1].0;
        station.watcher.blocks.sync_changed(station.id).await.unwrap();
        let wait = Duration::from_secs(4);
        wait_for("c2 to wait", || station.waits_of("c2").contains(&wait)).await;
        station.streamer.overlay_taken(voice).await;

        station.check(noon).await;
        assert_eq!(station.on_air(), "n1");
        assert_eq!(station.queue().await[..4], ["c1", "voice", "n1", "wish"]);
        // Had c1 ended before the cut, n1 would not have begun in the middle.
        let waits = station.waits_of("n1");
        assert!(!waits.is_empty() && waits.iter().all(|staged| *staged == wait), "{waits:?}");
        assert_eq!(station.last_fired_at(rule).await, noon, "it does not come again");
        assert!(station.waits_of("wish").iter().all(Duration::is_zero));
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_lets_a_running_time_signal_finish(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.jingle_behind("noon", "schedule", Some(at(12, 0, 0))).await;
        station.watcher.blocks.sync_changed(station.id).await.unwrap();
        station.streamer.skip().await.unwrap();
        assert_eq!(station.item().await, "noon");

        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "noon");
        assert_eq!(station.queue().await[..4], ["c1", "noon", "n1", "wish"]);
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_begins_with_its_opener(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.jingle("opener", "playlist_start", "before", None).await;
        station.jingle("bye", "song", "after", None).await;
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "opener");
        let queue = station.queue().await;
        assert_eq!(queue[..5], ["c1", "opener", "n1", "bye", "wish"], "{queue:?}");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn announcements_are_rendered_before_the_slot(db: PgPool) {
        let station = Station::new(db, "exact", 9).await;
        // The rehearsal has to guess the same first song.
        station.shuffle().await;
        station.announce().await;
        let before = station.queue().await;
        station.check(at(11, 59, 30)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before));
        for _ in 0..100 {
            let rendered: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM tts_clips)")
                .fetch_one(&station.db)
                .await
                .unwrap();
            if rendered {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        station.mute.store(true, Ordering::SeqCst);
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.item().await, "*");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_slot_does_not_wait_long_for_its_announcement(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.announce().await;
        station.mute.store(true, Ordering::SeqCst);
        let begun = Instant::now();
        station.check(at(12, 0, 0)).await;
        assert!(begun.elapsed() >= SPEECH_WAIT);
        assert_eq!(station.item().await, "n1");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_failed_cut_is_repeated(db: PgPool) {
        let station = Station::new(db, "exact", 5).await;
        station.pipeline.fail_once(Call::Replace);
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "n1");
    }

    #[sqlx::test(migrations = "./migrations")]
    async fn a_rotation_does_not_begin_a_slot(db: PgPool) {
        let station = Station::new(db, "exact", 0).await;
        station.shuffle().await;
        station.due_rotation().await;
        let before = station.queue().await;
        station.check(at(12, 0, 0)).await;
        assert_eq!((station.on_air().as_str(), station.queue().await), ("c1", before));

        sqlx::query("DELETE FROM station_slot_starts").execute(&station.db).await.unwrap();
        sqlx::query(
            "INSERT INTO playlist_songs (playlist_id, song_id)
             SELECT playlist_id, (SELECT id FROM songs WHERE title = 'c9') FROM station_schedule_events",
        )
        .execute(&station.db)
        .await
        .unwrap();
        station.check(at(12, 0, 0)).await;
        assert_eq!(station.on_air(), "c9");
        assert_eq!(station.queue().await[..4], ["c1", "c9", "wish", "r1"]);
    }

    /// The first sample of every block the engine read, and when.
    type Heard = Arc<Mutex<Vec<(DateTime<Local>, i16)>>>;

    struct Listener {
        program: Box<dyn PcmSource>,
        heard: Heard,
    }

    impl PcmSource for Listener {
        fn read(&mut self, out: &mut [i16]) -> usize {
            let count = self.program.read(out);
            self.heard.lock().unwrap().push((Local::now(), if count > 0 { out[0] } else { 0 }));
            count
        }

        fn is_open(&self) -> bool {
            self.program.is_open()
        }

        fn place(&self, item: Uuid) -> Option<Place> {
            self.program.place(item)
        }

        fn label(&mut self) -> Option<Label> {
            self.program.label()
        }
    }

    /// Real pipelines whose program is overheard.
    struct ListeningFactory(Heard);

    #[async_trait]
    impl PlaybackPipelineFactory for ListeningFactory {
        async fn create(&self, config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
            let instance = GStreamerPipelineFactory::default().create(config).await?;
            Ok(PipelineInstance {
                program: Box::new(Listener {
                    program: instance.program,
                    heard: self.0.clone(),
                }),
                ..instance
            })
        }
    }

    const OLD: i16 = 8_000;
    const SECOND: i16 = 4_000;
    const NEW: i16 = -8_000;

    /// What listeners hear of a station that plays a song at `OLD` for
    /// `old_ms`, one at `SECOND` for `second_ms`, and has a slot of songs at
    /// `NEW` that begins `slot_ms` after the first song.
    struct OnAirTest {
        heard: Vec<(DateTime<Local>, i16)>,
        began_at: DateTime<Local>,
        starts_at: DateTime<Local>,
    }

    impl OnAirTest {
        async fn run(db: PgPool, transition: &str, start_mode: &str, [old_ms, second_ms, slot_ms]: [i64; 3]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let file = |name: &str, ms: i64, level: i16| {
                let path = dir.path().join(name);
                write_wav(&path, Duration::from_millis(ms as u64), level);
                path.to_string_lossy().into_owned()
            };
            let old = [
                file("c1.wav", old_ms, OLD),
                file("c2.wav", second_ms, SECOND),
                file("c3.wav", 60_000, OLD),
            ];
            let new = ["n1.wav", "n2.wav"].map(|name| file(name, 60_000, NEW));

            sqlx::query("INSERT INTO users (username, password_hash) VALUES ('dj', 'hash')")
                .execute(&db)
                .await
                .unwrap();
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO stations (name, is_started, created_by) VALUES ('Radio', true, (SELECT id FROM users)) RETURNING id",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            let chart = playlist(&db, "chart", &old).await;
            let news = playlist(&db, "standard", &new).await;
            sqlx::query(
                "INSERT INTO station_auto_fill (station_id, source_type, source_playlist_id, songs_ahead) VALUES ($1, 'playlist', $2, 2)",
            )
            .bind(id)
            .bind(chart)
            .execute(&db)
            .await
            .unwrap();

            let heard = Heard::default();
            let streamer = StationStreamer::new(
                Vec::new(),
                StationEvents::new(EventBus::new(), id, false),
                db.clone(),
                16_384,
                "/tmp",
                Arc::new(ListeningFactory(heard.clone())),
            )
            .await
            .unwrap();
            let config = StationPlaybackConfig::from_persisted(transition, 3_000, 5_000, 16_384, LoudnessConfig::OFF).unwrap();
            streamer.update_config(config).await.unwrap();
            let streamers: StreamersMap = Default::default();
            streamers.lock().unwrap().insert(id, streamer.clone());
            let watcher = Watcher::new(Worker::new(WorkerContext {
                db: db.clone(),
                streamers,
                lifecycle: Arc::default(),
                listeners: ListenersState::new(),
                music_dir: "/tmp".into(),
                tts: TtsService::new(dir.path().to_str().unwrap()),
            }));
            streamer.play().await.unwrap();
            let first = |found: fn(i16) -> bool| {
                let heard = heard.lock().unwrap();
                heard.iter().find(|(_, sample)| found(*sample)).map(|(at, _)| *at)
            };
            wait_for("the first song", || first(|sample| sample > 0).is_some()).await;
            let began_at = first(|sample| sample > 0).unwrap();
            let starts_at = began_at + TimeDelta::milliseconds(slot_ms);
            sqlx::query(
                "INSERT INTO station_schedule_events
                     (station_id, start_date, start_time, end_time, source_type, playlist_id, start_mode, auto_dj_songs_ahead)
                 VALUES ($1, $2, $3, $4, 'playlist', $5, $6, 2)",
            )
            .bind(id)
            .bind(starts_at.date_naive())
            .bind(starts_at.time())
            .bind((starts_at + TimeDelta::hours(1)).time())
            .bind(news)
            .bind(start_mode)
            .execute(&db)
            .await
            .unwrap();
            let watching = tokio::spawn(async move { watcher.watch(id).await });
            wait_for_timeout(Duration::from_secs(40), "the slot", || first(|sample| sample < 0).is_some()).await;
            watching.abort();
            streamer.shutdown().await;
            let heard = heard.lock().unwrap().clone();
            Self {
                heard,
                began_at,
                starts_at,
            }
        }

        /// When the first block at such a level was heard, in milliseconds after
        /// the start time of the slot.
        fn first(&self, found: impl Fn(i16) -> bool) -> i64 {
            let (at, _) = self.heard.iter().find(|(_, sample)| found(*sample)).unwrap();
            (*at - self.starts_at).num_milliseconds()
        }

        fn silent_ms(&self) -> usize {
            let gap = |(at, sample): &&(DateTime<Local>, i16)| *at > self.began_at && *sample == 0;
            self.heard.iter().filter(gap).count() * 20
        }

        fn assert_on_time(&self, context: &str) {
            let late_ms = self.first(|sample| sample < 0);
            eprintln!(
                "{context}: heard {late_ms} ms after the start time, {} ms of silence",
                self.silent_ms()
            );
            assert!(late_ms.abs() <= 500, "{context}: {late_ms} ms late");
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore]
    async fn a_crossfading_station_is_heard_on_time(db: PgPool) {
        let test = OnAirTest::run(db, "crossfade", "exact", [60_000, 60_000, 15_000]).await;
        test.assert_on_time("crossfade");
        let fading = test.first(|sample| (1..OLD - 100).contains(&sample));
        assert!((-3_300..-2_300).contains(&fading), "the old song fades from {fading} ms on");
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore]
    async fn a_station_without_transitions_is_heard_on_time(db: PgPool) {
        let test = OnAirTest::run(db, "off", "exact", [60_000, 60_000, 15_000]).await;
        test.assert_on_time("off");
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore]
    async fn a_song_that_ends_just_before_the_slot_is_not_cut(db: PgPool) {
        let test = OnAirTest::run(db, "off", "exact", [13_500, 60_000, 15_000]).await;
        let begins = test.first(|sample| sample < 0);
        eprintln!("ends 1500 ms before: heard {begins} ms after the start time");
        assert!((-1_700..-1_300).contains(&begins), "{begins} ms");
        let changed = test
            .heard
            .iter()
            .find(|(at, sample)| *at > test.began_at && (*sample - OLD).abs() > 10);
        assert!(changed.unwrap().1 < 0, "the old song plays to its end at full volume");
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore]
    async fn a_song_that_begins_shortly_before_the_slot_is_cut(db: PgPool) {
        let test = OnAirTest::run(db, "off", "exact", [9_000, 60_000, 15_000]).await;
        test.assert_on_time("second song");
        let second = test.first(|sample| (sample - SECOND).abs() < 10);
        assert!(
            (-6_200..-5_800).contains(&second),
            "the second song began {second} ms after the start time"
        );
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore]
    async fn a_next_slot_follows_the_song_that_is_mixed_already(db: PgPool) {
        let test = OnAirTest::run(db, "off", "next", [9_000, 6_000, 8_000]).await;
        let (second, begins) = (test.first(|sample| (sample - SECOND).abs() < 10), test.first(|sample| sample < 0));
        eprintln!("next: the staged song at {second} ms, the slot at {begins} ms");
        assert!((800..1_200).contains(&second), "{second} ms");
        assert!((6_800..7_200).contains(&begins), "{begins} ms");
    }
}
