use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use sqlx::PgPool;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::time::Instant;

use super::driver::{PipelineDriver, PipelineOperation};
use super::file_check::{FileCheck, Suspects};
use super::overlays::Wanted;
use super::pipeline::{
    Gain, LoudnessConfig, PairPlan, PipelineError, PipelineEvent, PipelineSnapshot, PipelineState, PipelineTrack, PlannedNext,
    PlaybackPipelineFactory, ReplaceMode, RollingChange, RollingPlan, StationPlaybackConfig, TrackKey, TrackMetadata, TransitionPlan,
};
use super::recovery::Recovery;
use super::{Outlook, QueueManager, SharedLive, SongInfo, StatusEvent};
use crate::broadcast::mixer::PcmSource;
use crate::events::{EventData, StationEvents};
use crate::live::LiveStatus;
use crate::stations::repository;

pub(crate) struct StationController {
    queue: Arc<QueueManager>,
    station_id: uuid::Uuid,
    playback: StationPlaybackConfig,
    driver: PipelineDriver,
    state: PipelineState,
    status_tx: broadcast::Sender<StatusEvent>,
    queue_tx: broadcast::Sender<String>,
    live: SharedLive,
    events: StationEvents,
    generation: u64,
    pipeline_epoch: u64,
    /// The exact branch the physical pipeline stages (the PairPlan's next),
    /// with its full song metadata: a handover commits this branch even when
    /// a reload removed it from the queue, so the controller needs the song
    /// itself (title/artist/position), not only its key. `planned_next`
    /// always describes physical reality, never a desired future state —
    /// it only advances once the pipeline actually adopted the branch.
    planned_next: Option<(SongInfo, super::queue_state::QueueAnchor)>,
    /// How the branch in `planned_next` follows the current one, as the
    /// pipeline stages it. Like `planned_next` it only advances once the
    /// pipeline adopted the change. `None` when nothing is staged.
    staged_link: Option<Link>,
    /// True when the station is stopped because its queue was empty
    /// (AutoDJ / schedule fill), as opposed to a manual stop. Only this
    /// state may auto-resume playback once the queue fills again.
    idle: bool,
    /// Set while a DJ is on air: whether playback continues once they leave.
    /// The state is `Stopped` with nothing in flight all the time, and the
    /// runtime refuses play, pause and skip.
    held: Option<bool>,
    /// Playback broke down, or did not start, and is tried again later. While
    /// an attempt is waited for, the state is `Stopped` with no start in
    /// flight, and `idle` is false. Every decision of a user, a DJ and the
    /// shutdown calls the attempt off. The attempt itself is an automatic
    /// resume (`pending_resume`).
    recovery: Recovery,
    /// Whether the item to be passed over is to blame. When none of the files
    /// ahead can be read either, the storage is, and the item keeps its turn.
    files: FileCheck,
    /// The start that was in flight when the station was paused. Whether it
    /// left anything that can go on after the pause is only known once it is
    /// done.
    paused_start: Option<Start>,
    /// Monotonic id of the single in-flight automatic resume, if any.
    /// Guards the idle ticker against queueing several resume replaces and
    /// lets a stale completion (a superseding user decision arrived first)
    /// be ignored instead of overwriting it.
    pending_resume: Option<u64>,
    resume_attempt_seq: u64,
    /// Monotonic id of the single in-flight manual initial play replace, if
    /// any. Guards against stale completions overwriting a newer user
    /// decision and defers committing `Playing` until the physical replace
    /// succeeded.
    pending_play: Option<u64>,
    play_attempt_seq: u64,
    /// Attempt id of the most recent failed initial play replace, if any.
    /// Cleared on successful or failed resolution or when an ordinary skip occurs.
    last_failed_play: Option<u64>,
    /// Attempt id of the most recent successful initial play replace, if any.
    /// Retained so that a subsequent skip commit can recognize that the initial
    /// play succeeded when `commit_play` was processed before `commit_skip`.
    resolved_play_success: Option<u64>,
    /// Attempt id of an in-flight initial play whose track was superseded by a
    /// successful skip commit before `commit_play` arrived. When `commit_play`
    /// eventually runs, this informs it that the skip already advanced
    /// the track, so an error must not record `last_failed_play` on the new track.
    pending_play_resolved_by_skip: Option<u64>,
    /// The prepared-but-uncommitted skip (manual or terminal-driven): the
    /// queue/DB cursor, generation bump, planned-next update and
    /// notifications are applied only after the pipeline replacement
    /// succeeded (`commit_skip`). A failed Replace must leave the
    /// controller and the queue logically on the old track/generation while
    /// the pipeline keeps playing it — committing first would desynchronize
    /// them (split-brain), and terminal events guarded by the old identity
    /// would then be rejected as stale. The command loop is single-threaded
    /// and `skip()` refuses a second attempt while one is pending, so at
    /// most one attempt is ever in flight; the attempt id still correlates
    /// the executor completion with the exact attempt, so a stale/foreign
    /// completion can never commit a superseded attempt.
    pending_skip: Option<PendingSkip>,
    skip_attempt_seq: u64,
    /// The in-flight realign roll of the most recent skip commit, if any.
    /// At most one realign is ever outstanding: a newer skip commit mints
    /// a fresh record (its id supersedes the older one, whose completion
    /// then finds no matching id), and a handover clears it. `planned_next`
    /// is only advanced by `commit_realign` after the roll succeeded.
    pending_realign: Option<PendingRealign>,
    realign_seq: u64,
    /// A terminal event (`CurrentEos` / current-track `DecodeFailed`) that
    /// arrived while a skip was already in flight — or that triggered the
    /// in-flight skip itself. It is deferred, never consumed: if the
    /// pending skip fails without advancing the identity, the terminal
    /// condition is re-resolved (`retry_deferred_terminal`), bounded so a
    /// persistently failing pipeline cannot hot-loop the executor.
    deferred_terminal: Option<DeferredTerminal>,
    /// The staged branches known to have failed decoding under the current
    /// playback identity `(generation, current)`. Staged-next selection
    /// skips all tracks in this collection across reloads and follow-up
    /// realigns, even across idle gaps when no roll is in flight, and when a
    /// failed start of the same item is repeated. A transition to a new
    /// current item (handover, skip commit) or a stop clears this collection.
    decode_exclusions: Option<DecodeExclusions>,
}

/// A pipeline operation plus the correlation its preparation declared: the
/// skip attempt id (produced by the skip preparation itself, so a completion
/// is bound to exactly the attempt that created the operation — never
/// inferred from a global pending state at submission time) and/or the id of
/// the two-phase realign record the operation was minted against (any Roll
/// that changes the staged next: skip-commit realigns, ordinary reload
/// realigns, staged-next decode-failure replacements, post-handover
/// Attaches). `realign_id` makes the runtime submit the operation with a
/// `RealignResult` completion so `planned_next` only advances after the
/// roll physically succeeded.
#[derive(Debug)]
pub(crate) struct PreparedOperation {
    pub(crate) operation: super::driver::PipelineOperation,
    pub(crate) attempt_id: Option<u64>,
    pub(crate) realign_id: Option<u64>,
    pub(crate) play_attempt_id: Option<u64>,
}

/// What a skip commit produced beyond the commit itself: the runtime
/// submits follow-up work with exactly the correlation this type describes.
#[derive(Debug)]
pub(crate) enum SkipFollowup {
    /// No further pipeline work.
    None,
    /// A realign roll whose outcome must be correlated (`RealignResult`):
    /// `planned_next` is only advanced once the roll succeeded while the
    /// identity it was built for still holds.
    Realign {
        id: u64,
        operation: super::driver::PipelineOperation,
    },
    /// A fresh skip attempt (terminal retry), the realign after a failed
    /// skip, or any other operation the commit produced (e.g. a Stop for an
    /// exhausted queue), with the correlation it carries.
    Operation(PreparedOperation),
}

/// How a staged item follows the one on air. When the queue and the settings
/// want another link than the staged one, the item is staged again.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Link {
    /// See [`PipelineTrack::wait`].
    wait: Duration,
    transition: TransitionPlan,
    /// See [`PipelineTrack::keep`].
    keep: bool,
}

impl Link {
    fn of(next: &PlannedNext) -> Self {
        Self {
            wait: next.track.wait,
            transition: next.transition,
            keep: next.track.keep,
        }
    }
}

/// The state a prepared skip needs to commit once its pipeline replacement
/// succeeded: the successor that becomes current, the anchor marking the
/// old current as consumed, and the exact next branch the PairPlan staged
/// (`planned_next` must keep describing that branch after the commit, whose
/// refill/reload can change the queue successor under the staged plan).
struct PendingSkip {
    attempt_id: u64,
    target_generation: u64,
    /// The song the physical Replace will adopt — its full metadata lets the
    /// commit represent it as the logical current even when a reload removed
    /// it from the queue while the Replace was in flight.
    next_song: SongInfo,
    anchor: super::queue_state::QueueAnchor,
    /// The branch the PairPlan stages after the new current (full metadata
    /// for the same reason: `planned_next` must keep describing it while its
    /// realign roll is in flight).
    staged_next: Option<SongInfo>,
    /// The link of `staged_next`, as in the PairPlan.
    staged_link: Option<Link>,
    /// The manual caller's response, answered by the runtime only after the
    /// commit (or abandon) ran — never before the pipeline replaced.
    response: Option<oneshot::Sender<Result<(), PipelineError>>>,
    /// The attempt id of the in-flight initial play (`pending_play`) this
    /// skip was prepared against, if any. The final playback state after a
    /// successful skip commit depends on the actual physical outcome of this
    /// play attempt:
    /// - P1 Ok + S Ok -> `Playing`
    /// - P1 Err + S Ok -> `Stopped` (the skip advanced the track while the
    ///   pipeline stayed stopped; a subsequent `play()` starts playback on
    ///   the new track).
    ///
    /// If a newer `pause()` or `stop()` intervened, this field is cleared
    /// to None so the late skip completion preserves `Paused`/`Stopped`.
    resolving_play_attempt: Option<u64>,
    failed_current: Option<TrackKey>,
    failed_staged_next: Option<TrackKey>,
    is_play_resume: bool,
    /// The pipeline broke down before the replacement was reported. Playback
    /// starts again behind the skipped item even if the replacement failed.
    is_interrupted: bool,
}

/// An initial replace by its attempt id.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Play(u64),
    Resume(u64),
}

/// A deferred terminal event: generation/track of the ended track and how
/// many re-resolutions are still allowed after a failed skip.
struct DeferredTerminal {
    generation: u64,
    track: TrackKey,
    /// Why it could not be decoded (any more). `None` for one that was heard
    /// to its end.
    failure: Option<String>,
    retries_left: u8,
}

/// An in-flight realign roll scheduled for a staged-next physical change
/// (skip-commit realigns, ordinary reload realigns, staged-next
/// decode-failure replacements, post-handover Attaches, dirty follow-ups).
/// The single slot enforces the serialization rule: at one
/// generation/current identity there is at most one unresolved realign —
/// `prepare_realign` absorbs same-identity second intents (marking the
/// record `dirty` when they bring a newer successor) and only a physically
/// newer identity (handover, skip commit) supersedes the record.
/// `planned_next` keeps describing the STAGED branch until the roll
/// succeeded while the identity it was built for still holds — only
/// `commit_realign` may advance it to `desired`, exactly once. A handover
/// of the staged branch (or a newer skip commit) supersedes the realign:
/// its late completion finds no matching pending record (or a failed
/// identity check) and has zero effect on the newer state.
/// Tracks the staged branches that have failed decoding under the current
/// playback identity `(generation, current)`. Staged-next selection skips
/// all known-broken branches for this identity across reloads and follow-up
/// realigns, even across idle gaps when no roll is in flight. A start that
/// failed because of such a branch leaves it out when it is repeated. A
/// transition to a new current item (handover, skip commit) or a stop clears
/// this collection.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodeExclusions {
    generation: u64,
    current: TrackKey,
    tracks: Vec<TrackKey>,
    /// The generation in which the last one failed. Older than `generation`
    /// when they were kept for another start of the same item.
    failed_in: u64,
}

