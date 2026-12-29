//! Keeps a station from waiting for its pipeline for ever.
//!
//! GStreamer blocks its caller, and a file system or a plugin that hangs takes
//! it along. So the operations run on a thread of their own, and one that does
//! not end in time is given up together with its pipeline. So is a pipeline
//! that plays and delivers nothing. The station hears of a broken pipeline
//! then, as after any other failure, and starts again with a new one.

use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;
use uuid::Uuid;

use super::driver::{self, PipelineOperation, PipelineOperationResult};
use super::pipeline::{
    Gain, OutputConfig, PairPlan, PipelineConfig, PipelineError, PipelineEvent, PipelineInstance, PipelineSnapshot, PlaybackPipeline,
    PlaybackPipelineFactory, ReplaceMode, RollingPlan, TrackKey, TrackMetadata,
};
use crate::broadcast::mixer::{Label, PcmSource};
use crate::broadcast::overlay::Place;
use crate::broadcast::{CHANNELS, SAMPLE_RATE};

/// Longer than an operation of `gstreamer/` waits by itself, all steps
/// together.
pub(super) const PATIENCE: Duration = Duration::from_secs(30);

/// How many pipelines that were given up in a row may still hang. Each keeps
/// its threads and memory, and as long as a file system does not answer, every
/// attempt to play would add one.
const MAX_HANGING: usize = 8;
/// With that many, one more gets a chance this long after the last: those that
/// wait for each other never end.
const NEXT_CHANCE: Duration = Duration::from_secs(10 * 60);

/// Like an instance of `factory`, but every operation ends within `patience`.
pub(super) async fn watch(
    factory: Arc<dyn PlaybackPipelineFactory>,
    config: PipelineConfig,
    patience: Duration,
) -> Result<PipelineInstance, PipelineError> {
    let (events, receiver) = mpsc::unbounded_channel();
    let metadata = watch::Sender::new(None);
    let shown = metadata.subscribe();
    let program = SharedProgram::new(Box::new(Nothing));
    let pipeline = WatchedPipeline {
        factory,
        patience,
        events,
        metadata,
        program: program.clone(),
        run: tokio::sync::Mutex::new(Run {
            output: config.output,
            worker: None,
            epoch: None,
            given_up: Vec::new(),
        }),
    };
    match pipeline.start(&mut *pipeline.run.lock().await).await {
        // The first replace tries again. Without a station nobody would.
        Err(Failure::Late) => tracing::warn!("creating a playout pipeline takes long"),
        started => {
            started?;
        }
    }
    let pipeline = Arc::new(pipeline);
    tokio::spawn(notice_silence(Arc::downgrade(&pipeline)));
    Ok(PipelineInstance {
        pipeline,
        events: receiver,
        program: Box::new(program),
        metadata: shown,
    })
}

struct WatchedPipeline {
    factory: Arc<dyn PlaybackPipelineFactory>,
    patience: Duration,
    events: mpsc::UnboundedSender<PipelineEvent>,
    metadata: watch::Sender<Option<TrackMetadata>>,
    program: SharedProgram,
    run: tokio::sync::Mutex<Run>,
}

struct Run {
    /// For the next pipeline.
    output: OutputConfig,
    /// `None` after the last one was given up, until something is to play.
    worker: Option<Worker>,
    /// See `PairPlan::pipeline_epoch`. `None` while nothing runs.
    epoch: Option<u64>,
    /// Since playback began the last time. When, and their threads.
    given_up: Vec<(Instant, Weak<()>)>,
}

/// Why there is no pipeline.
enum Failure {
    /// It may still come, or may not.
    Late,
    Refused,
    Failed(PipelineError),
}

impl From<Failure> for PipelineError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Late => Self::Initialization("creating a pipeline takes too long".into()),
            Failure::Refused => Self::Initialization("earlier pipelines still hang".into()),
            Failure::Failed(error) => error,
        }
    }
}

