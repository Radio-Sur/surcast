use std::time::Duration;

use gst_controller::prelude::*;
use gstreamer as gst;
use gstreamer_controller as gst_controller;

use super::super::pipeline::{PipelineError, TransitionPlan};
use super::branch::{self, Branch};

pub(super) struct TransitionSchedule {
    pub handover: Option<gst::ClockTime>,
}

/// How long a track takes to end where nothing is left of its fade: cut off
/// between two samples, it would click.
const DECLICK: Duration = Duration::from_millis(10);

/// Fade of a track that starts inside its file. What is audible of it begins
/// later, see `songs/cues.rs`.
const CUE_IN_FADE: Duration = Duration::from_millis(200);

/// `wait` is that of the next track, see `PipelineTrack::wait`.
pub(super) fn apply_initial(
    transition: TransitionPlan,
    branches: &[Branch],
    current_duration: Option<Duration>,
    wait: Duration,
) -> Result<TransitionSchedule, PipelineError> {
    let Some(current) = branches.first() else {
        return Ok(TransitionSchedule { handover: None });
    };
    apply(transition, current, branches.get(1), current_duration, Duration::ZERO, true, wait)
}

pub(super) fn apply_replacement(
    transition: TransitionPlan,
    branches: &[Branch],
    current_duration: Option<Duration>,
    timeline_origin: Duration,
    wait: Duration,
) -> Result<TransitionSchedule, PipelineError> {
    let Some(current) = branches.first() else {
        return Ok(TransitionSchedule { handover: None });
    };
    branch::set_offset(current, timeline_origin);
    rebase(
        apply(transition, current, branches.get(1), current_duration, timeline_origin, true, wait)?,
        timeline_origin,
    )
}

/// `mixed` is the running time up to which the mixer has produced audio.
/// `is_waiting` says that it still holds a next track that has not started.
pub(super) fn apply_rolling(
    transition: TransitionPlan,
    current: &Branch,
    next: &Branch,
    current_duration: Option<Duration>,
    timeline_origin: Duration,
    mixed: Duration,
    wait: Duration,
    is_waiting: bool,
) -> Result<TransitionSchedule, PipelineError> {
    let base = branch::offset(current);
    let current_media_start = branch::media_start(current);
    let transition = match (transition, current_duration) {
        (TransitionPlan::NaiveCrossfade { requested_fade }, Some(duration)) => {
            let requested_fade = requested_fade.min(duration.saturating_sub(current_media_start));
            if requested_fade.is_zero() {
                TransitionPlan::Cut
            } else {
                TransitionPlan::NaiveCrossfade { requested_fade }
            }
        }
        (transition, _) => transition,
    };
    let timeline = Timeline {
        current_duration,
        current_media_start,
        base,
    };
    let (transition, wait) = select_rolling_transition(transition, wait, timeline, mixed, is_waiting)?;
    rebase(
        apply(transition, current, Some(next), current_duration, base, false, wait)?,
        timeline_origin,
    )
}

/// Where the current track lies: it is mixed from `base` on, beginning at
/// `current_media_start` in the file.
#[derive(Clone, Copy)]
struct Timeline {
    current_duration: Option<Duration>,
    current_media_start: Duration,
    base: Duration,
}

impl Timeline {
    fn at(self, media_time: Duration) -> Duration {
        self.base.saturating_add(media_time.saturating_sub(self.current_media_start))
    }

    /// When the current track is over for the listeners.
    fn current_end(self, transition: TransitionPlan) -> Option<Duration> {
        Some(self.at(match transition {
            TransitionPlan::Cut | TransitionPlan::NaiveCrossfade { .. } => self.current_duration?,
            TransitionPlan::AutoCue { current_end, .. } => current_end,
        }))
    }

    fn next_start(self, transition: TransitionPlan, wait: Duration) -> Option<Duration> {
        if !wait.is_zero() {
            return Some(self.current_end(transition)?.saturating_add(wait));
        }
        Some(self.at(match transition {
            TransitionPlan::Cut => self.current_duration?,
            TransitionPlan::NaiveCrossfade { requested_fade } => self.current_duration?.saturating_sub(requested_fade),
            TransitionPlan::AutoCue { fade_start, .. } => fade_start,
        }))
    }
}