impl DecodeExclusions {
    fn new(generation: u64, current: TrackKey) -> Self {
        Self {
            generation,
            current,
            tracks: Vec::new(),
            failed_in: generation,
        }
    }

    fn matches(&self, generation: u64, current: &TrackKey) -> bool {
        self.generation == generation && &self.current == current
    }

    fn add(&mut self, track: TrackKey) {
        self.failed_in = self.generation;
        if !self.tracks.contains(&track) {
            self.tracks.push(track);
        }
    }

    fn contains(&self, track: &TrackKey) -> bool {
        self.tracks.contains(track)
    }
}

struct PendingRealign {
    id: u64,
    /// Controller generation the roll was built for; the completion only
    /// claims `desired` while the generation still matches.
    generation: u64,
    /// The queue current the roll anchors on; a handover (or a newer
    /// commit) moving the cursor invalidates the claim.
    current: TrackKey,
    /// The staged branch the roll replaces — the controller must still
    /// claim exactly this branch for the completion to apply.
    expected_next: Option<TrackKey>,
    /// The branch to claim once the roll succeeded (None = drop the staged
    /// next because the queue is exhausted). Full song metadata: the queue
    /// may change again while the roll is in flight, and the claimed branch
    /// must stay representable even if it is then removed from the queue.
    desired: Option<SongInfo>,
    /// The link of `desired`, as in the roll.
    link: Option<Link>,
    /// A queue reload or new settings while the roll was in flight changed
    /// the successor away from `desired`, or how it follows: the completion
    /// must re-read the latest queue and settings and prepare another
    /// correlated realign toward them (the alignment intent must not be
    /// forgotten).
    dirty: bool,
    /// `expected_next` itself is the known-broken physical branch: if this
    /// roll FAILS, the still-staged broken branch must be replaced again
    /// (bounded by `decode_retries_left`). When this roll SUCCEEDS, the
    /// physical branch is no longer broken (`expected_is_broken` becomes
    /// false on follow-up realigns).
    expected_is_broken: bool,
    /// Bounds the controller-initiated retries for a decode-failure fact:
    /// each retry decrements it and every fresh `DecodeFailed` event
    /// re-arms it, so a persistently failing roll cannot hot-loop the
    /// executor.
    decode_retries_left: u8,
}

/// What the pipeline hands over next to the controller itself.
pub(crate) struct Playout {
    pub events: mpsc::UnboundedReceiver<PipelineEvent>,
    pub program: Box<dyn PcmSource>,
    pub metadata: watch::Receiver<Option<TrackMetadata>>,
}

impl StationController {
    pub(crate) async fn new(
        queue: Arc<QueueManager>,
        db: PgPool,
        prebuffer_bytes: i32,
        factory: Arc<dyn PlaybackPipelineFactory>,
        status_tx: broadcast::Sender<StatusEvent>,
        queue_tx: broadcast::Sender<String>,
        live: SharedLive,
        events: StationEvents,
    ) -> Result<(Self, Playout), PipelineError> {
        let station_id = queue.station_id();
        let settings = repository::find_playback_settings(&db, station_id)
            .await
            .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
        let playback = match settings {
            Some(settings) => StationPlaybackConfig::from_persisted(
                &settings.transition_mode,
                settings.default_fade_ms,
                settings.autocue_fade_max_ms,
                prebuffer_bytes,
                LoudnessConfig {
                    enabled: settings.loudness_enabled,
                    target: settings.loudness_target,
                },
            )?,
            None => StationPlaybackConfig::from_persisted("off", 0, 0, prebuffer_bytes, LoudnessConfig::OFF)?,
        };
        let instance = factory.create(playback.pipeline_config()).await?;
        Ok((
            Self {
                queue,
                station_id,
                playback,
                driver: PipelineDriver::spawn(instance.pipeline),
                state: PipelineState::Stopped,
                status_tx,
                queue_tx,
                live,
                events,
                generation: 0,
                pipeline_epoch: 0,
                planned_next: None,
                staged_link: None,
                idle: false,
                held: None,
                recovery: Recovery::default(),
                files: FileCheck::default(),
                paused_start: None,
                pending_resume: None,
                resume_attempt_seq: 0,
                pending_play: None,
                play_attempt_seq: 0,
                last_failed_play: None,
                resolved_play_success: None,
                pending_play_resolved_by_skip: None,
                pending_skip: None,
                skip_attempt_seq: 0,
                pending_realign: None,
                realign_seq: 0,
                deferred_terminal: None,
                decode_exclusions: None,
            },
            Playout {
                events: instance.events,
                program: instance.program,
                metadata: instance.metadata,
            },
        ))
    }
}
#[cfg(test)]
pub(crate) fn test_controller(pipeline: Arc<dyn super::pipeline::PlaybackPipeline>, songs: Vec<SongInfo>) -> StationController {
    use super::testsupport;
    let (status_tx, _) = broadcast::channel(1);
    let (queue_tx, _) = broadcast::channel(1);
    let station_id = uuid::Uuid::new_v4();
    let queue = Arc::new(QueueManager::new(
        testsupport::unavailable_db(),
        station_id,
        String::new(),
        songs,
        0,
    ));
    StationController {
        queue,
        station_id,
        playback: testsupport::playback_config(),
        driver: PipelineDriver::spawn(pipeline),
        state: PipelineState::Stopped,
        status_tx,
        queue_tx,
        live: SharedLive::default(),
        events: StationEvents::new(crate::events::EventBus::new(), station_id, false),
        generation: 0,
        pipeline_epoch: 0,
        planned_next: None,
        staged_link: None,
        idle: false,
        held: None,
        recovery: Recovery::default(),
        files: FileCheck::default(),
        paused_start: None,
        pending_resume: None,
        resume_attempt_seq: 0,
        pending_play: None,
        play_attempt_seq: 0,
        last_failed_play: None,
        resolved_play_success: None,
        pending_play_resolved_by_skip: None,
        pending_skip: None,
        skip_attempt_seq: 0,
        pending_realign: None,
        realign_seq: 0,
        deferred_terminal: None,
        decode_exclusions: None,
    }
}

impl StationController {
    pub(crate) async fn handle_event(&mut self, event: PipelineEvent) -> Option<Result<PreparedOperation, PipelineError>> {
        match event {
            PipelineEvent::DecodeFailed {
                generation,
                track,
                message,
            } => {
                tracing::warn!(station_id = %self.station_id, generation, %message, "GStreamer decoder exposed no usable audio branch");
                let current = self.queue.current_song_info();
                if let Some(operation) = self.resolve_current_terminal(generation, &track, Some(message)).await {
                    return Some(operation);
                }
                if generation == self.generation && self.planned_next.as_ref().is_some_and(|(song, _)| Self::key_of(song) == track) {
                    let current_track = current.as_ref().map(|current| self.leveled(current.clone()));
                    // Staged-DecodeFailed semantics: record the broken branch
                    // under the current identity so every queue alignment under
                    // this identity skips it, and select the next unconsumed
                    // playable song.
                    let is_known = self.follower_failed();
                    self.record_decode_exclusion(track.clone());
                    if self.state == PipelineState::Stopped && !self.is_starting() {
                        // Heard of only after the start had failed because of
                        // it. The next one leaves it out.
                        if !is_known {
                            self.recovery.acquit_item(Instant::now());
                        }
                        return None;
                    }
                    let replacement_song = self.effective_successor();
                    let replacement = replacement_song.clone().map(|successor| {
                        let current = current_track.as_ref().expect("a successor only exists while a current does");
                        self.follower(current, successor)
                    });
                    if let Some(current) = current {
                        // Two-phase like every staged-next change:
                        // `planned_next` keeps describing the failed branch
                        // the pipeline still stages until the replacement
                        // roll SUCCEEDED (`commit_realign` advances it to
                        // the replacement, or drops it when the queue is
                        // exhausted). The record is armed as a decode
                        // failure (`expected_is_broken` + one retry): a
                        // duplicate DecodeFailed of the same branch while
                        // the roll is in flight is remembered, never
                        // discarded — the pipeline emits DecodeFailed once
                        // per branch attach, so a FAILED replacement roll
                        // would otherwise lose the failure fact forever.
                        let prepared = self.prepare_realign(
                            Self::key_of(&current),
                            Some(track.clone()),
                            replacement_song.clone(),
                            RollingChange::ReplaceNext {
                                expected_next: track,
                                replacement,
                            },
                            "decode-failure replacement",
                            true,
                            1,
                        )?;
                        return Some(Ok(prepared));
                    }
                }
                if let Some(pending) = self.pending_skip.as_mut() {
                    if generation == pending.target_generation {
                        if Self::key_of(&pending.next_song) == track {
                            pending.failed_current = Some(track);
                            return None;
                        }
                        if pending.staged_next.as_ref().is_some_and(|song| Self::key_of(song) == track) {
                            pending.failed_staged_next = Some(track);
                            return None;
                        }
                    }
                }
            }
            PipelineEvent::CurrentEos {
                generation,
                current: track,
            } => {
                if let Some(operation) = self.resolve_current_terminal(generation, &track, None).await {
                    return Some(operation);
                }
            }
            PipelineEvent::Handover {
                generation,
                current: track,
            } => {
                let current = self.queue.current_song_info().map(|song| song.queue_item_id);
                if generation == self.generation && current != Some(track.queue_item_id) {
                    let handover_target = if self.planned_next.as_ref().is_some_and(|(song, _)| Self::key_of(song) == track) {
                        // Case 1: The physically staged branch became current.
                        let (song, anchor) = self.planned_next.take().expect("guarded above");
                        Some((song, anchor))
                    } else if self.pending_realign.as_ref().is_some_and(|pending| {
                        pending.generation == self.generation
                            && self.queue.current_song_info().map(|song| song.queue_item_id) == Some(pending.current.queue_item_id)
                            && self.planned_next.as_ref().map(|(song, _)| Self::key_of(song)) == pending.expected_next
                            && pending.desired.as_ref().map(Self::key_of) == Some(track.clone())
                    }) {
                        // Case 2: The desired branch of an unresolved realign
                        // was physically adopted and handed over before the
                        // RealignResult completion was processed. Handover is
                        // authoritative physical evidence that the roll
                        // succeeded.
                        let pending = self.pending_realign.as_ref().expect("guarded above");
                        let song = pending.desired.clone().expect("guarded above");
                        let anchor = self.queue.anchor_after_current();
                        self.planned_next = None;
                        Some((song, anchor))
                    } else {
                        None
                    };

                    let Some((song, anchor)) = handover_target else {
                        // The staged next was replaced (queue realignment) and the
                        // pipeline handed over to the old plan; or an unrelated/stale
                        // track handed over. The queue state must not consume a track
                        // that will never play.
                        tracing::warn!(station_id = %self.station_id, queue_item_id = %track.queue_item_id, "ignoring stale handover after queue realignment");
                        return None;
                    };

                    // The staged/desired branch became current: an in-flight realign
                    // of that branch is superseded — the pipeline no longer
                    // stages it, so its completion must not claim anything
                    // for the newer state. The id-correlation and the
                    // identity checks in `commit_realign` are the backstop;
                    // clearing the record makes the supersession explicit.
                    // The current identity moved to the new track: old decode
                    // exclusions are cleared for the new current.
                    self.staged_link = None;
                    self.pending_realign = None;
                    self.decode_exclusions = None;
                    self.queue.commit_current(&song, anchor).await;
                    self.publish_song_change();
                    let _ = self.push_queue_update().await;

                    if let (Some(current), Some(next_song)) = (self.queue.current_song_info(), self.effective_successor()) {
                        let current_track = self.leveled(current);
                        let next = self.follower(&current_track, next_song.clone());
                        // The Attach is a staged-next physical operation
                        // like any other: two-phase. `planned_next` STAYS
                        // None — the pipeline stages nothing after the
                        // handover — until the attach roll SUCCEEDED
                        // (`commit_realign` advances it to the queue
                        // successor). A failed attach claims nothing, so a
                        // later reload/alignment may attach the successor
                        // again.
                        return self
                            .prepare_realign(
                                current_track.key,
                                None,
                                Some(next_song),
                                RollingChange::Attach(next),
                                "handover attach",
                                false,
                                0,
                            )
                            .map(Ok);
                    }
                }
            }
            PipelineEvent::FatalPipeline { pipeline_epoch, message } => {
                let is_current_epoch = pipeline_epoch == self.pipeline_epoch;
                let is_pending_start = self.pending_play.is_some() || self.pending_resume.is_some();
                if is_current_epoch && (self.state != PipelineState::Stopped || is_pending_start) {
                    tracing::error!(
                        station_id = %self.station_id,
                        pipeline_epoch,
                        %message,
                        "fatal GStreamer pipeline failure; tearing the pipeline down"
                    );
                    let was_paused = self.state == PipelineState::Paused;
                    if let Some(pending) = &mut self.pending_skip {
                        pending.is_interrupted = true;
                    }
                    let operation = self.stop();
                    if was_paused {
                        // Stays silent. The next play starts from `Stopped`.
                        self.publish_state();
                    } else {
                        self.schedule_retry(message);
                    }
                    return Some(Ok(PreparedOperation {
                        operation,
                        attempt_id: None,
                        realign_id: None,
                        play_attempt_id: None,
                    }));
                } else {
                    tracing::debug!(
                        station_id = %self.station_id,
                        pipeline_epoch,
                        current_epoch = self.pipeline_epoch,
                        state = ?self.state,
                        %message,
                        "stale fatal pipeline event ignored"
                    );
                }
            }
            #[cfg(test)]
            PipelineEvent::TestBarrier(_) => return None,
        }
        None
    }

