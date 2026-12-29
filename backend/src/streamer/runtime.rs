use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::controller::StationController;
use super::overlays::{OverlayDeck, Overlays};
#[cfg(test)]
use super::pipeline::TrackKey;
use super::pipeline::{PipelineError, PipelineEvent, StationPlaybackConfig};
use super::{Outlook, SongInfo, StatusEvent};

type ResumePlayWaiter = (u64, oneshot::Sender<Result<(), PipelineError>>);

#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct StationTestSnapshot {
    pub generation: u64,
    pub pending_skip: Option<u64>,
    pub pending_skip_target: Option<TrackKey>,
    pub pending_skip_failures: Option<(Option<TrackKey>, Option<TrackKey>)>,
    pub pending_realign: Option<u64>,
    pub planned_next: Option<TrackKey>,
    pub state: super::pipeline::PipelineState,
    pub deferred_terminal: Option<(u64, TrackKey, u8)>,
}
pub(crate) enum StationCommand {
    Play(oneshot::Sender<Result<(), PipelineError>>),
    Pause(oneshot::Sender<Result<(), PipelineError>>),
    #[cfg(test)]
    Stop(oneshot::Sender<Result<(), PipelineError>>),
    Shutdown(oneshot::Sender<Result<(), PipelineError>>),
    Skip(oneshot::Sender<Result<(), PipelineError>>),
    /// Skips after fading the song on air out.
    SkipWithFade(oneshot::Sender<Result<(), PipelineError>>),
    /// A DJ took over: see [`StationRuntime::hold`].
    Hold(oneshot::Sender<Result<(), PipelineError>>),
    /// The DJ left: see [`StationRuntime::release`].
    Release(oneshot::Sender<Result<(), PipelineError>>),
    Reload {
        songs: Vec<SongInfo>,
        align_next: bool,
        response: oneshot::Sender<Result<(), PipelineError>>,
    },
    UpdateConfig {
        config: StationPlaybackConfig,
        response: oneshot::Sender<Result<(), PipelineError>>,
    },
    PushQueueUpdate(oneshot::Sender<Result<(), PipelineError>>),
    TrimPlayedItems(oneshot::Sender<()>),
    /// The engine took this overlay to play it.
    OverlayTaken(uuid::Uuid),
    /// Nothing will be heard of this overlay.
    OverlayMissed(uuid::Uuid),
    Status(oneshot::Sender<Result<StatusEvent, PipelineError>>),
    Outlook(oneshot::Sender<Result<Option<Outlook>, PipelineError>>),
    #[cfg(test)]
    Barrier(oneshot::Sender<()>),
    #[cfg(test)]
    State(oneshot::Sender<super::pipeline::PipelineState>),
    #[cfg(test)]
    TestSnapshot(oneshot::Sender<StationTestSnapshot>),
    /// Acknowledgment for an automatic idle resume: the executor answered
    /// after the replace ran. `attempt_id` correlates the outcome with the
    /// exact resume attempt; the controller ignores completions for
    ResumeResult {
        attempt_id: u64,
        result: Result<(), PipelineError>,
    },
    /// Outcome of an initial play replace, delivered by the executor forwarder
    /// after the replace ran. `attempt_id` correlates the outcome with the
    /// exact play attempt; the controller commits `Playing` only after the
    /// physical replace succeeded and stays `Stopped` on failure.
    PlayResult {
        attempt_id: u64,
        result: Result<(), PipelineError>,
    },
    /// Outcome of a skip replacement, delivered by the executor forwarder
    /// after the replace ran. `attempt_id` correlates the outcome with the
    /// exact skip attempt; the controller ignores completions for attempts
    /// that a newer decision superseded, and the manual caller is answered
    /// only after the logical commit (or abandon) applied.
    SkipResult {
        attempt_id: u64,
        result: Result<(), PipelineError>,
    },
    /// Outcome of a realign roll scheduled by a skip commit, delivered by
    /// the executor forwarder after the roll ran. `id` correlates the
    /// outcome with the exact realign the commit minted; `planned_next` is
    /// only advanced by the controller once the roll succeeded while the
    /// identity it was built for still holds — a failure, or a completion
    /// superseded by a newer handover/skip, changes nothing.
    RealignResult {
        id: u64,
        result: Result<(), PipelineError>,
    },
}

pub(crate) struct PendingPipelineAction {
    operation: super::driver::PipelineOperation,
    response: Option<oneshot::Sender<Result<(), PipelineError>>>,
}

/// One unit of work for the sequential pipeline executor. `Shutdown` is a
/// barrier: everything buffered before it is discarded, the pipeline is
/// stopped, and the executor goes terminal — no operation can ever run after
/// the stop.
pub(crate) enum ExecutorTask {
    Operation(PendingPipelineAction),
    Shutdown {
        stop: super::driver::PipelineOperation,
        response: oneshot::Sender<Result<(), PipelineError>>,
    },
}

impl ExecutorTask {
    pub(crate) fn submit(self, operations: &mpsc::UnboundedSender<ExecutorTask>) {
        let _ = operations.send(self);
    }
}