/// Gives a pipeline up that plays, but has delivered nothing for too long.
async fn notice_silence(pipeline: Weak<WatchedPipeline>) {
    loop {
        let Some(interval) = pipeline.upgrade().map(|pipeline| pipeline.patience / 10) else {
            return;
        };
        tokio::time::sleep(interval).await;
        let Some(pipeline) = pipeline.upgrade() else { return };
        if pipeline.program.silent_for() < pipeline.patience {
            continue;
        }
        let mut run = pipeline.run.lock().await;
        // An operation that ran meanwhile explains the silence.
        if pipeline.program.silent_for() >= pipeline.patience {
            pipeline.give_up(&mut run, format!("nothing was delivered for {:?}", pipeline.patience));
        }
    }
}

/// The thread that holds a pipeline and runs its operations. It ends once the
/// worker is dropped, and frees the pipeline.
struct Worker {
    tasks: std::sync::mpsc::Sender<Task>,
    alive: Weak<()>,
    /// Hands on what the pipeline reports.
    _reports: JoinSet<()>,
}

struct Task {
    operation: PipelineOperation,
    response: oneshot::Sender<Result<PipelineOperationResult, PipelineError>>,
}

/// What of an instance is used outside of its thread.
type Reports = (
    mpsc::UnboundedReceiver<PipelineEvent>,
    Box<dyn PcmSource>,
    watch::Receiver<Option<TrackMetadata>>,
);

fn work(
    factory: &dyn PlaybackPipelineFactory,
    config: PipelineConfig,
    runtime: &Handle,
    created: oneshot::Sender<Result<Reports, PipelineError>>,
    tasks: &std::sync::mpsc::Receiver<Task>,
) {
    let pipeline = match runtime.block_on(factory.create(config)) {
        Ok(PipelineInstance {
            pipeline,
            events,
            program,
            metadata,
        }) => {
            let _ = created.send(Ok((events, program, metadata)));
            pipeline
        }
        Err(error) => {
            let _ = created.send(Err(error));
            return;
        }
    };
    for Task { operation, response } in tasks {
        let _ = response.send(runtime.block_on(driver::execute(&*pipeline, operation)));
    }
}

impl WatchedPipeline {
    /// Gives `run` a pipeline, which is stopped.
    async fn start(&self, run: &mut Run) -> Result<(), Failure> {
        run.given_up.retain(|(_, thread)| thread.strong_count() > 0);
        let is_recent = run.given_up.last().is_some_and(|(at, _)| at.elapsed() < NEXT_CHANCE);
        if run.given_up.len() >= MAX_HANGING && is_recent {
            return Err(Failure::Refused);
        }
        let (tasks, queue) = std::sync::mpsc::channel();
        let (created, reports) = oneshot::channel();
        let running = Arc::new(());
        let alive = Arc::downgrade(&running);
        let factory = self.factory.clone();
        let config = PipelineConfig { output: run.output };
        let runtime = Handle::current();
        std::thread::Builder::new()
            .name("playout".into())
            .spawn(move || {
                let _running = running;
                work(&*factory, config, &runtime, created, &queue);
            })
            .map_err(|error| Failure::Failed(PipelineError::Initialization(error.to_string())))?;
        let (mut events, program, mut titles) = match timeout(self.patience, reports).await {
            Ok(Ok(reports)) => reports.map_err(Failure::Failed)?,
            Ok(Err(_)) => {
                let error = PipelineError::Initialization("the thread of the pipeline died".into());
                return Err(Failure::Failed(error));
            }
            Err(_) => {
                run.given_up.push((Instant::now(), alive));
                return Err(Failure::Late);
            }
        };

        self.program.replace(program);
        let mut handing_on = JoinSet::new();
        let reported = self.events.clone();
        handing_on.spawn(async move {
            while let Some(event) = events.recv().await {
                let _ = reported.send(event);
            }
        });
        let shown = self.metadata.clone();
        handing_on.spawn(async move {
            loop {
                let title = titles.borrow_and_update().clone();
                show(&shown, title);
                if titles.changed().await.is_err() {
                    break;
                }
            }
        });
        run.worker = Some(Worker {
            tasks,
            alive,
            _reports: handing_on,
        });
        Ok(())
    }

