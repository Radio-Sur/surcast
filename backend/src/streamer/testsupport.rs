//! Test-only fixtures shared by the streamer unit test modules.
//!
//! Three concerns live here, all `#[cfg(test)]`-gated and invisible to
//! production code:
//! - value builders with sensible defaults (`song`, `track`,
//!   `playback_config`, `unavailable_db`),
//! - the programmable [`RecordingPipeline`] stand-in for `PlaybackPipeline`
//!   (counts/records calls, injects failures, gates replace/roll/stop),
//! - bounded polling helpers (`wait_for`).
//!
//! Controller and executor harnesses live inside their own modules because
//! they need access to private state; this module only holds what can be
//! expressed through public (crate-test) interfaces.

use crate::broadcast::clip::ClipSource;
use crate::broadcast::overlay::Cue;
use crate::stations::models::QueueItemKind;
use crate::streamer::overlays::OverlayDeck;
use crate::streamer::pipeline::{
    Gain, LoudnessConfig, OutputConfig, PairPlan, PipelineConfig, PipelineError, PipelineSnapshot, PipelineState, PipelineTrack,
    RollingPlan, StationPlaybackConfig, TrackKey, TrackMetadata,
};
use crate::streamer::SongInfo;
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use uuid::Uuid;

/// A normal queued song: distinct queue and song ids, title and position set
/// by the caller, everything else at neutral defaults. Its file is readable.
pub(crate) fn queued_song(title: &str, position: i32) -> SongInfo {
    SongInfo {
        queue_item_id: Uuid::new_v4(),
        song_id: Uuid::new_v4(),
        title: title.to_owned(),
        artist: String::new(),
        artists: Vec::new(),
        duration: 1,
        file_path: "/dev/null".into(),
        position,
        cue_in: 0.0,
        cue_out: 0.0,
        cross_start_next: 0.0,
        analyzed: false,
        kind: QueueItemKind::Song,
        is_spoken: false,
        show_title: true,
        keep_in_recordings: true,
        loudness: None,
        true_peak_db: None,
        playable: true,
        overlay: None,
    }
}

/// A queue of songs named after their titles, in position order.
pub(crate) fn queued_songs(titles: &[&str]) -> Vec<SongInfo> {
    titles
        .iter()
        .enumerate()
        .map(|(position, title)| queued_song(title, position as i32))
        .collect()
}

/// A fresh track identity; the queue item and song ids are unrelated.
pub(crate) fn track_key() -> TrackKey {
    TrackKey {
        queue_item_id: Uuid::new_v4(),
        song_id: Uuid::new_v4(),
    }
}

/// A pipeline track bound to a file, with neutral metadata and cue points.
pub(crate) fn track(path: &Path, position: i32) -> PipelineTrack {
    PipelineTrack {
        key: track_key(),
        metadata: Some(TrackMetadata {
            title: format!("Track {position}"),
            artist: format!("Artist {position}"),
        }),
        path: path.to_path_buf(),
        cue_in: Duration::ZERO,
        cue_out: Duration::ZERO,
        cross_start_next: Duration::ZERO,
        analyzed: false,
        kind: QueueItemKind::Song,
        gain: Gain::NONE,
        wait: Duration::ZERO,
        keep: true,
    }
}

/// The default (off, no fade) persisted playback configuration.
pub(crate) fn playback_config() -> StationPlaybackConfig {
    StationPlaybackConfig::from_persisted("off", 0, 0, 0, LoudnessConfig::OFF).unwrap()
}

/// A lazily-connected pool against a port that is never listening: every
/// acquire fails fast, so controller tests that must not touch a real
/// database (or must exercise the AutoDJ failure path) get a pool that can
/// be constructed anywhere.
pub(crate) fn unavailable_db() -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(10))
        .connect_lazy("postgres://surcast:surcast@127.0.0.1:1/surcast")
        .unwrap()
}

/// The default pipeline config for GStreamer harness tests.
pub(crate) fn pipeline_config() -> PipelineConfig {
    PipelineConfig {
        output: OutputConfig { prebuffer_bytes: 1024 },
    }
}