/// Discards everything still buffered on one lane, answering the callers: a
/// pending operation is refused (it must not run after the stop), an extra
/// shutdown barrier is acknowledged as a no-op success (the first barrier
/// performs the stop).
fn discard_lane(lane: &mut mpsc::UnboundedReceiver<ExecutorTask>) {
    while let Ok(task) = lane.try_recv() {
        match task {
            ExecutorTask::Operation(action) => {
                if let Some(response) = action.response {
                    send(response, Err(PipelineError::Pipeline("station shutting down".to_owned())));
                }
            }
            ExecutorTask::Shutdown { response, .. } => {
                send(response, Ok(()));
            }
        }
    }
}

/// Runs one executor task; returns `false` once the executor reached its
/// terminal state (a shutdown barrier).
async fn run_task(
    task: ExecutorTask,
    driver: &super::driver::PipelineDriver,
    urgent: &mut mpsc::UnboundedReceiver<ExecutorTask>,
    regular: &mut mpsc::UnboundedReceiver<ExecutorTask>,
) -> bool {
    match task {
        ExecutorTask::Operation(action) => {
            action.run(driver.clone()).await;
            true
        }
        ExecutorTask::Shutdown { stop, response } => {
            discard_lane(urgent);
            discard_lane(regular);
            let result = driver.execute(stop).await.map(|_| ());
            send(response, result);
            false
        }
    }
}

/// Sequential pipeline executor with two priority lanes. Pipeline-driven
/// operations (handover attaches) always run ahead of command-driven ones
/// (reload realigns, replace restarts). A closed lane must not lose what the
/// other lane still buffers: on `None` the executor switches to draining the
/// remaining lane before exiting.
pub(crate) async fn run_executor(
    mut urgent: mpsc::UnboundedReceiver<ExecutorTask>,
    mut regular: mpsc::UnboundedReceiver<ExecutorTask>,
    driver: super::driver::PipelineDriver,
) {
    loop {
        tokio::select! {
            biased;
            task = urgent.recv() => {
                let Some(task) = task else {
                    while let Some(task) = regular.recv().await {
                        if !run_task(task, &driver, &mut urgent, &mut regular).await {
                            return;
                        }
                    }
                    return;
                };
                if !run_task(task, &driver, &mut urgent, &mut regular).await {
                    return;
                }
            }
            task = regular.recv() => {
                let Some(task) = task else {
                    while let Some(task) = urgent.recv().await {
                        if !run_task(task, &driver, &mut urgent, &mut regular).await {
                            return;
                        }
                    }
                    return;
                };
                if !run_task(task, &driver, &mut urgent, &mut regular).await {
                    return;
                }
            }
        }
    }
}

impl PendingPipelineAction {
    pub(crate) fn operation(
        operation: super::driver::PipelineOperation,
        response: Option<oneshot::Sender<Result<(), PipelineError>>>,
    ) -> Self {
        Self { operation, response }
    }

    async fn run(self, driver: super::driver::PipelineDriver) {
        let Self { operation, response } = self;
        let operation_description = format!("{operation:?}");
        let result = driver.execute(operation).await.map(|_| ());
        if let Err(error) = &result {
            // A stale plan is an expected race (a handover/skip moved on
            // while the operation was queued), not a failure — keep it
            // out of the error log so real pipeline faults stand out.
            if matches!(error, PipelineError::StalePlan) {
                tracing::debug!(operation = %operation_description, "stale playback plan skipped");
            } else {
                tracing::error!(error = %error, operation = %operation_description, "pipeline operation failed");
            }
        }
        if let Some(response) = response {
            send(response, result);
        }
    }
}

#[derive(Clone)]
pub(crate) struct StationRuntime {
    commands: mpsc::Sender<StationCommand>,
    #[cfg(test)]
    play_result_gate: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::streamer::testsupport::Gate>>>>,
}

