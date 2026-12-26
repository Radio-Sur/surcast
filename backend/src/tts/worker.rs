//! The background loop turning rules into queue blocks and blocks into audio.
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta};
use futures::FutureExt;
use sqlx::{PgConnection, PgPool};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::context::{chart_texts, context_key, load_templates, Sources, Template};
use super::models::{BlockStatus, Pregenerate, TemplateKind, Trigger, TtsClip, TtsRule};
use super::plan::{Block, Evaluation, Item, Playback, Queue, Rule};
use super::providers::{synthesize, SynthesisRequest};
use super::template::{self, PregenerateScope, RenderContext};
use super::{cleanup, queue, repository, TtsService};
use crate::api::StreamersMap;
use crate::errors::{AppError, DbResult};
use crate::listeners::ListenersState;
use crate::stations::handlers::stream::{sync_streamer_songs, StationLifecycleLocks};
use crate::stations::queue_repo;
use crate::streamer::StatusEvent;

const TICK: Duration = Duration::from_secs(2);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// A streamer busy for longer than this counts as not playing in this tick.
const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
/// Server-wide limit of concurrent renders.
const MAX_RENDERS: usize = 2;
const RETRY_SECONDS: [i64; 4] = [5, 15, 30, 60];
/// How far the air time may drift before a spoken clock time is wrong.
const CLOCK_TOLERANCE: TimeDelta = TimeDelta::seconds(90);
/// How often the texts of a chart's unqueued songs are looked at again. Also
/// the shortest delay before a failed one is retried.
const CHART_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct WorkerContext {
    pub db: PgPool,
    pub streamers: StreamersMap,
    pub lifecycle: Arc<StationLifecycleLocks>,
    pub listeners: Arc<ListenersState>,
    pub music_dir: String,
    pub tts: Arc<TtsService>,
}

/// Starts the worker for the lifetime of the process.
pub fn spawn(context: WorkerContext) {
    let worker = Worker::new(context);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(TICK);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks: HashMap<Uuid, JoinHandle<()>> = HashMap::new();
        let mut cleaned_at: Option<Instant> = None;
        loop {
            interval.tick().await;
            if cleaned_at.is_none_or(|at| at.elapsed() >= CLEANUP_INTERVAL) {
                cleaned_at = Some(Instant::now());
                let worker = worker.clone();
                tokio::spawn(guard("clip cleanup", None, async move {
                    cleanup::cleanup_clips(&worker.context.db, &worker.context.tts).await
                }));
            }
            let station_ids = match active_stations(&worker.context.db).await {
                Ok(station_ids) => station_ids,
                Err(error) => {
                    tracing::warn!(%error, "TTS worker cannot list stations");
                    continue;
                }
            };
            worker.state().stations.retain(|station_id, _| station_ids.contains(station_id));
            // A station that is still busy sits this tick out; the others
            // do not wait for it.
            ticks.retain(|_, tick| !tick.is_finished());
            for station_id in station_ids {
                ticks.entry(station_id).or_insert_with(|| {
                    let worker = worker.clone();
                    tokio::spawn(guard("station tick", Some(station_id), async move {
                        worker.tick_station(station_id).await
                    }))
                });
            }
        }
    });
}

/// Logs failures and panics of a background task instead of losing them.
async fn guard(task: &'static str, station_id: Option<Uuid>, work: impl Future<Output = Result<(), AppError>>) {
    match AssertUnwindSafe(work).catch_unwind().await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(?station_id, %error, "TTS {task} failed"),
        Err(_) => tracing::error!(?station_id, "TTS {task} panicked"),
    }
}

async fn active_stations(db: &PgPool) -> Result<HashSet<Uuid>, AppError> {
    sqlx::query_scalar(
        "SELECT station_id FROM station_tts_rules WHERE enabled
         UNION
         SELECT sq.station_id FROM tts_blocks b JOIN station_queue sq ON sq.id = b.queue_item_id",
    )
    .fetch_all(db)
    .await
    .db_error("failed to list stations using TTS")
    .map(|station_ids: Vec<Uuid>| station_ids.into_iter().collect())
}

/// One clip to render.
struct Job {
    station_id: Uuid,
    playing: bool,
    plays_at: DateTime<Local>,
    template: Arc<Template>,
    work: Work,
}