    /// Nobody hears or follows the pipeline any more, whatever becomes of it.
    fn give_up(&self, run: &mut Run, problem: String) {
        tracing::error!(%problem, "the playout pipeline is given up");
        self.program.replace(Box::new(Nothing));
        show(&self.metadata, None);
        run.given_up.extend(run.worker.take().map(|worker| (Instant::now(), worker.alive)));
        if let Some(pipeline_epoch) = run.epoch.take() {
            let _ = self.events.send(PipelineEvent::FatalPipeline {
                pipeline_epoch,
                message: problem,
            });
        }
    }

    async fn execute(&self, operation: PipelineOperation) -> Result<PipelineOperationResult, PipelineError> {
        let mut run = self.run.lock().await;
        let run = &mut *run;
        if let PipelineOperation::ApplyOutput(output) = &operation {
            run.output = *output;
        }
        if run.worker.is_none() {
            // What was given up is as good as stopped.
            match &operation {
                PipelineOperation::Snapshot => return Ok(PipelineOperationResult::Snapshot(PipelineSnapshot::STOPPED)),
                PipelineOperation::Replace(_) => self.start(run).await?,
                PipelineOperation::Roll(_) => return Err(PipelineError::StalePlan),
                _ => return Ok(PipelineOperationResult::Unit),
            }
        }
        let worker = run.worker.as_ref().expect("started above");

        let is_stop = matches!(operation, PipelineOperation::Stop);
        let is_question = matches!(operation, PipelineOperation::Snapshot);
        let begins = match &operation {
            PipelineOperation::Replace(plan) if matches!(plan.mode, ReplaceMode::InitialReplaceFromStopped) => Some(plan.pipeline_epoch),
            _ => None,
        };
        let name = Name::of(&operation);
        let (response, answer) = oneshot::channel();
        // Without its thread the answer fails, too.
        let _ = worker.tasks.send(Task { operation, response });
        let problem = match timeout(self.patience, answer).await {
            Ok(Ok(result)) => {
                if !is_question {
                    self.program.forgive_silence();
                }
                if result.is_ok() {
                    if is_stop {
                        run.epoch = None;
                    } else if begins.is_some() {
                        run.epoch = begins;
                        run.given_up.clear();
                    }
                }
                return result;
            }
            Ok(Err(_)) => format!("the thread of the pipeline died during {name}"),
            Err(_) => format!("{name} did not end within {:?}", self.patience),
        };

        if is_stop {
            // As was wanted.
            run.epoch = None;
            self.give_up(run, problem);
            return Ok(PipelineOperationResult::Unit);
        }
        self.give_up(run, problem.clone());
        Err(PipelineError::Pipeline(problem))
    }

    async fn run(&self, operation: PipelineOperation) -> Result<(), PipelineError> {
        self.execute(operation).await.map(|_| ())
    }
}

fn show(shown: &watch::Sender<Option<TrackMetadata>>, title: Option<TrackMetadata>) {
    shown.send_if_modified(|current| {
        let is_new = *current != title;
        *current = title;
        is_new
    });
}