impl StationRuntime {
    pub(crate) fn spawn(
        mut controller: StationController,
        mut events: mpsc::UnboundedReceiver<PipelineEvent>,
        deck: std::sync::Arc<dyn OverlayDeck>,
    ) -> Self {
        let (commands, mut receiver) = mpsc::channel::<StationCommand>(32);
        let completions = commands.clone();
        // Pipeline operations run in a dedicated sequential executor, strictly
        // in submission order. Spawning one task per operation allowed a newer
        // plan (e.g. a skip/replace) to overtake an older queued roll, which
        // then failed as StalePlan after the graph had already been rebuilt.
        // Two priority lanes keep pipeline-driven operations (handover
        // attaches) ahead of command-driven ones (reload realigns, replace
        // restarts): the pipeline crossfades every ~1s, so an attach queued
        // behind a slow batch of realigns would always arrive after the
        // handover and stall the station.
        let (operations_urgent, urgent) = mpsc::unbounded_channel::<ExecutorTask>();
        let (operations_regular, regular) = mpsc::unbounded_channel::<ExecutorTask>();
        let executor_driver = controller.driver();
        tokio::spawn(run_executor(urgent, regular, executor_driver));
        // One per-station ticker wakes the runtime only while the controller
        // is idle (queue drained, waiting for AutoDJ / schedule fill), so a
        let mut idle_poll = tokio::time::interval(Duration::from_secs(1));
        idle_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        #[cfg(test)]
        let play_result_gate = std::sync::Arc::new(std::sync::Mutex::new(None));
        #[cfg(test)]
        let loop_play_result_gate = play_result_gate.clone();
        tokio::spawn(async move {
            let mut resume_play_waiters = Vec::new();
            let mut overlays = Overlays::new(deck);
            loop {
                let retry_at = controller.retry_at();
                tokio::select! {
                    // A pipeline that fails says so before the operation that
                    // failed with it is answered, and is to be heard first.
                    biased;
                    event = events.recv() => match event {
                        #[cfg(test)]
                        Some(PipelineEvent::TestBarrier(notify)) => {
                            notify.notify_one();
                        }
                        // Pipeline events (DecodeFailed, CurrentEos, Handover, FatalPipeline)
                        // are processed through the controller. When an event matches the target
                        // generation of an in-flight two-phase skip, the failure is recorded on
                        // the pending skip record (deferred) and applied at commit time.
                        Some(event) => match controller.handle_event(event).await {
                            Some(Ok(prepared)) => submit_prepared(prepared, &operations_urgent, &completions),
                            Some(Err(error)) => tracing::error!(error = %error, "failed to apply pipeline event"),
                            None => {}
                        },
                        None => break,
                    },
                    command = receiver.recv() => {
                        let Some(command) = command else { break };
                        if let StationCommand::OverlayTaken(id) | StationCommand::OverlayMissed(id) = command {
                            overlays.taken(id);
                        }
                        #[cfg(not(test))]
                        if !command.run(&mut controller, completions.clone(), &operations_regular, &operations_urgent, &mut resume_play_waiters).await {
                            break;
                        }
                        #[cfg(test)]
                        if !command.run(&mut controller, completions.clone(), &operations_regular, &operations_urgent, &mut resume_play_waiters, loop_play_result_gate.clone()).await {
                            break;
                        }
                    },
                    _ = idle_poll.tick(), if controller.idle() => {
                        if let Some((operation, attempt_id)) = controller.resume_from_idle().await {
                            submit_resume_operation(operation, attempt_id, &operations_regular, &completions);
                        }
                    },
                    // Playback broke down. Whatever calls the attempt off is
                    // handled by this loop, too, so it cannot come too late.
                    () = tokio::time::sleep_until(retry_at.unwrap_or_else(Instant::now)), if retry_at.is_some() => {
                        if let Some((operation, attempt_id)) = controller.retry().await {
                            // A failed start may have left something behind.
                            let stop = PendingPipelineAction::operation(super::driver::PipelineOperation::Stop, None);
                            ExecutorTask::Operation(stop).submit(&operations_regular);
                            submit_resume_operation(operation, attempt_id, &operations_regular, &completions);
                        }
                    },
                }
                overlays.update(controller.overlays());
            }
        });
        Self {
            commands,
            #[cfg(test)]
            play_result_gate,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_play_result_gate(&self, gate: std::sync::Arc<crate::streamer::testsupport::Gate>) {
        *self.play_result_gate.lock().unwrap() = Some(gate);
    }

    #[cfg(test)]
    pub(crate) fn clear_play_result_gate(&self) {
        *self.play_result_gate.lock().unwrap() = None;
    }
    async fn request(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), PipelineError>>) -> StationCommand,
    ) -> Result<(), PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(command(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?
    }

    pub(crate) async fn play(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::Play).await
    }

    /// A DJ took over: the current queue item counts as finished, the pipeline
    /// stops, and nothing starts it again (AutoDJ, idle resume, play, skip,
    /// pause) until `release`. Idempotent. An item that was only about to
    /// start was not heard, so it is kept for after the show.
    pub(crate) async fn hold(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::Hold).await
    }

    /// The DJ left: playback continues with the next queue item if the station
    /// was playing, or waiting for songs, when `hold` was called. A station
    /// paused by the user stays paused. Without a preceding `hold` this does
    /// nothing.
    pub(crate) async fn release(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::Release).await
    }

    pub(crate) async fn pause(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::Pause).await
    }
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) async fn stop(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::Stop).await
    }

    /// Enqueues a command to the runtime's command channel and returns its completion
    /// receiver without awaiting pipeline execution.
    #[cfg(test)]
    pub(crate) async fn begin_command(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), PipelineError>>) -> StationCommand,
    ) -> Result<oneshot::Receiver<Result<(), PipelineError>>, PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(command(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        Ok(receiver)
    }

    /// Enqueues a command and deterministically waits until the StationRuntime
    /// command loop has admitted and processed it in the StationController.
    /// Returns the completion receiver for the subsequent pipeline execution.
    #[cfg(test)]
    pub(crate) async fn barrier(&self) -> Result<(), PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::Barrier(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))
    }

    #[cfg(test)]
    pub(crate) async fn state(&self) -> Result<super::pipeline::PipelineState, PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::State(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))
    }

    #[cfg(test)]
    pub(crate) async fn test_snapshot(&self) -> Result<StationTestSnapshot, PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::TestSnapshot(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))
    }

    #[cfg(test)]
    pub(crate) async fn submit_and_wait_admitted(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), PipelineError>>) -> StationCommand,
    ) -> Result<oneshot::Receiver<Result<(), PipelineError>>, PipelineError> {
        let receiver = self.begin_command(command).await?;
        self.barrier().await?;
        Ok(receiver)
    }

    /// Enqueues the terminal shutdown and returns its completion. A caller
    /// dropped while the channel is full abandons the send and leaves the runtime untouched, with no command behind.
    pub(crate) async fn begin_shutdown(&self) -> Result<oneshot::Receiver<Result<(), PipelineError>>, PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::Shutdown(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        Ok(receiver)
    }

    #[cfg(test)]
    pub(crate) async fn shutdown(&self) -> Result<(), PipelineError> {
        self.begin_shutdown()
            .await?
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?
    }

    pub(crate) async fn skip(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::Skip).await
    }

    pub(crate) async fn skip_with_fade(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::SkipWithFade).await
    }

    pub(crate) async fn reload(&self, songs: Vec<SongInfo>, align_next: bool) -> Result<(), PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::Reload {
                songs,
                align_next,
                response,
            })
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?
    }

    pub(crate) async fn update_config(&self, config: StationPlaybackConfig) -> Result<(), PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::UpdateConfig { config, response })
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?
    }

    pub(crate) async fn push_queue_update(&self) -> Result<(), PipelineError> {
        self.request(StationCommand::PushQueueUpdate).await
    }

    pub(crate) async fn trim_played_items(&self) -> Result<(), PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::TrimPlayedItems(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))
    }

    /// Tells the queue that this overlay will not be played again.
    pub(crate) async fn overlay_taken(&self, queue_item_id: uuid::Uuid) {
        let _ = self.commands.send(StationCommand::OverlayTaken(queue_item_id)).await;
    }

    /// The engine gave this overlay up before it was heard.
    pub(crate) async fn overlay_missed(&self, queue_item_id: uuid::Uuid) {
        let _ = self.commands.send(StationCommand::OverlayMissed(queue_item_id)).await;
    }

    pub(crate) async fn outlook(&self) -> Result<Option<Outlook>, PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::Outlook(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?
    }

    pub(crate) async fn status(&self) -> Result<StatusEvent, PipelineError> {
        let (response, receiver) = oneshot::channel();
        self.commands
            .send(StationCommand::Status(response))
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?;
        receiver
            .await
            .map_err(|_| PipelineError::Pipeline("station runtime stopped".to_owned()))?
    }
}

