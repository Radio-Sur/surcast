use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::TimeDelta;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::time::timeout;
use uuid::Uuid;

use super::pipeline::{
    Gain, OutputConfig, PairPlan, PipelineError, PipelineSnapshot, PipelineState, PlaybackPipeline, RollingPlan, TrackKey,
};

#[derive(Debug)]
pub(crate) enum PipelineOperation {
    Replace(Box<PairPlan>),
    Roll(Box<RollingPlan>),
    ApplyOutput(OutputConfig),
    SetGains(Vec<(TrackKey, Gain)>),
    SetPlaying(bool),
    Stop,
    Snapshot,
}

pub(crate) enum PipelineOperationResult {
    Unit,
    Snapshot(PipelineSnapshot),
}
/// How long a question about the state waits for the operation in front of it.
const SNAPSHOT_PATIENCE: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct PipelineDriver {
    commands: mpsc::UnboundedSender<DriverCommand>,
    snapshots: Arc<Mutex<Snapshots>>,
}

struct Snapshots {
    last: PipelineSnapshot,
    /// What was on air then.
    item: Option<Uuid>,
    taken_at: Instant,
    /// The answer to a question that was not waited for any longer.
    late: Option<Answer>,
}

impl Snapshots {
    /// What the last snapshot says about now.
    fn recall(&self, item: Option<Uuid>) -> PipelineSnapshot {
        let mut last = self.last.clone();
        if self.item != item {
            // Its times are those of another item.
            return PipelineSnapshot {
                state: last.state,
                ..PipelineSnapshot::STOPPED
            };
        }
        if last.state == PipelineState::Playing {
            let since = self.taken_at.elapsed();
            last.elapsed += since;
            last.remaining = last.remaining.saturating_sub(since);
            if let Some((_, starts_in)) = &mut last.next {
                *starts_in -= TimeDelta::from_std(since).unwrap_or_default();
            }
        }
        last
    }
}

type Answer = oneshot::Receiver<Result<PipelineOperationResult, PipelineError>>;

struct DriverCommand {
    operation: PipelineOperation,
    response: oneshot::Sender<Result<PipelineOperationResult, PipelineError>>,
}

impl PipelineDriver {
    pub(crate) fn spawn(pipeline: Arc<dyn PlaybackPipeline>) -> Self {
        let (commands, mut receiver) = mpsc::unbounded_channel::<DriverCommand>();
        tokio::spawn(async move {
            while let Some(command) = receiver.recv().await {
                let result = execute(&*pipeline, command.operation).await;
                let _ = command.response.send(result);
            }
        });
        let snapshots = Snapshots {
            last: PipelineSnapshot::STOPPED,
            item: None,
            taken_at: Instant::now(),
            late: None,
        };
        Self {
            commands,
            snapshots: Arc::new(Mutex::new(snapshots)),
        }
    }

    pub(crate) async fn execute(&self, operation: PipelineOperation) -> Result<PipelineOperationResult, PipelineError> {
        self.submit(operation)?.await.map_err(|_| stopped())?
    }

    /// The state of the pipeline, with `item` on air. While an operation takes
    /// long, that is what follows from the last known one: whoever asks has
    /// other things to do.
    pub(crate) async fn snapshot(&self, item: Option<Uuid>) -> Result<PipelineSnapshot, PipelineError> {
        let mut snapshots = self.snapshots.lock().await;
        if let Some(late) = &mut snapshots.late {
            if matches!(late.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                return Ok(snapshots.recall(item));
            }
            snapshots.late = None;
        }
        let mut answer = self.submit(PipelineOperation::Snapshot)?;
        let Ok(answered) = timeout(SNAPSHOT_PATIENCE, &mut answer).await else {
            snapshots.late = Some(answer);
            return Ok(snapshots.recall(item));
        };
        match answered.map_err(|_| stopped())?? {
            PipelineOperationResult::Snapshot(snapshot) => {
                snapshots.last = snapshot.clone();
                snapshots.item = item;
                snapshots.taken_at = Instant::now();
                Ok(snapshot)
            }
            PipelineOperationResult::Unit => Err(PipelineError::Pipeline(
                "pipeline driver returned no snapshot for a status request".into(),
            )),
        }
    }

    fn submit(&self, operation: PipelineOperation) -> Result<Answer, PipelineError> {
        let (response, answer) = oneshot::channel();
        self.commands.send(DriverCommand { operation, response }).map_err(|_| stopped())?;
        Ok(answer)
    }
}

fn stopped() -> PipelineError {
    PipelineError::Pipeline("pipeline driver stopped".into())
}

pub(super) async fn execute(
    pipeline: &dyn PlaybackPipeline,
    operation: PipelineOperation,
) -> Result<PipelineOperationResult, PipelineError> {
    match operation {
        PipelineOperation::Replace(plan) => {
            pipeline.replace(*plan).await?;
            Ok(PipelineOperationResult::Unit)
        }
        PipelineOperation::Roll(plan) => {
            pipeline.roll(*plan).await?;
            Ok(PipelineOperationResult::Unit)
        }
        PipelineOperation::ApplyOutput(output) => {
            pipeline.apply_output(output).await?;
            Ok(PipelineOperationResult::Unit)
        }
        PipelineOperation::SetGains(gains) => {
            pipeline.set_gains(gains).await?;
            Ok(PipelineOperationResult::Unit)
        }
        PipelineOperation::SetPlaying(playing) => {
            pipeline.set_playing(playing).await?;
            Ok(PipelineOperationResult::Unit)
        }
        PipelineOperation::Stop => {
            pipeline.stop().await?;
            Ok(PipelineOperationResult::Unit)
        }
        PipelineOperation::Snapshot => Ok(PipelineOperationResult::Snapshot(pipeline.snapshot().await?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streamer::testsupport::{Call, Gate, RecordingPipeline};

    #[tokio::test]
    async fn the_state_is_known_while_an_operation_hangs() {
        let gate = Gate::new();
        let pipeline = Arc::new(RecordingPipeline::with_stop_gate(gate.clone()));
        let driver = PipelineDriver::spawn(pipeline.clone());
        driver.execute(PipelineOperation::SetPlaying(true)).await.unwrap();
        let item = Some(Uuid::new_v4());
        assert_eq!(driver.snapshot(item).await.unwrap().state, PipelineState::Playing);

        let stopping = driver.submit(PipelineOperation::Stop).unwrap();
        let asked_at = Instant::now();
        for _ in 0..100 {
            let snapshot = driver.snapshot(item).await.unwrap();
            assert_eq!(snapshot.state, PipelineState::Playing);
            assert!(snapshot.elapsed >= SNAPSHOT_PATIENCE, "the song goes on meanwhile");
        }
        let follower = driver.snapshot(Some(Uuid::new_v4())).await.unwrap();
        assert_eq!((follower.state, follower.elapsed), (PipelineState::Playing, Duration::ZERO));
        assert!(asked_at.elapsed() < 2 * SNAPSHOT_PATIENCE, "only the first question waits");

        gate.release();
        stopping.await.unwrap().unwrap();
        // The late answer comes right behind.
        driver.execute(PipelineOperation::SetGains(Vec::new())).await.unwrap();
        assert_eq!(driver.snapshot(item).await.unwrap().state, PipelineState::Stopped);
        assert_eq!(pipeline.count(Call::Snapshot), 3, "no questions pile up");
    }
}