/// The next track loses everything that would have to be mixed before
/// `mixed`. When the fade begins earlier than that, it starts at the end of
/// the current track instead. When that is over, too, because the staged track
/// waits for a voice, it starts at once.
fn select_rolling_transition(
    transition: TransitionPlan,
    wait: Duration,
    timeline: Timeline,
    mixed: Duration,
    is_waiting: bool,
) -> Result<(TransitionPlan, Duration), PipelineError> {
    if timeline.next_start(transition, wait).is_none_or(|start| start >= mixed) {
        return Ok((transition, wait));
    }
    let current_end = timeline.current_end(transition).filter(|end| is_waiting && *end < mixed);
    if let Some(current_end) = current_end {
        return Ok((transition, mixed - current_end));
    }
    let cut = timeline.next_start(TransitionPlan::Cut, Duration::ZERO);
    if cut.is_none_or(|current_end| current_end < mixed) {
        return Err(PipelineError::StalePlan);
    }
    Ok((TransitionPlan::Cut, Duration::ZERO))
}

fn rebase(schedule: TransitionSchedule, timeline_origin: Duration) -> Result<TransitionSchedule, PipelineError> {
    let origin = clock_time(timeline_origin);
    Ok(TransitionSchedule {
        handover: schedule.handover.map(|handover| handover.saturating_sub(origin)),
    })
}

/// With a `wait` the current track ends as the transition has it, and the next
/// one starts that long afterwards, without a fade: it has nothing to overlap.
fn apply(
    transition: TransitionPlan,
    current: &Branch,
    next: Option<&Branch>,
    current_duration: Option<Duration>,
    timeline_base: Duration,
    seek_current: bool,
    wait: Duration,
) -> Result<TransitionSchedule, PipelineError> {
    match (transition, next, current_duration) {
        (TransitionPlan::Cut, Some(next), Some(current_duration)) => {
            branch::cancel_fade_end(current);
            branch::set_over(current, current_duration);
            let current_end = timeline_base.saturating_add(current_duration.saturating_sub(branch::media_start(current)));
            Ok(start_at(next, current_end.saturating_add(wait)))
        }
        (TransitionPlan::NaiveCrossfade { requested_fade }, Some(next), Some(current_duration)) => {
            let fade_start = current_duration.saturating_sub(requested_fade);
            let local_fade_start = fade_start.saturating_sub(branch::media_start(current));
            branch::fade_end(current, fade_start, current_duration)?;
            branch::set_over(current, current_duration);
            if !wait.is_zero() {
                let local_end = current_duration.saturating_sub(branch::media_start(current));
                return Ok(start_at(next, timeline_base.saturating_add(local_end).saturating_add(wait)));
            }
            branch::set_offset(next, timeline_base.saturating_add(local_fade_start));
            fade(&next.volume, (Duration::ZERO, 0.0), (requested_fade, 1.0))?;
            Ok(TransitionSchedule {
                handover: Some(clock_time(
                    timeline_base.saturating_add(local_fade_start).saturating_add(requested_fade / 2),
                )),
            })
        }
        (
            TransitionPlan::AutoCue {
                current_start,
                fade_start,
                current_end,
                next_start,
                ..
            },
            Some(next),
            _,
        ) => {
            if seek_current {
                branch::seek(current, current_start, Some(current_end))?;
            }
            branch::seek(next, next_start, None)?;
            let local_fade_start = fade_start.saturating_sub(branch::media_start(current));
            branch::fade_end(current, fade_start.min(current_end.saturating_sub(DECLICK)), current_end)?;
            branch::set_over(current, current_end);
            if !wait.is_zero() {
                let local_end = current_end.saturating_sub(branch::media_start(current));
                return Ok(start_at(next, timeline_base.saturating_add(local_end).saturating_add(wait)));
            }
            let schedule = start_at(next, timeline_base.saturating_add(local_fade_start));
            if !next_start.is_zero() {
                fade(&next.volume, (next_start, 0.0), (next_start.saturating_add(CUE_IN_FADE), 1.0))?;
            }
            Ok(schedule)
        }
        _ => Ok(TransitionSchedule { handover: None }),
    }
}

/// The next track starts at full volume and takes over at once.
fn start_at(next: &Branch, start: Duration) -> TransitionSchedule {
    branch::set_offset(next, start);
    next.volume.set_property("volume", 1.0f64);
    TransitionSchedule {
        handover: Some(clock_time(start)),
    }
}

fn clock_time(duration: Duration) -> gst::ClockTime {
    gst::ClockTime::from_nseconds(duration.as_nanos().min(u64::MAX as u128) as u64)
}