impl StationCommand {
    async fn run(
        self,
        controller: &mut StationController,
        completions: mpsc::Sender<StationCommand>,
        operations: &mpsc::UnboundedSender<ExecutorTask>,
        urgent: &mpsc::UnboundedSender<ExecutorTask>,
        resume_play_waiters: &mut Vec<ResumePlayWaiter>,
        #[cfg(test)] play_result_gate: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<crate::streamer::testsupport::Gate>>>>,
    ) -> bool {
        match self {
            Self::Play(response) | Self::Pause(response) | Self::Skip(response) | Self::SkipWithFade(response) if controller.held() => {
                send(response, Err(PipelineError::LiveOnAir));
            }
            Self::Hold(response) => {
                // The regular lane: the stop has to run after everything
                // submitted before, above all a replace that is still queued.
                let stop = controller.hold().await;
                ExecutorTask::Operation(PendingPipelineAction::operation(stop, Some(response))).submit(operations);
            }
            Self::Release(response) => match controller.release().await {
                Some((operation, attempt_id)) => {
                    resume_play_waiters.push((attempt_id, response));
                    submit_resume_operation(operation, attempt_id, operations, &completions);
                }
                None => send(response, Ok(())),
            },
            Self::Play(response) => {
                // AutoDJ may already be starting this idle station when a
                // user presses Play. Join that exact attempt rather than
                // invalidate it and submit a second initial Replace; the
                // second would fail as stale after the first starts audio.
                if let Some(attempt_id) = controller.pending_resume_attempt() {
                    resume_play_waiters.push((attempt_id, response));
                    return true;
                }
                match controller.play().await {
                    Ok(prepared) => match prepared.play_attempt_id {
                        Some(attempt_id) => {
                            #[cfg(test)]
                            let gate = play_result_gate.lock().unwrap().clone();
                            #[cfg(test)]
                            submit_play_operation(prepared.operation, attempt_id, Some(response), operations, &completions, gate);
                            #[cfg(not(test))]
                            submit_play_operation(prepared.operation, attempt_id, Some(response), operations, &completions);
                        }
                        None => match prepared.attempt_id {
                            Some(attempt_id) => {
                                controller.attach_skip_response(attempt_id, response);
                                submit_skip_operation(prepared.operation, attempt_id, operations, &completions);
                            }
                            None => {
                                ExecutorTask::Operation(PendingPipelineAction::operation(prepared.operation, Some(response)))
                                    .submit(operations);
                            }
                        },
                    },
                    Err(error) => send(response, Err(error)),
                }
            }
            Self::Pause(response) => {
                ExecutorTask::Operation(PendingPipelineAction::operation(controller.pause(), Some(response))).submit(operations);
            }
            #[cfg(test)]
            Self::Stop(response) => {
                ExecutorTask::Operation(PendingPipelineAction::operation(controller.stop(), Some(response))).submit(urgent);
            }
            Self::Shutdown(response) => {
                // The stop runs through the same sequential executor as every
                // other pipeline operation; the barrier goes to the urgent
                // lane so it preempts any pending regular work, discards
                // whatever is still buffered, and nothing can run after it.
                ExecutorTask::Shutdown {
                    stop: controller.stop(),
                    response,
                }
                .submit(urgent);
                return false;
            }
            Self::Skip(response) => {
                let skip = controller.skip().await;
                submit_requested_skip(controller, skip, response, operations, &completions);
            }
            Self::SkipWithFade(response) => {
                let skip = controller.skip_with_fade().await;
                submit_requested_skip(controller, skip, response, operations, &completions);
            }
            Self::Reload {
                songs,
                align_next,
                response,
            } => {
                let result = controller.reload(songs, align_next).await;
                // The realignment roll runs in the sequential executor with
                // the correlated completion its preparation declared
                // (`planned_next` advances only once it physically
                // succeeded); a lost race is non-fatal (the staged next
                // simply keeps playing), so a stale roll must not fail the
                // API request.
                let result = result.map(|prepared| {
                    if let Some(prepared) = prepared {
                        submit_prepared(prepared, operations, &completions);
                    }
                });
                submit_gains(controller, operations);
                send(response, result);
            }
            Self::UpdateConfig { config, response } => {
                let mut changes = controller.update_config(config);
                let last = changes.pop();
                for change in changes {
                    ExecutorTask::Operation(PendingPipelineAction::operation(change, None)).submit(operations);
                }
                match last {
                    Some(change) => ExecutorTask::Operation(PendingPipelineAction::operation(change, Some(response))).submit(operations),
                    None => send(response, Ok(())),
                }
                if let Some(prepared) = controller.align_next() {
                    submit_prepared(prepared, operations, &completions);
                }
            }
            Self::PushQueueUpdate(response) => {
                send(response, controller.push_queue_update().await);
            }
            Self::TrimPlayedItems(response) => {
                controller.trim_played_items().await;
                let _ = response.send(());
            }
            Self::OverlayTaken(id) => controller.overlay_taken(id).await,
            Self::OverlayMissed(id) => {
                if let Some(prepared) = controller.overlay_missed(id).await {
                    submit_prepared(prepared, operations, &completions);
                }
            }
            Self::Status(response) => {
                let _ = response.send(controller.status().await);
            }
            Self::Outlook(response) => {
                let _ = response.send(controller.outlook().await);
            }
            #[cfg(test)]
            Self::Barrier(response) => {
                let _ = response.send(());
            }
            #[cfg(test)]
            Self::State(response) => {
                let _ = response.send(controller.state());
            }
            #[cfg(test)]
            Self::TestSnapshot(response) => {
                let _ = response.send(StationTestSnapshot {
                    generation: controller.generation(),
                    pending_skip: controller.pending_skip(),
                    pending_skip_target: controller.pending_skip_target(),
                    pending_skip_failures: controller.pending_skip_failures(),
                    pending_realign: controller.pending_realign(),
                    planned_next: controller.planned_next(),
                    state: controller.state(),
                    deferred_terminal: controller.deferred_terminal_info(),
                });
            }
            Self::ResumeResult { attempt_id, result } => {
                controller.on_resume_result(attempt_id, result.clone());
                for (id, response) in std::mem::take(resume_play_waiters) {
                    if id == attempt_id {
                        send(response, result.clone());
                    } else {
                        resume_play_waiters.push((id, response));
                    }
                }
                if let Some(prepared) = controller.align_staged() {
                    submit_prepared(prepared, operations, &completions);
                }
            }
            Self::PlayResult { attempt_id, result } => {
                controller.commit_play(attempt_id, &result);
                if let Some(prepared) = controller.align_staged() {
                    submit_prepared(prepared, operations, &completions);
                }
            }
            Self::SkipResult { attempt_id, result } => {
                // The manual caller's response is taken only when this
                // completion still belongs to the pending attempt; the
                // commit itself is id-correlated inside the controller. A
                // stale completion neither commits nor answers.
                let response = controller.take_skip_response(attempt_id);
                let (applied, followup) = controller.commit_skip(attempt_id, &result).await;
                if applied {
                    if let Some(response) = response {
                        send(response, result);
                    }
                }
                // Follow-up work the commit produced, submitted with exactly
                // the correlation the commit declared: a realign roll gets a
                // `RealignResult` completion, a terminal retry a fresh
                // `SkipResult` completion bound to its own attempt id, and
                // anything else is a plain operation.
                match followup {
                    super::controller::SkipFollowup::None => {}
                    super::controller::SkipFollowup::Realign { id, operation } => {
                        submit_realign_operation(operation, id, operations, &completions);
                    }
                    super::controller::SkipFollowup::Operation(prepared) => {
                        submit_prepared(prepared, operations, &completions);
                    }
                }
                // The commit reloaded the queue after the skip was prepared.
                submit_gains(controller, operations);
            }
            Self::RealignResult { id, result } => {
                // The completion may reconcile toward the newest queue
                // successor (a reload dirtied the alignment): submit the
                // follow-up realign with its own fresh correlation.
                if let Some((next_id, prepared)) = controller.commit_realign(id, &result) {
                    submit_realign_operation(prepared.operation, next_id, operations, &completions);
                }
            }
        }
        true
    }
}