/// Polls `cond` (with cooperative yields) until it holds, panicking after
/// `timeout` with a descriptive message. Deterministic: no sleeps, so the
/// wait is bounded by actual progress of the condition.
pub(crate) async fn wait_for_timeout(timeout: Duration, what: &str, mut cond: impl FnMut() -> bool) {
    tokio::time::timeout(timeout, async {
        while !cond() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// [`wait_for_timeout`] with the standard two-second deadline.
pub(crate) async fn wait_for(what: &str, cond: impl FnMut() -> bool) {
    wait_for_timeout(Duration::from_secs(2), what, cond).await
}
/// Polls async `cond` (with cooperative yields) until it holds, panicking after
/// `timeout` with a descriptive message.
pub(crate) async fn wait_for_async_timeout<F, Fut>(timeout: Duration, what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(timeout, async {
        while !cond().await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// A single pipeline call, as recorded by [`RecordingPipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Call {
    Replace,
    Roll,
    ApplyOutput,
    SetGains,
    SetPlaying,
    Snapshot,
    Stop,
}

/// Deterministic blocking gate: the pipeline signals `started` when the
/// gated operation enters the pipeline and blocks on `release` until the
/// test lets it through.
///
/// `release()` stores one permit that exactly one gated operation consumes,
/// so a release can never be lost: releasing before the operation reaches
/// the gate lets it pass straight through, releasing after it is blocked
/// wakes it. Tests that assert the operation is physically blocked (the
/// ordering scenarios) must still `wait_started().await` before
/// `release()` — the pipeline signals `started` and proceeds to block on
/// `release` without yielding in between, so once `wait_started` returns the
/// operation is guaranteed to be inside the gate.
/// A synchronization gate for deterministic testing.
pub(crate) struct Gate {
    pub(crate) started: Notify,
    release: Semaphore,
}

impl Gate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Notify::new(),
            release: Semaphore::new(0),
        })
    }

    pub(crate) async fn wait_started(&self) {
        self.started.notified().await;
    }

    pub(crate) fn release(&self) {
        self.release.add_permits(1);
    }

    pub(crate) async fn wait_released(&self) {
        self.release.acquire().await.expect("gate semaphore is never closed").forget();
    }
}

/// Programmable stand-in for the real GStreamer pipeline.
///
/// Replaces the many hand-rolled counting/failing/blocking pipelines with
/// one object that records every call, can fail a call permanently
/// ([`RecordingPipeline::fail`]), on its first occurrence
/// ([`RecordingPipeline::fail_once`]) or on the N-th invocation
/// ([`RecordingPipeline::fail_nth`]), reports the neutral stopped snapshot,
/// and can physically gate `replace` for ordering tests.
/// Its songs have ten minutes left, unless [`RecordingPipeline::set_outlook`]
/// says otherwise.
pub(crate) struct RecordingPipeline {
    calls: Mutex<Vec<Call>>,
    /// Rolling plans as submitted, so tests can assert what branch a roll
    /// actually (re-)stages instead of only that a roll happened.
    rolls: Mutex<Vec<RollingPlan>>,
    gains: Mutex<Vec<(TrackKey, Gain)>>,
    fail: Mutex<HashSet<Call>>,
    fail_once: Mutex<HashSet<Call>>,
    /// Zero-based attempt indices that must fail for a call, removed after they
    /// fire (one-shot, like `fail_once` but for specific invocations).
    fail_nth: Mutex<HashSet<(Call, usize)>>,
    attempts: Mutex<HashMap<Call, usize>>,
    snapshot: Mutex<PipelineSnapshot>,
    replace_gate: Mutex<Option<Arc<Gate>>>,
    stop_gate: Mutex<Option<Arc<Gate>>>,
    roll_gate: Mutex<Option<Arc<Gate>>>,
}

impl RecordingPipeline {
    pub(crate) fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            rolls: Mutex::new(Vec::new()),
            gains: Mutex::new(Vec::new()),
            fail: Mutex::new(HashSet::new()),
            fail_once: Mutex::new(HashSet::new()),
            fail_nth: Mutex::new(HashSet::new()),
            attempts: Mutex::new(HashMap::new()),
            snapshot: Mutex::new(PipelineSnapshot {
                remaining: Duration::from_secs(600),
                ..PipelineSnapshot::STOPPED
            }),
            replace_gate: Mutex::new(None),
            stop_gate: Mutex::new(None),
            roll_gate: Mutex::new(None),
        }
    }

    /// A pipeline whose `replace` blocks until released.
    pub(crate) fn with_gates() -> Self {
        Self {
            replace_gate: Mutex::new(Some(Gate::new())),
            ..Self::new()
        }
    }

    /// A pipeline whose `stop` blocks until released — used to prove that
    /// terminal cleanup survives caller cancellation mid-shutdown.
    pub(crate) fn with_stop_gate(stop_gate: Arc<Gate>) -> Self {
        Self {
            stop_gate: Mutex::new(Some(stop_gate)),
            ..Self::new()
        }
    }

    /// A pipeline whose `roll` blocks until released — used to prove that
    /// early Handover events arriving before a roll completion are accepted.
    pub(crate) fn with_roll_gate(roll_gate: Arc<Gate>) -> Self {
        Self {
            roll_gate: Mutex::new(Some(roll_gate)),
            ..Self::new()
        }
    }

    pub(crate) fn replace_gate(&self) -> Option<Arc<Gate>> {
        self.replace_gate.lock().clone()
    }

    pub(crate) fn stop_gate(&self) -> Option<Arc<Gate>> {
        self.stop_gate.lock().clone()
    }

    pub(crate) fn roll_gate(&self) -> Option<Arc<Gate>> {
        self.roll_gate.lock().clone()
    }

    pub(crate) fn set_replace_gate(&self, gate: Option<Arc<Gate>>) {
        *self.replace_gate.lock() = gate;
    }
    pub(crate) fn set_roll_gate(&self, gate: Option<Arc<Gate>>) {
        *self.roll_gate.lock() = gate;
    }
    /// What is mixed ahead, and when the staged item begins.
    pub(crate) fn set_outlook(&self, ahead: Duration, next: Option<(uuid::Uuid, chrono::TimeDelta)>) {
        let mut snapshot = self.snapshot.lock();
        snapshot.ahead = ahead;
        snapshot.next = next;
    }
    pub(crate) fn snapshot_state(&self) -> PipelineState {
        self.snapshot.lock().state
    }

    /// Every future call of `call` fails with an injected pipeline error.
    pub(crate) fn fail(&self, call: Call) {
        self.fail.lock().insert(call);
    }

    /// The next call of `call` fails; later calls succeed.
    pub(crate) fn fail_once(&self, call: Call) {
        self.fail_once.lock().insert(call);
    }

    /// The `zero_based_attempt`-th invocation of `call` fails (0 = first);
    /// later calls succeed.
    pub(crate) fn fail_nth(&self, call: Call, zero_based_attempt: usize) {
        self.fail_nth.lock().insert((call, zero_based_attempt));
    }

    /// How many times `call` has been invoked (including failed attempts).
    pub(crate) fn count(&self, call: Call) -> usize {
        self.calls.lock().iter().filter(|recorded| **recorded == call).count()
    }

    /// The exact sequence of calls, in invocation order.
    pub(crate) fn calls(&self) -> Vec<Call> {
        self.calls.lock().clone()
    }

    /// Every rolling plan submitted so far, in submission order.
    pub(crate) fn rolls(&self) -> Vec<RollingPlan> {
        self.rolls.lock().clone()
    }

    /// Every gain change submitted so far, in submission order.
    pub(crate) fn gains(&self) -> Vec<(TrackKey, Gain)> {
        self.gains.lock().clone()
    }
    /// Asserts that `call` was invoked exactly `expected` times.
    #[allow(dead_code)]
    pub(crate) fn assert_count(&self, call: Call, expected: usize) {
        assert_eq!(self.count(call), expected, "unexpected count for {call:?}");
    }

    /// Asserts that recorded calls match the given declarative expectations.
    #[allow(dead_code)]
    pub(crate) fn assert_matches(&self, expected: &ExpectedPipelineOperations) {
        if let Some(expected_replace) = expected.replace {
            assert_eq!(self.count(Call::Replace), expected_replace, "pipeline Replace count mismatch");
        }
        if let Some(expected_roll) = expected.roll {
            assert_eq!(self.count(Call::Roll), expected_roll, "pipeline Roll count mismatch");
        }
        if let Some(expected_stop) = expected.stop {
            assert_eq!(self.count(Call::Stop), expected_stop, "pipeline Stop count mismatch");
        }
        if let Some(exact) = &expected.exact_calls {
            assert_eq!(&self.calls(), exact, "pipeline exact calls mismatch");
        }
    }

    fn record(&self, call: Call) -> Result<(), PipelineError> {
        self.calls.lock().push(call);
        let mut attempts = self.attempts.lock();
        let attempt = attempts.entry(call).or_default();
        if self.fail_once.lock().remove(&call) {
            *attempt += 1;
            return Err(PipelineError::Pipeline("injected failure".into()));
        }
        if self.fail_nth.lock().remove(&(call, *attempt)) {
            *attempt += 1;
            return Err(PipelineError::Pipeline("injected failure".into()));
        }
        *attempt += 1;
        if self.fail.lock().contains(&call) {
            return Err(PipelineError::Pipeline("injected failure".into()));
        }
        Ok(())
    }
}