    /// `failure` tells why the track cannot be decoded, unless it is over.
    async fn resolve_current_terminal(
        &mut self,
        generation: u64,
        track: &TrackKey,
        failure: Option<String>,
    ) -> Option<Result<PreparedOperation, PipelineError>> {
        // A downstream output failure can emit a fatal backbone error,
        // followed by secondary "streaming stopped" errors from the media
        // source. Once stopped, those late events must not consume a valid
        // current song (or mark it broken): the next Play needs to retry it.
        if self.state == PipelineState::Stopped
            && self.pending_play.is_none()
            && self.pending_resume.is_none()
            && self.pending_skip.is_none()
        {
            return None;
        }
        let current = self.queue.current_song_info().map(|song| song.queue_item_id);
        if generation == self.generation && current == Some(track.queue_item_id) {
            // The event-driven skip gets the same two-phase treatment as a
            // manual one; the terminal condition is remembered so a failed
            // replacement retries it (bounded) instead of stranding the
            // station on the ended track.
            self.deferred_terminal = Some(DeferredTerminal {
                generation,
                track: track.clone(),
                failure: failure.clone(),
                retries_left: 1,
            });
            if self.pending_skip.is_some() {
                // A skip for this identity is already in flight: the terminal
                // event is deferred until that skip resolves. Dropping it
                // here would strand the station at end-of-track if the
                // in-flight skip fails — the deferred event is what re-triggers
                // the progression then.
                return None;
            }
            Some(self.advance(failure).await)
        } else {
            None
        }
    }

    /// Playback broke down or did not start: tries again after a while, for as
    /// long as it takes. The state is `Stopped`.
    fn schedule_retry(&mut self, error: String) {
        self.schedule_retry_of(self.current_item(), error);
    }

    /// The same after a start failed.
    fn retry_start(&mut self, error: &PipelineError) {
        if matches!(error, PipelineError::Initialization(_)) {
            // Without a pipeline that says nothing about the item.
            self.schedule_retry_of(None, error.to_string());
        } else {
            self.schedule_retry(error.to_string());
        }
    }

    fn current_item(&self) -> Option<uuid::Uuid> {
        self.queue.current_song_info().map(|song| song.queue_item_id)
    }

    /// `item` is what may be the reason.
    fn schedule_retry_of(&mut self, item: Option<uuid::Uuid>, error: String) {
        let now = Instant::now();
        let failure = if self.follower_failed() {
            // A start takes the item behind the current one along, and fails
            // with it. That says nothing against this one.
            self.recovery.failed_behind(now)
        } else {
            self.recovery.failed(now, item)
        };
        self.check_files();
        self.idle = false;
        tracing::warn!(station_id = %self.station_id, %error, retry_in = ?failure.delay, "playback failed; it will be started again");
        if failure.is_new {
            self.events.publish(EventData::PlaybackFailed {
                error,
                retry_in: failure.delay.as_secs(),
            });
        }
        self.publish_state();
    }

    /// When playback that broke down starts again, see [`Self::retry`].
    pub(crate) fn retry_at(&self) -> Option<Instant> {
        self.recovery.retry_at()
    }

    /// Starts playback again after it broke down, like an idle station whose
    /// queue filled up. The outcome goes to [`Self::on_resume_result`]. Without
    /// songs the station is idle from now on. A known item is started without
    /// asking the database, which may be the next thing that is down.
    pub(crate) async fn retry(&mut self) -> Option<(PipelineOperation, u64)> {
        if self.pending_skip.is_some() {
            // Decides what comes next, and is about to be answered.
            self.recovery.postpone(Instant::now());
            return None;
        }
        self.recovery.interrupted(Instant::now());
        self.idle = true;
        self.pass_over_failed_item().await;
        if self.queue.current_song_info().is_some() {
            return Some(self.begin_resume());
        }
        let resumed = self.resume_from_idle().await;
        if resumed.is_none() {
            self.publish_state();
        }
        resumed
    }

    /// The item that was on air for two failures in a row, that cannot be
    /// decoded or whose file does not answer gets no further chance, so that one
    /// bad file cannot hold the station. When the storage is to blame, the queue
    /// waits for it instead.
    async fn pass_over_failed_item(&mut self) {
        let failed = self.recovery.take_item_to_pass_over();
        let Some(item) = self.current_item() else {
            return;
        };
        let found = self.files.take(item);
        if found.only_follower_hangs {
            // It is left out from now on, see `effective_successor`.
            tracing::warn!(station_id = %self.station_id, queue_item_id = %item, "the file of the item behind this one does not answer");
            self.recovery.acquit_item(Instant::now());
            return;
        }
        if failed != Some(item) && !found.item_hangs {
            return;
        }
        if !found.is_storage_there {
            tracing::warn!(station_id = %self.station_id, queue_item_id = %item, "no file of the next items can be read; waiting for the storage");
            return;
        }
        tracing::warn!(station_id = %self.station_id, queue_item_id = %item, "this item cannot be played; going on with the next one");
        self.leave_current().await;
        while self.effective_successor().is_some() && self.queue.current_song_info().is_some_and(|song| self.files.hangs(&song.file_path)) {
            self.leave_current().await;
        }
        let _ = self.push_queue_update().await;
    }

    /// The current item cannot be decoded. The next start passes it over,
    /// unless the storage is to blame.
    fn give_up_current(&mut self) {
        if let Some(song) = self.queue.current_song_info() {
            self.recovery.give_up(song.queue_item_id);
            self.check_files();
        }
    }

    /// Begins to find out which file is to blame for a failure, if any. Known by
    /// the next start, if the storage answers at all.
    fn check_files(&mut self) {
        /// Of the upcoming items.
        const CHECKED: usize = 3;
        let Some(current) = self.queue.current_song_info() else {
            return;
        };
        let file = |song: SongInfo| PathBuf::from(song.file_path);
        // Speech and jingles lie elsewhere, so they say nothing about the storage
        // of the songs.
        let is_song = current.kind.is_song();
        let neighbours = self.upcoming().filter(|item| !is_song || item.kind.is_song());
        self.files.begin(Suspects {
            item: current.queue_item_id,
            neighbours: neighbours.take(CHECKED).map(file).collect(),
            follower: self.effective_successor().map(file),
            file: file(current),
        });
    }

    /// The current item has ended or cannot be decoded, and nothing could be
    /// started behind it, for example because the storage is gone. Goes on
    /// once that works, unless the station is paused.
    async fn break_down(&mut self, error: String) -> PipelineOperation {
        let goes_on = self.is_meant_to_play();
        let was_heard = self.current_failure().is_none();
        let operation = self.stop();
        self.generation += 1;
        if was_heard {
            self.leave_current().await;
        } else {
            self.give_up_current();
        }
        if goes_on {
            self.schedule_retry(error);
        } else {
            self.publish_state();
        }
        let _ = self.push_queue_update().await;
        operation
    }

    /// Moves on to the next item, while nothing plays. Works on what is known
    /// of the queue when the database is not available.
    async fn leave_current(&self) {
        self.queue.finish_current().await;
        self.queue.reselect_current();
    }

    /// Playback has started or goes on.
    fn set_playing(&mut self) {
        self.state = PipelineState::Playing;
        if self.recovery.playing(Instant::now()) {
            self.events.publish(EventData::PlaybackRecovered {});
        }
    }

    fn publish_state(&self) {
        let _ = self.status_tx.send(self.state_event(false, 0));
    }

    /// Whether playback broke down and is started again without anybody's help.
    fn is_recovering(&self) -> bool {
        self.recovery.is_waiting() || self.recovery.is_down() && self.is_starting()
    }

    fn is_starting(&self) -> bool {
        self.pending_play.is_some() || self.pending_resume.is_some()
    }

    /// Whether the station plays, or will as soon as it can. False after a
    /// pause and after a stop.
    fn is_meant_to_play(&self) -> bool {
        self.state == PipelineState::Playing
            || self.idle
            || self.recovery.is_waiting()
            || self.is_starting()
            || self.pending_skip.as_ref().is_some_and(|pending| pending.is_play_resume)
    }

    fn key_of(song: &SongInfo) -> TrackKey {
        TrackKey {
            queue_item_id: song.queue_item_id,
            song_id: song.song_id,
        }
    }

    /// The track at the loudness of the station, as the pipeline gets it.
    fn leveled(&self, song: SongInfo) -> PipelineTrack {
        PipelineTrack {
            gain: self.playback.loudness.gain(song.loudness, song.true_peak_db),
            ..Self::track(song)
        }
    }

    pub(crate) fn track(song: SongInfo) -> PipelineTrack {
        PipelineTrack {
            key: TrackKey {
                queue_item_id: song.queue_item_id,
                song_id: song.song_id,
            },
            metadata: song.show_title.then_some(TrackMetadata {
                title: song.title,
                artist: song.artist,
            }),
            path: PathBuf::from(song.file_path),
            cue_in: Duration::from_secs_f64(song.cue_in.max(0.0)),
            cue_out: Duration::from_secs_f64(song.cue_out.max(0.0)),
            cross_start_next: Duration::from_secs_f64(song.cross_start_next.max(0.0)),
            analyzed: song.analyzed,
            kind: song.kind,
            gain: Gain::NONE,
            wait: Duration::ZERO,
            keep: song.keep_in_recordings,
        }
    }