fn send(response: oneshot::Sender<Result<(), PipelineError>>, result: Result<(), PipelineError>) {
    let _ = response.send(result);
}

/// Brings staged items to the loudness that a reload of the queue brought.
/// The regular lane: it has to run after the operation that stages them.
fn submit_gains(controller: &mut StationController, operations: &mpsc::UnboundedSender<ExecutorTask>) {
    if let Some(gains) = controller.refresh_gains() {
        ExecutorTask::Operation(PendingPipelineAction::operation(gains, None)).submit(operations);
    }
}

/// Submits a pipeline operation with a completion channel and forwards the
/// executor's answer back into the runtime loop as `command`. The loop is
/// NOT blocked while the executor runs the operation — commands and events
/// keep being processed, and the caller is answered only once the commit
/// (or abandon) ran. The completion is bound to EXACTLY the operation being
/// submitted: the correlation (`attempt_id` for skips, `id` for realigns)
/// travels from the operation's creation site into this function.
fn submit_observed(
    operation: super::driver::PipelineOperation,
    command: impl FnOnce(Result<(), PipelineError>) -> StationCommand + Send + 'static,
    lane: &mpsc::UnboundedSender<ExecutorTask>,
    commands: &mpsc::Sender<StationCommand>,
) {
    let (completion, receiver) = oneshot::channel();
    ExecutorTask::Operation(PendingPipelineAction::operation(operation, Some(completion))).submit(lane);
    let commands = commands.clone();
    tokio::spawn(async move {
        let result = receiver
            .await
            .unwrap_or_else(|_| Err(PipelineError::Pipeline("station runtime stopped".to_owned())));
        let _ = commands.send(command(result)).await;
    });
}