pub(super) fn fade(volume: &gst::Element, start: (Duration, f64), end: (Duration, f64)) -> Result<(), PipelineError> {
    let source = gst_controller::InterpolationControlSource::new();
    source.set_mode(gst_controller::InterpolationMode::Linear);
    // `volume` lets a whole buffer pass untouched when it begins at exactly 1,
    // and the next one would begin with a step.
    source.set(gst::ClockTime::from_nseconds(start.0.as_nanos() as u64), start.1.min(0.999));
    source.set(gst::ClockTime::from_nseconds(end.0.as_nanos() as u64), end.1);
    let binding = gst_controller::DirectControlBinding::new_absolute(volume, "volume", &source);
    volume
        .add_control_binding(&binding)
        .map_err(|error| PipelineError::Pipeline(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    const CROSSFADE: TransitionPlan = TransitionPlan::NaiveCrossfade { requested_fade: ms(400) };
    /// Over a tail that fades from 0.9 s on; the last 0.2 s of the file are
    /// silent.
    const AUTOCUE: TransitionPlan = TransitionPlan::AutoCue {
        current_start: Duration::ZERO,
        fade_start: ms(900),
        current_end: ms(1_200),
        next_start: ms(50),
        fallback_fade: Duration::ZERO,
    };

    /// A song of 1.4 s that began at 0.6 s, with a fade over its last 0.4 s.
    const SONG: Timeline = Timeline {
        current_duration: Some(ms(1_400)),
        current_media_start: Duration::ZERO,
        base: ms(600),
    };

    fn select(mixed_ms: u64) -> Result<TransitionPlan, PipelineError> {
        select_rolling_transition(CROSSFADE, Duration::ZERO, SONG, ms(mixed_ms), false).map(|(transition, _)| transition)
    }

    #[test]
    fn a_crossfade_that_began_already_falls_back_to_the_end_of_the_track() {
        assert!(matches!(select(1_600), Ok(TransitionPlan::NaiveCrossfade { .. })));
        assert!(matches!(select(1_610), Ok(TransitionPlan::Cut)));
        assert!(matches!(select(2_000), Ok(TransitionPlan::Cut)));
    }

    #[test]
    fn a_rolling_schedule_is_stale_after_the_end_of_the_track() {
        assert!(matches!(select(2_010), Err(PipelineError::StalePlan)));
    }

    #[test]
    fn a_wait_counts_from_the_end_of_the_current_track_and_not_from_its_fade() {
        for (transition, without_ms, end_ms) in [
            (TransitionPlan::Cut, 2_000, 2_000),
            (CROSSFADE, 1_600, 2_000),
            (AUTOCUE, 1_500, 1_800),
        ] {
            assert_eq!(SONG.next_start(transition, Duration::ZERO), Some(ms(without_ms)), "{transition:?}");
            assert_eq!(SONG.current_end(transition), Some(ms(end_ms)), "{transition:?}");
            for wait_ms in [1, 700] {
                assert_eq!(
                    SONG.next_start(transition, ms(wait_ms)),
                    Some(ms(end_ms + wait_ms)),
                    "{transition:?}"
                );
            }
        }
    }

    #[test]
    fn a_wait_can_change_until_the_next_track_starts() {
        let select = |transition, wait_ms, mixed_ms| {
            let (_, wait) = select_rolling_transition(transition, ms(wait_ms), SONG, ms(mixed_ms), true).unwrap();
            wait.as_millis() as u64
        };
        for (transition, end_ms) in [(TransitionPlan::Cut, 2_000), (CROSSFADE, 2_000), (AUTOCUE, 1_800)] {
            // Before the end of the song, and while only the voice is heard.
            assert_eq!(select(transition, 700, end_ms - 500), 700, "{transition:?}");
            assert_eq!(select(transition, 700, end_ms + 700), 700, "{transition:?}");
            // The voice is gone, or shorter than thought: at once, not never.
            assert_eq!(select(transition, 0, end_ms + 300), 300, "{transition:?}");
            assert_eq!(select(transition, 200, end_ms + 300), 300, "{transition:?}");
            assert_eq!(select(transition, 0, end_ms - 500), 0, "{transition:?}");
        }
        // Without a staged track the mixer has ended with the song.
        let late = select_rolling_transition(CROSSFADE, ms(200), SONG, ms(2_300), false);
        assert!(matches!(late, Err(PipelineError::StalePlan)));
    }
}
