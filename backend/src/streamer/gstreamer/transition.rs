use std::time::Duration;

use gst_controller::prelude::*;
use gstreamer as gst;
use gstreamer_controller as gst_controller;

use super::super::pipeline::{PipelineError, TransitionPlan};
use super::branch::{self, Branch};

pub(super) struct TransitionSchedule {
    pub handover: Option<gst::ClockTime>,
}

pub(super) fn apply_initial(
    transition: TransitionPlan,
    branches: &[Branch],
    current_duration: Option<Duration>,
) -> Result<TransitionSchedule, PipelineError> {
    let Some(current) = branches.first() else {
        return Ok(TransitionSchedule { handover: None });
    };
    apply(transition, current, branches.get(1), current_duration, Duration::ZERO, true)
}

pub(super) fn apply_replacement(
    transition: TransitionPlan,
    branches: &[Branch],
    current_duration: Option<Duration>,
    timeline_origin: Duration,
) -> Result<TransitionSchedule, PipelineError> {
    let Some(current) = branches.first() else {
        return Ok(TransitionSchedule { handover: None });
    };
    branch::set_offset(current, timeline_origin);
    rebase(
        apply(transition, current, branches.get(1), current_duration, timeline_origin, true)?,
        timeline_origin,
    )
}

/// `mixed` is the running time up to which the mixer has produced audio.
pub(super) fn apply_rolling(
    transition: TransitionPlan,
    current: &Branch,
    next: &Branch,
    current_duration: Option<Duration>,
    timeline_origin: Duration,
    mixed: Duration,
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
    let transition = select_rolling_transition(transition, current_duration, current_media_start, base, mixed)?;
    rebase(
        apply(transition, current, Some(next), current_duration, base, false)?,
        timeline_origin,
    )
}

/// The next track loses everything that would have to be mixed before
/// `mixed`. When the fade begins earlier than that, it starts at the end of
/// the current track instead.
fn select_rolling_transition(
    transition: TransitionPlan,
    current_duration: Option<Duration>,
    current_media_start: Duration,
    timeline_base: Duration,
    mixed: Duration,
) -> Result<TransitionPlan, PipelineError> {
    let next_start = |transition| next_start(transition, current_duration, current_media_start, timeline_base);
    if next_start(transition).is_none_or(|start| start >= mixed) {
        return Ok(transition);
    }
    if next_start(TransitionPlan::Cut).is_none_or(|current_end| current_end < mixed) {
        return Err(PipelineError::StalePlan);
    }
    Ok(TransitionPlan::Cut)
}

fn next_start(
    transition: TransitionPlan,
    current_duration: Option<Duration>,
    current_media_start: Duration,
    timeline_base: Duration,
) -> Option<Duration> {
    let media_time = match transition {
        TransitionPlan::Cut => current_duration?,
        TransitionPlan::NaiveCrossfade { requested_fade } => current_duration?.saturating_sub(requested_fade),
        TransitionPlan::AutoCueCrossfade { fade_start, .. } => fade_start,
    };
    Some(timeline_base.saturating_add(media_time.saturating_sub(current_media_start)))
}

fn rebase(schedule: TransitionSchedule, timeline_origin: Duration) -> Result<TransitionSchedule, PipelineError> {
    let origin = clock_time(timeline_origin);
    Ok(TransitionSchedule {
        handover: schedule.handover.map(|handover| handover.saturating_sub(origin)),
    })
}

fn apply(
    transition: TransitionPlan,
    current: &Branch,
    next: Option<&Branch>,
    current_duration: Option<Duration>,
    timeline_base: Duration,
    seek_current: bool,
) -> Result<TransitionSchedule, PipelineError> {
    match (transition, next, current_duration) {
        (TransitionPlan::Cut, Some(next), Some(current_duration)) => {
            let handover = timeline_base.saturating_add(current_duration.saturating_sub(branch::media_start(current)));
            branch::set_offset(next, handover);
            next.volume.set_property("volume", 1.0f64);
            Ok(TransitionSchedule {
                handover: Some(clock_time(handover)),
            })
        }
        (TransitionPlan::NaiveCrossfade { requested_fade }, Some(next), Some(current_duration)) => {
            let fade_start = current_duration.saturating_sub(requested_fade);
            let local_fade_start = fade_start.saturating_sub(branch::media_start(current));
            branch::set_offset(next, timeline_base.saturating_add(local_fade_start));
            fade(&next.volume, (Duration::ZERO, 0.0), (requested_fade, 1.0))?;
            fade(&current.volume, (fade_start, 1.0), (current_duration, 0.0))?;
            Ok(TransitionSchedule {
                handover: Some(clock_time(
                    timeline_base.saturating_add(local_fade_start).saturating_add(requested_fade / 2),
                )),
            })
        }
        (
            TransitionPlan::AutoCueCrossfade {
                current_start,
                fade_start,
                current_end,
                next_start,
                duration,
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
            branch::set_offset(next, timeline_base.saturating_add(local_fade_start));
            fade(&next.volume, (next_start, 0.0), (next_start.saturating_add(duration), 1.0))?;
            fade(&current.volume, (fade_start, 1.0), (current_end, 0.0))?;
            Ok(TransitionSchedule {
                handover: Some(clock_time(
                    timeline_base.saturating_add(local_fade_start).saturating_add(duration / 2),
                )),
            })
        }
        _ => Ok(TransitionSchedule { handover: None }),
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

    /// A song of 1.4 s that began at 0.6 s, with a fade over its last 0.4 s.
    fn select(mixed_ms: u64) -> Result<TransitionPlan, PipelineError> {
        select_rolling_transition(
            TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_millis(400),
            },
            Some(Duration::from_millis(1_400)),
            Duration::ZERO,
            Duration::from_millis(600),
            Duration::from_millis(mixed_ms),
        )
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
}