/// Submits the initial replacement of play attempt `attempt_id` (as returned
/// by `play()`) and routes its completion back as `StationCommand::PlayResult`
/// for exactly that attempt. The logical state is advanced to `Playing` only
/// after the physical replacement succeeded; a failure leaves the controller
/// in `Stopped` so a subsequent play attempt completions the initial replacement.
fn submit_play_operation(
    operation: super::driver::PipelineOperation,
    attempt_id: u64,
    response: Option<oneshot::Sender<Result<(), PipelineError>>>,
    lane: &mpsc::UnboundedSender<ExecutorTask>,
    commands: &mpsc::Sender<StationCommand>,
    #[cfg(test)] play_result_gate: Option<std::sync::Arc<crate::streamer::testsupport::Gate>>,
) {
    let (completion, receiver) = oneshot::channel();
    ExecutorTask::Operation(PendingPipelineAction::operation(operation, Some(completion))).submit(lane);
    let commands = commands.clone();
    tokio::spawn(async move {
        let result = receiver
            .await
            .unwrap_or_else(|_| Err(PipelineError::Pipeline("station runtime stopped".to_owned())));
        #[cfg(test)]
        if let Some(gate) = &play_result_gate {
            gate.started.notify_one();
            gate.wait_released().await;
        }
        let _ = commands
            .send(StationCommand::PlayResult {
                attempt_id,
                result: result.clone(),
            })
            .await;
        if let Some(response) = response {
            send(response, result);
        }
    });
}

/// Submits the initial replacement of automatic resume `attempt_id`. The idle
/// controller state is only advanced once it succeeded; a stale completion
/// that a newer decision superseded is dropped by the attempt id.
fn submit_resume_operation(
    operation: super::driver::PipelineOperation,
    attempt_id: u64,
    lane: &mpsc::UnboundedSender<ExecutorTask>,
    commands: &mpsc::Sender<StationCommand>,
) {
    submit_observed(
        operation,
        move |result| StationCommand::ResumeResult { attempt_id, result },
        lane,
        commands,
    );
}

/// Submits a skip somebody asked for, and answers them.
fn submit_requested_skip(
    controller: &mut StationController,
    skip: Result<super::controller::PreparedOperation, PipelineError>,
    response: oneshot::Sender<Result<(), PipelineError>>,
    operations: &mpsc::UnboundedSender<ExecutorTask>,
    completions: &mpsc::Sender<StationCommand>,
) {
    match skip {
        Ok(prepared) => match prepared.attempt_id {
            Some(attempt_id) => {
                // The logical commit is deferred until the pipeline
                // replacement succeeded: submit with a completion and
                // let the loop commit when the outcome arrives. The
                // caller is answered from the SkipResult arm, never
                // before the commit (or abandon) ran. The attempt id
                // lets the controller route the outcome back to exactly
                // this skip preparation.
                controller.attach_skip_response(attempt_id, response);
                submit_skip_operation(prepared.operation, attempt_id, operations, completions);
            }
            None => match prepared.play_attempt_id {
                // Playback was down, so the skip starts the next item.
                Some(attempt_id) => {
                    #[cfg(test)]
                    submit_play_operation(prepared.operation, attempt_id, Some(response), operations, completions, None);
                    #[cfg(not(test))]
                    submit_play_operation(prepared.operation, attempt_id, Some(response), operations, completions);
                }
                None => {
                    ExecutorTask::Operation(PendingPipelineAction::operation(prepared.operation, Some(response))).submit(operations);
                }
            },
        },
        Err(error) => send(response, Err(error)),
    }
}

/// Submits the replacement of skip attempt `attempt_id` (as returned by
/// the skip preparation) and routes its completion back as
/// `StationCommand::SkipResult` for exactly that attempt. The logical skip
/// commit (queue/DB cursor, generation, notifications) is applied by the
/// loop only after the pipeline replacement succeeded. The attempt id is
/// NEVER inferred from a global pending state: an operation not explicitly
/// created for attempt X cannot produce a `SkipResult` for X.
fn submit_skip_operation(
    operation: super::driver::PipelineOperation,
    attempt_id: u64,
    lane: &mpsc::UnboundedSender<ExecutorTask>,
    commands: &mpsc::Sender<StationCommand>,
) {
    submit_observed(
        operation,
        move |result| StationCommand::SkipResult { attempt_id, result },
        lane,
        commands,
    );
}

