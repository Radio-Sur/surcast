use async_trait::async_trait;
use chrono::TimeDelta;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::broadcast::mixer::PcmSource;
use crate::stations::models::QueueItemKind;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TrackKey {
    pub queue_item_id: Uuid,
    pub song_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrackMetadata {
    pub title: String,
    pub artist: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PipelineTrack {
    pub key: TrackKey,
    /// `None` leaves the title of the track before in place.
    pub metadata: Option<TrackMetadata>,
    pub path: PathBuf,
    pub cue_in: Duration,
    pub cue_out: Duration,
    pub cross_start_next: Duration,
    pub analyzed: bool,
    pub kind: QueueItemKind,
    pub gain: Gain,
    /// How long after the end of the track before it this one starts, because
    /// a voice is still heard alone. Zero follows the transition.
    pub wait: Duration,
    /// Whether it is part of a recording without jingles and speech.
    pub keep: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransitionMode {
    Off,
    Crossfade,
    AutoCue,
}

impl TransitionMode {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "crossfade" => Some(Self::Crossfade),
            "autocue" => Some(Self::AutoCue),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Crossfade => "crossfade",
            Self::AutoCue => "autocue",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TransitionConfig {
    pub mode: TransitionMode,
    pub requested_fade: Duration,
    pub autocue_cap: Duration,
}

impl TransitionConfig {
    /// For stations without a transition time of their own.
    const DEFAULT_FADE_OUT: Duration = Duration::from_secs(2);

    /// How long a song fades out that has to end before its time.
    pub(crate) fn fade_out(self) -> Duration {
        let fade = match self.mode {
            TransitionMode::Off => Duration::ZERO,
            TransitionMode::Crossfade => self.requested_fade,
            // An upper limit, not a usual length.
            TransitionMode::AutoCue => self.autocue_cap.min(Self::DEFAULT_FADE_OUT),
        };
        if fade.is_zero() {
            Self::DEFAULT_FADE_OUT
        } else {
            fade
        }
    }
}

pub(crate) struct StationPlaybackConfig {
    pub transition: TransitionConfig,
    pub output: OutputConfig,
    pub loudness: LoudnessConfig,
}

/// What brings an item to the loudness of its station.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Gain {
    /// Linear.
    pub factor: f64,
    /// False when it leaves the item alone, because its loudness is not known
    /// or is not to be evened. Such items may be mastered instead.
    pub is_measured: bool,
}

impl Gain {
    pub const NONE: Self = Self {
        factor: 1.0,
        is_measured: false,
    };
}

/// The loudness every item of a station is brought to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LoudnessConfig {
    pub enabled: bool,
    /// LUFS.
    pub target: f32,
}

impl LoudnessConfig {
    pub(crate) const OFF: Self = Self {
        enabled: false,
        target: 0.0,
    };

    /// More would mostly raise the noise of a quiet recording.
    const MAX_GAIN_DB: f32 = 12.0;
    /// dBTP. Leaves the encoders of the mounts some room.
    const MAX_TRUE_PEAK_DB: f32 = -1.0;

    /// LUFS. What the measurement reports for silence, and for clips shorter
    /// than its window of 0.4 s.
    const UNMEASURABLE: f32 = -70.0;

    /// The gain for an item with the given loudness (LUFS) and true
    /// peak (dBTP). An item without a loudness is left alone, and one without
    /// a peak is never made louder.
    pub(crate) fn gain(self, loudness: Option<f32>, true_peak_db: Option<f32>) -> Gain {
        let Some(loudness) = loudness.filter(|loudness| self.enabled && *loudness > Self::UNMEASURABLE) else {
            return Gain::NONE;
        };
        let headroom = true_peak_db.map_or(0.0, |peak| Self::MAX_TRUE_PEAK_DB - peak);
        let gain_db = (self.target - loudness).min(Self::MAX_GAIN_DB).min(headroom);
        Gain {
            factor: 10f64.powf(f64::from(gain_db) / 20.0),
            is_measured: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputConfig {
    /// Decoded audio kept ahead of playback, as the size it would have in a
    /// 128 kbit/s stream.
    pub prebuffer_bytes: usize,
}

impl StationPlaybackConfig {
    pub(crate) fn from_persisted(
        transition_mode: &str,
        default_fade_ms: i32,
        autocue_fade_max_ms: i32,
        prebuffer_bytes: i32,
        loudness: LoudnessConfig,
    ) -> Result<Self, PipelineError> {
        let mode =
            TransitionMode::parse(transition_mode).ok_or_else(|| PipelineError::InvalidTransitionMode(transition_mode.to_owned()))?;
        Ok(Self {
            transition: TransitionConfig {
                mode,
                requested_fade: Duration::from_millis(default_fade_ms.max(0) as u64),
                autocue_cap: Duration::from_millis(autocue_fade_max_ms.max(0) as u64),
            },
            output: OutputConfig {
                prebuffer_bytes: prebuffer_bytes.max(0) as usize,
            },
            loudness,
        })
    }

    pub(crate) fn pipeline_config(&self) -> PipelineConfig {
        PipelineConfig { output: self.output }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransitionPlan {
    Cut,
    NaiveCrossfade {
        requested_fade: Duration,
    },
    /// The next track starts at full volume at `fade_start`, while the current
    /// one fades out until `current_end`. All of them are places in the files.
    AutoCue {
        current_start: Duration,
        fade_start: Duration,
        current_end: Duration,
        next_start: Duration,
        /// Of a crossfade, for files that cannot seek.
        fallback_fade: Duration,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum ReplaceMode {
    InitialReplaceFromStopped,
    ActiveReplace {
        expected_generation: u64,
        expected_current: TrackKey,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct PlannedNext {
    pub track: PipelineTrack,
    pub transition: TransitionPlan,
}

#[derive(Clone, Debug)]
pub(crate) struct PairPlan {
    pub mode: ReplaceMode,
    pub generation: u64,
    /// Identifies one run of the pipeline, from an initial replace to the
    /// next stop. Active replaces keep it.
    pub pipeline_epoch: u64,
    pub current: PipelineTrack,
    pub next: Option<PlannedNext>,
    /// How long the song on air fades out before `current` starts. Zero cuts
    /// it off. Only for an active replace.
    pub fade_out: Duration,
}

#[derive(Clone, Debug)]
pub(crate) enum RollingChange {
    Attach(PlannedNext),
    ReplaceNext {
        expected_next: TrackKey,
        replacement: Option<PlannedNext>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct RollingPlan {
    pub generation: u64,
    pub current: TrackKey,
    pub change: RollingChange,
}

pub(crate) struct PipelineConfig {
    pub output: OutputConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PipelineState {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Debug)]
pub(crate) struct PipelineSnapshot {
    pub state: PipelineState,
    pub elapsed: Duration,
    /// How far the mixer is ahead of what was read from the program.
    pub ahead: Duration,
    /// What a fade out can still use of the songs on air.
    pub remaining: Duration,
    /// The staged item, and when its beginning is read from the program.
    /// Negative once it was.
    pub next: Option<(Uuid, TimeDelta)>,
}

impl PipelineSnapshot {
    pub(crate) const STOPPED: Self = Self {
        state: PipelineState::Stopped,
        elapsed: Duration::ZERO,
        ahead: Duration::ZERO,
        remaining: Duration::ZERO,
        next: None,
    };
}

#[derive(Clone, Debug)]
pub(crate) enum PipelineEvent {
    Handover {
        generation: u64,
        current: TrackKey,
    },
    CurrentEos {
        generation: u64,
        current: TrackKey,
    },
    DecodeFailed {
        generation: u64,
        track: TrackKey,
        message: String,
    },
    FatalPipeline {
        pipeline_epoch: u64,
        message: String,
    },
    #[cfg(test)]
    TestBarrier(std::sync::Arc<tokio::sync::Notify>),
}

#[derive(Clone, Debug)]
pub(crate) enum PipelineError {
    MissingElement(&'static str),
    StalePlan,
    /// A DJ is on air, so the queue cannot be controlled.
    LiveOnAir,
    InvalidTransitionMode(String),
    Initialization(String),
    Pipeline(String),
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingElement(element) => write!(f, "required GStreamer element is unavailable: {element}"),
            Self::StalePlan => write!(f, "stale playback plan"),
            Self::LiveOnAir => write!(f, "a DJ is on air"),
            Self::InvalidTransitionMode(mode) => write!(f, "invalid persisted transition mode: {mode}"),
            Self::Initialization(message) => write!(f, "GStreamer initialization failed: {message}"),
            Self::Pipeline(message) => write!(f, "GStreamer pipeline failure: {message}"),
        }
    }
}

impl std::error::Error for PipelineError {}

#[async_trait]
pub(crate) trait PlaybackPipeline: Send + Sync {
    async fn replace(&self, plan: PairPlan) -> Result<(), PipelineError>;
    async fn roll(&self, plan: RollingPlan) -> Result<(), PipelineError>;
    async fn apply_output(&self, output: OutputConfig) -> Result<(), PipelineError>;
    /// Changes the gain of staged tracks. One that is heard already keeps its
    /// gain, and unknown ones are ignored.
    async fn set_gains(&self, gains: Vec<(TrackKey, Gain)>) -> Result<(), PipelineError>;
    async fn set_playing(&self, playing: bool) -> Result<(), PipelineError>;
    async fn snapshot(&self) -> Result<PipelineSnapshot, PipelineError>;
    async fn stop(&self) -> Result<(), PipelineError>;
}

#[async_trait]
pub(crate) trait PlaybackPipelineFactory: Send + Sync {
    async fn create(&self, config: PipelineConfig) -> Result<PipelineInstance, PipelineError>;
}

pub(crate) struct PipelineInstance {
    pub pipeline: Arc<dyn PlaybackPipeline>,
    pub events: mpsc::UnboundedReceiver<PipelineEvent>,
    /// The decoded, crossfaded songs. Reading it is what makes them advance.
    pub program: Box<dyn PcmSource>,
    /// The title of the song being read from `program`.
    pub metadata: watch::Receiver<Option<TrackMetadata>>,
}

/// Longest overlap next to a TTS block or a jingle: neither they nor the end
/// of the song before them may be buried.
const BLOCK_OVERLAP: Duration = Duration::from_millis(250);

pub(crate) struct TransitionPlanner;

impl TransitionPlanner {
    pub(crate) fn plan(config: TransitionConfig, current: &PipelineTrack, next: Option<&PipelineTrack>) -> TransitionPlan {
        let Some(next) = next else {
            return TransitionPlan::Cut;
        };

        if config.mode == TransitionMode::Off {
            return TransitionPlan::Cut;
        }

        let are_songs = current.kind.is_song() && next.kind.is_song();
        let requested_fade = if are_songs { config.requested_fade } else { Duration::ZERO };

        let has_cues = current.analyzed && current.cue_in < current.cross_start_next && current.cross_start_next <= current.cue_out;
        if config.mode == TransitionMode::AutoCue && has_cues {
            let tail = current.cue_out - current.cross_start_next;
            let (fade_start, current_end) = if are_songs {
                // The place where the next song belongs does not depend on the
                // limit: a long tail ends earlier.
                (current.cross_start_next, current.cross_start_next + tail.min(config.autocue_cap))
            } else {
                (current.cue_out - tail.min(config.autocue_cap).min(BLOCK_OVERLAP), current.cue_out)
            };
            return TransitionPlan::AutoCue {
                current_start: current.cue_in,
                fade_start,
                current_end,
                next_start: if next.analyzed { next.cue_in } else { Duration::ZERO },
                fallback_fade: requested_fade,
            };
        }

        if requested_fade.is_zero() {
            TransitionPlan::Cut
        } else {
            TransitionPlan::NaiveCrossfade { requested_fade }
        }
    }
}

pub(crate) fn resolve_transition(
    plan: TransitionPlan,
    current_duration: Option<Duration>,
    next_duration: Option<Duration>,
    current_seekable: bool,
    next_seekable: bool,
) -> TransitionPlan {
    let naive = |requested_fade: Duration| match (current_duration, next_duration) {
        (Some(current), Some(next)) if !requested_fade.is_zero() => {
            let fade = requested_fade.min(current).min(next);
            if fade.is_zero() {
                TransitionPlan::Cut
            } else {
                TransitionPlan::NaiveCrossfade { requested_fade: fade }
            }
        }
        _ => TransitionPlan::Cut,
    };

    match plan {
        TransitionPlan::NaiveCrossfade { requested_fade } => naive(requested_fade),
        TransitionPlan::AutoCue {
            current_start,
            fade_start,
            current_end,
            next_start,
            fallback_fade,
        } => {
            let Some(current_duration) = current_duration else {
                return TransitionPlan::Cut;
            };
            let Some(next_duration) = next_duration else {
                return TransitionPlan::Cut;
            };
            if !current_seekable || !next_seekable || current_start >= current_duration || next_start >= next_duration {
                return naive(fallback_fade);
            }
            let fade_start = fade_start.clamp(current_start, current_duration);
            // Not under the track after the next one.
            let latest_end = current_duration.min(fade_start.saturating_add(next_duration - next_start));
            TransitionPlan::AutoCue {
                current_start,
                fade_start,
                current_end: current_end.clamp(fade_start, latest_end),
                next_start,
                fallback_fade,
            }
        }
        TransitionPlan::Cut => TransitionPlan::Cut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(analyzed: bool, cue_in: u64, cue_out: u64, cross_start_next: u64) -> PipelineTrack {
        PipelineTrack {
            key: TrackKey {
                queue_item_id: Uuid::nil(),
                song_id: Uuid::nil(),
            },
            metadata: None,
            path: PathBuf::from("/tmp/test.wav"),
            cue_in: Duration::from_secs(cue_in),
            cue_out: Duration::from_secs(cue_out),
            cross_start_next: Duration::from_secs(cross_start_next),
            analyzed,
            kind: QueueItemKind::Song,
            gain: Gain::NONE,
            wait: Duration::ZERO,
            keep: true,
        }
    }

    /// A ready block of `seconds` length, as the queue loads it.
    fn block(kind: QueueItemKind, seconds: u64) -> PipelineTrack {
        let mut track = track(true, 0, seconds, 0);
        track.cross_start_next = track.cue_out - Duration::from_millis(250);
        track.kind = kind;
        track
    }

    fn config(mode: TransitionMode, requested_fade: Duration, autocue_cap: Duration) -> TransitionConfig {
        TransitionConfig {
            mode,
            requested_fade,
            autocue_cap,
        }
    }

    #[test]
    fn transition_mode_parses_persisted_values() {
        assert_eq!(TransitionMode::parse("off"), Some(TransitionMode::Off));
        assert_eq!(TransitionMode::parse("crossfade"), Some(TransitionMode::Crossfade));
        assert_eq!(TransitionMode::parse("autocue"), Some(TransitionMode::AutoCue));
        assert_eq!(TransitionMode::parse("unknown"), None);
    }

    #[test]
    fn playback_config_rejects_unknown_persisted_transition_modes() {
        assert!(matches!(
            StationPlaybackConfig::from_persisted("unknown", 3_000, 5_000, 16_384, LoudnessConfig::OFF),
            Err(PipelineError::InvalidTransitionMode(mode)) if mode == "unknown"
        ));
    }

    #[test]
    fn gain_reaches_the_target_within_its_limits() {
        let config = LoudnessConfig {
            enabled: true,
            target: -16.0,
        };
        for (loudness, true_peak_db, expected_db, case) in [
            (Some(-20.0), Some(-9.0), 4.0, "quiet"),
            (Some(-8.0), Some(0.5), -8.0, "loud"),
            (Some(-40.0), Some(-30.0), 12.0, "at most +12 dB"),
            (Some(-20.0), Some(-3.0), 2.0, "held back by its peak"),
            (Some(-16.5), Some(0.8), -1.8, "its own peak is too high"),
            (Some(-20.0), None, 0.0, "peak unknown, not louder"),
            (Some(-10.0), None, -6.0, "peak unknown, quieter"),
            (None, Some(-20.0), 0.0, "not measured"),
            (Some(-70.0), Some(-20.0), 0.0, "too short to be measured"),
        ] {
            let gain_db = 20.0 * config.gain(loudness, true_peak_db).factor.log10();
            assert!((gain_db - expected_db).abs() < 1e-4, "{case}: {gain_db} dB");
        }
        let disabled = LoudnessConfig { enabled: false, ..config };
        assert_eq!(disabled.gain(Some(-8.0), Some(0.5)), Gain::NONE);
        assert_eq!(config.gain(None, Some(-20.0)), Gain::NONE);
        assert!(config.gain(Some(-16.0), Some(-3.0)).is_measured);
    }

    #[test]
    fn fade_out_uses_the_transition_time_of_the_station() {
        for (mode, requested_ms, cap_ms, expected_ms) in [
            (TransitionMode::Crossfade, 3_000, 5_000, 3_000),
            (TransitionMode::Crossfade, 0, 5_000, 2_000),
            (TransitionMode::Off, 3_000, 5_000, 2_000),
            (TransitionMode::AutoCue, 0, 5_000, 2_000),
            (TransitionMode::AutoCue, 0, 1_000, 1_000),
            (TransitionMode::AutoCue, 0, 0, 2_000),
        ] {
            let config = config(mode, Duration::from_millis(requested_ms), Duration::from_millis(cap_ms));
            assert_eq!(config.fade_out().as_millis(), expected_ms, "{config:?}");
        }
    }

    #[test]
    fn cut_applies_to_off_zero_fade_or_missing_next() {
        let current = track(false, 0, 0, 0);
        let next = track(false, 0, 0, 0);
        assert_eq!(
            TransitionPlanner::plan(
                config(TransitionMode::Off, Duration::from_secs(1), Duration::from_secs(5)),
                &current,
                Some(&next)
            ),
            TransitionPlan::Cut
        );
        assert_eq!(
            TransitionPlanner::plan(
                config(TransitionMode::Crossfade, Duration::ZERO, Duration::from_secs(5)),
                &current,
                Some(&next)
            ),
            TransitionPlan::Cut
        );
        assert_eq!(
            TransitionPlanner::plan(
                config(TransitionMode::Crossfade, Duration::from_secs(1), Duration::from_secs(5)),
                &current,
                None
            ),
            TransitionPlan::Cut
        );
    }

    #[test]
    fn naive_fade_clamps_to_runtime_durations() {
        let resolved = resolve_transition(
            TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_secs(10),
            },
            Some(Duration::from_secs(3)),
            Some(Duration::from_secs(2)),
            true,
            true,
        );
        assert_eq!(
            resolved,
            TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_secs(2)
            }
        );
    }

    #[test]
    fn unknown_duration_degrades_to_cut() {
        let resolved = resolve_transition(
            TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_secs(2),
            },
            None,
            Some(Duration::from_secs(2)),
            true,
            true,
        );
        assert_eq!(resolved, TransitionPlan::Cut);
    }

    #[test]
    fn autocue_uses_valid_analyzed_geometry() {
        let current = track(true, 1, 18, 14);
        let next = track(true, 2, 19, 17);
        let plan = TransitionPlanner::plan(
            config(TransitionMode::AutoCue, Duration::ZERO, Duration::from_secs(5)),
            &current,
            Some(&next),
        );
        assert_eq!(
            resolve_transition(plan, Some(Duration::from_secs(20)), Some(Duration::from_secs(20)), true, true),
            TransitionPlan::AutoCue {
                current_start: Duration::from_secs(1),
                fade_start: Duration::from_secs(14),
                current_end: Duration::from_secs(18),
                next_start: Duration::from_secs(2),
                fallback_fade: Duration::ZERO,
            }
        );
    }

    #[test]
    fn a_tail_over_the_limit_ends_earlier_and_the_next_song_keeps_its_place() {
        let current = track(true, 1, 20, 10);
        let next = track(true, 2, 30, 0);
        let plan = TransitionPlanner::plan(
            config(TransitionMode::AutoCue, Duration::ZERO, Duration::from_secs(5)),
            &current,
            Some(&next),
        );
        assert_eq!(
            resolve_transition(plan, Some(Duration::from_secs(25)), Some(Duration::from_secs(30)), true, true),
            TransitionPlan::AutoCue {
                current_start: Duration::from_secs(1),
                fade_start: Duration::from_secs(10),
                current_end: Duration::from_secs(15),
                next_start: Duration::from_secs(2),
                fallback_fade: Duration::ZERO,
            }
        );
    }

    #[test]
    fn invalid_or_unseekable_autocue_falls_back() {
        let current = track(true, 3, 1, 2);
        let next = track(true, 0, 0, 0);
        assert_eq!(
            TransitionPlanner::plan(
                config(TransitionMode::AutoCue, Duration::from_secs(2), Duration::from_secs(5)),
                &current,
                Some(&next)
            ),
            TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_secs(2)
            }
        );
        let plan = TransitionPlan::AutoCue {
            current_start: Duration::ZERO,
            fade_start: Duration::from_secs(2),
            current_end: Duration::from_secs(3),
            next_start: Duration::ZERO,
            fallback_fade: Duration::from_secs(2),
        };
        assert_eq!(
            resolve_transition(plan, Some(Duration::from_secs(3)), Some(Duration::from_secs(3)), false, true),
            TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_secs(2)
            }
        );
    }

    #[test]
    fn blocks_are_never_buried_in_a_crossfade() {
        for kind in [QueueItemKind::Tts, QueueItemKind::Jingle] {
            check_overlap_beside(kind);
        }
    }

    fn check_overlap_beside(kind: QueueItemKind) {
        let song = track(true, 1, 18, 14);
        let block = block(kind, 6);
        let fade = Duration::from_secs(2);
        let cap = Duration::from_secs(5);
        for (current, next) in [(&song, &block), (&block, &song)] {
            for mode in [TransitionMode::Off, TransitionMode::Crossfade] {
                assert_eq!(
                    TransitionPlanner::plan(config(mode, fade, cap), current, Some(next)),
                    TransitionPlan::Cut
                );
            }
        }

        let resolve = |current, next| {
            let plan = TransitionPlanner::plan(config(TransitionMode::AutoCue, fade, cap), current, Some(next));
            resolve_transition(plan, Some(Duration::from_secs(20)), Some(Duration::from_secs(20)), true, true)
        };
        let overlap = Duration::from_millis(250);
        assert_eq!(
            resolve(&song, &block),
            TransitionPlan::AutoCue {
                current_start: Duration::from_secs(1),
                fade_start: Duration::from_secs(18) - overlap,
                current_end: Duration::from_secs(18),
                next_start: Duration::ZERO,
                fallback_fade: Duration::ZERO,
            }
        );
        assert_eq!(
            resolve(&block, &song),
            TransitionPlan::AutoCue {
                current_start: Duration::ZERO,
                fade_start: Duration::from_secs(6) - overlap,
                current_end: Duration::from_secs(6),
                next_start: Duration::from_secs(1),
                fallback_fade: Duration::ZERO,
            }
        );
    }

    #[test]
    fn autocue_next_to_a_block_cuts_without_analysis() {
        assert_eq!(
            TransitionPlanner::plan(
                config(TransitionMode::AutoCue, Duration::from_secs(2), Duration::from_secs(5)),
                &track(false, 0, 0, 0),
                Some(&block(QueueItemKind::Tts, 6))
            ),
            TransitionPlan::Cut
        );
    }

    #[test]
    fn a_song_without_a_tail_is_cut_where_it_ends_and_not_faded() {
        let current = track(true, 0, 10, 10);
        let next = track(true, 1, 10, 9);
        for cap in [Duration::ZERO, Duration::from_secs(5)] {
            let plan = TransitionPlanner::plan(config(TransitionMode::AutoCue, Duration::from_secs(2), cap), &current, Some(&next));
            // Three seconds of silence follow in the file.
            let resolved = resolve_transition(plan, Some(Duration::from_secs(13)), Some(Duration::from_secs(20)), true, true);
            assert_eq!(
                resolved,
                TransitionPlan::AutoCue {
                    current_start: Duration::ZERO,
                    fade_start: Duration::from_secs(10),
                    current_end: Duration::from_secs(10),
                    next_start: Duration::from_secs(1),
                    fallback_fade: Duration::from_secs(2),
                }
            );
        }
    }

    #[test]
    fn a_next_song_that_is_not_analyzed_yet_starts_at_its_beginning_in_the_same_place() {
        let plan = TransitionPlanner::plan(
            config(TransitionMode::AutoCue, Duration::from_secs(2), Duration::from_secs(5)),
            &track(true, 1, 18, 14),
            Some(&track(false, 3, 0, 0)),
        );
        assert!(
            matches!(plan, TransitionPlan::AutoCue { fade_start, next_start: Duration::ZERO, .. } if fade_start == Duration::from_secs(14)),
            "{plan:?}"
        );
    }
}