    /// What the pipeline gets to play `song` behind `current`.
    fn follower(&self, current: &PipelineTrack, song: SongInfo) -> PlannedNext {
        let track = PipelineTrack {
            wait: self.queue.wait_between(current.key.queue_item_id, song.queue_item_id),
            ..self.leveled(song)
        };
        let transition = super::pipeline::TransitionPlanner::plan(self.playback.transition, current, Some(&track));
        PlannedNext { track, transition }
    }

    /// How `next` should follow the current item, by the queue and the settings
    /// as they are now.
    fn link_to(&self, next: Option<&SongInfo>) -> Option<Link> {
        let next = next?;
        let current = self.leveled(self.queue.current_song_info()?);
        Some(Link::of(&self.follower(&current, next.clone())))
    }

    fn replace_current(&mut self, mode: ReplaceMode) -> PipelineOperation {
        let Some(current) = self.queue.current_song_info() else {
            self.state = PipelineState::Stopped;
            return PipelineOperation::Stop;
        };
        if matches!(mode, ReplaceMode::InitialReplaceFromStopped) {
            self.queue.silence_aired_bridges();
        }
        let current_track = self.leveled(current);
        let anchor = self.queue.anchor_after_current();
        self.generation += 1;
        // The start before may have failed because of these.
        let excluded = self.decode_exclusions.take();
        self.decode_exclusions = excluded
            .filter(|excluded| excluded.current == current_track.key)
            .map(|excluded| DecodeExclusions {
                generation: self.generation,
                ..excluded
            });
        let next_song = self.effective_successor();
        self.planned_next = next_song.as_ref().map(|song| (song.clone(), anchor));
        let next = next_song.map(|song| self.follower(&current_track, song));
        self.staged_link = next.as_ref().map(Link::of);
        self.pending_realign = None;
        if matches!(mode, ReplaceMode::InitialReplaceFromStopped) {
            self.pipeline_epoch = self.pipeline_epoch.wrapping_add(1).max(1);
        }
        PipelineOperation::Replace(Box::new(PairPlan {
            mode,
            generation: self.generation,
            pipeline_epoch: self.pipeline_epoch,
            fade_out: Duration::ZERO,
            current: current_track,
            next,
        }))
    }

    pub(crate) async fn play(&mut self) -> Result<PreparedOperation, PipelineError> {
        // A manual play is a newer playback decision: any in-flight
        // automatic resume must not be able to overwrite it later.
        self.pending_resume = None;
        if self.state == PipelineState::Stopped {
            if self.pending_play.is_some() {
                return Err(PipelineError::Pipeline("a play is already in progress".into()));
            }
            if self.pending_skip.is_some() {
                return Err(PipelineError::Pipeline("a skip is already in progress".into()));
            }
            self.recovery.interrupted(Instant::now());
            self.pass_over_failed_item().await;
            Ok(self.start().await)
        } else {
            self.idle = false;
            if let Some(prepared) = self.retry_deferred_terminal().await? {
                match self.pending_skip.as_mut() {
                    Some(pending) => pending.is_play_resume = true,
                    // Nothing is left to play, so it waits for songs.
                    None => self.idle = true,
                }
                return Ok(prepared);
            }
            self.set_playing();
            Ok(PreparedOperation {
                operation: PipelineOperation::SetPlaying(true),
                attempt_id: None,
                realign_id: None,
                play_attempt_id: None,
            })
        }
    }