/// Declarative expectations on operations recorded by [`RecordingPipeline`].
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExpectedPipelineOperations {
    pub(crate) replace: Option<usize>,
    pub(crate) roll: Option<usize>,
    pub(crate) stop: Option<usize>,
    pub(crate) exact_calls: Option<Vec<Call>>,
}

#[allow(dead_code)]
impl ExpectedPipelineOperations {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Asserts that no pipeline calls were recorded at all.
    pub(crate) fn none() -> Self {
        Self {
            exact_calls: Some(Vec::new()),
            ..Self::default()
        }
    }

    pub(crate) fn replace(mut self, count: usize) -> Self {
        self.replace = Some(count);
        self
    }

    pub(crate) fn roll(mut self, count: usize) -> Self {
        self.roll = Some(count);
        self
    }

    pub(crate) fn stop(mut self, count: usize) -> Self {
        self.stop = Some(count);
        self
    }

    pub(crate) fn exact(mut self, calls: &[Call]) -> Self {
        self.exact_calls = Some(calls.to_vec());
        self
    }
}

#[async_trait]
impl crate::streamer::pipeline::PlaybackPipeline for RecordingPipeline {
    async fn replace(&self, plan: PairPlan) -> Result<(), PipelineError> {
        let result = self.record(Call::Replace);
        let gate = self.replace_gate();
        if let Some(gate) = &gate {
            gate.started.notify_one();
            gate.wait_released().await;
        }
        result?;
        let mut snapshot = self.snapshot.lock();
        if matches!(plan.mode, crate::streamer::pipeline::ReplaceMode::InitialReplaceFromStopped)
            || snapshot.state == PipelineState::Playing
        {
            snapshot.state = PipelineState::Playing;
        }
        Ok(())
    }
    async fn roll(&self, plan: RollingPlan) -> Result<(), PipelineError> {
        self.rolls.lock().push(plan);
        let result = self.record(Call::Roll);
        let gate = self.roll_gate();
        if let Some(gate) = &gate {
            gate.started.notify_one();
            gate.wait_released().await;
        }
        result?;
        Ok(())
    }