enum Work {
    Block {
        item_id: Uuid,
        key: String,
        context: Box<RenderContext>,
    },
    /// An announcement that is not in the queue yet, ready to be spoken.
    Text(String),
}

impl Job {
    /// Whether both jobs would write the same block or speak the same text.
    fn same_target(&self, other: &Job) -> bool {
        match (&self.work, &other.work) {
            (Work::Block { item_id, .. }, Work::Block { item_id: other, .. }) => item_id == other,
            (Work::Text(text), Work::Text(other_text)) => text == other_text && self.template.row.id == other.template.row.id,
            _ => false,
        }
    }

    fn is_done_by(&self, finished: &Job) -> bool {
        let same_key = match (&self.work, &finished.work) {
            (Work::Block { key, .. }, Work::Block { key: finished, .. }) => key == finished,
            _ => true,
        };
        same_key && self.same_target(finished)
    }
}

#[derive(Default)]
struct StationJobs {
    /// Replaced by every tick.
    blocks: Vec<Job>,
    /// Replaced every [`CHART_INTERVAL`].
    texts: Vec<Job>,
    texts_planned_at: Option<Instant>,
}

#[derive(Default)]
struct State {
    stations: HashMap<Uuid, StationJobs>,
    /// At most [`MAX_RENDERS`].
    rendering: Vec<Arc<Job>>,
    /// Stations whose streamer has not seen the latest queue yet.
    unsynced: HashSet<Uuid>,
}

impl State {
    /// Takes the job that airs first, stations on air before idle ones.
    fn next_job(&mut self) -> Option<Job> {
        let Self { stations, rendering, .. } = self;
        let (list, index) = stations
            .values_mut()
            .flat_map(|station| [&mut station.blocks, &mut station.texts])
            .filter_map(|list| {
                let (index, job) = list
                    .iter()
                    .enumerate()
                    .filter(|(_, job)| !rendering.iter().any(|running| running.same_target(job)))
                    .min_by_key(|(_, job)| (Reverse(job.playing), job.plays_at))?;
                let order = (Reverse(job.playing), job.plays_at);
                Some((order, list, index))
            })
            .min_by_key(|(order, _, _)| *order)
            .map(|(_, list, index)| (list, index))?;
        Some(list.swap_remove(index))
    }

    /// Ticks during the render asked for the same work again; drop that.
    fn finish(&mut self, finished: &Arc<Job>) {
        self.rendering.retain(|job| !Arc::ptr_eq(job, finished));
        if let Some(station) = self.stations.get_mut(&finished.station_id) {
            station.blocks.retain(|job| !job.is_done_by(finished));
            station.texts.retain(|job| !job.is_done_by(finished));
        }
    }
}

/// What one tick decided inside its transaction.
struct Planned {
    changed: bool,
    jobs: Vec<Job>,
    chart_runs: Vec<ChartRun>,
}

/// A chart in progress whose remaining songs are not queued yet.
struct ChartRun {
    rule: TtsRule,
    playlist_id: Uuid,
    last_queued: Uuid,
    /// When the queued songs end; `None` while the station does not play.
    ends_at: Option<DateTime<Local>>,
}

pub struct Worker {
    context: WorkerContext,
    state: Mutex<State>,
}