/// An operation in messages, without the plan it carries.
struct Name(&'static str);

impl Name {
    fn of(operation: &PipelineOperation) -> Self {
        Self(match operation {
            PipelineOperation::Replace(_) => "starting a song",
            PipelineOperation::Roll(_) => "preparing the next song",
            PipelineOperation::ApplyOutput(_) => "changing the buffer",
            PipelineOperation::SetGains(_) => "changing the volume",
            PipelineOperation::SetPlaying(true) => "resuming",
            PipelineOperation::SetPlaying(false) => "pausing",
            PipelineOperation::Stop => "stopping",
            PipelineOperation::Snapshot => "reading the state",
        })
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

#[async_trait]
impl PlaybackPipeline for WatchedPipeline {
    async fn replace(&self, plan: PairPlan) -> Result<(), PipelineError> {
        self.run(PipelineOperation::Replace(Box::new(plan))).await
    }

    async fn roll(&self, plan: RollingPlan) -> Result<(), PipelineError> {
        self.run(PipelineOperation::Roll(Box::new(plan))).await
    }

    async fn apply_output(&self, output: OutputConfig) -> Result<(), PipelineError> {
        self.run(PipelineOperation::ApplyOutput(output)).await
    }

    async fn set_gains(&self, gains: Vec<(TrackKey, Gain)>) -> Result<(), PipelineError> {
        self.run(PipelineOperation::SetGains(gains)).await
    }

    async fn set_playing(&self, playing: bool) -> Result<(), PipelineError> {
        self.run(PipelineOperation::SetPlaying(playing)).await
    }

    async fn snapshot(&self) -> Result<PipelineSnapshot, PipelineError> {
        match self.execute(PipelineOperation::Snapshot).await? {
            PipelineOperationResult::Snapshot(snapshot) => Ok(snapshot),
            PipelineOperationResult::Unit => Ok(PipelineSnapshot::STOPPED),
        }
    }

    async fn stop(&self) -> Result<(), PipelineError> {
        self.run(PipelineOperation::Stop).await
    }
}

/// The program of the pipeline there is at the moment. The audio thread takes
/// the lock for every block, so nobody else may hold it for long.
#[derive(Clone)]
struct SharedProgram {
    source: Arc<Mutex<Box<dyn PcmSource>>>,
    /// Samples that were asked for in vain since the last one came. Measured in
    /// what is read, because nobody reads while a DJ is on air.
    missing: Arc<AtomicUsize>,
}

impl SharedProgram {
    fn new(source: Box<dyn PcmSource>) -> Self {
        Self {
            source: Arc::new(Mutex::new(source)),
            missing: Arc::default(),
        }
    }

    fn source(&self) -> MutexGuard<'_, Box<dyn PcmSource>> {
        self.source.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn replace(&self, program: Box<dyn PcmSource>) {
        let before = std::mem::replace(&mut *self.source(), program);
        // After the lock was given back.
        drop(before);
        self.forgive_silence();
    }

    fn silent_for(&self) -> Duration {
        let frames = self.missing.load(Ordering::Acquire) / CHANNELS;
        Duration::from_secs_f64(frames as f64 / f64::from(SAMPLE_RATE))
    }

    fn forgive_silence(&self) {
        self.missing.store(0, Ordering::Release);
    }
}

impl PcmSource for SharedProgram {
    fn read(&mut self, out: &mut [i16]) -> usize {
        let mut source = self.source();
        let read = source.read(out);
        if read > 0 || !source.is_open() {
            self.missing.store(0, Ordering::Release);
        } else {
            self.missing.fetch_add(out.len(), Ordering::AcqRel);
        }
        read
    }

    fn is_open(&self) -> bool {
        self.source().is_open()
    }

    fn is_paused(&self) -> bool {
        self.source().is_paused()
    }

    fn place(&self, item: Uuid) -> Option<Place> {
        self.source().place(item)
    }

    fn label(&mut self) -> Option<Label> {
        self.source().label()
    }
}

/// Stands in while there is no pipeline.
struct Nothing;

impl PcmSource for Nothing {
    fn read(&mut self, _out: &mut [i16]) -> usize {
        0
    }

    fn is_open(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::streamer::controller::test_controller;
    use crate::streamer::pipeline::{PlannedNext, RollingChange, TransitionPlan};
    use crate::streamer::runtime::StationRuntime;
    use crate::streamer::testsupport::{queued_songs, track, wait_for_async_timeout, Gate, RecordingDeck, RecordingPipeline};
    use crate::streamer::StatusEvent;

    const SHORT: Duration = Duration::from_millis(100);

    /// Its n-th pipeline plays samples of the value n.
    #[derive(Default)]
    struct Pipelines {
        created: AtomicUsize,
        /// In front of the replaces and rolls of every pipeline.
        gate: Option<Arc<Gate>>,
        events: Mutex<Vec<mpsc::UnboundedSender<PipelineEvent>>>,
    }

    struct Constant(i16);

    impl PcmSource for Constant {
        fn read(&mut self, out: &mut [i16]) -> usize {
            out.fill(self.0);
            out.len()
        }
    }

    #[async_trait]
    impl PlaybackPipelineFactory for Pipelines {
        async fn create(&self, _config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
            let number = self.created.fetch_add(1, Ordering::SeqCst) + 1;
            let (sender, events) = mpsc::unbounded_channel();
            self.events.lock().unwrap().push(sender);
            let pipeline = RecordingPipeline::new();
            pipeline.set_replace_gate(self.gate.clone());
            pipeline.set_roll_gate(self.gate.clone());
            Ok(PipelineInstance {
                pipeline: Arc::new(pipeline),
                events,
                program: Box::new(Constant(number as i16)),
                metadata: watch::channel(None).1,
            })
        }
    }

    fn start_plan(epoch: u64) -> PairPlan {
        PairPlan {
            mode: ReplaceMode::InitialReplaceFromStopped,
            generation: epoch,
            pipeline_epoch: epoch,
            current: track(std::path::Path::new("/song.mp3"), 0),
            next: None,
            fade_out: Duration::ZERO,
        }
    }

    fn roll_plan() -> RollingPlan {
        let next = track(std::path::Path::new("/next.mp3"), 1);
        RollingPlan {
            generation: 1,
            current: track(std::path::Path::new("/song.mp3"), 0).key,
            change: RollingChange::Attach(PlannedNext {
                track: next,
                transition: TransitionPlan::Cut,
            }),
        }
    }

    async fn watched(factory: &Arc<Pipelines>) -> PipelineInstance {
        let config = crate::streamer::testsupport::pipeline_config();
        watch(factory.clone(), config, SHORT).await.unwrap()
    }

    fn heard(instance: &mut PipelineInstance) -> Option<i16> {
        let mut out = [0; 2];
        (instance.program.read(&mut out) > 0).then_some(out[0])
    }

    #[tokio::test]
    async fn a_pipeline_that_hangs_makes_room_for_another() {
        let gate = Gate::new();
        let factory = Arc::new(Pipelines {
            gate: Some(gate.clone()),
            ..Pipelines::default()
        });
        let mut instance = watched(&factory).await;
        gate.release();
        instance.pipeline.replace(start_plan(7)).await.unwrap();
        assert_eq!(heard(&mut instance), Some(1));

        let error = instance.pipeline.roll(roll_plan()).await.unwrap_err();
        assert!(error.to_string().contains("preparing the next song"), "{error}");
        assert_eq!(heard(&mut instance), None, "the old pipeline is not heard any more");
        assert!(!instance.program.is_open());
        assert!(matches!(
            instance.events.recv().await,
            Some(PipelineEvent::FatalPipeline { pipeline_epoch: 7, .. })
        ));

        // What a station does after a failure.
        instance.pipeline.stop().await.unwrap();
        gate.release();
        gate.release();
        instance.pipeline.replace(start_plan(8)).await.unwrap();
        assert_eq!(heard(&mut instance), Some(2));

        let report = |pipeline_epoch| PipelineEvent::FatalPipeline {
            pipeline_epoch,
            message: String::new(),
        };
        let senders = factory.events.lock().unwrap().clone();
        assert!(senders[0].send(report(1)).is_err(), "nobody listens to the old pipeline");
        senders[1].send(report(2)).unwrap();
        assert!(matches!(
            instance.events.recv().await,
            Some(PipelineEvent::FatalPipeline { pipeline_epoch: 2, .. })
        ));
    }

    #[tokio::test]
    async fn a_station_plays_on_after_its_pipeline_hung() {
        let gate = Gate::new();
        let factory = Arc::new(Pipelines {
            gate: Some(gate.clone()),
            ..Pipelines::default()
        });
        let mut instance = watched(&factory).await;
        let controller = test_controller(instance.pipeline.clone(), queued_songs(&["a", "b", "c"]));
        let (_, events) = mpsc::unbounded_channel();
        let events = std::mem::replace(&mut instance.events, events);
        let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));
        gate.release();
        runtime.play().await.unwrap();
        assert_eq!(heard(&mut instance), Some(1));

        assert!(runtime.skip().await.is_err(), "the operation behind it hangs");
        gate.release();
        gate.release();
        wait_for_async_timeout(Duration::from_secs(10), "playback to go on", || async {
            matches!(runtime.status().await, Ok(StatusEvent::State { playing: true, .. }))
        })
        .await;
        assert_eq!(heard(&mut instance), Some(2));
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_pipeline_that_goes_silent_is_given_up() {
        let factory = Arc::new(Dry::default());
        let config = crate::streamer::testsupport::pipeline_config();
        let mut instance = watch(factory.clone(), config, SHORT).await.unwrap();
        instance.pipeline.replace(start_plan(3)).await.unwrap();
        let mut out = [0; crate::broadcast::BLOCK_SAMPLES];
        let mut listen = async |instance: &mut PipelineInstance, blocks: usize| {
            for _ in 0..blocks {
                instance.program.read(&mut out);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::task::yield_now().await;
            instance.events.try_recv().ok()
        };

        factory.is_open.store(false, Ordering::Release);
        assert!(listen(&mut instance, 10).await.is_none(), "a pause is no failure");
        factory.is_open.store(true, Ordering::Release);
        assert!(listen(&mut instance, 0).await.is_none(), "nobody reads while a DJ is on air");
        tokio::time::sleep(2 * SHORT).await;
        assert!(instance.events.try_recv().is_err());

        assert!(matches!(
            listen(&mut instance, 20).await,
            Some(PipelineEvent::FatalPipeline { pipeline_epoch: 3, .. })
        ));
        assert!(!instance.program.is_open());
    }

    /// Plays, but nothing comes out of it.
    #[derive(Default)]
    struct Dry {
        is_open: Arc<AtomicBool>,
    }

    impl PcmSource for Dry {
        fn read(&mut self, _out: &mut [i16]) -> usize {
            0
        }

        fn is_open(&self) -> bool {
            self.is_open.load(Ordering::Acquire)
        }
    }

    #[async_trait]
    impl PlaybackPipelineFactory for Dry {
        async fn create(&self, _config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
            Ok(PipelineInstance {
                pipeline: Arc::new(RecordingPipeline::new()),
                events: mpsc::unbounded_channel().1,
                program: Box::new(Self {
                    is_open: self.is_open.clone(),
                }),
                metadata: watch::channel(None).1,
            })
        }
    }

    /// Does not end when it is stopped.
    struct Endless;

    #[async_trait]
    impl PlaybackPipelineFactory for Endless {
        async fn create(&self, _config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
            Ok(PipelineInstance {
                pipeline: Arc::new(RecordingPipeline::with_stop_gate(Gate::new())),
                events: mpsc::unbounded_channel().1,
                program: Box::new(Constant(1)),
                metadata: watch::channel(None).1,
            })
        }
    }

    #[tokio::test]
    async fn stopping_ends_whatever_the_pipeline_does() {
        let config = crate::streamer::testsupport::pipeline_config();
        let mut instance = watch(Arc::new(Endless), config, SHORT).await.unwrap();
        instance.pipeline.replace(start_plan(1)).await.unwrap();
        assert_eq!(heard(&mut instance), Some(1));

        instance.pipeline.stop().await.unwrap();
        assert_eq!(heard(&mut instance), None);
        assert!(instance.events.try_recv().is_err(), "it was to stop, so nothing failed");
        assert_eq!(instance.pipeline.snapshot().await.unwrap().state, PipelineSnapshot::STOPPED.state);
    }

    #[tokio::test]
    async fn pipelines_that_hang_do_not_pile_up() {
        let gate = Gate::new();
        let factory = Arc::new(Pipelines {
            gate: Some(gate.clone()),
            ..Pipelines::default()
        });
        let instance = watched(&factory).await;
        for epoch in 0..MAX_HANGING as u64 {
            let error = instance.pipeline.replace(start_plan(epoch)).await.unwrap_err();
            assert!(matches!(error, PipelineError::Pipeline(_)), "{error}");
        }
        for epoch in 10..13 {
            let error = instance.pipeline.replace(start_plan(epoch)).await.unwrap_err();
            assert!(matches!(error, PipelineError::Initialization(_)), "no song is to blame: {error}");
        }
        assert_eq!(factory.created.load(Ordering::SeqCst), MAX_HANGING);

        // Whatever they waited for answers again.
        for _ in 0..=MAX_HANGING {
            gate.release();
        }
        timeout(Duration::from_secs(5), async {
            while instance.pipeline.replace(start_plan(20)).await.is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("playback goes on");
    }
}