    async fn apply_output(&self, _: OutputConfig) -> Result<(), PipelineError> {
        self.record(Call::ApplyOutput)
    }

    async fn set_gains(&self, gains: Vec<(TrackKey, Gain)>) -> Result<(), PipelineError> {
        self.record(Call::SetGains)?;
        self.gains.lock().extend(gains);
        Ok(())
    }

    async fn set_playing(&self, playing: bool) -> Result<(), PipelineError> {
        self.record(Call::SetPlaying)?;
        self.snapshot.lock().state = if playing { PipelineState::Playing } else { PipelineState::Paused };
        Ok(())
    }

    async fn snapshot(&self) -> Result<PipelineSnapshot, PipelineError> {
        self.record(Call::Snapshot)?;
        Ok(self.snapshot.lock().clone())
    }

    async fn stop(&self) -> Result<(), PipelineError> {
        self.record(Call::Stop)?;
        let gate = self.stop_gate();
        if let Some(gate) = &gate {
            gate.started.notify_one();
            gate.wait_released().await;
        }
        self.snapshot.lock().state = PipelineState::Stopped;
        Ok(())
    }
}

/// What the queue handed to the engine and has not taken back.
#[derive(Default)]
pub(crate) struct RecordingDeck(Mutex<Vec<(Uuid, ClipSource, Cue, f32, bool)>>);

impl OverlayDeck for RecordingDeck {
    fn add(&self, id: Uuid, source: ClipSource, cue: Cue, duck: f32, keep: bool) {
        self.0.lock().push((id, source, cue, duck, keep));
    }
    fn remove(&self, id: Uuid) {
        self.0.lock().retain(|(other, ..)| *other != id);
    }
}

impl RecordingDeck {
    pub(crate) fn overlays(&self) -> Vec<(Uuid, ClipSource, Cue, f32, bool)> {
        self.0.lock().clone()
    }
}

/// Writes a short stereo PCM WAV file with a constant sample (44.1 kHz).
pub(crate) fn write_wav(path: &Path, duration: Duration, sample: i16) {
    let frames = (duration.as_secs_f64() * 44_100.0).round() as usize;
    write_samples(path, std::iter::repeat_n(sample, frames));
}

/// Writes a stereo PCM WAV file (44.1 kHz) with the same samples in both
/// channels.
pub(crate) fn write_samples(path: &Path, samples: impl Iterator<Item = i16>) {
    let data: Vec<u8> = samples
        .flat_map(|sample| {
            let [low, high] = sample.to_le_bytes();
            [low, high, low, high]
        })
        .collect();
    let data_len = data.len() as u32;
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&44_100u32.to_le_bytes());
    wav.extend_from_slice(&176_400u32.to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(path, wav).unwrap();
}

#[cfg(test)]
mod tests {
    use super::Gate;
    use std::time::Duration;

    /// One `release()` permit is permanently consumed by exactly one gated
    /// operation: an early release is retained for the first waiter, and a
    /// second waiter blocks until a fresh release arrives.
    #[tokio::test]
    async fn gate_release_is_consumed_by_exactly_one_operation() {
        let gate = Gate::new();

        gate.release();
        gate.wait_released().await;

        let second_wait = tokio::spawn({
            let gate = gate.clone();
            async move { gate.wait_released().await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!second_wait.is_finished(), "second gated operation passed without a second release");

        gate.release();
        tokio::time::timeout(Duration::from_secs(1), second_wait)
            .await
            .expect("second release did not wake the blocked operation")
            .expect("spawned wait panicked");
    }
}