    /// Prepares an initial play of the current item, or of the first one that
    /// AutoDJ adds. The state is `Stopped`, with nothing in flight.
    async fn start(&mut self) -> PreparedOperation {
        self.last_failed_play = None;
        self.resolved_play_success = None;
        self.pending_play_resolved_by_skip = None;
        if self.queue.current_song_info().is_none() {
            // An empty queue is not immediately terminal: Auto DJ /
            // schedule fill may have rows to add. Give it a chance and
            // reload from the DB before falling back to Stopped; only a
            // failing fill is retried, bounded, so a transient DB error
            // cannot leave the station dead.
            let mut attempts = 0u32;
            loop {
                let ran = self.queue.refill().await;
                self.queue.reload_from_db().await;
                if self.queue.current_song_info().is_some() || ran || attempts >= 2 {
                    break;
                }
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(250 * u64::from(attempts))).await;
            }
            if self.queue.current_song_info().is_none() {
                self.idle = true;
                return PreparedOperation {
                    operation: PipelineOperation::Stop,
                    attempt_id: None,
                    realign_id: None,
                    play_attempt_id: None,
                };
            }
            let _ = self.push_queue_update().await;
        } else {
            // The queue may hold fewer upcoming songs than the configured
            // AutoDJ songs_ahead minimum (e.g. songs were removed while
            // the station was stopped). Top the database queue up before
            // starting; the fill is count-based and no-ops when nothing
            // is missing. Reload before staging the pair so a newly
            // filled successor is ready for the first handover too.
            if self.queue.refill().await {
                self.queue.reload_from_db().await;
            }
            let _ = self.push_queue_update().await;
        }
        let operation = self.replace_current(ReplaceMode::InitialReplaceFromStopped);
        self.idle = false;
        self.play_attempt_seq = self.play_attempt_seq.wrapping_add(1).max(1);
        let attempt_id = self.play_attempt_seq;
        self.pending_play = Some(attempt_id);
        PreparedOperation {
            operation,
            attempt_id: None,
            realign_id: None,
            play_attempt_id: Some(attempt_id),
        }
    }

    pub(crate) fn pause(&mut self) -> PipelineOperation {
        // A manual pause is a newer playback decision: it ends the auto-idle
        // state (no future idle tick may start playback), invalidates any
        // in-flight automatic resume, and a stale completion must not flip
        // the station back to Playing.
        self.idle = false;
        // Broke down, waits for songs, or never played.
        let is_empty = self.state == PipelineState::Stopped && !self.is_starting();
        let play = self.pending_play.take().map(Start::Play);
        if let Some(start) = self.pending_resume.take().map(Start::Resume).or(play) {
            self.paused_start = Some(start);
        }
        self.last_failed_play = None;
        self.resolved_play_success = None;
        self.pending_play_resolved_by_skip = None;
        if let Some(pending) = self.pending_skip.as_mut() {
            pending.resolving_play_attempt = None;
            pending.is_play_resume = false;
        }
        self.recovery.interrupted(Instant::now());
        if is_empty {
            // The pipeline holds nothing that could go on. Stays `Stopped`, so
            // that the next play starts it.
            return PipelineOperation::Stop;
        }
        self.state = PipelineState::Paused;
        PipelineOperation::SetPlaying(false)
    }

    pub(crate) fn stop(&mut self) -> PipelineOperation {
        // A stop is a newer playback decision than anything in flight.
        self.recovery.interrupted(Instant::now());
        self.idle = false;
        self.pending_resume = None;
        self.paused_start = None;
        self.pending_play = None;
        self.last_failed_play = None;
        self.resolved_play_success = None;
        self.pending_play_resolved_by_skip = None;
        if let Some(pending) = self.pending_skip.as_mut() {
            pending.resolving_play_attempt = None;
            pending.is_play_resume = false;
        }
        self.decode_exclusions = None;
        self.deferred_terminal = None;
        self.pending_realign = None;
        self.planned_next = None;
        self.staged_link = None;
        self.files.forget();
        self.state = PipelineState::Stopped;
        PipelineOperation::Stop
    }
    pub(crate) fn idle(&self) -> bool {
        self.idle
    }

    pub(crate) fn pending_resume_attempt(&self) -> Option<u64> {
        self.pending_resume
    }

    #[cfg(test)]
    pub(crate) fn state(&self) -> PipelineState {
        self.state
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Periodic auto-resume hook for a station that stopped because its
    /// queue drained (idle), never after a manual stop. Asks AutoDJ /
    /// schedule fill for new content and, once the queue holds a current
    /// song again, starts playback exactly like an initial play(). Returns
    /// no operation while the queue stays empty or while an automatic
    /// resume is already in flight, so the runtime keeps polling on the
    /// next tick without touching the stopped pipeline.
    ///
    /// The controller state is NOT advanced here: the caller (runtime)
    /// submits the replace to the pipeline executor and reports the outcome
    /// back through `on_resume_result`, which has a failed one repeated. The
    /// returned attempt id correlates the completion with this exact
    /// attempt; a newer user decision (play/pause/stop) invalidates it.
    pub(crate) async fn resume_from_idle(&mut self) -> Option<(PipelineOperation, u64)> {
        if !self.idle || self.pending_resume.is_some() || self.pending_skip.is_some() {
            return None;
        }
        self.pending_play = None;
        self.pass_over_failed_item().await;
        self.queue.refill().await;
        self.queue.reload_from_db().await;
        if self.recovery.is_down() && self.queue.current_song_info().is_none() {
            // The database may be down as well.
            self.queue.reselect_current();
        }
        self.queue.current_song_info()?;
        let _ = self.push_queue_update().await;
        Some(self.begin_resume())
    }

    fn begin_resume(&mut self) -> (PipelineOperation, u64) {
        self.resume_attempt_seq = self.resume_attempt_seq.wrapping_add(1).max(1);
        let attempt_id = self.resume_attempt_seq;
        self.pending_resume = Some(attempt_id);
        (self.replace_current(ReplaceMode::InitialReplaceFromStopped), attempt_id)
    }

    /// Outcome of an automatic resume, reported by the pipeline executor
    /// after the replace ran. Only the outcome of the current
    /// attempt is applied: a stale completion (a newer user decision or a
    /// newer resume attempt superseded it) must never touch `idle`, `state`,
    /// or the user's decision. Success moves the controller to `Playing`; a
    /// failure is one of the playback and is tried again like any other.
    pub(crate) fn on_resume_result(&mut self, attempt_id: u64, result: Result<(), PipelineError>) {
        if self.pending_resume != Some(attempt_id) {
            self.on_paused_start(Start::Resume(attempt_id), &result);
            return;
        }
        self.pending_resume = None;
        match result {
            Ok(()) => {
                self.idle = false;
                self.set_playing();
                self.publish_song_change();
            }
            Err(error) => {
                self.state = PipelineState::Stopped;
                self.retry_start(&error);
            }
        }
    }

    /// Outcome of a start during which the station was paused. After a failure
    /// there was nothing to pause, and nothing can go on after the pause.
    fn on_paused_start(&mut self, start: Start, result: &Result<(), PipelineError>) {
        if self.paused_start != Some(start) {
            return;
        }
        self.paused_start = None;
        let Err(error) = result else { return };
        let was_playing = self.state == PipelineState::Playing;
        self.state = PipelineState::Stopped;
        if was_playing {
            // The pause is over already.
            self.retry_start(error);
        }
    }

    async fn stop_after_current(&mut self) -> PipelineOperation {
        let goes_on = self.is_meant_to_play();
        self.queue.finish_current().await;
        let operation = self.stop();
        self.generation += 1;
        // Not a manual stop, so the runtime may auto-resume later, unless the
        // user has paused the station.
        self.idle = goes_on;
        // No StatusEvent is pushed anywhere else on this path; without this
        // the panel live feed keeps the last playing state forever and shows
        // an exhausted station as still broadcasting.
        let _ = self.status_tx.send(self.state_event(false, 0));
        operation
    }

    pub(crate) fn held(&self) -> bool {
        self.held.is_some()
    }

    /// A DJ takes over. Whatever was heard, or was about to be skipped,
    /// counts as finished; an item whose start is still in flight was not
    /// heard and plays after the show. Every completion that is still
    /// outstanding finds its attempt gone.
    ///
    /// The returned stop must run after all operations submitted before.
    pub(crate) async fn hold(&mut self) -> PipelineOperation {
        if self.held.is_some() {
            return PipelineOperation::Stop;
        }
        self.held = Some(self.is_meant_to_play());
        let pending_skip = self.pending_skip.take();
        if self.state != PipelineState::Stopped || pending_skip.is_some() {
            self.queue.finish_current().await;
        }
        let operation = self.stop();
        self.generation += 1;
        self.queue.refill().await;
        // Also moves the queue on to the item that plays after the show.
        self.queue.reload_from_db().await;
        let _ = self.status_tx.send(self.state_event(false, 0));
        let _ = self.push_queue_update().await;
        if let Some(response) = pending_skip.and_then(|pending| pending.response) {
            let _ = response.send(Ok(()));
        }
        operation
    }

    /// The DJ left. Continues like an idle station whose queue filled up, so
    /// a failed start is retried and an empty queue is waited for. `None`
    /// when there is nothing to start now.
    pub(crate) async fn release(&mut self) -> Option<(PipelineOperation, u64)> {
        self.idle = self.held.take()?;
        self.resume_from_idle().await
    }

    pub(crate) async fn skip(&mut self) -> Result<PreparedOperation, PipelineError> {
        self.advance(None).await
    }

    /// Goes on with the next item. `failure` tells why the current one cannot
    /// be decoded, if that is the reason. It keeps its turn then when nothing
    /// can follow it.
    async fn advance(&mut self, failure: Option<String>) -> Result<PreparedOperation, PipelineError> {
        // Skips are single-flight: while one replacement is in flight the
        // next skip is refused rather than prepared against pre-commit state
        // — its plan would be stale the moment the first replace adopts the
        // new identity, so the executor would reject it and the commit would
        // never happen. The loop stays responsive (the refusal is immediate),
        // and the manual caller is answered without touching the pipeline.
        if self.pending_skip.is_some() {
            return Err(PipelineError::Pipeline("a skip is already in progress".into()));
        }
        if self.recovery.is_waiting() {
            // Nothing plays that could be replaced, and the next item need not
            // wait for the attempt to restore this one.
            self.recovery.interrupted(Instant::now());
            self.recovery.take_item_to_pass_over();
            self.leave_current().await;
            let prepared = self.start().await;
            if prepared.play_attempt_id.is_none() {
                self.publish_state();
            }
            return Ok(prepared);
        }
        let Some(current) = self.queue.current_song_info() else {
            return Ok(PreparedOperation {
                operation: self.stop_after_current().await,
                attempt_id: None,
                realign_id: None,
                play_attempt_id: None,
            });
        };
        let mut next = self.effective_successor();
        if next.is_none() {
            // The in-memory queue can lag behind the database: Auto DJ refills
            // (triggered manually or by a schedule) insert rows without the
            // live streamer reloading. Retry once against the DB before
            // treating the queue as exhausted.
            self.queue.reload_from_db().await;
            next = self.effective_successor();
        }
        if next.is_none() {
            // The queue is exhausted in the DB too. Give Auto DJ / schedule
            // fill a chance to add successors before stopping. A clean no-op
            // (Auto DJ disabled, nothing to pick) stops immediately; only a
            // failing fill is retried, a bounded number of times, so a
            // transient DB error cannot kill the radio for good.
            let mut attempts = 0u32;
            loop {
                let ran = self.queue.refill().await;
                self.queue.reload_from_db().await;
                next = self.effective_successor();
                if next.is_some() || ran || attempts >= 2 {
                    break;
                }
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(250 * u64::from(attempts))).await;
            }
        }
        let Some(next) = next else {
            // Exhausted queue: a plain stop, no skip attempt is prepared —
            // the operation carries no attempt id and the runtime submits
            // it without a skip completion (answering the caller directly).
            return Ok(PreparedOperation {
                operation: match failure {
                    Some(error) => self.break_down(error).await,
                    None => self.stop_after_current().await,
                },
                attempt_id: None,
                realign_id: None,
                play_attempt_id: None,
            });
        };
        let next_key = TrackKey {
            queue_item_id: next.queue_item_id,
            song_id: next.song_id,
        };
        // Two-phase skip: prepare the replacement WITHOUT committing the
        // logical state. The queue/DB cursor, the generation, `planned_next`
        // and the SongChange are only advanced once the pipeline replacement
        // succeeded (`commit_skip`): a failed Replace must leave the station
        // on the old track/generation while the pipeline keeps playing it —
        // committing first would desynchronize the controller from the
        // actually active pipeline, and terminal events guarded by the old
        // identity would then be rejected as stale. The generation the plan
        // carries is reserved (`self.generation + 1`) without being committed
        // into controller state; only `commit_skip` adopts it.
        let anchor = self.queue.anchor_after_current();
        let next_track = self.leveled(next.clone());
        let staged_song = self.queue.successor_after(&next_key);
        let next_staged = staged_song.clone().map(|successor| self.follower(&next_track, successor));
        let staged_link = next_staged.as_ref().map(Link::of);
        self.skip_attempt_seq = self.skip_attempt_seq.wrapping_add(1).max(1);
        let attempt_id = self.skip_attempt_seq;
        let resolving_play_attempt = self.pending_play;
        let target_generation = self.generation + 1;
        self.pending_skip = Some(PendingSkip {
            attempt_id,
            target_generation,
            next_song: next,
            anchor,
            staged_next: staged_song,
            staged_link,
            response: None,
            resolving_play_attempt,
            failed_current: None,
            failed_staged_next: None,
            is_play_resume: false,
            is_interrupted: false,
        });
        // An in-flight realign roll of an earlier commit stays in place: its
        // roll was already submitted to the sequential executor, and its
        // completion claims the replacement only while the identity it was
        // built for still holds (generation/current/planned-next checks in
        // `commit_realign`). This new replace supersedes it logically — the
        // pipeline will rebuild the staged branch — and the late completion
        // is dropped by those checks, never by guessing.
        Ok(PreparedOperation {
            operation: PipelineOperation::Replace(Box::new(PairPlan {
                mode: ReplaceMode::ActiveReplace {
                    expected_generation: self.generation,
                    expected_current: Self::key_of(&current),
                },
                generation: self.generation + 1,
                pipeline_epoch: self.pipeline_epoch,
                fade_out: Duration::ZERO,
                current: next_track,
                next: next_staged,
            })),
            attempt_id: Some(attempt_id),
            realign_id: None,
            play_attempt_id: None,
        })
    }

    /// Like [`Self::skip`], but the song on air fades out first.
    pub(crate) async fn skip_with_fade(&mut self) -> Result<PreparedOperation, PipelineError> {
        let mut prepared = self.skip().await?;
        if let PipelineOperation::Replace(plan) = &mut prepared.operation {
            plan.fade_out = self.playback.transition.fade_out();
        }
        Ok(prepared)
    }

    /// The attempt id of the skip whose pipeline replacement is currently
    /// in flight, if any (test visibility; the runtime no longer needs it —
    /// completions are bound explicitly at the skip preparation site).
    #[cfg(test)]
    pub(crate) fn pending_skip(&self) -> Option<u64> {
        self.pending_skip.as_ref().map(|pending| pending.attempt_id)
    }

    #[cfg(test)]
    pub(crate) fn pending_skip_failures(&self) -> Option<(Option<TrackKey>, Option<TrackKey>)> {
        self.pending_skip
            .as_ref()
            .map(|p| (p.failed_current.clone(), p.failed_staged_next.clone()))
    }

    /// The branch the controller currently believes the pipeline stages
    /// next. Tests assert the two-phase invariant around realign rolls.
    #[cfg(test)]
    pub(crate) fn planned_next(&self) -> Option<TrackKey> {
        self.planned_next.as_ref().map(|(song, _)| Self::key_of(song))
    }

    /// The id of the in-flight realign roll of the most recent skip commit,
    /// if any (test visibility).
    #[cfg(test)]
    pub(crate) fn pending_realign(&self) -> Option<u64> {
        self.pending_realign.as_ref().map(|pending| pending.id)
    }
    #[cfg(test)]
    pub(crate) fn pending_skip_target(&self) -> Option<TrackKey> {
        self.pending_skip.as_ref().map(|p| Self::key_of(&p.next_song))
    }
    #[cfg(test)]
    pub(crate) fn has_deferred_terminal(&self) -> bool {
        self.deferred_terminal.is_some()
    }
    #[cfg(test)]
    pub(crate) fn deferred_terminal_info(&self) -> Option<(u64, TrackKey, u8)> {
        self.deferred_terminal
            .as_ref()
            .map(|d| (d.generation, d.track.clone(), d.retries_left))
    }

    #[cfg(test)]
    pub(crate) fn has_decode_exclusions(&self) -> bool {
        self.decode_exclusions.as_ref().is_some_and(|e| !e.tracks.is_empty())
    }

    /// Holds the manual caller's response while the prepared skip is in
    /// flight; the runtime answers it only after the commit (or abandon)
    /// ran.
    pub(crate) fn attach_skip_response(&mut self, attempt_id: u64, response: oneshot::Sender<Result<(), PipelineError>>) {
        if let Some(pending) = self.pending_skip.as_mut() {
            if pending.attempt_id == attempt_id {
                pending.response = Some(response);
            }
        }
    }

    /// Takes the manual caller's response iff `attempt_id` is still the
    /// pending attempt — a stale completion must never answer (or steal the
    /// response of) a newer request.
    pub(crate) fn take_skip_response(&mut self, attempt_id: u64) -> Option<oneshot::Sender<Result<(), PipelineError>>> {
        let pending = self.pending_skip.as_mut()?;
        if pending.attempt_id != attempt_id {
            return None;
        }
        pending.response.take()
    }

    /// Commits the prepared initial play after the pipeline executor ran its
    /// replacement. Only the outcome of the CURRENT attempt is applied. On
    /// success the controller state moves to `Playing` (unless a newer decision
    /// changed it); on failure the controller remains `Stopped` so a subsequent
    /// play attempt can retry `InitialReplaceFromStopped`.
    pub(crate) fn commit_play(&mut self, attempt_id: u64, result: &Result<(), PipelineError>) -> bool {
        if self.pending_play != Some(attempt_id) {
            self.on_paused_start(Start::Play(attempt_id), result);
            return false;
        }
        self.pending_play = None;
        let was_resolved_by_skip = self.pending_play_resolved_by_skip == Some(attempt_id);
        self.pending_play_resolved_by_skip = None;
        match result {
            Ok(()) => {
                self.idle = false;
                self.last_failed_play = None;
                self.resolved_play_success = if was_resolved_by_skip { None } else { Some(attempt_id) };
                self.set_playing();
                // A fresh initial replace starts the track from the
                // beginning: announce it so live panels resync their clocks
                // instead of ticking on from a stale pre-start timestamp.
                self.publish_song_change();
            }
            Err(error) => {
                tracing::warn!(station_id = %self.station_id, %error, "initial play replace failed; controller remains stopped");
                self.idle = false;
                self.resolved_play_success = None;
                if !was_resolved_by_skip {
                    self.last_failed_play = Some(attempt_id);
                } else {
                    self.last_failed_play = None;
                }
                self.state = PipelineState::Stopped;
                self.retry_start(error);
            }
        }
        true
    }

    /// The attempt id of the initial play whose pipeline replacement is
    /// currently in flight, if any (test visibility).
    #[cfg(test)]
    pub(crate) fn pending_play(&self) -> Option<u64> {
        self.pending_play
    }

    /// Commits (or abandons) the prepared skip after the pipeline executor
    /// ran its replacement. Only the outcome of the CURRENT attempt is
    /// applied — the correlation happens BEFORE any state is consumed, so a
    /// completion for an attempt a newer decision superseded leaves the
    /// pending attempt fully intact. On success the queue/DB cursor, the
    /// generation, `planned_next` and the SongChange are advanced exactly
    /// once, and the returned operation (if any) explicitly re-synchronizes
    /// the pipeline with a queue successor that the commit's refill/reload
    /// changed; on failure everything stays on the old track/generation so
    /// the still-playing pipeline and the controller remain coherent, and a
    /// deferred terminal event is re-resolved (bounded), or else a staged
    /// next is aligned with what changed meanwhile. Returns whether
    /// the attempt was applied and the follow-up pipeline operation.
    pub(crate) async fn commit_skip(&mut self, attempt_id: u64, result: &Result<(), PipelineError>) -> (bool, SkipFollowup) {
        // Correlation before the take: a stale completion must not destroy
        // the newer pending attempt.
        let Some(pending) = self.pending_skip.as_ref() else {
            return (false, SkipFollowup::None);
        };
        if pending.attempt_id != attempt_id {
            return (false, SkipFollowup::None);
        }
        let pending = self.pending_skip.take().expect("attempt id matched above");
        match result {
            Ok(()) => {
                // The physical Replace succeeded: the pipeline plays
                // `pending.next_song`. `commit_current` ALWAYS advances the
                // in-memory current to that song (the logical current must
                // represent what the pipeline actually plays) — the outcome
                // only says how the database side went:
                // - Applied: cursor (and refill) persisted;
                // - Deferred: persistence failed, the dirty cursor retries
                //   it on the next queue reload;
                // - Missing: a reload removed the song from the queue while
                //   the Replace was in flight; the current is represented as
                //   a phantom (the documented convention for a current that
                //   vanished while playing) until a handover commits a queue
                //   member.
                // None of the three is a "no-op" — the pipeline adopted the
                // song, so claiming anything else would split the controller
                // from the physical pipeline.
                let outcome = self.queue.commit_current(&pending.next_song, pending.anchor).await;
                let outcome_successor = match &outcome {
                    super::queue_manager::CommitOutcome::Applied { successor }
                    | super::queue_manager::CommitOutcome::Deferred { successor }
                    | super::queue_manager::CommitOutcome::Missing { successor } => {
                        if matches!(outcome, super::queue_manager::CommitOutcome::Deferred { .. }) {
                            tracing::warn!(station_id = %self.station_id, "skip commit deferred the queue cursor persistence; it retries on the next queue reload");
                        } else if matches!(outcome, super::queue_manager::CommitOutcome::Missing { .. }) {
                            tracing::warn!(station_id = %self.station_id, queue_item_id = %pending.next_song.queue_item_id, "the skip target vanished from the queue while the replace was in flight; representing it as the logical current until a handover commits a queue member");
                        }
                        successor.clone()
                    }
                };
                // Identity-change bookkeeping formerly done by
                // `replace_current` at command time — now only after the
                // pipeline actually adopted the new track.
                self.generation += 1;
                self.decode_exclusions = None;
                self.pending_realign = None;
                self.idle = false;
                let is_stopped = self.state == PipelineState::Stopped;
                if !is_stopped {
                    if let Some(ref failed_next) = pending.failed_staged_next {
                        self.record_decode_exclusion(failed_next.clone());
                    }
                }
                if pending.is_play_resume && !is_stopped {
                    self.set_playing();
                }
                if let Some(play_id) = pending.resolving_play_attempt {
                    if self.resolved_play_success == Some(play_id) {
                        self.resolved_play_success = None;
                        self.pending_play_resolved_by_skip = None;
                        self.set_playing();
                    } else if self.last_failed_play == Some(play_id) {
                        self.last_failed_play = None;
                        self.pending_play_resolved_by_skip = None;
                    } else if self.pending_play == Some(play_id) {
                        // Play has not completed yet: outcome is unknown!
                        // Defer setting playback state until commit_play arrives;
                        // station remains Stopped on the new track.
                        self.pending_play_resolved_by_skip = Some(play_id);
                    }
                } else {
                    self.last_failed_play = None;
                    self.resolved_play_success = None;
                    self.pending_play_resolved_by_skip = None;
                }

                let desired_successor = if !is_stopped && pending.failed_staged_next.is_some() {
                    self.effective_successor()
                } else {
                    outcome_successor
                };

                let anchor = self.queue.anchor_after_current();

                // The identity moved on: any deferred terminal event of the
                // old identity is stale.
                self.deferred_terminal = None;
                if !is_stopped {
                    if let Some(failed_track) = pending.failed_current {
                        self.deferred_terminal = Some(DeferredTerminal {
                            generation: self.generation,
                            track: failed_track,
                            failure: Some("the item cannot be decoded".into()),
                            retries_left: 1,
                        });
                        if self.state == PipelineState::Playing {
                            self.publish_song_change();
                            let _ = self.push_queue_update().await;
                            if let Ok(prepared) = self.advance(self.current_failure()).await {
                                return (true, SkipFollowup::Operation(prepared));
                            }
                        }
                    }
                }

                // If no immediate recovery skip replaced the current track,
                // synchronize any queue change or staged-next decode failure
                // into the physical pipeline via a correlated realign roll,
                // but ONLY while the pipeline is active (Playing or Paused).
                // A stopped station must never issue new pipeline operations
                // or create a pending_realign.
                let staged = (pending.staged_next.as_ref().map(Self::key_of), pending.staged_link);
                let desired = (
                    desired_successor.as_ref().map(Self::key_of),
                    self.link_to(desired_successor.as_ref()),
                );
                let realign = if matches!(self.state, PipelineState::Playing | PipelineState::Paused) && desired != staged {
                    let current_track = self.leveled(self.queue.current_song_info().expect("a committed skip has a current track"));
                    let replacement = desired_successor.clone().map(|song| self.follower(&current_track, song));
                    let change = match &pending.staged_next {
                        Some(staged) => RollingChange::ReplaceNext {
                            expected_next: Self::key_of(staged),
                            replacement,
                        },
                        None => RollingChange::Attach(replacement.expect("a realign without a staged next needs a successor")),
                    };
                    let is_decode_failure = pending.failed_staged_next.is_some();
                    tracing::info!(station_id = %self.station_id, "realigning staged next after the skip commit's queue change");
                    self.prepare_realign(
                        current_track.key,
                        pending.staged_next.as_ref().map(Self::key_of),
                        desired_successor.clone(),
                        change,
                        if is_decode_failure {
                            "decode-failure replacement"
                        } else {
                            "skip-commit realign"
                        },
                        is_decode_failure,
                        if is_decode_failure { 1 } else { 0 },
                    )
                    .map(|prepared| (prepared.realign_id.expect("a realign always carries its id"), prepared.operation))
                } else {
                    None
                };

                match &realign {
                    Some(_) => {
                        self.planned_next = pending.staged_next.clone().map(|song| (song, anchor));
                    }
                    None => {
                        if self.state == PipelineState::Stopped {
                            self.planned_next = None;
                        } else {
                            self.planned_next = desired_successor.clone().map(|song| (song, anchor));
                        }
                    }
                }
                self.staged_link = self.planned_next.as_ref().and(pending.staged_link);

                self.publish_song_change();
                let _ = self.push_queue_update().await;

                let followup = realign
                    .map(|(id, operation)| SkipFollowup::Realign { id, operation })
                    .unwrap_or(SkipFollowup::None);
                (true, followup)
            }
            Err(error) => {
                tracing::warn!(station_id = %self.station_id, %error, "skip replacement failed; keeping the current track");
                if let Some(play_id) = pending.resolving_play_attempt {
                    if self.last_failed_play == Some(play_id) {
                        self.last_failed_play = None;
                    }
                } else {
                    self.last_failed_play = None;
                    self.resolved_play_success = None;
                }
                let prepared = if self.state == PipelineState::Playing {
                    match self.retry_deferred_terminal().await {
                        Ok(Some(prepared)) => Some(prepared),
                        // The current item goes on. What changed during the
                        // skip was left to its commit.
                        Ok(None) => self.align_staged(),
                        Err(_) => Some(PreparedOperation {
                            operation: self.break_down(error.to_string()).await,
                            attempt_id: None,
                            realign_id: None,
                            play_attempt_id: None,
                        }),
                    }
                } else {
                    // An automatic start failed because its song cannot be
                    // decoded. The next attempt has to take another one.
                    let starts_again = self.is_meant_to_play();
                    if !pending.is_interrupted && starts_again && self.current_failure().is_some() {
                        self.give_up_current();
                    } else if pending.is_interrupted || starts_again && self.current_ended() {
                        self.leave_current().await;
                    }
                    // An item that is over is not followed by the staged one:
                    // the next play replaces both.
                    if self.current_ended() {
                        None
                    } else {
                        self.align_staged()
                    }
                };
                (true, prepared.map_or(SkipFollowup::None, SkipFollowup::Operation))
            }
        }
    }

    /// Whether a terminal event is still waiting to move on from the current
    /// item.
    fn current_ended(&self) -> bool {
        self.deferred_terminal.as_ref().is_some_and(|deferred| {
            deferred.generation == self.generation
                && self.queue.current_song_info().map(|song| song.queue_item_id) == Some(deferred.track.queue_item_id)
        })
    }

    /// Why the current item cannot be decoded, if a terminal event said so.
    fn current_failure(&self) -> Option<String> {
        let deferred = self.deferred_terminal.as_ref().filter(|_| self.current_ended())?;
        deferred.failure.clone()
    }

    async fn retry_deferred_terminal(&mut self) -> Result<Option<PreparedOperation>, PipelineError> {
        let Some(deferred) = self.deferred_terminal.as_ref() else {
            return Ok(None);
        };
        let retries_left = deferred.retries_left;
        if !self.current_ended() {
            // Truly stale: the logical identity physically changed
            self.deferred_terminal = None;
            return Ok(None);
        }
        if self.pending_skip.is_some() {
            // Identity still matches the terminal condition, but a skip / recovery
            // is already in flight. Do NOT clear deferred_terminal; do NOT permit
            // resuming broken playback with SetPlaying(true).
            return Err(PipelineError::Pipeline(
                "play is refused while skip is in flight for terminal track; wait for skip to commit".into(),
            ));
        }
        if retries_left == 0 {
            tracing::warn!(station_id = %self.station_id, "terminal retry budget exhausted; waiting for the next event or a manual skip");
            return Err(PipelineError::Pipeline(
                "terminal retry budget exhausted; manual skip required".into(),
            ));
        }
        if let Some(deferred) = &mut self.deferred_terminal {
            deferred.retries_left -= 1;
        }
        match self.advance(self.current_failure()).await {
            Ok(prepared) => Ok(Some(prepared)),
            Err(error) => {
                tracing::warn!(station_id = %self.station_id, %error, "terminal retry refused");
                Err(error)
            }
        }
    }

    /// Commits (or abandons) the outcome of a realign roll scheduled by a
    /// skip commit. The correlation happens BEFORE any state is consumed: a
    /// completion for a realign a newer one superseded leaves the newer
    /// record untouched. On success `planned_next` is advanced to the
    /// replacement branch — exactly once — but ONLY while the identity the
    /// roll was built for still describes the controller (same generation,
    /// same queue current) AND the controller still claims the exact staged
    /// branch the roll replaced. A handover of the staged branch (which
    /// clears the pending record and moves the cursor) or a newer skip
    /// commit (new generation / new staged branch) therefore makes a late
    /// completion a no-op: it must never overwrite the newer state. On
    /// failure nothing is claimed: the staged branch stays physically in
    /// the pipeline and `planned_next` keeps describing it. When the
    /// alignment was dirtied by a reload, returns the follow-up realign
    /// (id + operation) that reconciles the branch the pipeline physically
    /// holds after this result with the newest queue successor; `planned_next`
    /// keeps describing that physical branch until the follow-up succeeds.
    pub(crate) fn commit_realign(&mut self, id: u64, result: &Result<(), PipelineError>) -> Option<(u64, PreparedOperation)> {
        // Correlation before the take: a stale completion must not destroy
        // the newer pending realign.
        let pending = self.pending_realign.as_ref()?;
        if pending.id != id {
            return None;
        }
        let pending = self.pending_realign.take().expect("realign id matched above");
        // The completion only applies while the identity the roll was built
        // for still holds. A STALE completion (a newer handover or skip
        // commit moved the generation/current/planned-next) has no authority
        // over the physical state: it must not claim anything AND it must
        // not create follow-up work — its expected_next/desired no longer
        // describe what the pipeline holds.
        let identity_current = self.generation == pending.generation
            && self.queue.current_song_info().map(|song| song.queue_item_id) == Some(pending.current.queue_item_id)
            && self.planned_next.as_ref().map(|(song, _)| Self::key_of(song)) == pending.expected_next;
        if !identity_current {
            tracing::warn!(station_id = %self.station_id, "ignoring stale realign completion");
            return None;
        }
        // The identity still holds, so the physical state after this result
        // is known: the roll either adopted the desired branch (success) or
        // the pipeline still stages the expected branch (failure). Only the
        // former mutates `planned_next`.
        let physical_next = match result {
            Ok(()) => {
                let anchor = self.queue.anchor_after_current();
                self.planned_next = pending.desired.clone().map(|song| (song, anchor));
                self.staged_link = pending.link;
                pending.desired.as_ref().map(Self::key_of)
            }
            Err(error) => {
                tracing::warn!(station_id = %self.station_id, %error, "realign roll failed; keeping the staged next");
                pending.expected_next.clone()
            }
        };
        // A staged-DecodeFailed fact: the expected branch is KNOWN BROKEN
        // and the pipeline emits DecodeFailed once per branch attach — a
        // failed replacement roll does NOT re-emit it. If this roll FAILED
        // and the expected branch itself is the broken one, the
        // still-staged broken branch must be replaced again. The retry is
        // computed from the now-known physical state and the latest queue
        // (skipping the broken branch via `effective_successor`), and it is
        if result.is_err() && pending.expected_is_broken && pending.decode_retries_left > 0 {
            let broken = pending
                .expected_next
                .clone()
                .expect("a decode-failure realign always replaces a staged branch");
            let successor = self.effective_successor();
            let replacement = successor.clone().map(|song| {
                let current = self.leveled(self.queue.current_song_info().expect("a decode retry needs the current song"));
                self.follower(&current, song)
            });
            let prepared = self
                .prepare_realign(
                    pending.current.clone(),
                    Some(broken.clone()),
                    successor,
                    RollingChange::ReplaceNext {
                        expected_next: broken,
                        replacement,
                    },
                    "decode-failure retry",
                    true,
                    pending.decode_retries_left.saturating_sub(1),
                )
                .expect("the completion consumed the record; the retry slot is free");
            let id = prepared.realign_id.expect("a realign always carries its id");
            return Some((id, prepared));
        }
        // A queue reload while the roll was in flight changed the desired
        // successor (the alignment-dirty mark): re-read the LATEST queue and
        // prepare another correlated realign toward it — the reload's
        // alignment intent must not be forgotten. `planned_next` keeps
        // describing the branch the pipeline physically holds after this
        // result until the follow-up roll succeeds.
        if !pending.dirty {
            return None;
        }
        self.prepare_realign_followup(&pending, physical_next)
    }

    /// The single-slot serialization rule for staged-next physical
    /// operations: at one generation/current identity there is at most ONE
    /// unresolved realign. This is the only place that mints realign ids,
    /// registers the `PendingRealign` record and correlates the prepared
    /// roll — and it enforces the rule: when the slot already holds a
    /// realign of the SAME identity (same generation, current and expected
    /// staged branch), the in-flight roll already owns the physical change
    /// — a second roll would race it, and a second record would orphan the
    /// first roll's completion — so the intent is NOT forgotten but
    /// remembered for the appropriate outcome. A staged-DecodeFailed intent
    /// arms the record (`expected_is_broken` plus a retry budget): if the
    /// in-flight roll later FAILS, the still-staged broken branch is
    /// replaced again. A record of a DIFFERENT identity is stale by
    /// definition (a skip commit or handover moved the identity): the newer
    /// intent supersedes it. Returns `None` when the intent was absorbed
    /// (remembered) by an in-flight realign.
    fn prepare_realign(
        &mut self,
        current: TrackKey,
        expected_next: Option<TrackKey>,
        desired: Option<SongInfo>,
        change: RollingChange,
        context: &'static str,
        expected_is_broken: bool,
        decode_retries_left: u8,
    ) -> Option<PreparedOperation> {
        if let Some(realign) = &mut self.pending_realign {
            let same_identity =
                realign.generation == self.generation && realign.current == current && realign.expected_next == expected_next;
            if same_identity {
                if expected_is_broken {
                    // A staged DecodeFailed fact for the same branch is never
                    // discarded: the in-flight roll already replaces the
                    // branch, but if that roll FAILS the still-staged broken
                    // branch must be replaced again — the pipeline emits
                    // DecodeFailed once per branch attach and will not
                    // re-emit it. Remember the fact (and re-arm its retry
                    // budget) on the record; the completion decides.
                    realign.expected_is_broken = true;
                    realign.decode_retries_left = realign.decode_retries_left.max(1);
                }
                return None;
            }
        }
        self.realign_seq = self.realign_seq.wrapping_add(1).max(1);
        let id = self.realign_seq;
        let generation = self.generation;
        let next = match &change {
            RollingChange::Attach(next) => Some(next),
            RollingChange::ReplaceNext { replacement, .. } => replacement.as_ref(),
        };
        let link = next.map(Link::of);
        self.pending_realign = Some(PendingRealign {
            id,
            generation,
            current: current.clone(),
            expected_next,
            desired,
            link,
            dirty: false,
            expected_is_broken,
            decode_retries_left: if expected_is_broken { decode_retries_left } else { 0 },
        });
        tracing::debug!(station_id = %self.station_id, %context, "preparing a correlated realign");
        Some(PreparedOperation {
            operation: PipelineOperation::Roll(Box::new(RollingPlan {
                generation,
                current,
                change,
            })),
            attempt_id: None,
            realign_id: Some(id),
            play_attempt_id: None,
        })
    }

    fn record_decode_exclusion(&mut self, track: TrackKey) {
        if let Some(current) = self.queue.current_song_info() {
            let current_key = Self::key_of(&current);
            let generation = self.generation;
            let entry = self
                .decode_exclusions
                .get_or_insert_with(|| DecodeExclusions::new(generation, current_key.clone()));
            if !entry.matches(generation, &current_key) {
                *entry = DecodeExclusions::new(generation, current_key);
            }
            entry.add(track);
        }
    }

    /// Whether the item behind the current one could not be decoded in this
    /// generation.
    fn follower_failed(&self) -> bool {
        self.decode_exclusions
            .as_ref()
            .is_some_and(|excluded| excluded.generation == self.generation && excluded.failed_in == self.generation)
    }

    fn upcoming(&self) -> impl Iterator<Item = SongInfo> + '_ {
        std::iter::successors(self.queue.peek_next_song(), |song| self.queue.successor_after(&Self::key_of(song)))
    }

    /// The queue's effective desired next staged branch for the current
    /// playback identity: skips all unconsumed queue items that are known to
    /// have failed decoding under `(generation, current)`, and those whose file
    /// does not answer at the moment. If all remaining items are excluded (or
    /// the queue is exhausted), returns `None`.
    fn effective_successor(&self) -> Option<SongInfo> {
        let current_key = Self::key_of(&self.queue.current_song_info()?);
        let excluded = self.decode_exclusions.as_ref().filter(|e| e.matches(self.generation, &current_key));
        let is_broken = |song: &SongInfo| excluded.is_some_and(|excluded| excluded.contains(&Self::key_of(song)));
        self.upcoming().find(|song| !is_broken(song) && !self.files.hangs(&song.file_path))
    }

    /// Mint the next correlated realign toward the latest queue successor
    /// after a realign completion whose alignment was dirtied by a reload or
    /// new settings. `physical_next` is the branch the pipeline physically
    /// holds after the completed roll (the desired one on success, the staged
    /// one on failure) — the four meaningful combinations with the latest
    /// queue successor are: replace staged with successor (or with itself,
    /// when only the link changed), drop the staged branch (successor
    /// exhausted), attach the successor (nothing staged), or do nothing (they
    /// already match). `None` is an explicit desired physical state, never an
    /// automatic "no work".
    fn prepare_realign_followup(&mut self, pending: &PendingRealign, physical_next: Option<TrackKey>) -> Option<(u64, PreparedOperation)> {
        let successor = self.effective_successor();
        if successor.as_ref().map(Self::key_of) == physical_next && self.link_to(successor.as_ref()) == self.staged_link {
            // The latest queue already wants the branch the pipeline holds,
            // and wants it to follow like that; nothing to align.
            return None;
        }
        let desired = successor.clone();
        let replacement = successor.map(|song| {
            let current = self.leveled(self.queue.current_song_info().expect("a realign follow-up needs the current song"));
            self.follower(&current, song)
        });
        let change = match &physical_next {
            Some(expected) => RollingChange::ReplaceNext {
                expected_next: expected.clone(),
                // `None` here is the explicit "drop the staged branch" — the
                // queue is exhausted and the pipeline must stop staging it.
                replacement,
            },
            None => {
                // Nothing is staged; the only meaningful operation is an
                // attach of the newest successor. Both None -> no work (the
                // equality check above already returned).
                let replacement = replacement?;
                RollingChange::Attach(replacement)
            }
        };
        let prepared = self.prepare_realign(
            pending.current.clone(),
            physical_next.clone(),
            desired,
            change,
            "realign follow-up",
            false,
            0,
        )?;
        let id = prepared.realign_id.expect("a realign always carries its id");
        Some((id, prepared))
    }

    pub(crate) async fn reload(&mut self, songs: Vec<SongInfo>, align_next: bool) -> Result<Option<PreparedOperation>, PipelineError> {
        let was_stopped = matches!(self.state, PipelineState::Stopped);
        let retain_missing_current =
            !was_stopped || self.pending_play.is_some() || self.pending_resume.is_some() || self.pending_skip.is_some();
        self.queue.reload_songs(songs, retain_missing_current);
        if self.held() {
            // Nothing has started, so an edit may also change what plays first.
            self.queue.reselect_current();
        }
        if was_stopped {
            // Reload is observation/synchronization, not a Play command.
            // The explicit start path reloads and then calls play(); doing
            // that here as well queues two initial starts. Idle stations
            // retain `idle` and the runtime ticker resumes them once songs
            // arrive, without starting manually stopped/failed runtimes or
            // interfering with an already pending initial replace.
            return Ok(None);
        }
        Ok(if align_next { self.align_next() } else { None })
    }

    /// Nothing is heard of this overlay: its clip cannot be decoded, or its
    /// item was skipped. If the next item was to wait for it, it no longer does.
    pub(crate) async fn overlay_missed(&mut self, queue_item_id: uuid::Uuid) -> Option<PreparedOperation> {
        self.queue.silence_overlay(queue_item_id).await;
        let _ = self.push_queue_update().await;
        self.align_next()
    }

    /// Like [`Self::align_next`], but stages nothing where nothing is staged.
    /// For what changed during a start, or during a skip that failed: the file
    /// that failed the skip may be the next one, and a skip that overtook a
    /// start leaves `planned_next` empty although the pipeline stages an item.
    pub(crate) fn align_staged(&mut self) -> Option<PreparedOperation> {
        self.planned_next.as_ref()?;
        self.align_next()
    }

    /// Brings the staged item, and how it follows the one on air (its wait for a
    /// bridge and its transition), in line with the queue and the settings.
    /// `None` when it is already, or when an operation in flight will see to it.
    pub(crate) fn align_next(&mut self) -> Option<PreparedOperation> {
        if !matches!(self.state, PipelineState::Playing | PipelineState::Paused) {
            return None;
        }
        // While a skip (or its realign roll) is in flight, the alignment is
        // owned by the skip commit: it re-reads the queue at commit time and
        // synchronizes the successor into the pipeline explicitly (the
        // realign roll, whose outcome is correlated). A roll prepared now
        // would anchor on the PRE-commit identity — the pipeline already
        // adopted the new generation, so it could only fail as StalePlan —
        // and its optimistic `planned_next` write would race the commit's
        // own realign decision. The reload or the new settings still apply;
        // the commit's comparison observes them. For an in-flight realign
        // (whose commit already happened) the new successor or link is
        // remembered on the pending record (`dirty`): the completion then
        // reconciles toward the latest state instead of forgetting it.
        if self.pending_skip.is_some() || self.pending_realign.is_some() {
            let successor = self.effective_successor();
            let link = self.link_to(successor.as_ref());
            if let Some(realign) = &mut self.pending_realign {
                if (successor.as_ref().map(Self::key_of), link) != (realign.desired.as_ref().map(Self::key_of), realign.link) {
                    tracing::info!(station_id = %self.station_id, "queue or settings changed while a realign is in flight; the realign completion will reconcile the successor");
                    realign.dirty = true;
                }
            }
            return None;
        }
        let current = self.queue.current_song_info()?;
        let current_track = self.leveled(current);
        let next = self.effective_successor();
        let Some((staged_song, _)) = self.planned_next.clone() else {
            // Nothing is staged — e.g. a failed handover Attach left the
            // pipeline without a staged next — so the queue successor is
            // attached with the same correlated two-phase realign: a
            // failure claims nothing and a later reload may attach again.
            let next_song = next?;
            let follower = self.follower(&current_track, next_song.clone());
            return self.prepare_realign(
                current_track.key,
                None,
                Some(next_song),
                RollingChange::Attach(follower),
                "reload attach",
                false,
                0,
            );
        };
        let staged_key = Self::key_of(&staged_song);
        if next.as_ref().map(Self::key_of).as_ref() == Some(&staged_key) && self.link_to(next.as_ref()) == self.staged_link {
            return None;
        }
        let replacement = next.clone().map(|song| self.follower(&current_track, song));
        // Ordinary realignment is two-phase exactly like the skip
        // commit's: `planned_next` keeps describing the branch the pipeline
        // physically stages until the roll SUCCEEDED (`prepare_realign`
        // registers the correlated record; `commit_realign` advances it).
        // Claiming the new successor at submission time would describe a
        // pipeline that still stages the old branch — a roll failure (or a
        // stale-plan rejection) would then leave the controller split from
        // the pipeline and a physically valid handover of the still-staged
        // branch would be dropped as stale.
        self.prepare_realign(
            current_track.key,
            Some(staged_key.clone()),
            next,
            RollingChange::ReplaceNext {
                expected_next: staged_key,
                replacement,
            },
            "queue realignment",
            false,
            0,
        )
    }

    /// Stores the settings and returns what applies them to the staged items,
    /// except for the transition: that takes [`Self::align_next`] afterwards.
    pub(crate) fn update_config(&mut self, playback: StationPlaybackConfig) -> Vec<PipelineOperation> {
        let previous = std::mem::replace(&mut self.playback, playback);
        let mut operations = Vec::new();
        if self.playback.output != previous.output {
            operations.push(PipelineOperation::ApplyOutput(self.playback.output));
        }
        if self.playback.loudness != previous.loudness {
            let loudness = self.playback.loudness;
            let gains: Vec<_> = self
                .staged_songs()
                .map(|song| (Self::key_of(song), loudness.gain(song.loudness, song.true_peak_db)))
                .collect();
            if !gains.is_empty() {
                operations.push(PipelineOperation::SetGains(gains));
            }
        }
        operations
    }

    /// New gains for staged items that were measured only after they had been
    /// staged. Called when the queue was reloaded.
    pub(crate) fn refresh_gains(&mut self) -> Option<PipelineOperation> {
        let queue = self.queue.clone();
        let loudness = self.playback.loudness;
        let gains: Vec<_> = self
            .staged_songs()
            .filter_map(|song| {
                let row = queue.song_by_queue_item_id(song.queue_item_id)?;
                let measured = (row.loudness, row.true_peak_db);
                // A speech block may have been rendered again; the pipeline
                // still holds the clip it was staged with.
                if row.file_path != song.file_path || measured == (song.loudness, song.true_peak_db) {
                    return None;
                }
                (song.loudness, song.true_peak_db) = measured;
                Some((Self::key_of(song), loudness.gain(song.loudness, song.true_peak_db)))
            })
            .collect();
        (!gains.is_empty()).then_some(PipelineOperation::SetGains(gains))
    }

    /// Everything the pipeline stages now, or will once the operations in
    /// flight are done.
    fn staged_songs(&mut self) -> impl Iterator<Item = &mut SongInfo> {
        let planned = self.planned_next.iter_mut().map(|(song, _)| song);
        let realigned = self.pending_realign.iter_mut().filter_map(|realign| realign.desired.as_mut());
        let skipped = self.pending_skip.iter_mut().filter_map(|skip| skip.staged_next.as_mut());
        planned.chain(realigned).chain(skipped)
    }

    pub(crate) fn driver(&self) -> PipelineDriver {
        self.driver.clone()
    }

    /// The overlays the engine should have now.
    pub(crate) fn overlays(&self) -> Vec<(uuid::Uuid, Wanted)> {
        let is_starting = self.pending_play.is_some() || self.pending_resume.is_some();
        if self.held() || self.state == PipelineState::Stopped && !is_starting {
            return Vec::new();
        }
        let current = self.queue.current_song_info().map(|song| song.queue_item_id);
        let next = self.planned_next.as_ref().map(|(song, _)| song.queue_item_id);
        let staged: Vec<_> = current.into_iter().chain(next).collect();
        let overlays = self.queue.overlays(&staged);
        let overlays = overlays.iter().filter_map(|(item, below)| {
            let wanted = Wanted::new(item, item.overlay.as_deref()?, *below, &self.playback.loudness);
            Some((item.queue_item_id, wanted))
        });
        let bridges = self.queue.bridges(next);
        let bridges = bridges.iter().filter_map(|(item, start_ms)| {
            let wanted = Wanted::bridge(item, item.overlay.as_deref()?, current?, *start_ms, &self.playback.loudness);
            Some((item.queue_item_id, wanted))
        });
        overlays.chain(bridges).collect()
    }

    /// The engine plays this overlay, very soon or after another one.
    pub(crate) async fn overlay_taken(&self, queue_item_id: uuid::Uuid) {
        self.queue.consume_overlay(queue_item_id).await;
        // Logged there; the next change of the queue sends it as well.
        let _ = self.push_queue_update().await;
    }

    pub(crate) async fn push_queue_update(&self) -> Result<(), PipelineError> {
        let message = self.queue.queue_json().await.map_err(|error| {
            tracing::error!(station_id = %self.station_id, %error, "failed to read station queue; retaining the previous client snapshot");
            PipelineError::Pipeline("station queue unavailable".into())
        })?;
        let _ = self.queue_tx.send(message);
        Ok(())
    }

    pub(crate) async fn trim_played_items(&self) {
        self.queue.trim_played_items().await;
    }

    fn live_status(&self) -> Option<LiveStatus> {
        self.live.read().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// While a DJ is on air they are the status, and the queue row is the one
    /// that plays after the show.
    fn state_event(&self, playing: bool, elapsed: u64) -> StatusEvent {
        let total = self.queue.song_count();
        let song = self.queue.current_song_info();
        let song_index = self.queue.current_song_index();
        if let Some(live) = self.live_status() {
            return StatusEvent::State {
                playing: true,
                queue_item_id: None,
                song_index: if song.is_some() { song_index } else { total },
                total,
                elapsed: (chrono::Utc::now() - live.started_at).num_seconds().max(0) as u64,
                title: live.title.clone(),
                artist: live.streamer_name.clone(),
                artists: Vec::new(),
                duration: 0,
                live: Some(live),
                recovering: false,
                emergency: None,
            };
        }
        StatusEvent::State {
            playing,
            queue_item_id: song.as_ref().map(|song| song.queue_item_id),
            song_index,
            total,
            elapsed,
            title: song.as_ref().map_or_else(String::new, |song| song.title.clone()),
            artist: song.as_ref().map_or_else(String::new, |song| song.artist.clone()),
            artists: song.as_ref().map_or_else(Vec::new, |song| song.artists.clone()),
            duration: song.map_or(0, |song| song.duration),
            live: None,
            recovering: self.is_recovering(),
            emergency: None,
        }
    }

    fn publish_song_change(&self) {
        let idx = self.queue.current_song_index();
        if let Some(song) = self.queue.current_song_info() {
            let _ = self.status_tx.send(StatusEvent::SongChange {
                queue_item_id: Some(song.queue_item_id),
                song_index: idx,
                total: self.queue.song_count(),
                elapsed: 0,
                title: song.title,
                artist: song.artist,
                artists: song.artists,
                duration: song.duration,
                live: self.live_status(),
            });
        }
    }

    /// A failed or missing snapshot is a pipeline fault, never a legal
    /// `Stopped`: the API and monitoring must be able to tell an unhealthy
    /// streamer apart from a station that is intentionally stopped.
    pub(crate) async fn status(&self) -> Result<StatusEvent, PipelineError> {
        let PipelineSnapshot { state, elapsed, .. } = self.driver.snapshot(self.current_item()).await?;
        Ok(self.state_event(state == PipelineState::Playing, elapsed.as_secs()))
    }

    /// See [`Outlook`]. `None` unless an item of the queue is heard.
    pub(crate) async fn outlook(&self) -> Result<Option<Outlook>, PipelineError> {
        let snapshot = self.driver.snapshot(self.current_item()).await?;
        let Some(song) = self.queue.current_song_info().filter(|_| !self.held()) else {
            return Ok(None);
        };
        let natural_end = || TimeDelta::from_std(snapshot.ahead + snapshot.remaining).unwrap_or(TimeDelta::MAX);
        Ok((snapshot.state == PipelineState::Playing).then(|| Outlook {
            item: song.queue_item_id,
            next: snapshot.next.map(|(item, _)| item),
            ends_in: snapshot.next.map_or_else(natural_end, |(_, starts_in)| starts_in),
            ahead: snapshot.ahead,
            fade_out: snapshot.remaining.min(self.playback.transition.fade_out()),
        }))
    }
}

#[cfg(test)]
mod tests;