impl Worker {
    pub fn new(context: WorkerContext) -> Arc<Self> {
        Arc::new(Self {
            context,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Brings the station's blocks up to date and starts due renders in the
    /// background. Returns once playback knows about the changes.
    pub async fn tick_station(self: &Arc<Self>, station_id: Uuid) -> Result<(), AppError> {
        let playback = self.playback(station_id).await;
        let listeners = self.context.listeners.live(station_id).await.filter(|live| live.online);

        let mut tx = queue_repo::begin_queue_change(&self.context.db, station_id).await?;
        let planned = self
            .plan(&mut tx, station_id, playback, listeners.map(|live| live.listeners.into()))
            .await?;
        tx.commit().await.db_error("failed to commit TTS blocks")?;

        {
            let mut state = self.state();
            if planned.changed {
                state.unsynced.insert(station_id);
            }
            let station = state.stations.entry(station_id).or_default();
            station.blocks = planned.jobs;
            if planned.chart_runs.is_empty() {
                station.texts.clear();
            }
        }
        self.start_renders();
        self.sync(station_id).await?;

        if !planned.chart_runs.is_empty() {
            self.plan_chart_texts(station_id, planned.chart_runs).await?;
            self.start_renders();
        }
        Ok(())
    }

    /// The playing item and its progress, `None` unless the station plays.
    async fn playback(&self, station_id: Uuid) -> Option<(Uuid, Playback)> {
        let streamer = {
            let streamers = self.context.streamers.lock().unwrap_or_else(|error| error.into_inner());
            streamers.get(&station_id).cloned()?
        };
        let status = tokio::time::timeout(STATUS_TIMEOUT, streamer.status()).await.ok()?.ok()?;
        let StatusEvent::State {
            playing: true,
            queue_item_id: Some(queue_item_id),
            elapsed,
            duration,
            ..
        } = status
        else {
            return None;
        };
        let playback = Playback {
            elapsed: TimeDelta::seconds(elapsed as i64),
            duration: TimeDelta::seconds(duration.into()),
        };
        Some((queue_item_id, playback))
    }

    async fn plan(
        &self,
        conn: &mut PgConnection,
        station_id: Uuid,
        playback: Option<(Uuid, Playback)>,
        listeners: Option<i64>,
    ) -> Result<Planned, AppError> {
        let now = Local::now();
        let mut queue = queue::load(&mut *conn, station_id).await?;
        // At a handover the streamer is ahead of the stored cursor; timing
        // taken from one does not fit the other.
        let playback = playback
            .filter(|(item_id, _)| Some(*item_id) == queue.current)
            .map(|(_, playback)| playback);

        let mut rules = load_rules(&mut *conn, station_id).await?;
        let members = load_members(&mut *conn, &rules, &queue).await?;

        let mut removed = queue.glue();
        let passed = queue.take_passed_blocks();
        let evaluation = queue.apply_rules(&mut rules, &members, now, playback);
        removed.extend(queue.glue());
        queue.renumber();

        settle_passed(&mut *conn, station_id, &passed, &queue.consumed).await?;
        removed.extend(passed);
        let mut changed = queue::save(&mut *conn, station_id, &queue, &removed).await?;
        save_evaluation(&mut *conn, &evaluation, &rules).await?;

        let chart_runs = chart_runs(&queue, &rules, now, playback);
        let (jobs, invalidated) = self
            .plan_renders(conn, station_id, &queue, &rules, now, playback, listeners)
            .await?;
        changed |= invalidated;
        Ok(Planned { changed, jobs, chart_runs })
    }

    /// Finds the blocks to render. Blocks whose surroundings changed are
    /// reset at once, so that they cannot announce the wrong song. Also
    /// returns whether that happened to any.
    #[allow(clippy::too_many_arguments)]
    async fn plan_renders(
        &self,
        conn: &mut PgConnection,
        station_id: Uuid,
        queue: &Queue,
        rules: &[Rule],
        now: DateTime<Local>,
        playback: Option<Playback>,
        listeners: Option<i64>,
    ) -> Result<(Vec<Job>, bool), AppError> {
        let template_ids: HashSet<Uuid> = queue
            .ahead()
            .filter_map(|(_, item)| item.block())
            .map(|block| block.template_id)
            .collect();
        if template_ids.is_empty() {
            return Ok((Vec::new(), false));
        }
        let template_ids: Vec<Uuid> = template_ids.into_iter().collect();
        let templates = load_templates(&mut *conn, &template_ids).await?;

        // (row, due) of the blocks whose context matters now.
        let mut relevant = Vec::new();
        let mut songs_between = 0;
        for (index, item) in queue.ahead() {
            match item.block() {
                None => songs_between += 1,
                Some(block) => {
                    let due = templates
                        .get(&block.template_id)
                        .is_some_and(|template| songs_between <= songs_ahead(block, template, rules));
                    // Without its anchor a rendered block can no longer be
                    // compared, but it still says the right thing.
                    let detached = block.anchor_item_id.is_some_and(|id| !queue.items.iter().any(|item| item.id == id));
                    if block.is_playable() && !detached || due && !block.is_playable() {
                        relevant.push((index, due));
                    }
                }
            }
        }
        if relevant.is_empty() {
            return Ok((Vec::new(), false));
        }

        let indices: Vec<usize> = relevant.iter().map(|(index, _)| *index).collect();
        let sources = Sources::load(&mut *conn, station_id, queue, &indices, templates, listeners).await?;
        let air_times = queue.air_times(now, playback);
        let mut jobs = Vec::new();
        let mut invalidated = false;
        let mut stale: (Vec<Uuid>, Vec<String>) = Default::default();
        for (index, due) in relevant {
            let item = &queue.items[index];
            let Some(block) = item.block() else { continue };
            let Some(template) = sources.templates.get(&block.template_id) else {
                continue;
            };
            let plays_at = air_times[index];
            let context = sources.block_context(queue, index, template.usage, plays_at);
            let key = context_key(template, &context);
            let is_stale = key != block.context_key;
            if is_stale {
                invalidated |= block.is_playable();
                stale.0.push(item.id);
                stale.1.push(key.clone());
            }

            let is_python = template.row.kind == TemplateKind::Python;
            // Off air there is no air time or audience to talk about, and
            // scripts would fetch data that is old when the station starts.
            let must_wait = playback.is_none() && (template.usage.clock || template.usage.listeners || is_python);
            let resting = !is_stale && block.next_attempt_at.is_some_and(|at| at > now);
            if !due || must_wait || resting {
                continue;
            }
            let outdated = || {
                let drift = block.planned_at.map(|planned_at| (plays_at.to_utc() - planned_at).abs());
                template.usage.clock && !is_python && drift.is_none_or(|drift| drift > CLOCK_TOLERANCE)
            };
            if is_stale || !block.is_playable() || outdated() {
                jobs.push(Job {
                    station_id,
                    playing: playback.is_some(),
                    plays_at,
                    template: template.clone(),
                    work: Work::Block {
                        item_id: item.id,
                        key,
                        context: Box::new(context),
                    },
                });
            }
        }

        if !stale.0.is_empty() {
            sqlx::query(
                "UPDATE tts_blocks b
                 SET context_key = stale.context_key, status = 'pending', text = NULL, clip_id = NULL, planned_at = NULL,
                     error = NULL, attempts = 0, next_attempt_at = NULL
                 FROM unnest($1::uuid[], $2::text[]) AS stale(id, context_key)
                 WHERE b.queue_item_id = stale.id",
            )
            .bind(&stale.0)
            .bind(&stale.1)
            .execute(conn)
            .await
            .db_error("failed to reset outdated TTS blocks")?;
        }
        Ok((jobs, invalidated))
    }

    /// Queues the texts of chart songs that only enter the queue later, so
    /// that their blocks find the audio in the clip cache.
    async fn plan_chart_texts(&self, station_id: Uuid, runs: Vec<ChartRun>) -> Result<(), AppError> {
        {
            let mut state = self.state();
            let station = state.stations.entry(station_id).or_default();
            if station.texts_planned_at.is_some_and(|at| at.elapsed() < CHART_INTERVAL) {
                return Ok(());
            }
            station.texts_planned_at = Some(Instant::now());
        }

        let mut conn = self.context.db.acquire().await.db_error("failed to plan chart announcements")?;
        let template_ids: Vec<Uuid> = runs.iter().map(|run| run.rule.template_id).collect();
        let templates = load_templates(&mut conn, &template_ids).await?;
        let mut jobs = Vec::new();
        for run in &runs {
            let Some(template) = templates.get(&run.rule.template_id) else {
                continue;
            };
            if !can_pregenerate(&run.rule, true, template) {
                continue;
            }
            let texts = chart_texts(&mut conn, &run.rule, template, run.playlist_id, run.last_queued, run.ends_at).await?;
            jobs.extend(texts.into_iter().map(|(text, plays_at)| Job {
                station_id,
                playing: run.ends_at.is_some(),
                plays_at,
                template: template.clone(),
                work: Work::Text(text),
            }));
        }
        self.state().stations.entry(station_id).or_default().texts = jobs;
        Ok(())
    }

    /// Shows playback the latest queue. A failed sync is repeated by the next
    /// tick, which itself may find nothing to change any more.
    async fn sync(&self, station_id: Uuid) -> Result<(), AppError> {
        if !self.state().unsynced.remove(&station_id) {
            return Ok(());
        }
        let WorkerContext {
            db,
            streamers,
            lifecycle,
            music_dir,
            ..
        } = &self.context;
        let result = sync_streamer_songs(db, streamers, lifecycle, music_dir, station_id, true).await;
        if result.is_err() {
            self.state().unsynced.insert(station_id);
        }
        result
    }

    async fn sync_changed(&self, station_id: Uuid) -> Result<(), AppError> {
        self.state().unsynced.insert(station_id);
        self.sync(station_id).await
    }

    fn start_renders(self: &Arc<Self>) {
        loop {
            let mut state = self.state();
            if state.rendering.len() >= MAX_RENDERS {
                return;
            }
            let Some(job) = state.next_job() else {
                return;
            };
            let job = Arc::new(job);
            state.rendering.push(job.clone());
            drop(state);

            let worker = self.clone();
            tokio::spawn(async move {
                guard("render", Some(job.station_id), worker.render(&job)).await;
                worker.state().finish(&job);
                worker.start_renders();
            });
        }
    }

    async fn render(&self, job: &Job) -> Result<(), AppError> {
        match &job.work {
            Work::Block { item_id, key, context } => self.render_block(job, *item_id, key, context).await,
            Work::Text(text) => {
                // The provider logs why; the text is tried again later.
                let _ = self.speak(&job.template, text).await;
                Ok(())
            }
        }
    }

    async fn render_block(&self, job: &Job, item_id: Uuid, key: &str, context: &RenderContext) -> Result<(), AppError> {
        // A ready block keeps playing its old clip until the new one is there.
        let status: Option<BlockStatus> = sqlx::query_scalar(
            "UPDATE tts_blocks SET status = CASE WHEN status = 'ready' THEN 'ready' ELSE 'rendering' END
             WHERE queue_item_id = $1 AND context_key = $2 RETURNING status",
        )
        .bind(item_id)
        .bind(key)
        .fetch_optional(&self.context.db)
        .await
        .db_error("failed to start rendering a TTS block")?;
        let Some(status) = status else {
            return Ok(());
        };

        let show_progress = async {
            if status == BlockStatus::Rendering {
                self.sync_changed(job.station_id).await?;
            }
            Ok::<_, AppError>(())
        };
        let render = async {
            let outcome = match self.block_text(&job.template, context).await {
                Ok(text) => self.speak(&job.template, &text).await.map(|clip| (text, clip)),
                Err(error) => Err(error),
            };
            self.store_outcome(job, item_id, key, outcome).await
        };
        // The sync may wait for a starting station; the audio must not.
        let (shown, stored) = tokio::join!(show_progress, render);
        if stored? {
            self.sync_changed(job.station_id).await?;
        }
        shown
    }

    async fn block_text(&self, template: &Template, context: &RenderContext) -> Result<String, String> {
        let row = &template.row;
        match row.kind {
            TemplateKind::Handlebars => template::render(&row.content, context, &row.language).map_err(|error| error.to_string()),
            TemplateKind::Python => {
                let settings = repository::get_settings(&self.context.db)
                    .await
                    .map_err(|error| error.to_string())?;
                let python = &self.context.tts.python;
                python.ensure(&self.context.db).await.map_err(|error| error.to_string())?;
                let timeout = Duration::from_secs(settings.script_timeout_seconds as u64);
                python
                    .run_script(&row.content, &template::context_json(context, &row.language), timeout)
                    .await
                    .map_err(|error| error.to_string())
            }
        }
    }

    async fn speak(&self, template: &Template, text: &str) -> Result<TtsClip, String> {
        let request = SynthesisRequest {
            text,
            language: &template.row.language,
            voices: &template.row.voices,
        };
        match synthesize(&self.context.tts, &self.context.db, &request).await {
            Ok((clip, _)) => Ok(clip),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Returns whether the block still waited for this outcome.
    async fn store_outcome(
        &self,
        job: &Job,
        item_id: Uuid,
        key: &str,
        outcome: Result<(String, TtsClip), String>,
    ) -> Result<bool, AppError> {
        let query = match &outcome {
            Ok((text, clip)) => sqlx::query(
                "UPDATE tts_blocks
                 SET status = 'ready', text = $3, clip_id = $4, planned_at = $5, error = NULL, attempts = 0, next_attempt_at = NULL
                 WHERE queue_item_id = $1 AND context_key = $2",
            )
            .bind(item_id)
            .bind(key)
            .bind(text)
            .bind(clip.id)
            .bind(job.plays_at.to_utc()),
            Err(error) => {
                tracing::warn!(station_id = %job.station_id, block = %item_id, %error, "TTS block could not be rendered");
                sqlx::query(
                    "UPDATE tts_blocks
                     SET status = CASE WHEN status = 'ready' THEN 'ready' ELSE 'failed' END, error = $3, attempts = attempts + 1,
                         next_attempt_at = NOW() + make_interval(secs => ($4::bigint[])[LEAST(attempts + 1, cardinality($4))])
                     WHERE queue_item_id = $1 AND context_key = $2",
                )
                .bind(item_id)
                .bind(key)
                .bind(error)
                .bind(RETRY_SECONDS.as_slice())
            }
        };
        let result = query.execute(&self.context.db).await.db_error("failed to store a TTS render")?;
        Ok(result.rows_affected() > 0)
    }
}

#[derive(sqlx::FromRow)]
struct RuleRow {
    #[sqlx(flatten)]
    rule: TtsRule,
    playlist_is_chart: bool,
}

/// Oldest first, the order blocks are stacked in.
async fn load_rules(conn: &mut PgConnection, station_id: Uuid) -> Result<Vec<Rule>, AppError> {
    let rows: Vec<RuleRow> = sqlx::query_as(
        "SELECT r.*, COALESCE(p.mode = 'chart', false) AS playlist_is_chart
         FROM station_tts_rules r LEFT JOIN playlists p ON p.id = r.playlist_id
         WHERE r.station_id = $1 ORDER BY r.created_at, r.id",
    )
    .bind(station_id)
    .fetch_all(conn)
    .await
    .db_error("failed to load TTS rules")?;
    Ok(rows
        .into_iter()
        .map(|row| Rule {
            rule: row.rule,
            playlist_is_chart: row.playlist_is_chart,
        })
        .collect())
}

/// The (playlist, song) pairs `song` rules with a playlist need for songs
/// that were queued without one.
async fn load_members(conn: &mut PgConnection, rules: &[Rule], queue: &Queue) -> Result<HashSet<(Uuid, Uuid)>, AppError> {
    let filtering: Vec<(Uuid, Uuid)> = rules
        .iter()
        .filter(|rule| rule.rule.enabled && rule.rule.trigger == Trigger::Song)
        .filter_map(|rule| Some((rule.rule.id, rule.rule.playlist_id?)))
        .collect();
    let song_ids: Vec<Uuid> = queue.items[queue.start()..]
        .iter()
        .filter(|item| item.origin_playlist_id.is_none())
        .filter(|item| filtering.iter().any(|(rule_id, _)| !item.rule_ids.contains(rule_id)))
        .filter_map(Item::song)
        .map(|song| song.id)
        .collect();
    if song_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let playlist_ids: Vec<Uuid> = filtering.iter().map(|(_, playlist_id)| *playlist_id).collect();
    let pairs: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT playlist_id, song_id FROM playlist_songs WHERE playlist_id = ANY($1) AND song_id = ANY($2)")
            .bind(&playlist_ids)
            .bind(&song_ids)
            .fetch_all(conn)
            .await
            .db_error("failed to match queued songs with playlists")?;
    Ok(pairs.into_iter().collect())
}

/// Records which clips aired and reports the blocks that did not.
async fn settle_passed(conn: &mut PgConnection, station_id: Uuid, passed: &[Item], consumed: &HashSet<Uuid>) -> Result<(), AppError> {
    let mut played = Vec::new();
    for item in passed {
        let Some(block) = item.block() else { continue };
        match block.clip_id {
            Some(clip_id) if block.is_playable() && consumed.contains(&item.id) => played.push(clip_id),
            _ => {
                let reason = match &block.error {
                    Some(error) => error.as_str(),
                    None if block.is_playable() => "playback had already moved past it",
                    None => "the audio was not ready in time",
                };
                tracing::warn!(%station_id, block = %item.id, reason, "TTS block missed its slot");
            }
        }
    }
    if !played.is_empty() {
        sqlx::query("UPDATE tts_clips SET played_at = NOW() WHERE id = ANY($1)")
            .bind(&played)
            .execute(conn)
            .await
            .db_error("failed to mark TTS clips as played")?;
    }
    Ok(())
}

async fn save_evaluation(conn: &mut PgConnection, evaluation: &Evaluation, rules: &[Rule]) -> Result<(), AppError> {
    if !evaluation.marks.is_empty() {
        let (item_ids, rule_ids): (Vec<Uuid>, Vec<Uuid>) = evaluation.marks.iter().copied().unzip();
        sqlx::query(
            "UPDATE station_queue sq SET tts_rule_ids = sq.tts_rule_ids || marks.rule_ids
             FROM (SELECT item_id, array_agg(rule_id) AS rule_ids
                   FROM unnest($1::uuid[], $2::uuid[]) AS mark(item_id, rule_id) GROUP BY item_id) marks
             WHERE sq.id = marks.item_id",
        )
        .bind(&item_ids)
        .bind(&rule_ids)
        .execute(&mut *conn)
        .await
        .db_error("failed to mark evaluated TTS rules")?;
    }
    for Rule { rule, .. } in rules.iter().filter(|rule| evaluation.changed_rules.contains(&rule.rule.id)) {
        sqlx::query("UPDATE station_tts_rules SET songs_counter = $2, last_fired_at = $3 WHERE id = $1")
            .bind(rule.id)
            .bind(rule.songs_counter)
            .bind(rule.last_fired_at)
            .execute(&mut *conn)
            .await
            .db_error("failed to save TTS rule state")?;
    }
    Ok(())
}

fn can_pregenerate(rule: &TtsRule, playlist_is_chart: bool, template: &Template) -> bool {
    let scope = PregenerateScope {
        pregenerate: rule.pregenerate,
        trigger: rule.trigger,
        placement: rule.placement,
        has_playlist: rule.playlist_id.is_some(),
        playlist_ordered: playlist_is_chart,
    };
    template::pregenerate_conflicts(template.row.kind, &template.row.content, scope).is_ok_and(|conflicts| conflicts.is_empty())
}

/// How many songs may lie between the current item and the block when it is
/// rendered.
fn songs_ahead(block: &Block, template: &Template, rules: &[Rule]) -> usize {
    const JUST_IN_TIME: usize = 1;
    // A mode that was fine when the rule was saved can conflict by now, e.g.
    // because the playlist is no chart any more.
    let allowed = || {
        rules
            .iter()
            .find(|rule| Some(rule.rule.id) == block.rule_id)
            .is_some_and(|rule| can_pregenerate(&rule.rule, rule.playlist_is_chart, template))
    };
    match block.pregenerate {
        Pregenerate::SongsAhead if allowed() => block.pregenerate_songs as usize,
        Pregenerate::Playlist if allowed() => usize::MAX,
        _ => JUST_IN_TIME,
    }
}

fn chart_runs(queue: &Queue, rules: &[Rule], now: DateTime<Local>, playback: Option<Playback>) -> Vec<ChartRun> {
    let mut runs = Vec::new();
    for Rule { rule, playlist_is_chart } in rules {
        let Some(playlist_id) = rule.playlist_id else { continue };
        if !rule.enabled || !playlist_is_chart || rule.pregenerate != Pregenerate::Playlist {
            continue;
        }
        let last = queue.items[queue.start()..]
            .iter()
            .filter(|item| item.origin_playlist_id == Some(playlist_id) && !queue.consumed.contains(&item.id))
            .filter_map(|item| Some((item, item.song()?)))
            .next_back();
        let Some((_, song)) = last.filter(|(item, _)| !item.playlist_last) else {
            continue;
        };
        let ends_at = playback.map(|_| queue.ends_at(now, playback));
        runs.push(ChartRun {
            rule: rule.clone(),
            playlist_id,
            last_queued: song.id,
            ends_at,
        });
    }
    runs
}
