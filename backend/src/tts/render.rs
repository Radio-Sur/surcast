//! Turns queued TTS blocks into audio ahead of their air time. Driven by the
//! ticks of [`crate::blocks::worker`].
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::context::{chart_texts, context_key, load_templates, Sources, Template};
use super::models::{BlockStatus, Pregenerate, TemplateKind, TtsClip};
use super::providers::{synthesize, SynthesisRequest};
use super::template::{self, PregenerateScope, RenderContext};
use super::{repository, TtsService};
use crate::blocks::plan::{Block, Queue, Rule, RuleContent, Speech};
use crate::blocks::worker::{guard, Moment, QueueSync};
use crate::errors::{AppError, DbResult};

/// Server-wide limit of concurrent renders.
const MAX_RENDERS: usize = 2;
const RETRY_SECONDS: [i64; 4] = [5, 15, 30, 60];
/// How far the air time may drift before a spoken clock time is wrong.
const CLOCK_TOLERANCE: TimeDelta = TimeDelta::seconds(90);
/// How often the texts of a chart's unqueued songs are looked at again. Also
/// the shortest delay before a failed one is retried.
const CHART_INTERVAL: Duration = Duration::from_secs(60);

/// One clip to render.
pub(crate) struct Job {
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

/// What one tick found to render.
pub(crate) struct Renders {
    pub jobs: Vec<Job>,
    pub chart_runs: Vec<ChartRun>,
    /// Whether a block that was ready must be rendered again.
    pub invalidated: bool,
}

/// A chart in progress whose remaining songs are not queued yet.
pub(crate) struct ChartRun {
    rule: Rule,
    template_id: Uuid,
    playlist_id: Uuid,
    last_queued: Uuid,
    /// When the queued songs end; `None` while the station does not play.
    ends_at: Option<DateTime<Local>>,
}

pub(crate) struct Renderer {
    db: PgPool,
    tts: Arc<TtsService>,
    sync: Arc<QueueSync>,
    state: Mutex<State>,
}

impl Renderer {
    pub fn new(db: PgPool, tts: Arc<TtsService>, sync: Arc<QueueSync>) -> Arc<Self> {
        Arc::new(Self {
            db,
            tts,
            sync,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Forgets the work for all other stations.
    pub fn retain_stations(&self, station_ids: &HashSet<Uuid>) {
        self.state().stations.retain(|station_id, _| station_ids.contains(station_id));
    }

    /// Takes over the blocks a tick found and begins with the most urgent.
    pub fn start(self: &Arc<Self>, station_id: Uuid, jobs: Vec<Job>, has_charts: bool) {
        {
            let mut state = self.state();
            let station = state.stations.entry(station_id).or_default();
            station.blocks = jobs;
            if !has_charts {
                station.texts.clear();
            }
        }
        self.start_renders();
    }

    /// Finds the blocks to render and the charts in progress. Blocks whose
    /// surroundings changed are reset at once, so that they cannot announce
    /// the wrong song.
    pub async fn plan(
        &self,
        conn: &mut PgConnection,
        station_id: Uuid,
        queue: &Queue,
        rules: &[Rule],
        moment: Moment,
    ) -> Result<Renders, AppError> {
        let Moment { now, playback, .. } = moment;
        let mut renders = Renders {
            jobs: Vec::new(),
            chart_runs: chart_runs(queue, rules, moment),
            invalidated: false,
        };
        let template_ids: HashSet<Uuid> = queue
            .ahead()
            .filter_map(|(_, item)| item.speech())
            .map(|speech| speech.template_id)
            .collect();
        if template_ids.is_empty() {
            return Ok(renders);
        }
        let template_ids: Vec<Uuid> = template_ids.into_iter().collect();
        let templates = load_templates(&mut *conn, &template_ids).await?;

        let rows: HashSet<Uuid> = queue.items.iter().map(|item| item.id).collect();
        // (row, due) of the blocks whose context matters now.
        let mut relevant = Vec::new();
        let mut songs_between = 0;
        for (index, item) in queue.ahead() {
            if item.song().is_some() {
                songs_between += 1;
            }
            let (Some(block), Some(speech)) = (item.block(), item.speech()) else {
                continue;
            };
            let due = templates
                .get(&speech.template_id)
                .is_some_and(|template| songs_between <= songs_ahead(block, speech, template, rules));
            // Without its anchor a rendered block can no longer be
            // compared, but it still says the right thing.
            let detached = block.anchor_item_id.is_some_and(|id| !rows.contains(&id));
            if speech.is_playable() && !detached || due && !speech.is_playable() {
                relevant.push((index, due));
            }
        }
        if relevant.is_empty() {
            return Ok(renders);
        }

        let indices: Vec<usize> = relevant.iter().map(|(index, _)| *index).collect();
        let sources = Sources::load(&mut *conn, station_id, queue, &indices, templates, moment.listeners).await?;
        let air_times = queue.air_times(now, playback);
        let mut stale: (Vec<Uuid>, Vec<String>) = Default::default();
        for (index, due) in relevant {
            let item = &queue.items[index];
            let Some(speech) = item.speech() else { continue };
            let Some(template) = sources.templates.get(&speech.template_id) else {
                continue;
            };
            let plays_at = air_times[index];
            let context = sources.block_context(queue, index, template.usage, plays_at);
            let key = context_key(template, &context);
            let is_stale = key != speech.context_key;
            if is_stale {
                renders.invalidated |= speech.is_playable();
                stale.0.push(item.id);
                stale.1.push(key.clone());
            }

            let is_python = template.row.kind == TemplateKind::Python;
            // Off air there is no air time or audience to talk about, and
            // scripts would fetch data that is old when the station starts.
            let must_wait = playback.is_none() && (template.usage.clock || template.usage.listeners || is_python);
            let resting = !is_stale && speech.next_attempt_at.is_some_and(|at| at > now);
            if !due || must_wait || resting {
                continue;
            }
            let outdated = || {
                let drift = speech.planned_at.map(|planned_at| (plays_at.to_utc() - planned_at).abs());
                template.usage.clock && !is_python && drift.is_none_or(|drift| drift > CLOCK_TOLERANCE)
            };
            if is_stale || !speech.is_playable() || outdated() {
                renders.jobs.push(Job {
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
        Ok(renders)
    }

    /// Queues the texts of chart songs that only enter the queue later, so
    /// that their blocks find the audio in the clip cache.
    pub async fn start_chart_texts(self: &Arc<Self>, station_id: Uuid, runs: Vec<ChartRun>) -> Result<(), AppError> {
        {
            let mut state = self.state();
            let station = state.stations.entry(station_id).or_default();
            if station.texts_planned_at.is_some_and(|at| at.elapsed() < CHART_INTERVAL) {
                return Ok(());
            }
            station.texts_planned_at = Some(Instant::now());
        }

        let mut conn = self.db.acquire().await.db_error("failed to plan chart announcements")?;
        let template_ids: Vec<Uuid> = runs.iter().map(|run| run.template_id).collect();
        let templates = load_templates(&mut conn, &template_ids).await?;
        let mut jobs = Vec::new();
        for run in &runs {
            let Some(template) = templates.get(&run.template_id) else {
                continue;
            };
            if !can_pregenerate(&run.rule, template) {
                continue;
            }
            let texts = chart_texts(
                &mut conn,
                station_id,
                &run.rule,
                template,
                run.playlist_id,
                run.last_queued,
                run.ends_at,
            )
            .await?;
            jobs.extend(texts.into_iter().map(|(text, plays_at)| Job {
                station_id,
                playing: run.ends_at.is_some(),
                plays_at,
                template: template.clone(),
                work: Work::Text(text),
            }));
        }
        self.state().stations.entry(station_id).or_default().texts = jobs;
        self.start_renders();
        Ok(())
    }

    /// Speaks the texts of blocks that are not in the queue, one by one.
    pub fn rehearse(self: &Arc<Self>, jobs: Vec<Job>) {
        let renderer = self.clone();
        tokio::spawn(async move {
            for job in jobs {
                let Work::Block { context, .. } = &job.work else { continue };
                // What fails here is rendered when the block is there, which
                // also reports the error.
                if let Ok(text) = renderer.block_text(&job.template, context).await {
                    let _ = renderer.speak(&job.template, &text).await;
                }
            }
        });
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
                let station_id = job.station_id;
                let mut is_stored = false;
                let render = async {
                    is_stored = worker.render(&job).await?;
                    Ok::<_, AppError>(())
                };
                guard("TTS render", Some(station_id), render).await;
                worker.state().finish(&job);
                worker.start_renders();
                // Without the slot: a station that hangs must not silence the
                // speech of the others.
                if is_stored {
                    guard("TTS queue sync", Some(station_id), worker.sync.sync_changed(station_id)).await;
                }
            });
        }
    }

    /// Returns whether a block changed that playback has to know about.
    async fn render(&self, job: &Job) -> Result<bool, AppError> {
        match &job.work {
            Work::Block { item_id, key, context } => self.render_block(job, *item_id, key, context).await,
            Work::Text(text) => {
                // The provider logs why; the text is tried again later.
                let _ = self.speak(&job.template, text).await;
                Ok(false)
            }
        }
    }

    async fn render_block(&self, job: &Job, item_id: Uuid, key: &str, context: &RenderContext) -> Result<bool, AppError> {
        // A ready block keeps playing its old clip until the new one is there.
        let status: Option<BlockStatus> = sqlx::query_scalar(
            "UPDATE tts_blocks SET status = CASE WHEN status = 'ready' THEN 'ready' ELSE 'rendering' END
             WHERE queue_item_id = $1 AND context_key = $2 RETURNING status",
        )
        .bind(item_id)
        .bind(key)
        .fetch_optional(&self.db)
        .await
        .db_error("failed to start rendering a TTS block")?;
        let Some(status) = status else {
            return Ok(false);
        };
        if status == BlockStatus::Rendering {
            // Shows the progress. The sync may wait for a starting station; the
            // audio must not.
            let (sync, station_id) = (self.sync.clone(), job.station_id);
            tokio::spawn(guard("TTS queue sync", Some(station_id), async move {
                sync.sync_changed(station_id).await
            }));
        }
        let outcome = match self.block_text(&job.template, context).await {
            Ok(text) => self.speak(&job.template, &text).await.map(|clip| (text, clip)),
            Err(error) => Err(error),
        };
        self.store_outcome(job, item_id, key, outcome).await
    }

    async fn block_text(&self, template: &Template, context: &RenderContext) -> Result<String, String> {
        let row = &template.row;
        match row.kind {
            TemplateKind::Handlebars => template::render(&row.content, context, &row.language).map_err(|error| error.to_string()),
            TemplateKind::Python => {
                let settings = repository::get_settings(&self.db).await.map_err(|error| error.to_string())?;
                let python = &self.tts.python;
                python.ensure(&self.db).await.map_err(|error| error.to_string())?;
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
        let (clip, _) = synthesize(&self.tts, &self.db, &request).await.map_err(|error| error.to_string())?;
        // The speech is there, whether its length can be written down or not.
        if let Err(error) = repository::save_clip_length(&self.db, &template.row, clip.duration_ms).await {
            tracing::warn!(template_id = %template.row.id, %error, "failed to remember how long speech is");
        }
        Ok(clip)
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
        let result = query.execute(&self.db).await.db_error("failed to store a TTS render")?;
        Ok(result.rows_affected() > 0)
    }
}

fn can_pregenerate(rule: &Rule, template: &Template) -> bool {
    let RuleContent::Speech { pregenerate, .. } = rule.content else {
        return false;
    };
    let scope = PregenerateScope {
        pregenerate,
        trigger: rule.settings.trigger,
        placement: rule.settings.placement,
        has_playlist: rule.settings.playlist_id.is_some(),
        playlist_ordered: rule.playlist_is_chart,
    };
    template::pregenerate_conflicts(template.row.kind, &template.row.content, scope).is_ok_and(|conflicts| conflicts.is_empty())
}

/// How many songs may lie between the current item and the block when it is
/// rendered.
fn songs_ahead(block: &Block, speech: &Speech, template: &Template, rules: &[Rule]) -> usize {
    const JUST_IN_TIME: usize = 1;
    // A mode that was fine when the rule was saved can conflict by now, e.g.
    // because the playlist is no chart any more.
    let allowed = || {
        rules
            .iter()
            .find(|rule| Some(rule.id) == block.rule_id)
            .is_some_and(|rule| can_pregenerate(rule, template))
    };
    match speech.pregenerate {
        Pregenerate::SongsAhead if allowed() => speech.pregenerate_songs as usize,
        Pregenerate::Playlist if allowed() => usize::MAX,
        _ => JUST_IN_TIME,
    }
}

fn chart_runs(queue: &Queue, rules: &[Rule], moment: Moment) -> Vec<ChartRun> {
    let mut runs = Vec::new();
    for rule in rules {
        let RuleContent::Speech {
            template_id,
            pregenerate: Pregenerate::Playlist,
            ..
        } = rule.content
        else {
            continue;
        };
        let Some(playlist_id) = rule.settings.playlist_id else { continue };
        if !rule.settings.enabled || !rule.playlist_is_chart {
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
        runs.push(ChartRun {
            rule: rule.clone(),
            template_id,
            playlist_id,
            last_queued: song.id,
            ends_at: moment.playback.map(|_| queue.ends_at(moment.now, moment.playback)),
        });
    }
    runs
}