/// Submits the realign roll of realign `id` (as minted by the skip commit)
/// and routes its completion back as `StationCommand::RealignResult` for
/// exactly that realign: `planned_next` is only advanced once the roll
/// succeeded while the identity still holds.
fn submit_realign_operation(
    operation: super::driver::PipelineOperation,
    id: u64,
    lane: &mpsc::UnboundedSender<ExecutorTask>,
    commands: &mpsc::Sender<StationCommand>,
) {
    submit_observed(
        operation,
        move |result| StationCommand::RealignResult { id, result },
        lane,
        commands,
    );
}

/// Submits a prepared operation with the correlation its preparation
/// declared: a realign roll gets its own `RealignResult` completion (so
/// `planned_next` only advances after the roll physically succeeded), a
/// skip attempt gets its own `SkipResult` completion, anything else is
/// submitted plainly (fire-and-forget, exactly as before).
fn submit_prepared(
    prepared: super::controller::PreparedOperation,
    lane: &mpsc::UnboundedSender<ExecutorTask>,
    commands: &mpsc::Sender<StationCommand>,
) {
    if let Some(realign_id) = prepared.realign_id {
        submit_realign_operation(prepared.operation, realign_id, lane, commands);
        return;
    }
    if let Some(play_attempt_id) = prepared.play_attempt_id {
        #[cfg(test)]
        submit_play_operation(prepared.operation, play_attempt_id, None, lane, commands, None);
        #[cfg(not(test))]
        submit_play_operation(prepared.operation, play_attempt_id, None, lane, commands);
        return;
    }
    match prepared.attempt_id {
        Some(attempt_id) => submit_skip_operation(prepared.operation, attempt_id, lane, commands),
        None => ExecutorTask::Operation(PendingPipelineAction::operation(prepared.operation, None)).submit(lane),
    }
}
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::streamer::driver::{PipelineDriver, PipelineOperation};
    use crate::streamer::testsupport::{Call, RecordingPipeline};

    /// Centralizes the executor scaffolding every test needs: the recording
    /// pipeline behind a driver, the urgent and regular operation lanes and
    /// the spawned executor task.
    struct ExecutorHarness {
        pipeline: Arc<RecordingPipeline>,
        urgent_tx: mpsc::UnboundedSender<ExecutorTask>,
        regular_tx: mpsc::UnboundedSender<ExecutorTask>,
        executor: tokio::task::JoinHandle<()>,
    }

    impl ExecutorHarness {
        fn new() -> Self {
            let pipeline = Arc::new(RecordingPipeline::new());
            let driver = PipelineDriver::spawn(pipeline.clone());
            let (urgent_tx, urgent) = mpsc::unbounded_channel::<ExecutorTask>();
            let (regular_tx, regular) = mpsc::unbounded_channel::<ExecutorTask>();
            let executor = tokio::spawn(run_executor(urgent, regular, driver));
            Self {
                pipeline,
                urgent_tx,
                regular_tx,
                executor,
            }
        }

        fn set_playing_urgent(&self, playing: bool) {
            set_playing_action(playing).submit(&self.urgent_tx);
        }

        fn set_playing_regular(&self, playing: bool) {
            set_playing_action(playing).submit(&self.regular_tx);
        }

        /// Queues a shutdown barrier on the urgent lane and returns the
        /// barrier's response receiver.
        fn shutdown_barrier(&self) -> oneshot::Receiver<Result<(), PipelineError>> {
            let (response, receiver) = oneshot::channel();
            ExecutorTask::Shutdown {
                stop: PipelineOperation::Stop,
                response,
            }
            .submit(&self.urgent_tx);
            receiver
        }

        /// Closes both lanes, waits for the executor to finish, and returns
        /// the pipeline for post-mortem assertions.
        async fn finish(self) -> Arc<RecordingPipeline> {
            drop(self.urgent_tx);
            drop(self.regular_tx);
            self.executor.await.unwrap();
            self.pipeline
        }
    }

    fn set_playing_action(playing: bool) -> ExecutorTask {
        ExecutorTask::Operation(PendingPipelineAction::operation(PipelineOperation::SetPlaying(playing), None))
    }

    /// A closed lane must not drop operations still buffered on the other
    /// lane: the executor drains the remaining lane before exiting.
    #[tokio::test]
    async fn closing_the_urgent_lane_still_runs_regular_buffered_operations() {
        let harness = ExecutorHarness::new();

        harness.set_playing_urgent(false);
        harness.set_playing_regular(false);
        harness.set_playing_regular(true);
        let pipeline = harness.finish().await;

        assert_eq!(pipeline.count(Call::SetPlaying), 3);
    }

    /// The mirror image: regular closes while urgent still buffers work.
    #[tokio::test]
    async fn closing_the_regular_lane_still_runs_urgent_buffered_operations() {
        let harness = ExecutorHarness::new();

        harness.set_playing_regular(false);
        harness.set_playing_urgent(false);
        harness.set_playing_urgent(true);
        let pipeline = harness.finish().await;

        assert_eq!(pipeline.count(Call::SetPlaying), 3);
    }

    /// A shutdown barrier on either lane discards everything buffered, stops
    /// the pipeline, answers the barrier caller, and ends the executor.
    #[tokio::test]
    async fn shutdown_barrier_stops_the_pipeline_and_discards_pending_work() {
        let harness = ExecutorHarness::new();

        let receiver = harness.shutdown_barrier();
        harness.set_playing_urgent(false);
        harness.set_playing_regular(true);
        harness.set_playing_regular(true);
        let pipeline = harness.finish().await;

        assert!(receiver.await.unwrap().is_ok());
        assert_eq!(pipeline.count(Call::SetPlaying), 0);
        assert_eq!(pipeline.count(Call::Stop), 1);
    }

    /// Phase A of the terminal shutdown is exactly the bounded send: a
    /// `begin_shutdown` parked on a full command channel must not return,
    /// and a caller abandoned there must leave NO Shutdown command behind —
    /// the runtime stays untouched and no detached work exists that could
    /// stop it later.
    #[tokio::test]
    async fn begin_shutdown_parks_until_admission_and_abandoned_send_leaves_no_command_behind() {
        let (commands, mut receiver) = mpsc::channel::<StationCommand>(2);
        let runtime = StationRuntime {
            commands,
            #[cfg(test)]
            play_result_gate: std::sync::Arc::new(std::sync::Mutex::new(None)),
        };
        for _ in 0..2 {
            let (dummy, _) = oneshot::channel();
            runtime.commands.send(StationCommand::PushQueueUpdate(dummy)).await.unwrap();
        }
        // Precondition: the channel is full, so a send cannot be admitted.
        let probe = runtime.commands.clone();
        assert!(
            probe.try_send(StationCommand::PushQueueUpdate(oneshot::channel().0)).is_err(),
            "precondition: the command channel must be full"
        );

        // Poll the shutdown future DIRECTLY: the first poll must report
        // `Pending` inside the bounded send — deterministic proof that
        // the future really entered `commands.send(...).await` and is
        // parked on the full channel (no scheduler yield involved).
        let mut shutdown = Box::pin(runtime.begin_shutdown());
        assert!(
            matches!(futures::poll!(&mut shutdown), std::task::Poll::Pending),
            "begin_shutdown must poll to Pending inside the bounded send"
        );

        // Abandon the caller mid-send. The parked send vanishes with the
        // dropped future, and dropping `runtime` (the future only borrowed
        // it) closes the channel: draining it yields only the two dummies,
        // then `None` — a Shutdown command never entered it, so no stale
        // detached stop can appear later.
        drop(shutdown);
        drop(probe);
        drop(runtime);
        for _ in 0..2 {
            match receiver.recv().await {
                Some(StationCommand::PushQueueUpdate(_)) => {}
                Some(_) => panic!("unexpected command after abandonment"),
                None => panic!("the channel closed early"),
            }
        }
        assert!(
            receiver.recv().await.is_none(),
            "after the abandoned send the channel must contain no Shutdown command"
        );
    }

    /// After admission `begin_shutdown` returns the completion barrier
    /// that carries the real pipeline stop result.
    #[tokio::test]
    async fn begin_shutdown_returns_the_completion_receiver_after_admission() {
        let (commands, mut receiver) = mpsc::channel::<StationCommand>(2);
        let runtime = StationRuntime {
            commands,
            #[cfg(test)]
            play_result_gate: std::sync::Arc::new(std::sync::Mutex::new(None)),
        };
        let (dummy, _) = oneshot::channel();
        runtime.commands.send(StationCommand::PushQueueUpdate(dummy)).await.unwrap();

        let completion = runtime.begin_shutdown().await.expect("the command must be admitted");
        match receiver.recv().await {
            Some(StationCommand::PushQueueUpdate(_)) => {}
            Some(_) => panic!("expected the queued PushQueueUpdate first"),
            None => panic!("the channel closed early"),
        }
        let command = receiver.recv().await.expect("the shutdown command must arrive");
        let StationCommand::Shutdown(response) = command else {
            panic!("expected Shutdown, got a different command");
        };

        // The pipeline answers the barrier; the receiver observes the
        // result (here: a failed pipeline stop propagates as an error).
        response.send(Err(PipelineError::Pipeline("injected failure".into()))).unwrap();
        match completion.await.unwrap() {
            Err(PipelineError::Pipeline(message)) => assert!(message.contains("injected failure"), "unexpected error: {message}"),
            other => panic!("expected the pipeline error, got {other:?}"),
        }
    }

    /// An explicit send failure — the command receiver is gone, so the
    /// runtime is dead — is reported as a runtime-stopped error instead of
    /// hanging: the caller must remove the dead streamer from the map.
    #[tokio::test]
    async fn begin_shutdown_reports_a_runtime_whose_command_loop_is_gone() {
        let (commands, receiver) = mpsc::channel::<StationCommand>(2);
        drop(receiver);
        let runtime = StationRuntime {
            commands,
            #[cfg(test)]
            play_result_gate: std::sync::Arc::new(std::sync::Mutex::new(None)),
        };
        match runtime.begin_shutdown().await {
            Err(PipelineError::Pipeline(message)) => assert!(message.contains("station runtime stopped"), "unexpected error: {message}"),
            other => panic!("expected the runtime-stopped error, got {other:?}"),
        }
    }
}
