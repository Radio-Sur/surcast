mod branch;
mod bus;
mod graph;
mod output;
mod transition;

use std::borrow::Borrow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::TimeDelta;
use gst::prelude::*;
use gstreamer as gst;
use tokio::sync::{mpsc, watch};

use super::pipeline::{
    resolve_transition, Gain, OutputConfig, PairPlan, PipelineConfig, PipelineError, PipelineEvent, PipelineInstance, PipelineSnapshot,
    PipelineState, PlaybackPipeline, PlaybackPipelineFactory, ReplaceMode, RollingChange, RollingPlan, TrackKey, TrackMetadata,
    TransitionPlan,
};
use super::watched;
use branch::Branch;

#[derive(Clone, Default)]
pub(crate) struct GStreamerPipelineFactory {
    paced_by_clock: bool,
}

impl GStreamerPipelineFactory {
    /// Songs run in real time although nobody reads the program.
    #[cfg(test)]
    fn paced_by_clock() -> Self {
        Self { paced_by_clock: true }
    }
}

#[derive(Clone)]
struct ActivePlan {
    generation: u64,
    pipeline_epoch: u64,
    current: TrackKey,
    next: Option<(TrackKey, Option<TrackMetadata>)>,
    handover_at: Option<gst::ClockTime>,
    /// Running time at which the song this plan began with starts. All other
    /// times of the plan count from here.
    timeline_origin: gst::ClockTime,
    current_epoch: gst::ClockTime,
    last_elapsed: gst::ClockTime,
    handed_over: bool,
}

#[derive(Clone)]
pub(super) struct ReplaceCancellation {
    expected_generation: u64,
    expected_current: TrackKey,
    cancelled: Arc<AtomicBool>,
}

impl ReplaceCancellation {
    pub(super) fn cancel_if_matches(&self, generation: u64, current: &TrackKey) -> bool {
        if self.expected_generation == generation && self.expected_current == *current {
            self.cancelled.store(true, Ordering::Release);
            true
        } else {
            false
        }
    }
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

struct ReplacementCleanup(Arc<Mutex<Option<ReplaceCancellation>>>);

impl Drop for ReplacementCleanup {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }
}

struct PendingEpochCleanup(Arc<Mutex<Option<u64>>>);

impl Drop for PendingEpochCleanup {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }
}

pub(crate) struct GStreamerPipeline {
    pipeline: gst::Pipeline,
    mixer: gst::Element,
    mixed: graph::MixPosition,
    prebuffer: gst::Element,
    output: Arc<output::Output>,
    metadata: watch::Sender<Option<TrackMetadata>>,
    registry: Arc<Mutex<branch::BranchRegistry>>,
    active: Arc<Mutex<Option<ActivePlan>>>,
    replacing: Arc<Mutex<Option<ReplaceCancellation>>>,
    pending_epoch: Arc<Mutex<Option<u64>>>,
    snapshot: Mutex<PipelineSnapshot>,
    events: mpsc::UnboundedSender<PipelineEvent>,
    #[cfg(test)]
    pre_commit_hook: Arc<Mutex<Option<PreCommitHook>>>,
    #[cfg(test)]
    post_commit_hook: Arc<Mutex<Option<PostCommitHook>>>,
    #[cfg(test)]
    teardown_hook: Arc<Mutex<Option<TeardownHook>>>,
}

/// GStreamer elements must not be freed while their threads run, and the last
/// reference may go away without a `stop`, for example when starting fails.
impl Drop for GStreamerPipeline {
    fn drop(&mut self) {
        self.output.close();
        // The preloaded next track is locked in a state of its own.
        for element in self.pipeline.children() {
            element.set_locked_state(false);
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

struct RetiringGuard {
    registry: Arc<Mutex<branch::BranchRegistry>>,
    retirement_id: u64,
}

impl Drop for RetiringGuard {
    fn drop(&mut self) {
        let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
        reg.retiring.retain(|entry| entry.retirement_id != self.retirement_id);
    }
}
#[cfg(test)]
type PreCommitHook = Box<dyn FnMut() -> Result<(), PipelineError> + Send>;
#[cfg(test)]
type PostCommitHook = Box<dyn FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send>;
#[cfg(test)]
type TeardownHook = Box<dyn FnMut(&Branch) + Send>;
impl GStreamerPipeline {
    fn set_state(&self, state: PipelineState) -> Result<(), PipelineError> {
        let target = match state {
            PipelineState::Playing => gst::State::Playing,
            PipelineState::Paused => gst::State::Paused,
            PipelineState::Stopped => gst::State::Null,
        };
        // Errors from before this change have been reported.
        if let Some(bus) = self.pipeline.bus() {
            while bus.pop().is_some() {}
        }
        self.pipeline
            .set_state(target)
            .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
        let (result, current, pending) = self.pipeline.state(gst::ClockTime::from_seconds(5));
        result.map_err(|error| PipelineError::Pipeline(error.to_string()))?;
        if current != target {
            // Diagnostic for stalled transitions: log bus errors plus the
            // elements that never reached the target state, so the next
            // stall names its blocker (decode branch vs mixer vs sink)
            // instead of just "stalled at Paused". Only off-target elements
            // are logged to keep this to a handful of lines.
            if let Some(bus) = self.pipeline.bus() {
                while let Some(msg) = bus.pop() {
                    if let gst::MessageView::Error(err) = msg.view() {
                        tracing::error!(
                            "GStreamer bus error during set_state to {:?}: {} (debug: {:?}) from {:?}",
                            target,
                            err.error(),
                            err.debug(),
                            msg.src().map(|s| s.path_string().to_string())
                        );
                    }
                }
            }
            // Element names/states carry no secrets, so they travel inside
            // the error itself (client `details`), not only the server log.
            let mut blockers = Vec::new();
            let mut elements = self.pipeline.iterate_elements();
            loop {
                match elements.next() {
                    Ok(Some(element)) => {
                        let (state_result, element_current, element_pending) = element.state(gst::ClockTime::ZERO);
                        if element_current != target || element_pending != gst::State::VoidPending {
                            let line = format!("{} at {:?} with {:?} pending", element.name(), element_current, element_pending);
                            tracing::error!("element {line} blocking set_state to {target:?} (state query {state_result:?})");
                            blockers.push(line);
                        }
                    }
                    Ok(None) => break,
                    Err(gst::IteratorError::Resync) => elements.resync(),
                    Err(gst::IteratorError::Error) => break,
                }
            }
            let mut message = format!("state transition to {target:?} stalled at {current:?} with {pending:?} pending");
            if !blockers.is_empty() {
                message.push_str("; blocking elements: ");
                message.push_str(&blockers.join(", "));
            }
            return Err(PipelineError::Pipeline(message));
        }
        let mut snapshot = self.snapshot.lock().unwrap_or_else(|error| error.into_inner());
        snapshot.state = state;
        if state == PipelineState::Stopped {
            snapshot.elapsed = Duration::ZERO;
        }
        Ok(())
    }
    fn restore_state(&self, state: PipelineState) -> Result<(), PipelineError> {
        self.set_state(state)
    }
    fn retire_all_live(&self) -> (RetiringGuard, Vec<Arc<Branch>>) {
        let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
        let mut branches = std::mem::take(&mut reg.live);
        branches.append(&mut reg.leaving);
        let retirement_id = reg.alloc_retirement_id();
        for b in &branches {
            reg.retiring.push(branch::RetiringBranch {
                retirement_id,
                elements: b.elements.clone(),
            });
        }
        (
            RetiringGuard {
                registry: self.registry.clone(),
                retirement_id,
            },
            branches,
        )
    }

    fn retire_live_by_key(&self, key: &TrackKey) -> (RetiringGuard, Option<Arc<Branch>>) {
        let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
        let branch = reg.live.iter().position(|b| b.key == *key).map(|pos| reg.live.remove(pos));
        let retirement_id = reg.alloc_retirement_id();
        if let Some(b) = &branch {
            reg.retiring.push(branch::RetiringBranch {
                retirement_id,
                elements: b.elements.clone(),
            });
        }
        (
            RetiringGuard {
                registry: self.registry.clone(),
                retirement_id,
            },
            branch,
        )
    }

    fn retire_unattached_candidates(&self, candidates: Vec<Branch>) -> (RetiringGuard, Vec<Branch>) {
        let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
        let retirement_id = reg.alloc_retirement_id();
        for b in &candidates {
            reg.unregister_preparing(&b.key);
            reg.retiring.push(branch::RetiringBranch {
                retirement_id,
                elements: b.elements.clone(),
            });
        }
        (
            RetiringGuard {
                registry: self.registry.clone(),
                retirement_id,
            },
            candidates,
        )
    }

    fn discard_retired(&self, branches: Vec<impl Borrow<Branch>>, _guard: RetiringGuard) {
        for branch in &branches {
            let branch = branch.borrow();
            #[cfg(test)]
            if let Some(hook) = &mut *self.teardown_hook.lock().unwrap_or_else(|error| error.into_inner()) {
                hook(branch);
            }
            branch::discard(&self.pipeline, &self.mixer, branch);
        }
    }
    #[cfg(test)]
    fn set_teardown_hook(&self, hook: impl FnMut(&Branch) + Send + 'static) {
        *self.teardown_hook.lock().unwrap_or_else(|error| error.into_inner()) = Some(Box::new(hook));
    }
    fn force_stopped(&self) {
        let (guard, obsolete) = self.retire_all_live();
        {
            let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            debug_assert!(reg.preparing.is_empty(), "preparing must be empty when force_stopped is called");
            #[cfg(test)]
            assert!(reg.preparing.is_empty(), "preparing must be empty when force_stopped is called");
        }
        self.output.close();
        let _ = self.pipeline.set_state(gst::State::Null);
        self.discard_retired(obsolete, guard);
        *self.active.lock().unwrap_or_else(|error| error.into_inner()) = None;
        self.metadata.send_replace(None);
        let mut snapshot = self.snapshot.lock().unwrap_or_else(|error| error.into_inner());
        snapshot.state = PipelineState::Stopped;
        snapshot.elapsed = Duration::ZERO;
    }
    fn rollback_initial_replace(&self, candidates: Vec<Branch>) {
        if !candidates.is_empty() {
            let (guard, candidates) = self.retire_unattached_candidates(candidates);
            self.discard_retired(candidates, guard);
        }
        self.force_stopped();
    }
    /// Lets the end of the mix leave the buffers, if there is one: see
    /// [`graph::MixPosition`]. What is left of the old song is heard before
    /// the new one anyway.
    async fn wait_for_the_end(&self, state: PipelineState, cancellation: &ReplaceCancellation) -> Result<(), PipelineError> {
        if !self.mixed.is_draining() {
            return Ok(());
        }
        // Nothing is read in a pause. More than the buffers hold otherwise.
        let patience = if state == PipelineState::Playing { 500 } else { 0 };
        for _ in 0..patience {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if !self.mixed.is_draining() {
                // The end that passed has nothing to do with the new songs.
                cancellation.cancelled.store(false, Ordering::Release);
                return Ok(());
            }
        }
        Err(PipelineError::StalePlan)
    }

    async fn replace_active(&self, plan: &PairPlan, cancellation: &ReplaceCancellation) -> Result<(), PipelineError> {
        let previous_state = self.snapshot.lock().unwrap_or_else(|error| error.into_inner()).state;
        self.wait_for_the_end(previous_state, cancellation).await?;
        if self.mixed.has_ended() {
            // Not every version of GStreamer goes on behind an end.
            self.output.close();
            self.set_state(PipelineState::Stopped)?;
            self.replace_initial(plan.clone(), cancellation).await?;
            if previous_state == PipelineState::Paused {
                self.set_playing(false).await?;
            }
            return Ok(());
        }
        let mut candidates = vec![branch::attach_paused(
            &self.pipeline,
            &self.mixer,
            Some(&self.registry),
            self.events.clone(),
            &plan.current,
            plan.generation,
            1.0,
        )?];
        if let Some(next) = plan.next.as_ref() {
            match branch::attach_paused(
                &self.pipeline,
                &self.mixer,
                Some(&self.registry),
                self.events.clone(),
                &next.track,
                plan.generation,
                0.0,
            ) {
                Ok(candidate) => candidates.push(candidate),
                Err(error) => {
                    let (guard, candidates) = self.retire_unattached_candidates(candidates);
                    self.discard_retired(candidates, guard);
                    return Err(error);
                }
            }
        }
        if let Err(error) = self.set_state(PipelineState::Paused) {
            let (guard, candidates) = self.retire_unattached_candidates(candidates);
            self.discard_retired(candidates, guard);
            return Err(error);
        }
        let is_failed = |candidates: &[Branch]| {
            let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            candidates.iter().any(|c| reg.is_preparing_failed(&c.key))
        };
        if cancellation.is_cancelled() || is_failed(&candidates) {
            let (guard, candidates) = self.retire_unattached_candidates(candidates);
            self.discard_retired(candidates, guard);
            self.restore_state(previous_state)?;
            return Err(PipelineError::StalePlan);
        }
        // The mixer waits for the candidates, whose gates are closed, so it
        // stays at this position until they are released.
        let mixed = self.mixed.get();
        // The mix of two songs at full level could be over full scale, so the
        // new one waits for the end of the fade.
        let fade_out = {
            let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            reg.remaining(mixed).min(plan.fade_out)
        };
        let timeline_base = mixed + fade_out;

        let current_duration = branch::known_duration(&candidates[0]);
        if current_duration.is_none() && candidates.len() > 1 {
            let excess = candidates.split_off(1);
            let (guard, excess) = self.retire_unattached_candidates(excess);
            self.discard_retired(excess, guard);
        }
        for candidate in &candidates {
            if let Err(error) = branch::prepare(candidate) {
                let (guard, candidates) = self.retire_unattached_candidates(candidates);
                self.discard_retired(candidates, guard);
                self.restore_state(previous_state)?;
                return Err(error);
            }
        }
        let scheduled_next = plan
            .next
            .as_ref()
            .filter(|_| candidates.len() > 1)
            .map(|next| (next.track.key.clone(), next.track.metadata.clone()));
        let transition_plan = plan
            .next
            .as_ref()
            .filter(|_| candidates.len() > 1)
            .map_or(TransitionPlan::Cut, |next| next.transition);
        let next_duration = candidates.get(1).and_then(branch::known_duration);
        let transition = resolve_transition(
            transition_plan,
            current_duration,
            next_duration,
            branch::seekable(&candidates[0]),
            candidates.get(1).is_some_and(branch::seekable),
        );
        let wait = plan.next.as_ref().map_or(Duration::ZERO, |next| next.track.wait);
        let handover_at = match transition::apply_replacement(transition, &candidates, current_duration, timeline_base, wait) {
            Ok(schedule) => schedule.handover,
            Err(error) => {
                let (guard, candidates) = self.retire_unattached_candidates(candidates);
                self.discard_retired(candidates, guard);
                self.restore_state(previous_state)?;
                return Err(error);
            }
        };
        if cancellation.is_cancelled() || is_failed(&candidates) {
            let (guard, candidates) = self.retire_unattached_candidates(candidates);
            self.discard_retired(candidates, guard);
            self.restore_state(previous_state)?;
            return Err(PipelineError::StalePlan);
        }

        #[cfg(test)]
        if let Some(mut hook) = self.pre_commit_hook.lock().unwrap_or_else(|error| error.into_inner()).take() {
            if let Err(error) = hook() {
                let (guard, candidates) = self.retire_unattached_candidates(candidates);
                self.discard_retired(candidates, guard);
                self.restore_state(previous_state)?;
                return Err(error);
            }
        }
        if cancellation.is_cancelled() || is_failed(&candidates) {
            let (guard, candidates) = self.retire_unattached_candidates(candidates);
            self.discard_retired(candidates, guard);
            self.restore_state(previous_state)?;
            return Err(PipelineError::StalePlan);
        }

        let (guard, obsolete, release_actions) = {
            let mut active = self.active.lock().unwrap_or_else(|error| error.into_inner());
            let matches = match (&plan.mode, active.as_ref()) {
                (
                    ReplaceMode::ActiveReplace {
                        expected_generation,
                        expected_current,
                    },
                    Some(a),
                ) => a.generation == *expected_generation && a.current == *expected_current && a.pipeline_epoch == plan.pipeline_epoch,
                _ => false,
            };
            let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            let any_failed = candidates.iter().any(|c| reg.is_preparing_failed(&c.key));
            if !matches || cancellation.is_cancelled() || any_failed {
                drop(reg);
                drop(active);
                let (guard, candidates) = self.retire_unattached_candidates(candidates);
                self.discard_retired(candidates, guard);
                self.restore_state(previous_state)?;
                return Err(PipelineError::StalePlan);
            }
            for candidate in &candidates {
                reg.unregister_preparing(&candidate.key);
            }
            let release_actions: Vec<_> = candidates.iter().filter_map(branch::take_paused_release).collect();
            let mut replaced = std::mem::replace(&mut reg.live, candidates.into_iter().map(Arc::new).collect());
            replaced.append(&mut reg.leaving);
            let (leaving, obsolete): (Vec<_>, Vec<_>) = replaced.into_iter().partition(|branch| {
                let length = branch::remaining(branch, mixed).min(fade_out);
                !length.is_zero() && branch::fade_out(branch, mixed, length).is_ok()
            });
            reg.leaving = leaving;

            let retirement_id = reg.alloc_retirement_id();
            for b in &obsolete {
                reg.retiring.push(branch::RetiringBranch {
                    retirement_id,
                    elements: b.elements.clone(),
                });
            }

            *active = Some(ActivePlan {
                generation: plan.generation,
                pipeline_epoch: plan.pipeline_epoch,
                current: plan.current.key.clone(),
                next: scheduled_next,
                handover_at,
                handed_over: false,
                timeline_origin: gst::ClockTime::from_nseconds(timeline_base.as_nanos().min(u64::MAX as u128) as u64),
                current_epoch: gst::ClockTime::ZERO,
                last_elapsed: gst::ClockTime::ZERO,
            });
            bus::show_title(&self.metadata, plan.current.metadata.clone());
            self.output.set_schedule(branch::schedule(&reg.live));

            let guard = RetiringGuard {
                registry: self.registry.clone(),
                retirement_id,
            };
            (guard, obsolete, release_actions)
        };

        // First, or the mixer would add the old song to the start of the new.
        self.discard_retired(obsolete, guard);
        for action in release_actions {
            branch::apply_paused_release(action);
        }
        if let Err(error) = self.restore_state(previous_state) {
            self.force_stopped();
            return Err(error);
        }
        #[cfg(test)]
        let hook = self.post_commit_hook.lock().unwrap_or_else(|error| error.into_inner()).take();
        #[cfg(test)]
        if let Some(mut hook) = hook {
            hook().await;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn gst_pipeline(&self) -> &gst::Pipeline {
        &self.pipeline
    }

    #[cfg(test)]
    pub(super) fn mixer_element(&self) -> gst::Element {
        self.mixer.clone()
    }

    #[cfg(test)]
    pub(super) fn prebuffer_element(&self) -> gst::Element {
        self.prebuffer.clone()
    }

    #[cfg(test)]
    pub(super) fn set_pre_commit_hook(&self, hook: impl FnMut() -> Result<(), PipelineError> + Send + 'static) {
        *self.pre_commit_hook.lock().unwrap_or_else(|error| error.into_inner()) = Some(Box::new(hook));
    }
    #[cfg(test)]
    pub(super) fn set_post_commit_hook<F, Fut>(&self, mut hook: F)
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        *self.post_commit_hook.lock().unwrap_or_else(|error| error.into_inner()) = Some(Box::new(move || Box::pin(hook())));
    }
    async fn replace_initial(&self, plan: PairPlan, cancellation: &ReplaceCancellation) -> Result<(), PipelineError> {
        let (guard, obsolete) = self.retire_all_live();
        self.discard_retired(obsolete, guard);
        self.mixed.reset();
        let mut candidates = Vec::with_capacity(2);
        let is_failed = |candidates: &[Branch]| {
            let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            candidates.iter().any(|c| reg.is_preparing_failed(&c.key))
        };

        let current = match branch::attach(
            &self.pipeline,
            &self.mixer,
            Some(&self.registry),
            self.events.clone(),
            &plan.current,
            plan.generation,
            1.0,
        ) {
            Ok(branch) => branch,
            Err(error) => {
                self.rollback_initial_replace(candidates);
                return Err(error);
            }
        };
        candidates.push(current);

        if cancellation.is_cancelled() || is_failed(&candidates) {
            self.rollback_initial_replace(candidates);
            return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
        }

        if let Err(error) = self.set_state(PipelineState::Paused) {
            self.rollback_initial_replace(candidates);
            return Err(error);
        }

        let current_duration = branch::wait_branch_duration(&candidates[0]).await;

        if cancellation.is_cancelled() || is_failed(&candidates) {
            self.rollback_initial_replace(candidates);
            return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
        }

        let mut scheduled_next = None;
        let mut transition_plan = TransitionPlan::Cut;
        if let (Some(next), Some(_)) = (plan.next.as_ref(), current_duration) {
            let next_branch = match branch::attach_paused(
                &self.pipeline,
                &self.mixer,
                Some(&self.registry),
                self.events.clone(),
                &next.track,
                plan.generation,
                0.0,
            ) {
                Ok(branch) => branch,
                Err(error) => {
                    self.rollback_initial_replace(candidates);
                    return Err(error);
                }
            };
            if let Err(error) = next_branch.source.state(gst::ClockTime::from_seconds(5)).0 {
                candidates.push(next_branch);
                self.rollback_initial_replace(candidates);
                return Err(PipelineError::Pipeline(error.to_string()));
            }
            candidates.push(next_branch);

            if cancellation.is_cancelled() || is_failed(&candidates) {
                self.rollback_initial_replace(candidates);
                return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
            }

            scheduled_next = Some((next.track.key.clone(), next.track.metadata.clone()));
            transition_plan = next.transition;
        }

        let next_duration = if scheduled_next.is_some() {
            branch::wait_next_duration(&candidates[1]).await
        } else {
            None
        };

        if cancellation.is_cancelled() || is_failed(&candidates) {
            self.rollback_initial_replace(candidates);
            return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
        }

        let current_seekable = branch::seekable(&candidates[0]);
        let next_seekable = candidates.get(1).is_some_and(branch::seekable);
        let transition = resolve_transition(transition_plan, current_duration, next_duration, current_seekable, next_seekable);

        let wait = plan.next.as_ref().map_or(Duration::ZERO, |next| next.track.wait);
        let handover_at = match transition::apply_initial(transition, &candidates, current_duration, wait) {
            Ok(applied) => applied.handover,
            Err(error) => {
                self.rollback_initial_replace(candidates);
                return Err(error);
            }
        };

        if candidates.len() > 1 {
            if let Err(error) = branch::prepare(&candidates[1]) {
                self.rollback_initial_replace(candidates);
                return Err(error);
            }
        }

        if cancellation.is_cancelled() || is_failed(&candidates) {
            self.rollback_initial_replace(candidates);
            return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
        }

        #[cfg(test)]
        if let Some(mut hook) = self.pre_commit_hook.lock().unwrap_or_else(|error| error.into_inner()).take() {
            if let Err(error) = hook() {
                self.rollback_initial_replace(candidates);
                return Err(error);
            }
            if cancellation.is_cancelled() || is_failed(&candidates) {
                self.rollback_initial_replace(candidates);
                return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
            }
        }

        // The next branch's timing/offset is now configured. Release its
        // streaming gate BEFORE waiting for Playing: the mixer needs data
        // from every branch before it produces anything. Candidates remain
        // registered as preparing until the successful state change, so a
        // decode failure still cancels/rolls back them.
        for candidate in &candidates {
            if let Some(action) = branch::take_paused_release(candidate) {
                branch::apply_paused_release(action);
            }
        }
        if let Err(error) = self.set_state(PipelineState::Playing) {
            self.rollback_initial_replace(candidates);
            return Err(error);
        }

        if cancellation.is_cancelled() || is_failed(&candidates) {
            self.rollback_initial_replace(candidates);
            return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
        }

        {
            let mut active = self.active.lock().unwrap_or_else(|error| error.into_inner());
            let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());

            if cancellation.is_cancelled() || candidates.iter().any(|c| reg.is_preparing_failed(&c.key)) {
                drop(reg);
                drop(active);
                self.rollback_initial_replace(candidates);
                return Err(PipelineError::Pipeline("initial replace cancelled / decode failed".into()));
            }

            for c in &candidates {
                reg.unregister_preparing(&c.key);
            }
            reg.live = candidates.into_iter().map(Arc::new).collect();
            *active = Some(ActivePlan {
                generation: plan.generation,
                pipeline_epoch: plan.pipeline_epoch,
                current: plan.current.key,
                next: scheduled_next,
                handover_at,
                handed_over: false,
                timeline_origin: gst::ClockTime::ZERO,
                current_epoch: gst::ClockTime::ZERO,
                last_elapsed: gst::ClockTime::ZERO,
            });
            bus::show_title(&self.metadata, plan.current.metadata);
            self.output.set_schedule(branch::schedule(&reg.live));
        }
        self.output.open();
        #[cfg(test)]
        let hook = self.post_commit_hook.lock().unwrap_or_else(|error| error.into_inner()).take();
        #[cfg(test)]
        if let Some(mut hook) = hook {
            hook().await;
        }
        Ok(())
    }
}

#[async_trait]
impl PlaybackPipeline for GStreamerPipeline {
    async fn apply_output(&self, output: OutputConfig) -> Result<(), PipelineError> {
        graph::configure_prebuffer(&self.prebuffer, output);
        Ok(())
    }

    async fn set_gains(&self, gains: Vec<(TrackKey, Gain)>) -> Result<(), PipelineError> {
        let mixed = self.mixed.get();
        let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
        for (key, gain) in gains {
            for branch in reg
                .live
                .iter()
                .filter(|branch| branch.key == key && !branch::started(branch, mixed))
            {
                branch::set_gain(branch, gain);
            }
        }
        self.output.update_schedule(branch::schedule(&reg.live), None);
        Ok(())
    }

    async fn replace(&self, plan: PairPlan) -> Result<(), PipelineError> {
        {
            let active = self.active.lock().unwrap_or_else(|error| error.into_inner());
            match (&plan.mode, active.as_ref()) {
                (ReplaceMode::InitialReplaceFromStopped, None) => {}
                (
                    ReplaceMode::ActiveReplace {
                        expected_generation,
                        expected_current,
                    },
                    Some(active),
                ) if active.generation == *expected_generation
                    && active.current == *expected_current
                    && active.pipeline_epoch == plan.pipeline_epoch => {}
                _ => return Err(PipelineError::StalePlan),
            }
        }
        *self.pending_epoch.lock().unwrap_or_else(|error| error.into_inner()) = Some(plan.pipeline_epoch);
        let _pending_cleanup = PendingEpochCleanup(self.pending_epoch.clone());
        let (expected_generation, expected_current) = match &plan.mode {
            ReplaceMode::ActiveReplace {
                expected_generation,
                expected_current,
            } => (*expected_generation, expected_current.clone()),
            ReplaceMode::InitialReplaceFromStopped => (plan.generation, plan.current.key.clone()),
        };
        let cancellation = ReplaceCancellation {
            expected_generation,
            expected_current,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        *self.replacing.lock().unwrap_or_else(|error| error.into_inner()) = Some(cancellation.clone());
        let _cleanup = ReplacementCleanup(self.replacing.clone());

        if matches!(plan.mode, ReplaceMode::ActiveReplace { .. }) {
            return self.replace_active(&plan, &cancellation).await;
        }

        self.replace_initial(plan, &cancellation).await
    }
    async fn roll(&self, plan: RollingPlan) -> Result<(), PipelineError> {
        let (expected_next, replacement) = match plan.change {
            RollingChange::Attach(next) => (None, Some(next)),
            RollingChange::ReplaceNext {
                expected_next,
                replacement,
            } => (Some(expected_next), replacement),
        };
        let matches_plan = |active: &ActivePlan| {
            active.generation == plan.generation
                && active.current == plan.current
                && !expected_next
                    .as_ref()
                    .is_some_and(|key| active.next.as_ref().map(|(next, _)| next) != Some(key))
                && !(expected_next.is_none() && active.next.is_some())
        };
        // Only operations add and remove branches, one after the other, so
        // these stay what they are.
        let (current, replaced, active_epoch) = {
            let active = self.active.lock().unwrap_or_else(|error| error.into_inner());
            let active_ref = active.as_ref().filter(|a| matches_plan(a)).ok_or(PipelineError::StalePlan)?;
            let active_epoch = active_ref.pipeline_epoch;
            let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            let find = |key: &TrackKey| reg.live.iter().find(|branch| branch.key == *key).cloned();
            let current = find(&plan.current).ok_or(PipelineError::StalePlan)?;
            let replaced = match &expected_next {
                Some(expected) => Some(find(expected).ok_or(PipelineError::StalePlan)?),
                None => None,
            };
            (current, replaced, active_epoch)
        };
        *self.pending_epoch.lock().unwrap_or_else(|error| error.into_inner()) = Some(active_epoch);
        let _pending_cleanup = PendingEpochCleanup(self.pending_epoch.clone());

        let Some(next) = replacement else {
            // Exhausted queue: drop the staged next without pausing the
            // pipeline. Removing a playing branch is the same teardown every
            // natural handover performs.
            let (guard, obsolete) = {
                let mut active = self.active.lock().unwrap_or_else(|error| error.into_inner());
                let active = active
                    .as_mut()
                    .filter(|active| matches_plan(active))
                    .ok_or(PipelineError::StalePlan)?;
                let (guard, obsolete) = if let Some(expected) = expected_next.as_ref() {
                    self.retire_live_by_key(expected)
                } else {
                    let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
                    let obsolete = reg.live.iter().position(|b| b.key != plan.current).map(|pos| reg.live.remove(pos));
                    let retirement_id = reg.alloc_retirement_id();
                    if let Some(obs) = obsolete.as_ref() {
                        reg.retiring.push(branch::RetiringBranch {
                            retirement_id,
                            elements: obs.elements.clone(),
                        });
                    }
                    (
                        RetiringGuard {
                            registry: self.registry.clone(),
                            retirement_id,
                        },
                        obsolete,
                    )
                };
                active.next = None;
                active.handover_at = None;
                active.handed_over = false;
                let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
                let removed = expected_next.as_ref().map(|expected| expected.queue_item_id);
                self.output.update_schedule(branch::schedule(&reg.live), removed);
                (guard, obsolete)
            };
            if let Some(branch) = obsolete {
                self.discard_retired(vec![branch], guard);
            }
            return Ok(());
        };

        let candidate = branch::attach_paused(
            &self.pipeline,
            &self.mixer,
            Some(&self.registry),
            self.events.clone(),
            &next.track,
            plan.generation,
            0.0,
        )?;
        let candidate_key = candidate.key.clone();

        let rollback = |candidate: Branch| {
            let (guard, candidate) = self.retire_unattached_candidates(vec![candidate]);
            self.discard_retired(candidate, guard);
        };

        let current_duration = branch::wait_branch_duration(&current).await;
        let next_duration = branch::wait_next_duration(&candidate).await;

        let timeline_origin = {
            let active = self.active.lock().unwrap_or_else(|error| error.into_inner());
            let origin = active.as_ref().filter(|a| matches_plan(a)).map(|active| active.timeline_origin);
            drop(active);
            let Some(origin) = origin else {
                rollback(candidate);
                return Err(PipelineError::StalePlan);
            };
            Duration::from_nanos(origin.nseconds())
        };
        // The mixer waits for the candidate, whose gate is closed.
        let mixed = self.mixed.get();
        if self.mixed.has_ended() {
            // Too late for a short track: it is over in the mixer before
            // anybody hears it. Its end brings the next one.
            rollback(candidate);
            return Err(PipelineError::StalePlan);
        }

        // It keeps the mixer going after the end of the current track.
        let is_waiting = replaced.as_ref().is_some_and(|replaced| !replaced.has_failed());
        // The start of the staged track is on its way to the listeners
        // already. It stays, or they would hear two starts in a row.
        if is_waiting && replaced.is_some_and(|replaced| branch::started(&replaced, mixed)) {
            rollback(candidate);
            return Err(PipelineError::StalePlan);
        }
        // An earlier transition may have cut the end of the file off.
        let current_duration = [current_duration, branch::media_end(&current)].into_iter().flatten().min();
        let transition = resolve_transition(
            next.transition,
            current_duration,
            next_duration,
            branch::seekable(&current),
            branch::seekable(&candidate),
        );
        let applied = transition::apply_rolling(
            transition,
            &current,
            &candidate,
            current_duration,
            timeline_origin,
            mixed,
            next.track.wait,
            is_waiting,
        );
        let handover_at = match applied {
            Ok(schedule) => schedule.handover,
            Err(error) => {
                rollback(candidate);
                return Err(error);
            }
        };

        if let Err(error) = branch::prepare(&candidate) {
            rollback(candidate);
            return Err(error);
        }

        #[cfg(test)]
        if let Some(mut hook) = self.pre_commit_hook.lock().unwrap_or_else(|error| error.into_inner()).take() {
            if let Err(error) = hook() {
                rollback(candidate);
                return Err(error);
            }
        }

        let (guard, obsolete, release_action) = {
            let mut active_guard = self.active.lock().unwrap_or_else(|error| error.into_inner());
            let Some(active) = active_guard.as_mut().filter(|a| matches_plan(a)) else {
                drop(active_guard);
                rollback(candidate);
                return Err(PipelineError::StalePlan);
            };

            let mut reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
            if reg.is_preparing_failed(&candidate_key) {
                drop(reg);
                drop(active_guard);
                rollback(candidate);
                return Err(PipelineError::Pipeline("preparing candidate decode failed".into()));
            }

            reg.unregister_preparing(&candidate_key);
            let release_action = branch::take_paused_release(&candidate);
            // The staged track that is replaced, or the one before the current.
            let replaced = if let Some(expected) = expected_next.as_ref() {
                reg.live.iter().position(|b| b.key == *expected)
            } else {
                reg.live.iter().position(|b| b.key != plan.current)
            };
            if let Some(index) = replaced {
                let replaced = reg.live.remove(index);
                branch::end_with_fade(&replaced);
                reg.leaving.push(replaced);
            }
            let obsolete: Vec<_> = reg
                .leaving
                .extract_if(.., |branch| branch::remaining(branch, mixed).is_zero())
                .collect();

            let retirement_id = reg.alloc_retirement_id();
            for obs in &obsolete {
                reg.retiring.push(branch::RetiringBranch {
                    retirement_id,
                    elements: obs.elements.clone(),
                });
            }

            reg.live.push(Arc::new(candidate));
            let removed = expected_next.as_ref().map(|expected| expected.queue_item_id);
            self.output.update_schedule(branch::schedule(&reg.live), removed);
            active.next = Some((next.track.key, next.track.metadata));
            active.handover_at = handover_at;
            active.handed_over = false;

            let guard = RetiringGuard {
                registry: self.registry.clone(),
                retirement_id,
            };
            (guard, obsolete, release_action)
        };

        if let Some(action) = release_action {
            branch::apply_paused_release(action);
        }
        self.discard_retired(obsolete, guard);

        Ok(())
    }

    async fn set_playing(&self, playing: bool) -> Result<(), PipelineError> {
        if playing {
            // First, so that the buffer is read. A pause can leave the sink
            // waiting for room in it, with a lock that this change needs.
            self.output.open();
            self.set_state(PipelineState::Playing).inspect_err(|_| self.output.hold_back())
        } else {
            self.output.hold_back();
            self.set_state(PipelineState::Paused)
        }
    }

    async fn snapshot(&self) -> Result<PipelineSnapshot, PipelineError> {
        let mut snapshot = self.snapshot.lock().unwrap_or_else(|error| error.into_inner());
        if snapshot.state != PipelineState::Stopped {
            if let Some(active) = self.active.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
                snapshot.elapsed = Duration::from_nanos(active.last_elapsed.saturating_sub(active.current_epoch).nseconds());
                let reg = self.registry.lock().unwrap_or_else(|error| error.into_inner());
                let (mixed, read) = (self.mixed.get(), self.output.position());
                snapshot.ahead = mixed.saturating_sub(read);
                snapshot.remaining = reg.remaining(mixed);
                snapshot.next = active.next.as_ref().and_then(|(key, _)| {
                    let next = reg.live.iter().find(|branch| branch.key == *key)?;
                    let starts_in = branch::offset(next).as_nanos() as i64 - read.as_nanos() as i64;
                    Some((key.queue_item_id, TimeDelta::nanoseconds(starts_in)))
                });
            }
        }
        Ok(snapshot.clone())
    }

    async fn stop(&self) -> Result<(), PipelineError> {
        *self.replacing.lock().unwrap_or_else(|error| error.into_inner()) = None;
        self.output.close();
        let (guard, obsolete) = self.retire_all_live();
        self.discard_retired(obsolete, guard);
        {
            // Under the lock, so a handover on the streaming thread cannot
            // publish its title afterwards.
            let mut active = self.active.lock().unwrap_or_else(|error| error.into_inner());
            *active = None;
            self.metadata.send_replace(None);
        }
        self.set_state(PipelineState::Stopped)
    }
}

impl GStreamerPipelineFactory {
    pub(super) fn create_pipeline(
        &self,
        config: PipelineConfig,
    ) -> Result<(Arc<GStreamerPipeline>, mpsc::UnboundedReceiver<PipelineEvent>), PipelineError> {
        let graph::Backbone {
            pipeline,
            mixer,
            mixed,
            prebuffer,
            clock_gate,
            sink,
        } = graph::build_backbone(config.output, self.paced_by_clock)?;
        let (events, receiver) = mpsc::unbounded_channel();
        let active: Arc<Mutex<Option<ActivePlan>>> = Arc::new(Mutex::new(None));
        let replacing: Arc<Mutex<Option<ReplaceCancellation>>> = Arc::new(Mutex::new(None));
        let pending_epoch: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let metadata = watch::Sender::new(None);
        let registry = Arc::new(Mutex::new(branch::BranchRegistry::new()));
        bus::install(
            &pipeline,
            &clock_gate,
            &sink,
            mixed.clone(),
            registry.clone(),
            metadata.clone(),
            active.clone(),
            replacing.clone(),
            pending_epoch.clone(),
            events.clone(),
        )?;
        let pipeline = Arc::new(GStreamerPipeline {
            pipeline,
            mixer,
            mixed,
            prebuffer,
            output: output::Output::new(sink),
            metadata,
            registry,
            active,
            replacing,
            pending_epoch,
            snapshot: Mutex::new(PipelineSnapshot::STOPPED),
            events,
            #[cfg(test)]
            pre_commit_hook: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            post_commit_hook: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            teardown_hook: Arc::new(Mutex::new(None)),
        });
        Ok((pipeline, receiver))
    }
}

#[async_trait]
impl PlaybackPipelineFactory for GStreamerPipelineFactory {
    async fn create(&self, config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
        watched::watch(Arc::new(Unwatched(self.clone())), config, watched::PATIENCE).await
    }
}

/// Makes pipelines whose operations block, some of them for as long as
/// GStreamer likes.
struct Unwatched(GStreamerPipelineFactory);

#[async_trait]
impl PlaybackPipelineFactory for Unwatched {
    async fn create(&self, config: PipelineConfig) -> Result<PipelineInstance, PipelineError> {
        let (pipeline, events) = self.0.create_pipeline(config)?;
        Ok(PipelineInstance {
            program: Box::new(output::Program(pipeline.output.clone())),
            metadata: pipeline.metadata.subscribe(),
            pipeline,
            events,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::capture::{self, Source};
    use crate::broadcast::clip::ClipSource;
    use crate::broadcast::engine::ProgramEngine;
    use crate::broadcast::mixer::PcmSource;
    use crate::broadcast::overlay::Cue;
    use crate::broadcast::{samples_in_ms, PcmBlock, BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};
    use crate::streamer::controller::StationController;
    use crate::streamer::pipeline::{
        LoudnessConfig, PipelineTrack, PlannedNext, TransitionConfig, TransitionMode, TransitionPlan, TransitionPlanner,
    };
    use crate::streamer::runtime::StationRuntime;
    use crate::streamer::testsupport::{self, track, write_wav, RecordingDeck};
    use std::path::PathBuf;
    use tokio::sync::mpsc;
    struct GstHarness {
        pipeline: Arc<GStreamerPipeline>,
        events: mpsc::UnboundedReceiver<PipelineEvent>,
        files: Vec<tempfile::NamedTempFile>,
    }

    impl GstHarness {
        async fn new() -> Self {
            let (pipeline, events) = GStreamerPipelineFactory::paced_by_clock()
                .create_pipeline(testsupport::pipeline_config())
                .unwrap();
            Self {
                pipeline,
                events,
                files: Vec::new(),
            }
        }

        async fn start_playing(generation: u64) -> Self {
            let mut harness = Self::new().await;
            let track = harness.track(Duration::from_secs(2), 8_000, 0);
            let plan = initial_plan(generation, track, None, TransitionPlan::Cut);
            harness.pipeline.replace(plan).await.unwrap();
            harness
        }
        fn wav(&mut self, duration: Duration, sample: i16) -> PathBuf {
            let file = tempfile::NamedTempFile::new().unwrap();
            write_wav(file.path(), duration, sample);
            let path = file.path().to_path_buf();
            self.files.push(file);
            path
        }

        /// Writes a tone WAV, keeps it alive, and builds the matching track.
        fn track(&mut self, duration: Duration, sample: i16, position: i32) -> PipelineTrack {
            let file = self.wav(duration, sample);
            track(&file, position)
        }

        /// The next pipeline event within the standard bounded timeout.
        async fn next_event(&mut self) -> PipelineEvent {
            tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("pipeline event timeout")
                .expect("event channel closed")
        }

        /// Waits (bounded) for an event matching `predicate`.
        /// Uses 10s timeout because multi-track clocked handovers play real audio for up to 6s.
        async fn wait_for_event(&mut self, predicate: impl Fn(&PipelineEvent) -> bool) -> PipelineEvent {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Some(event) = self.events.recv().await {
                        if predicate(&event) {
                            return event;
                        }
                    } else {
                        panic!("event channel closed");
                    }
                }
            })
            .await
            .expect("pipeline event timeout")
        }

        fn post_error(&self, src: &impl IsA<gst::Object>, message: &str) {
            let msg = gst::message::Error::builder(gst::StreamError::Failed, message).src(src).build();
            self.pipeline
                .gst_pipeline()
                .bus()
                .expect("pipeline has bus")
                .post(msg)
                .expect("message posted to bus");
        }

        fn try_recv_event(&mut self) -> Option<PipelineEvent> {
            self.events.try_recv().ok()
        }

        fn take_events(&mut self) -> mpsc::UnboundedReceiver<PipelineEvent> {
            let (_tx, rx) = mpsc::unbounded_channel();
            std::mem::replace(&mut self.events, rx)
        }

        async fn stop(&self) {
            self.pipeline.stop().await.unwrap();
        }

        async fn start_with_current(&mut self) -> (PipelineTrack, PipelineTrack) {
            let track_a = self.track(Duration::from_secs(4), 8_000, 0);
            let track_b = self.track(Duration::from_secs(4), -8_000, 1);
            let initial_plan = PairPlan {
                generation: 1,
                pipeline_epoch: 1,
                fade_out: Duration::ZERO,
                current: track_a.clone(),
                next: None,
                mode: ReplaceMode::InitialReplaceFromStopped,
            };
            self.pipeline.replace(initial_plan).await.unwrap();
            assert_eq!(self.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
            (track_a, track_b)
        }

        async fn start_with_current_and_next(&mut self) -> (PipelineTrack, PipelineTrack, PipelineTrack) {
            let track_a = self.track(Duration::from_secs(4), 8_000, 0);
            let track_b = self.track(Duration::from_secs(4), -8_000, 1);
            let track_c = self.track(Duration::from_secs(4), 4_000, 2);
            let initial_plan = PairPlan {
                generation: 1,
                pipeline_epoch: 1,
                fade_out: Duration::ZERO,
                current: track_a.clone(),
                next: Some(PlannedNext {
                    track: track_b.clone(),
                    transition: TransitionPlan::Cut,
                }),
                mode: ReplaceMode::InitialReplaceFromStopped,
            };
            self.pipeline.replace(initial_plan).await.unwrap();
            assert_eq!(self.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
            (track_a, track_b, track_c)
        }
    }

    #[tokio::test]
    async fn media_branch_decoder_error_emits_decode_failed() {
        let mut harness = GstHarness::start_playing(1).await;
        let (source, track_key) = {
            let reg = harness.pipeline.registry.lock().unwrap();
            (reg.live[0].source.clone(), reg.live[0].key.clone())
        };
        harness.post_error(&source, "corrupt audio payload");

        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::DecodeFailed { generation: 1, ref track, ref message } if track == &track_key && message.contains("corrupt audio payload")),
            "expected DecodeFailed event for media branch error, got {event:?}"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn a_pipeline_that_played_is_freed_with_its_last_reference() {
        for stopped in [true, false] {
            let mut harness = GstHarness::new().await;
            let current = harness.track(Duration::from_secs(2), 8_000, 0);
            let next = harness.track(Duration::from_secs(2), 8_000, 1);
            let plan = initial_plan(1, current, Some(next), TransitionPlan::Cut);
            harness.pipeline.replace(plan).await.unwrap();
            let pipeline = harness.pipeline.gst_pipeline().downgrade();
            if stopped {
                harness.pipeline.stop().await.unwrap();
            }
            drop(harness);
            assert!(pipeline.upgrade().is_none());
        }
    }

    /// The pipeline changes the state of its elements from threads of its own,
    /// for example once the last one it waited for was taken out. One that is
    /// started again would be freed while its thread runs.
    #[tokio::test]
    async fn a_removed_branch_stays_off_while_the_pipeline_changes_its_state() {
        let mut harness = GstHarness::new().await;
        let track = harness.track(Duration::from_secs(10), 8_000, 0);
        let GStreamerPipeline {
            pipeline, mixer, events, ..
        } = &*harness.pipeline;
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    let _ = pipeline.set_state(gst::State::Paused);
                    let _ = pipeline.set_state(gst::State::Playing);
                }
            });
            let running: Vec<_> = (0..150)
                .filter_map(|_| {
                    let branch = branch::attach_paused(pipeline, mixer, None, events.clone(), &track, 1, 1.0).unwrap();
                    branch::prepare(&branch).unwrap();
                    let elements = branch.elements.clone();
                    branch::discard(pipeline, mixer, &branch);
                    let running = elements.iter().find(|element| element.current_state() != gst::State::Null)?;
                    Some(format!("{} is {:?}", running.name(), running.current_state()))
                })
                .collect();
            done.store(true, Ordering::Release);
            assert!(running.is_empty(), "{} of 150: {running:?}", running.len());
        });
        harness.stop().await;
    }

    /// A pause right behind a start can find the sink in the middle of waking
    /// up. It then waits for room in its buffer with a lock in its hands that
    /// the next start needs.
    #[tokio::test]
    async fn pausing_and_playing_in_quick_succession_never_hangs() {
        let ReadHarness {
            mut inner, mut program, ..
        } = ReadHarness::new().await;
        let track = inner.track(Duration::from_secs(60), 8_000, 0);
        let plan = initial_plan(1, track, None, TransitionPlan::Cut);
        inner.pipeline.replace(plan).await.unwrap();
        let is_over = Arc::new(AtomicBool::new(false));
        let stopped = is_over.clone();
        let reading = std::thread::spawn(move || {
            let mut block = [0; BLOCK_SAMPLES];
            while !stopped.load(Ordering::Acquire) {
                program.read(&mut block);
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        let (done, is_done) = std::sync::mpsc::channel();
        let pipeline = inner.pipeline.clone();
        let runtime = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            for _ in 0..3_000 {
                for playing in [false, true] {
                    runtime.block_on(pipeline.set_playing(playing)).unwrap();
                }
            }
            let _ = done.send(());
        });
        is_done.recv_timeout(Duration::from_secs(30)).expect("a change of the state hangs");
        is_over.store(true, Ordering::Release);
        reading.join().unwrap();
        inner.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn stale_generation_branch_error_preserves_branch_generation() {
        let mut harness = GstHarness::start_playing(1).await;
        let (source, track_key) = {
            let reg = harness.pipeline.registry.lock().unwrap();
            (reg.live[0].source.clone(), reg.live[0].key.clone())
        };
        // Advance active plan to generation 2
        {
            let mut active = harness.pipeline.active.lock().unwrap();
            active.as_mut().unwrap().generation = 2;
        }

        // Post error on generation 1 branch
        harness.post_error(&source, "late error from branch G1");

        // Event MUST preserve generation 1 from the branch
        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::DecodeFailed { generation: 1, ref track, ref message } if track == &track_key && message.contains("late error from branch G1")),
            "branch error must preserve branch's generation 1 even when active is generation 2, got {event:?}"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn initial_replace_error_before_active_plan_commit_is_not_dropped() {
        let mut harness = GstHarness::new().await;
        let file_a = harness.wav(Duration::from_secs(2), 8_000);
        let file_b = harness.wav(Duration::from_secs(2), -8_000);
        let mut song_a = testsupport::queued_song("song_a", 0);
        song_a.file_path = file_a.to_str().unwrap().to_string();
        let mut song_b = testsupport::queued_song("song_b", 1);
        song_b.file_path = file_b.to_str().unwrap().to_string();
        let track_a = StationController::track(song_a);
        let track_b = StationController::track(song_b);
        let track_key = track_a.key.clone();

        // Setup hook in GStreamerPipeline: right after branches are created
        // and pending_generation is set, but BEFORE ActivePlan is committed,
        // inject an error on branch A's uridecodebin source element!
        let pipeline_for_hook = harness.pipeline.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));
        harness.pipeline.set_pre_commit_hook(move || {
            assert!(
                pipeline_for_hook.active.lock().unwrap().is_none(),
                "active plan must not be committed yet"
            );
            assert_eq!(*pipeline_for_hook.pending_epoch.lock().unwrap(), Some(1));
            let source_a = {
                let reg = pipeline_for_hook.registry.lock().unwrap();
                assert!(!reg.preparing.is_empty(), "branch A must be preparing");
                reg.preparing[0].elements[0].clone()
            };
            let error_msg = gst::message::Error::builder(gst::StreamError::Failed, "early decode failure during initial replace")
                .src(&source_a)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            Ok(())
        });

        let plan = initial_plan(1, track_a, Some(track_b), TransitionPlan::Cut);
        let result = harness.pipeline.replace(plan).await;
        assert!(result.is_err(), "initial replace must return Err on early decode failure");
        hook_ran_rx.await.expect("pre-commit hook must have run");

        // Bus handler MUST emit DecodeFailed for track A with generation 1 (NOT dropped, NOT FatalPipeline)
        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::DecodeFailed { generation: 1, ref track, ref message } if track == &track_key && message.contains("early decode failure")),
            "error before active plan commit must emit DecodeFailed for track A, got {event:?}"
        );
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn backbone_error_during_pending_operation_uses_pipeline_epoch() {
        let mut harness = GstHarness::start_playing(1).await;
        let prebuffer = harness.pipeline.prebuffer_element();
        let file_c = harness.wav(Duration::from_secs(2), 8_000);
        let mut song_c = testsupport::queued_song("song_c", 2);
        song_c.file_path = file_c.to_str().unwrap().to_string();
        let track_c = StationController::track(song_c);

        // Active plan is generation 1, pipeline_epoch 1.
        assert_eq!(harness.pipeline.active.lock().unwrap().as_ref().unwrap().generation, 1);
        assert_eq!(harness.pipeline.active.lock().unwrap().as_ref().unwrap().pipeline_epoch, 1);

        // Setup hook: during replace generation 2, before active commit, post error on prebuffer!
        let pipeline_for_hook = harness.pipeline.clone();
        let prebuffer_for_hook = prebuffer.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));
        harness.pipeline.set_pre_commit_hook(move || {
            assert_eq!(*pipeline_for_hook.pending_epoch.lock().unwrap(), Some(1));
            assert_eq!(pipeline_for_hook.active.lock().unwrap().as_ref().unwrap().generation, 1);
            let error_msg = gst::message::Error::builder(gst::StreamError::Failed, "backbone prebuffer failed during replace G2")
                .src(&prebuffer_for_hook)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            Ok(())
        });
        let replace_plan = PairPlan {
            generation: 2,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: harness.pipeline.active.lock().unwrap().as_ref().unwrap().current.clone(),
            },
            current: track_c,
            next: None,
        };
        let _ = harness.pipeline.replace(replace_plan).await;
        hook_ran_rx.await.expect("pre-commit hook must have run");

        // Bus event MUST carry pipeline_epoch 1!
        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 1, ref message } if message.contains("backbone prebuffer failed during replace G2")),
            "fatal backbone error during pending operation G2 must carry pipeline_epoch 1, got {event:?}"
        );
        harness.stop().await;
    }
    #[tokio::test]
    #[ignore]
    async fn stale_replace_plan_does_not_claim_backbone_error_and_preserves_pipeline_epoch() {
        let mut harness = GstHarness::start_playing(1).await;
        let prebuffer = harness.pipeline.prebuffer_element();
        let file_c = harness.wav(Duration::from_secs(2), 8_000);
        let mut song_c = testsupport::queued_song("song_c", 2);
        song_c.file_path = file_c.to_str().unwrap().to_string();
        let track_c = StationController::track(song_c);

        // Active plan is generation 1, epoch 1.
        assert_eq!(harness.pipeline.active.lock().unwrap().as_ref().unwrap().generation, 1);
        assert_eq!(harness.pipeline.active.lock().unwrap().as_ref().unwrap().pipeline_epoch, 1);

        // A stale replace plan with wrong expected_generation 99:
        let stale_replace_plan = PairPlan {
            generation: 2,
            pipeline_epoch: 99,
            fade_out: Duration::ZERO,
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 99,
                expected_current: harness.pipeline.active.lock().unwrap().as_ref().unwrap().current.clone(),
            },
            current: track_c,
            next: None,
        };
        let result = harness.pipeline.replace(stale_replace_plan).await;
        assert!(matches!(result, Err(PipelineError::StalePlan)));

        // Pending epoch MUST NOT have been published / must be None.
        assert_eq!(*harness.pipeline.pending_epoch.lock().unwrap(), None);

        // Inject backbone error on prebuffer
        harness.post_error(&prebuffer, "prebuffer error during active G1 after rejected stale replace");

        // FatalPipeline MUST carry active pipeline_epoch 1!
        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 1, ref message } if message.contains("prebuffer error during active G1")),
            "fatal backbone error after rejected stale replace must use active pipeline_epoch 1, got {event:?}"
        );
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn stale_roll_plan_does_not_claim_backbone_error_and_preserves_pipeline_epoch() {
        let mut harness = GstHarness::start_playing(1).await;
        let mixer = harness.pipeline.mixer_element();
        let file_c = harness.wav(Duration::from_secs(2), 8_000);
        let mut song_c = testsupport::queued_song("song_c", 2);
        song_c.file_path = file_c.to_str().unwrap().to_string();
        let track_c = StationController::track(song_c);

        // Active plan is generation 1, epoch 1.
        assert_eq!(harness.pipeline.active.lock().unwrap().as_ref().unwrap().generation, 1);
        assert_eq!(harness.pipeline.active.lock().unwrap().as_ref().unwrap().pipeline_epoch, 1);

        // A stale roll plan with mismatched generation 99:
        let stale_roll_plan = RollingPlan {
            generation: 99,
            current: harness.pipeline.active.lock().unwrap().as_ref().unwrap().current.clone(),
            change: RollingChange::Attach(PlannedNext {
                track: track_c,
                transition: TransitionPlan::Cut,
            }),
        };
        let result = harness.pipeline.roll(stale_roll_plan).await;
        assert!(matches!(result, Err(PipelineError::StalePlan)));

        // Pending epoch MUST NOT have been published / must be None.
        assert_eq!(*harness.pipeline.pending_epoch.lock().unwrap(), None);

        // Inject backbone error on mixer
        harness.post_error(&mixer, "mixer error during active G1 after rejected stale roll");

        // FatalPipeline MUST carry active pipeline_epoch 1!
        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 1, ref message } if message.contains("mixer error during active G1")),
            "fatal backbone error after rejected stale roll must use active pipeline_epoch 1, got {event:?}"
        );
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn branch_discard_does_not_flush_or_break_surviving_stream() {
        let mut harness = GstHarness::new().await;
        let file_a = harness.wav(Duration::from_secs(3), 8_000);
        let file_b = harness.wav(Duration::from_secs(2), -8_000);
        let file_c = harness.wav(Duration::from_secs(2), 8_000);
        let mut song_a = testsupport::queued_song("song_a", 0);
        song_a.file_path = file_a.to_str().unwrap().to_string();
        let mut song_b = testsupport::queued_song("song_b", 1);
        song_b.file_path = file_b.to_str().unwrap().to_string();
        let mut song_c = testsupport::queued_song("song_c", 2);
        song_c.file_path = file_c.to_str().unwrap().to_string();
        let track_a = StationController::track(song_a);
        let track_b = StationController::track(song_b);
        let track_c = StationController::track(song_c);
        let key_b = track_b.key.clone();

        // 1. Initial replace: track A current, track B next
        harness
            .pipeline
            .replace(initial_plan(1, track_a.clone(), Some(track_b), TransitionPlan::Cut))
            .await
            .unwrap();

        assert_eq!(harness.pipeline.registry.lock().unwrap().live.len(), 2);
        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);

        // 2. Roll ReplaceNext: replaces obsolete branch B with branch C (discarding B)
        let roll_plan = RollingPlan {
            generation: 1,
            current: track_a.key.clone(),
            change: RollingChange::ReplaceNext {
                expected_next: key_b,
                replacement: Some(PlannedNext {
                    track: track_c.clone(),
                    transition: TransitionPlan::Cut,
                }),
            },
        };
        harness.pipeline.roll(roll_plan).await.unwrap();

        // 3. Verify surviving branch A and new branch C exist, and obsolete branch B was discarded
        {
            let reg = harness.pipeline.registry.lock().unwrap();
            assert_eq!(reg.live.len(), 2);
            assert_eq!(reg.live[0].key, track_a.key);
            assert_eq!(reg.live[1].key, track_c.key);
        }
        // 4. Verify downstream is NOT in flushing state: buffers continue flowing from clock_gate
        let clock_gate = harness.pipeline.pipeline.by_name("clock_gate").expect("clock gate present");
        let gate_src = clock_gate.static_pad("src").expect("clock gate src pad");
        let (buf_tx, mut buf_rx) = mpsc::unbounded_channel();
        let _probe = gate_src.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if info.buffer().is_some() {
                let _ = buf_tx.send(());
            }
            gst::PadProbeReturn::Ok
        });

        for _ in 0..5 {
            tokio::time::timeout(Duration::from_secs(5), buf_rx.recv())
                .await
                .expect("audio buffers must continue flowing downstream after branch discard")
                .expect("buffer channel open");
        }

        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
        harness.stop().await;
    }

    struct RealRuntimeFixture {
        harness: GstHarness,
        runtime: StationRuntime,
        song_a: crate::streamer::SongInfo,
        song_b: crate::streamer::SongInfo,
    }

    async fn start_real_runtime_with_two_tracks() -> RealRuntimeFixture {
        let mut harness = GstHarness::new().await;
        let file_a = harness.wav(Duration::from_secs(4), 8_000);
        let file_b = harness.wav(Duration::from_secs(4), -8_000);
        let mut song_a = testsupport::queued_song("song_a", 0);
        song_a.file_path = file_a.to_str().unwrap().to_string();
        let mut song_b = testsupport::queued_song("song_b", 1);
        song_b.file_path = file_b.to_str().unwrap().to_string();

        let controller = crate::streamer::controller::test_controller(harness.pipeline.clone(), vec![song_a.clone(), song_b.clone()]);
        let events = harness.take_events();
        let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));

        runtime.play().await.unwrap();

        testsupport::wait_for_timeout(Duration::from_secs(5), "pipeline to start playing track A", || {
            harness.pipeline.snapshot.lock().unwrap().state == PipelineState::Playing
                && !harness.pipeline.registry.lock().unwrap().live.is_empty()
        })
        .await;

        RealRuntimeFixture {
            harness,
            runtime,
            song_a,
            song_b,
        }
    }

    #[tokio::test]
    async fn real_gstreamer_bus_error_recovers_through_runtime_event_loop() {
        let fixture = start_real_runtime_with_two_tracks().await;

        let source_a = {
            let reg = fixture.harness.pipeline.registry.lock().unwrap();
            reg.live[0].source.clone()
        };
        // 2. Post real GST_MESSAGE_ERROR on branch A source element
        fixture.harness.post_error(&source_a, "corrupt payload on playing track A");

        // 3. StationRuntime event loop receives DecodeFailed -> prepares Replace -> driver runs Replace -> commits skip to track B
        testsupport::wait_for_async_timeout(
            Duration::from_secs(5),
            "runtime to recover and switch current track to song B",
            || async {
                matches!(
                    fixture.runtime.status().await,
                    Ok(crate::streamer::StatusEvent::State { ref title, playing: true, .. }) if title == &fixture.song_b.title
                )
            },
        )
        .await;

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn real_gstreamer_fatal_backbone_error_before_commit_stops_runtime_cleanly() {
        let fixture = start_real_runtime_with_two_tracks().await;

        // 2. Set hook: during Replace G2 (skip to song B), before active commit:
        //    - post fatal error on prebuffer
        //    - signal hook_entered
        //    - wait for release barrier
        let pipeline_for_hook = fixture.harness.pipeline.clone();
        let prebuffer = fixture.harness.pipeline.prebuffer_element();
        let (hook_entered_tx, hook_entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let hook_entered_tx = std::sync::Mutex::new(Some(hook_entered_tx));

        fixture.harness.pipeline.set_pre_commit_hook(move || {
            let error_msg = gst::message::Error::builder(
                gst::StreamError::Failed,
                "fatal prebuffer crash during accepted replace before commit",
            )
            .src(&prebuffer)
            .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            tokio::task::block_in_place(|| {
                let _ = release_rx.recv();
            });
            Ok(())
        });

        // 3. Trigger skip to song B in background task while playing
        let skip_runtime = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { skip_runtime.skip().await });
        hook_entered_rx.await.expect("pre-commit hook must have run and paused replace");

        // 4. StationRuntime processes FatalPipeline and transitions controller to Stopped WHILE Replace is still paused in pre-commit
        testsupport::wait_for_async_timeout(
            Duration::from_secs(5),
            "controller to stop after backbone fatal error before replace commit",
            || async { matches!(fixture.runtime.state().await, Ok(crate::streamer::pipeline::PipelineState::Stopped)) },
        )
        .await;

        // 5. Unblock the replace operation so executor can finish draining
        let _ = release_tx.send(());
        let _ = skip_handle.await;

        // 6. Station remains Stopped
        assert!(matches!(
            fixture.runtime.status().await,
            Ok(crate::streamer::StatusEvent::State { playing: false, .. })
        ));

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test]
    #[ignore]
    async fn real_gstreamer_fatal_backbone_error_during_failed_pending_replace_stops_runtime() {
        let fixture = start_real_runtime_with_two_tracks().await;

        // 2. Set hook on pipeline to make replace fail and inject backbone error
        let pipeline_for_hook = fixture.harness.pipeline.clone();
        let prebuffer = fixture.harness.pipeline.prebuffer_element();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));
        fixture.harness.pipeline.set_pre_commit_hook(move || {
            let error_msg = gst::message::Error::builder(gst::StreamError::Failed, "fatal prebuffer crash during failed replace")
                .src(&prebuffer)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            Err(PipelineError::Pipeline("injected hardware fault during replace".into()))
        });

        // 3. Trigger skip in background task while playing
        let skip_runtime = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { skip_runtime.skip().await });
        hook_ran_rx.await.expect("pre-commit hook must have run");

        // 4. Skip MUST fail with Err because replace operation returned Err
        let skip_result = skip_handle.await.expect("skip task panicked");
        assert!(skip_result.is_err(), "skip must return Err on failed replace operation");

        // 5. StationRuntime processes FatalPipeline and transitions to Stopped
        testsupport::wait_for_async_timeout(Duration::from_secs(5), "station to stop after fatal error", || async {
            matches!(
                fixture.runtime.status().await,
                Ok(crate::streamer::StatusEvent::State { playing: false, .. })
            )
        })
        .await;

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test]
    #[ignore]
    async fn retiring_branch_error_during_discard_is_suppressed_without_deadlock() {
        let mut harness = GstHarness::start_playing(1).await;
        let pipeline = harness.pipeline.clone();

        let (hook_entered_tx, hook_entered_rx) = tokio::sync::oneshot::channel();
        let hook_entered_tx = std::sync::Mutex::new(Some(hook_entered_tx));

        // When discard is called during force_stopped, the hook runs while
        // discard is executing. The hook posts an error on the pipeline bus
        // from the REAL retiring branch source element.
        harness.pipeline.set_teardown_hook(move |branch| {
            let error_msg = gst::message::Error::builder(gst::StreamError::Failed, "simulated corrupt source on retiring branch")
                .src(&branch.source)
                .build();
            let _ = pipeline.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
        });

        // Trigger teardown
        harness.pipeline.force_stopped();

        hook_entered_rx
            .await
            .expect("teardown hook must have executed during branch discard");

        // Verify:
        // 1. Teardown completes without deadlock
        // 2. Error from retiring branch was suppressed -> NO event emitted
        assert!(
            harness.try_recv_event().is_none(),
            "error from retiring branch during discard must be suppressed and emit no event"
        );
        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Stopped);
        assert!(harness.pipeline.registry.lock().unwrap().live.is_empty());
    }

    fn preparing_source(pipeline: &GStreamerPipeline, key: &TrackKey, expected_generation: u64) -> gst::Element {
        let reg = pipeline.registry.lock().unwrap();
        let prep = reg
            .preparing
            .iter()
            .find(|p| p.key == *key)
            .expect("candidate must be in preparing branches");
        assert_eq!(prep.generation, expected_generation);
        prep.elements.first().cloned().expect("preparing branch must have elements")
    }

    #[tokio::test]
    async fn active_replace_candidate_media_error_is_classified_as_decode_failed_and_not_fatal_pipeline() {
        let mut harness = GstHarness::new().await;
        let (track_a, track_b) = harness.start_with_current().await;
        let pipeline_weak = Arc::downgrade(&harness.pipeline);
        let a_key = track_a.key.clone();
        let b_key = track_b.key.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));
        harness.pipeline.set_pre_commit_hook(move || {
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return Err(PipelineError::Pipeline("pipeline dropped".into()));
            };

            // 1. Verify old track A is still active & live
            assert_eq!(
                pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
                Some(&a_key),
                "old track A must still be active"
            );
            assert!(
                pipeline.registry.lock().unwrap().live.iter().any(|b| b.key == a_key),
                "old track A must still be in live branches"
            );
            // 2. Verify candidate B is registered in preparing
            let b_source = preparing_source(&pipeline, &b_key, 2);

            // 3. Verify candidate B is a child/descendant of gst::Pipeline
            assert!(
                bus::is_element_or_child(b_source.upcast_ref(), pipeline.pipeline.upcast_ref()),
                "candidate B must be a child of gst::Pipeline"
            );

            // 4. Post GST_MESSAGE_ERROR from candidate B source element
            let error_msg = gst::message::Error::builder(gst::StreamError::Decode, "corrupt candidate media payload")
                .src(&b_source)
                .build();
            let _ = pipeline.pipeline.bus().unwrap().post(error_msg);

            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }

            // Hook returns Ok(()) — the decode error itself must drive rollback!
            Ok(())
        });

        let active_replace_plan = PairPlan {
            generation: 2,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_b.clone(),
            next: None,
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: track_a.key.clone(),
            },
        };

        let result = harness.pipeline.replace(active_replace_plan).await;
        assert!(result.is_err(), "active replace must fail when candidate B emits media error");

        hook_ran_rx.await.expect("pre-commit hook must have executed");

        // 5. Verify the error event sent to controller:
        // MUST be DecodeFailed { generation: 2, track: track_b.key }
        // MUST NOT be FatalPipeline
        let event = harness.try_recv_event().expect("an event must be emitted");
        match event {
            PipelineEvent::DecodeFailed { generation, track, .. } => {
                assert_eq!(generation, 2);
                assert_eq!(track, track_b.key);
            }
            other => panic!("expected PipelineEvent::DecodeFailed, got {other:?}"),
        }
        assert!(harness.try_recv_event().is_none(), "no second event must be emitted");

        // 6. Old track A remains playing & intact
        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
        assert_eq!(
            harness.pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
            Some(&track_a.key)
        );
        assert!(harness.pipeline.registry.lock().unwrap().live.iter().any(|b| b.key == track_a.key));
        assert!(harness.pipeline.registry.lock().unwrap().preparing.is_empty());
    }

    #[tokio::test]
    #[ignore]
    async fn active_replace_pending_next_candidate_error_keeps_valid_current() {
        let mut harness = GstHarness::new().await;
        let (track_a, track_b, track_c) = harness.start_with_current_and_next().await;

        let pipeline_weak = Arc::downgrade(&harness.pipeline);
        let c_key = track_c.key.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));

        harness.pipeline.set_pre_commit_hook(move || {
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return Err(PipelineError::Pipeline("pipeline dropped".into()));
            };

            // Verify candidate C is registered in preparing
            let c_source = preparing_source(&pipeline, &c_key, 2);

            // Verify candidate C is a child of gst::Pipeline
            assert!(
                bus::is_element_or_child(c_source.upcast_ref(), pipeline.pipeline.upcast_ref()),
                "candidate C must be a child of gst::Pipeline"
            );

            // Post GST_MESSAGE_ERROR from candidate C source element
            let error_msg = gst::message::Error::builder(gst::StreamError::Decode, "corrupt next candidate media payload")
                .src(&c_source)
                .build();
            let _ = pipeline.pipeline.bus().unwrap().post(error_msg);

            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }

            // Hook returns Ok(()) — error alone drives rollback!
            Ok(())
        });

        let active_replace_plan = PairPlan {
            generation: 2,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_b.clone(),
            next: Some(PlannedNext {
                track: track_c.clone(),
                transition: TransitionPlan::Cut,
            }),
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: track_a.key.clone(),
            },
        };

        let result = harness.pipeline.replace(active_replace_plan).await;
        assert!(result.is_err(), "active replace must fail when candidate C emits media error");

        hook_ran_rx.await.expect("pre-commit hook must have executed");

        // Verify the error event sent to controller is DecodeFailed for track C
        let event = harness.try_recv_event().expect("an event must be emitted");
        match event {
            PipelineEvent::DecodeFailed { generation, track, .. } => {
                assert_eq!(generation, 2);
                assert_eq!(track, track_c.key);
            }
            other => panic!("expected PipelineEvent::DecodeFailed, got {other:?}"),
        }
        assert!(harness.try_recv_event().is_none(), "no second event must be emitted");

        // Old track A remains playing & intact, preparing is cleaned up
        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
        assert_eq!(
            harness.pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
            Some(&track_a.key)
        );
        assert!(harness.pipeline.registry.lock().unwrap().live.iter().any(|b| b.key == track_a.key));
        assert!(harness.pipeline.registry.lock().unwrap().preparing.is_empty());
    }

    #[tokio::test]
    #[ignore]
    async fn handover_during_active_replace_rejection_leaves_registry_and_active_coherent() {
        let mut harness = GstHarness::new().await;
        let (track_a, track_b) = harness.start_with_current().await;
        let pipeline_weak = Arc::downgrade(&harness.pipeline);
        let b_key = track_b.key.clone();

        // Simulate concurrent Handover occurring right before replace_active commit boundary
        harness.pipeline.set_pre_commit_hook(move || {
            let Some(pipeline) = pipeline_weak.upgrade() else { return Ok(()) };
            let mut active = pipeline.active.lock().unwrap();
            if let Some(a) = active.as_mut() {
                a.generation = 2;
                a.current = b_key.clone();
                a.next = None;
                a.handed_over = true;
            }
            Ok(())
        });

        let active_replace_plan = PairPlan {
            generation: 2,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_b.clone(),
            next: None,
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: track_a.key.clone(),
            },
        };

        let result = harness.pipeline.replace(active_replace_plan).await;
        assert!(
            matches!(result, Err(PipelineError::StalePlan)),
            "active replace must return StalePlan on concurrent handover"
        );

        // Assert after StalePlan rollback:
        // Candidate B is discarded, preparing is empty, active remains as set by handover
        let reg = harness.pipeline.registry.lock().unwrap();
        assert!(reg.preparing.is_empty(), "preparing must be empty after rollback");
        drop(reg);

        let active = harness.pipeline.active.lock().unwrap();
        assert_eq!(active.as_ref().map(|a| &a.current), Some(&track_b.key));
        assert_eq!(active.as_ref().map(|a| a.generation), Some(2));
    }

    fn capture_discarded_sources(pipeline: &GStreamerPipeline) -> Arc<Mutex<Vec<gst::Element>>> {
        let discarded_sources: Arc<Mutex<Vec<gst::Element>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = discarded_sources.clone();
        pipeline.set_teardown_hook(move |branch| {
            captured.lock().unwrap().push(branch.source.clone());
        });
        discarded_sources
    }

    fn assert_fully_stopped_after_failed_initial(
        pipeline: &GStreamerPipeline,
        discarded_sources: &Arc<Mutex<Vec<gst::Element>>>,
        min_discarded: usize,
    ) {
        assert!(pipeline.active.lock().unwrap().is_none(), "active must be None");
        assert!(pipeline.pending_epoch.lock().unwrap().is_none(), "pending_epoch must be None");
        let reg = pipeline.registry.lock().unwrap();
        assert!(reg.live.is_empty(), "live must be empty");
        assert!(reg.preparing.is_empty(), "preparing must be empty");
        assert!(reg.retiring.is_empty(), "retiring must be empty");
        drop(reg);

        assert_eq!(
            pipeline.snapshot.lock().unwrap().state,
            PipelineState::Stopped,
            "snapshot state must be Stopped"
        );

        let discarded = discarded_sources.lock().unwrap();
        assert!(
            discarded.len() >= min_discarded,
            "expected at least {min_discarded} discarded branches, found {}",
            discarded.len()
        );
        for source in discarded.iter() {
            assert!(
                !bus::is_element_or_child(source.upcast_ref(), pipeline.gst_pipeline().upcast_ref()),
                "discarded source must not remain in gst::Pipeline"
            );
        }
    }

    #[tokio::test]
    async fn initial_replace_current_bus_error_before_commit_rolls_back_to_stopped() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let discarded_sources = capture_discarded_sources(&harness.pipeline);

        let pipeline_for_hook = harness.pipeline.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));

        harness.pipeline.set_pre_commit_hook(move || {
            assert!(
                pipeline_for_hook.active.lock().unwrap().is_none(),
                "active plan must not be committed yet"
            );
            let source_a = {
                let reg = pipeline_for_hook.registry.lock().unwrap();
                let prep = reg.preparing.first().expect("branch A must be in preparing");
                prep.elements.first().cloned().expect("preparing branch must have elements")
            };
            let error_msg = gst::message::Error::builder(gst::StreamError::Decode, "current branch media error before commit")
                .src(&source_a)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            // Hook returns Ok(())! The bus error alone must cancel/rollback replace_initial.
            Ok(())
        });

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: None,
            mode: ReplaceMode::InitialReplaceFromStopped,
        };

        let result = harness.pipeline.replace(initial_plan).await;
        assert!(result.is_err(), "initial replace must fail when current branch fails decoding");
        hook_ran_rx.await.expect("pre-commit hook must have run");

        assert_fully_stopped_after_failed_initial(&harness.pipeline, &discarded_sources, 1);
    }

    #[tokio::test]
    #[ignore]
    async fn initial_replace_next_preparing_bus_error_before_adoption_rolls_back_to_stopped() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let track_b = harness.track(Duration::from_secs(4), -8_000, 1);
        let discarded_sources = capture_discarded_sources(&harness.pipeline);

        let pipeline_for_hook = harness.pipeline.clone();
        let b_key = track_b.key.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));

        harness.pipeline.set_pre_commit_hook(move || {
            assert!(
                pipeline_for_hook.active.lock().unwrap().is_none(),
                "active plan must not be committed yet"
            );
            let source_b = {
                let reg = pipeline_for_hook.registry.lock().unwrap();
                let prep = reg
                    .preparing
                    .iter()
                    .find(|b| b.key == b_key)
                    .expect("branch B must be in preparing");
                prep.elements.first().cloned().expect("preparing branch B must have elements")
            };
            let error_msg = gst::message::Error::builder(gst::StreamError::Decode, "next preparing branch media error")
                .src(&source_b)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);
            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            // Hook returns Ok(())!
            Ok(())
        });

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: Some(PlannedNext {
                track: track_b.clone(),
                transition: TransitionPlan::Cut,
            }),
            mode: ReplaceMode::InitialReplaceFromStopped,
        };

        let result = harness.pipeline.replace(initial_plan).await;
        assert!(
            result.is_err(),
            "initial replace must fail when preparing next branch fails decoding"
        );
        hook_ran_rx.await.expect("pre-commit hook must have run");

        assert_fully_stopped_after_failed_initial(&harness.pipeline, &discarded_sources, 2);
    }

    #[tokio::test]
    #[ignore]
    async fn real_gstreamer_initial_play_bus_error_recovers_to_stopped_through_runtime() {
        let mut harness = GstHarness::new().await;
        let file_a = harness.wav(Duration::from_secs(4), 8_000);
        let mut song_a = testsupport::queued_song("song_a", 0);
        song_a.file_path = file_a.to_str().unwrap().to_string();

        let controller = crate::streamer::controller::test_controller(harness.pipeline.clone(), vec![song_a.clone()]);
        let events = harness.take_events();
        let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));

        let pipeline_for_hook = harness.pipeline.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));

        harness.pipeline.set_pre_commit_hook(move || {
            let source_a = {
                let reg = pipeline_for_hook.registry.lock().unwrap();
                let prep = reg.preparing.first().expect("branch A must be in preparing branches");
                prep.elements.first().cloned().expect("preparing branch must have elements")
            };

            let error_msg = gst::message::Error::builder(gst::StreamError::Decode, "corrupt initial media payload")
                .src(&source_a)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);

            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }

            // Hook returns Ok(())! The bus error alone must cause initial play failure.
            Ok(())
        });

        // Trigger runtime.play()
        let play_result = runtime.play().await;
        assert!(play_result.is_err(), "play must return Err on initial replace media error");
        hook_ran_rx.await.expect("pre-commit hook must have run");

        // StationRuntime must NOT report successful Playing of broken track:
        // Controller initial play failure policy keeps station Stopped:
        testsupport::wait_for_timeout(Duration::from_secs(5), "station to remain stopped after initial play error", || {
            harness.pipeline.snapshot.lock().unwrap().state == PipelineState::Stopped
        })
        .await;

        assert_eq!(runtime.state().await.unwrap(), PipelineState::Stopped);
        let status = runtime.status().await.unwrap();
        assert!(
            matches!(status, crate::streamer::StatusEvent::State { playing: false, .. }),
            "station must NOT report playing after initial play error"
        );
        assert!(harness.pipeline.active.lock().unwrap().is_none(), "active plan must be None");
        assert!(
            harness.pipeline.pending_epoch.lock().unwrap().is_none(),
            "pending_epoch must be None"
        );
        {
            let reg = harness.pipeline.registry.lock().unwrap();
            assert!(reg.live.is_empty(), "live branches must be empty");
            assert!(reg.preparing.is_empty(), "preparing branches must be empty");
            assert!(reg.retiring.is_empty(), "retiring branches must be empty");
        }

        let _ = runtime.shutdown().await;
    }

    #[tokio::test]
    #[ignore]
    async fn real_gstreamer_unreadable_second_song_does_not_keep_the_first_from_starting() {
        let mut harness = GstHarness::new().await;
        let file = harness.wav(Duration::from_secs(30), 8_000);
        let songs: Vec<_> = [file.to_str().unwrap(), "/gone/song.wav", file.to_str().unwrap()]
            .into_iter()
            .zip(0..)
            .map(|(path, position)| crate::streamer::SongInfo {
                file_path: path.to_owned(),
                ..testsupport::queued_song(&format!("song {position}"), position)
            })
            .collect();
        let controller = crate::streamer::controller::test_controller(harness.pipeline.clone(), songs);
        let events = harness.take_events();
        let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));

        assert!(runtime.play().await.is_err());
        testsupport::wait_for_async_timeout(Duration::from_secs(10), "the first song to play", || async {
            matches!(
                runtime.status().await,
                Ok(crate::streamer::StatusEvent::State { ref title, playing: true, .. }) if title == "song 0"
            )
        })
        .await;
        let _ = runtime.shutdown().await;
    }

    #[tokio::test]
    #[ignore]
    async fn initial_replace_failure_before_next_preparation_rolls_back_to_stopped() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let mut track_b = harness.track(Duration::from_secs(4), -8_000, 1);
        track_b.path = std::path::PathBuf::from("");

        let discarded_sources = capture_discarded_sources(&harness.pipeline);

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: Some(PlannedNext {
                track: track_b.clone(),
                transition: TransitionPlan::Cut,
            }),
            mode: ReplaceMode::InitialReplaceFromStopped,
        };

        let result = harness.pipeline.replace(initial_plan).await;
        assert!(result.is_err(), "initial replace must fail when next branch attachment fails");

        assert_fully_stopped_after_failed_initial(&harness.pipeline, &discarded_sources, 1);
    }

    #[tokio::test]
    #[ignore]
    async fn initial_replace_next_branch_state_error_rolls_back_to_stopped_and_cleans_up() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let temp_dir = tempfile::tempdir().unwrap();
        let corrupt_path = temp_dir.path().join("corrupt.wav");
        std::fs::write(&corrupt_path, b"RIFF....WAVEfmt ....data not valid audio payload").unwrap();
        let mut track_b = harness.track(Duration::from_secs(4), -8_000, 1);
        track_b.path = corrupt_path;
        let discarded_sources = capture_discarded_sources(&harness.pipeline);

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: Some(PlannedNext {
                track: track_b.clone(),
                transition: TransitionPlan::Cut,
            }),
            mode: ReplaceMode::InitialReplaceFromStopped,
        };

        let result = harness.pipeline.replace(initial_plan).await;
        assert!(result.is_err(), "initial replace must fail on source.state error");

        assert_fully_stopped_after_failed_initial(&harness.pipeline, &discarded_sources, 2);
    }

    #[tokio::test]
    #[ignore]
    async fn initial_replace_pre_commit_failure_rolls_back_both_live_branches_to_stopped() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let track_b = harness.track(Duration::from_secs(4), -8_000, 1);
        let discarded_sources = capture_discarded_sources(&harness.pipeline);

        let pipeline_weak = Arc::downgrade(&harness.pipeline);
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));

        harness.pipeline.set_pre_commit_hook(move || {
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return Err(PipelineError::Pipeline("pipeline dropped".into()));
            };
            let reg = pipeline.registry.lock().unwrap();
            assert_eq!(reg.preparing.len(), 2, "both branches must be in preparing before commit");
            assert!(reg.live.is_empty(), "live must be empty before commit");
            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            Err(PipelineError::Pipeline("forced pre-commit failure in initial replace".into()))
        });

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: Some(PlannedNext {
                track: track_b.clone(),
                transition: TransitionPlan::Cut,
            }),
            mode: ReplaceMode::InitialReplaceFromStopped,
        };

        let result = harness.pipeline.replace(initial_plan).await;
        assert!(result.is_err(), "initial replace must fail when pre_commit_hook fails");
        hook_ran_rx.await.expect("pre-commit hook must have executed");

        assert_fully_stopped_after_failed_initial(&harness.pipeline, &discarded_sources, 2);
    }
    #[tokio::test]
    async fn take_paused_release_separates_probe_removal_from_registry_mutation() {
        let mut harness = GstHarness::new().await;
        let track = harness.track(Duration::from_secs(4), 8_000, 0);

        let branch = branch::attach_paused(
            &harness.pipeline.pipeline,
            &harness.pipeline.mixer,
            Some(&harness.pipeline.registry),
            harness.pipeline.events.clone(),
            &track,
            1,
            1.0,
        )
        .unwrap();

        // 1. Under registry lock: extract action without GStreamer side effects
        let action = {
            let mut reg = harness.pipeline.registry.lock().unwrap();
            reg.live.push(Arc::new(branch));
            branch::take_paused_release(&reg.live[0]).expect("action must be extracted")
        };

        // 2. Registry lock can be acquired freely by bus sync handler or other threads
        let reg_lock = harness.pipeline.registry.lock();
        assert!(reg_lock.is_ok(), "registry lock must be acquirable before apply");
        drop(reg_lock);

        // 3. Apply release outside locks: removes probe cleanly
        branch::apply_paused_release(action);

        let reg = harness.pipeline.registry.lock().unwrap();
        assert!(branch::take_paused_release(&reg.live[0]).is_none(), "gate probe must be removed");
    }

    struct PostCommitBoundary {
        hook_entered: Arc<tokio::sync::Notify>,
        release_barrier: Arc<tokio::sync::Notify>,
        barrier_notify: Arc<tokio::sync::Notify>,
    }

    impl PostCommitBoundary {
        fn new() -> Self {
            Self {
                hook_entered: Arc::new(tokio::sync::Notify::new()),
                release_barrier: Arc::new(tokio::sync::Notify::new()),
                barrier_notify: Arc::new(tokio::sync::Notify::new()),
            }
        }

        fn hook(&self) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
            (self.hook_entered.clone(), self.release_barrier.clone(), self.barrier_notify.clone())
        }

        async fn wait_entered_and_processed(&self) {
            self.hook_entered.notified().await;
            self.barrier_notify.notified().await;
        }

        fn release(&self) {
            self.release_barrier.notify_one();
        }
    }

    fn post_branch_error(pipeline: &GStreamerPipeline, key: &TrackKey, error_msg: &'static str) {
        let source = {
            let reg = pipeline.registry.lock().unwrap();
            let branch = reg
                .live
                .iter()
                .find(|b| b.key == *key)
                .unwrap_or_else(|| panic!("branch {key:?} must be live"));
            branch.source.clone()
        };
        let msg = gst::message::Error::builder(gst::StreamError::Decode, error_msg)
            .src(&source)
            .build();
        let _ = pipeline.pipeline.bus().unwrap().post(msg);
    }
    struct PostCommitRuntimeFixture {
        harness: GstHarness,
        runtime: StationRuntime,
        songs: Vec<crate::streamer::SongInfo>,
        keys: Vec<TrackKey>,
        boundary: PostCommitBoundary,
    }

    impl PostCommitRuntimeFixture {
        async fn start(track_names: &[&'static str]) -> Self {
            let mut harness = GstHarness::new().await;
            let mut songs = Vec::with_capacity(track_names.len());
            let mut keys = Vec::with_capacity(track_names.len());
            for (idx, name) in track_names.iter().enumerate() {
                let file = harness.wav(Duration::from_secs(4), 8_000);
                let mut song = testsupport::queued_song(name, idx as i32);
                song.file_path = file.to_str().unwrap().to_string();
                keys.push(StationController::track(song.clone()).key);
                songs.push(song);
            }

            let controller = crate::streamer::controller::test_controller(harness.pipeline.clone(), songs.clone());
            let events = harness.take_events();
            let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));

            runtime.play().await.unwrap();

            testsupport::wait_for_timeout(Duration::from_secs(5), "pipeline to start playing track A", || {
                harness.pipeline.snapshot.lock().unwrap().state == PipelineState::Playing
                    && !harness.pipeline.registry.lock().unwrap().live.is_empty()
            })
            .await;

            let boundary = PostCommitBoundary::new();
            Self {
                harness,
                runtime,
                songs,
                keys,
                boundary,
            }
        }

        fn install_post_commit_errors(&self, error_keys: Vec<TrackKey>) {
            let (hook_entered, release_barrier, barrier_notify) = self.boundary.hook();
            let pipeline_for_hook = self.harness.pipeline.clone();
            let expected_current = self.keys[1].clone();
            self.harness.pipeline.set_post_commit_hook(move || {
                let pipeline = pipeline_for_hook.clone();
                let hook_entered = hook_entered.clone();
                let release_barrier = release_barrier.clone();
                let barrier_notify = barrier_notify.clone();
                let expected_current = expected_current.clone();
                let error_keys = error_keys.clone();
                async move {
                    assert_eq!(pipeline.active.lock().unwrap().as_ref().map(|a| a.generation), Some(2));
                    assert_eq!(
                        pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
                        Some(&expected_current)
                    );

                    for key in &error_keys {
                        post_branch_error(&pipeline, key, "corrupt candidate payload after release");
                    }
                    let _ = pipeline.events.send(PipelineEvent::TestBarrier(barrier_notify));

                    hook_entered.notify_one();
                    release_barrier.notified().await;
                }
            });
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn real_gstreamer_active_replace_post_commit_bus_error_recovers_through_runtime() {
        let fixture = PostCommitRuntimeFixture::start(&["song_a", "song_b", "song_c"]).await;
        let track_b_key = fixture.keys[1].clone();
        let track_c_key = fixture.keys[2].clone();

        fixture.install_post_commit_errors(vec![track_b_key.clone()]);
        let runtime_for_skip = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { runtime_for_skip.skip().await });

        fixture.boundary.wait_entered_and_processed().await;

        let snapshot = fixture.runtime.test_snapshot().await.unwrap();
        assert_eq!(snapshot.generation, 1, "controller must still be in generation 1");
        assert_eq!(snapshot.state, PipelineState::Playing, "controller state must be Playing");
        assert!(snapshot.pending_skip.is_some(), "pending skip must be in flight");
        assert_eq!(
            snapshot.pending_skip_failures,
            Some((Some(track_b_key.clone()), None)),
            "failure for track B must be recorded in pending skip"
        );

        fixture.boundary.release();

        let skip_result = skip_handle.await.unwrap();
        assert!(skip_result.is_ok(), "skip returns Ok because physical replace was committed");

        let song_c = fixture.songs[2].clone();
        testsupport::wait_for_async_timeout(
            Duration::from_secs(5),
            "station to recover to track C after B decode failure",
            || async {
                if let Ok(crate::streamer::StatusEvent::State {
                    ref title, playing: true, ..
                }) = fixture.runtime.status().await
                {
                    title == &song_c.title
                } else {
                    false
                }
            },
        )
        .await;
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
            Some(&track_c_key)
        );
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| a.generation),
            Some(3)
        );

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn real_gstreamer_active_replace_post_commit_staged_next_bus_error_recovers_through_runtime() {
        let fixture = PostCommitRuntimeFixture::start(&["song_a", "song_b", "song_c", "song_d"]).await;
        let track_c_key = fixture.keys[2].clone();
        let track_d_key = fixture.keys[3].clone();

        fixture.install_post_commit_errors(vec![track_c_key.clone()]);
        let runtime_for_skip = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { runtime_for_skip.skip().await });
        fixture.boundary.wait_entered_and_processed().await;

        let snapshot = fixture.runtime.test_snapshot().await.unwrap();
        assert_eq!(snapshot.generation, 1, "controller must still be in generation 1");
        assert_eq!(snapshot.state, PipelineState::Playing, "controller state must be Playing");
        assert!(snapshot.pending_skip.is_some(), "pending skip must be in flight");
        assert_eq!(
            snapshot.pending_skip_failures,
            Some((None, Some(track_c_key.clone()))),
            "failure for staged next track C must be recorded in pending skip"
        );

        fixture.boundary.release();

        let skip_result = skip_handle.await.unwrap();
        assert!(skip_result.is_ok(), "skip returns Ok because physical replace was committed");

        let song_b = fixture.songs[1].clone();
        testsupport::wait_for_async_timeout(Duration::from_secs(5), "station to play track B", || async {
            if let Ok(crate::streamer::StatusEvent::State {
                ref title, playing: true, ..
            }) = fixture.runtime.status().await
            {
                title == &song_b.title
            } else {
                false
            }
        })
        .await;

        testsupport::wait_for_timeout(Duration::from_secs(5), "pipeline active to stage track D as next", || {
            let active = fixture.harness.pipeline.active.lock().unwrap();
            if let Some(plan) = active.as_ref() {
                plan.generation == 2 && plan.next.as_ref().map(|n| &n.0) == Some(&track_d_key)
            } else {
                false
            }
        })
        .await;

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn real_gstreamer_active_replace_post_commit_both_current_and_staged_bus_errors_recover_through_runtime() {
        let fixture = PostCommitRuntimeFixture::start(&["song_a", "song_b", "song_c", "song_d"]).await;
        let track_b_key = fixture.keys[1].clone();
        let track_c_key = fixture.keys[2].clone();
        let track_d_key = fixture.keys[3].clone();

        fixture.install_post_commit_errors(vec![track_c_key.clone(), track_b_key.clone()]);

        let runtime_for_skip = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { runtime_for_skip.skip().await });

        fixture.boundary.wait_entered_and_processed().await;
        let snapshot = fixture.runtime.test_snapshot().await.unwrap();
        assert_eq!(snapshot.generation, 1, "controller must still be in generation 1");
        assert_eq!(snapshot.state, PipelineState::Playing, "controller state must be Playing");
        assert!(snapshot.pending_skip.is_some(), "pending skip must be in flight");
        assert_eq!(
            snapshot.pending_skip_failures,
            Some((Some(track_b_key.clone()), Some(track_c_key.clone()))),
            "both failures must be recorded in pending skip"
        );

        fixture.boundary.release();

        let skip_result = skip_handle.await.unwrap();
        assert!(
            skip_result.is_ok(),
            "initial skip returns Ok because physical replace was committed"
        );

        // Controller commits G2, excludes C, and immediately performs recovery skip B -> D at G3!
        let song_d = fixture.songs[3].clone();
        testsupport::wait_for_async_timeout(
            Duration::from_secs(5),
            "station to recover directly to track D after B and C decode failures",
            || async {
                if let Ok(crate::streamer::StatusEvent::State {
                    ref title, playing: true, ..
                }) = fixture.runtime.status().await
                {
                    title == &song_d.title
                } else {
                    false
                }
            },
        )
        .await;

        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
            Some(&track_d_key)
        );
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| a.generation),
            Some(3)
        );

        let final_snapshot = fixture.runtime.test_snapshot().await.unwrap();
        assert_eq!(final_snapshot.generation, 3);
        assert_eq!(
            final_snapshot.pending_skip, None,
            "pending_skip must be cleared after recovery commit"
        );
        assert_eq!(final_snapshot.pending_realign, None, "no orphan pending_realign must remain");
        assert_eq!(final_snapshot.pending_skip_failures, None);

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn real_gstreamer_active_replace_post_commit_both_current_and_staged_errors_with_stop_remains_stopped() {
        let fixture = PostCommitRuntimeFixture::start(&["song_a", "song_b", "song_c", "song_d"]).await;
        let track_b_key = fixture.keys[1].clone();
        let track_c_key = fixture.keys[2].clone();

        fixture.install_post_commit_errors(vec![track_c_key.clone(), track_b_key.clone()]);

        let runtime_for_skip = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { runtime_for_skip.skip().await });

        fixture.boundary.wait_entered_and_processed().await;

        let snapshot = fixture.runtime.test_snapshot().await.unwrap();
        assert_eq!(snapshot.generation, 1, "controller must still be in generation 1");
        assert_eq!(snapshot.state, PipelineState::Playing, "controller state must be Playing");
        assert!(snapshot.pending_skip.is_some(), "pending skip must be in flight");
        assert_eq!(
            snapshot.pending_skip_failures,
            Some((Some(track_b_key.clone()), Some(track_c_key.clone()))),
            "both failures must be recorded in pending skip"
        );

        // Intervene with manual Stop test seam (StationCommand::Stop) while the hook is held!
        // `begin_command(StationCommand::Stop)` enqueues the manual stop, and `barrier()`
        // deterministically waits until the runtime command loop has executed `controller.stop()`.
        let stop_receiver = fixture
            .runtime
            .begin_command(crate::streamer::runtime::StationCommand::Stop)
            .await
            .expect("begin_command for Stop failed");
        fixture.runtime.barrier().await.expect("pre-release barrier failed");

        let stop_snapshot = fixture.runtime.test_snapshot().await.expect("test snapshot failed");
        assert_eq!(stop_snapshot.state, PipelineState::Stopped, "controller must logically be Stopped");
        assert_eq!(stop_snapshot.planned_next, None, "planned_next must be None after manual Stop");

        // Release the hook so the in-flight replace completes its physical step
        fixture.boundary.release();

        // The Stop operation queued to the urgent lane executes in the pipeline driver,
        // and the in-flight skip completes:
        let stop_result = stop_receiver.await.expect("stop command receiver failed");
        assert!(stop_result.is_ok(), "manual stop completes successfully");

        // Completion of `skip_handle` proves that the in-flight replace finished and its
        // `SkipResult` was fully processed by the runtime command loop:
        let skip_result = skip_handle.await.expect("skip task panicked");
        assert!(
            skip_result.is_ok(),
            "in-flight skip committed successfully even with intervening Stop"
        );

        // Command-loop barrier deterministically proves that the runtime loop remains alive
        // and that all prior command-loop effects are visible:
        fixture.runtime.barrier().await.expect("command-loop barrier failed");
        // Verify that runtime remains ALIVE, controller is Stopped, and no ghost realign/roll was emitted:
        let final_snapshot = fixture.runtime.test_snapshot().await.unwrap();
        assert_eq!(final_snapshot.state, PipelineState::Stopped, "controller must remain Stopped");
        assert_eq!(final_snapshot.pending_skip, None, "pending_skip must be cleared after late commit");
        assert_eq!(
            final_snapshot.pending_realign, None,
            "no orphan pending_realign must be created after Stop"
        );
        assert_eq!(final_snapshot.planned_next, None, "planned_next must remain None");
        assert_eq!(final_snapshot.pending_skip_failures, None);
        assert_eq!(
            fixture.harness.pipeline.snapshot.lock().unwrap().state,
            PipelineState::Stopped,
            "physical pipeline must stay Stopped"
        );

        // Finally, clean shutdown of the test fixture:
        let _ = fixture.runtime.shutdown().await;
    }
    #[tokio::test]
    #[ignore]
    async fn real_gstreamer_preparing_candidate_error_during_skip_recovers_through_runtime() {
        let mut harness = GstHarness::new().await;
        let file_a = harness.wav(Duration::from_secs(4), 8_000);
        let file_b = harness.wav(Duration::from_secs(4), -8_000);
        let mut song_a = testsupport::queued_song("song_a", 0);
        song_a.file_path = file_a.to_str().unwrap().to_string();
        let mut song_b = testsupport::queued_song("song_b", 1);
        song_b.file_path = file_b.to_str().unwrap().to_string();

        let controller = crate::streamer::controller::test_controller(harness.pipeline.clone(), vec![song_a.clone()]);
        let events = harness.take_events();
        let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));

        runtime.play().await.unwrap();

        testsupport::wait_for_timeout(Duration::from_secs(5), "pipeline to start playing track A", || {
            harness.pipeline.snapshot.lock().unwrap().state == PipelineState::Playing
                && !harness.pipeline.registry.lock().unwrap().live.is_empty()
        })
        .await;
        // Reload queue with song B (align_next: false) so skip has a candidate target without staging it to live
        runtime.reload(vec![song_a.clone(), song_b.clone()], false).await.unwrap();

        let fixture = RealRuntimeFixture {
            harness,
            runtime,
            song_a,
            song_b,
        };

        // 1. Station is playing track A in epoch 1
        assert_eq!(fixture.runtime.state().await.unwrap(), PipelineState::Playing);
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| a.pipeline_epoch),
            Some(1)
        );
        // 2. Set hook on pipeline to intercept preparing candidate B during skip's replace_active
        let pipeline_for_hook = fixture.harness.pipeline.clone();
        let (hook_ran_tx, hook_ran_rx) = tokio::sync::oneshot::channel();
        let hook_ran_tx = std::sync::Mutex::new(Some(hook_ran_tx));
        fixture.harness.pipeline.set_pre_commit_hook(move || {
            let b_source = {
                let reg = pipeline_for_hook.registry.lock().unwrap();
                let prep = reg.preparing.first().expect("candidate B must be in preparing branches");
                assert_eq!(prep.generation, 2);
                prep.elements.first().cloned().expect("preparing branch must have elements")
            };

            // Post GST_MESSAGE_ERROR from candidate B source element
            let error_msg = gst::message::Error::builder(gst::StreamError::Decode, "corrupt candidate media payload")
                .src(&b_source)
                .build();
            let _ = pipeline_for_hook.pipeline.bus().unwrap().post(error_msg);

            if let Some(tx) = hook_ran_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }

            // Hook returns Ok(())! The error alone must cancel/rollback the replace.
            Ok(())
        });

        // 3. Trigger skip to song B in background task while playing
        let skip_runtime = fixture.runtime.clone();
        let skip_handle = tokio::spawn(async move { skip_runtime.skip().await });
        hook_ran_rx.await.expect("pre-commit hook must have run");

        // 4. Skip MUST fail with Err because candidate B suffered media failure
        let skip_result = skip_handle.await.expect("skip task panicked");
        assert!(skip_result.is_err(), "skip must return Err on failed candidate replace");

        // 5. StationRuntime keeps Playing track A — it does NOT stop as FatalPipeline!
        testsupport::wait_for_async_timeout(
            Duration::from_secs(5),
            "station to remain Playing track A after candidate media error",
            || async {
                let status = fixture.runtime.status().await;
                matches!(
                    status,
                    Ok(crate::streamer::StatusEvent::State {
                        playing: true,
                        ref title,
                        ..
                    }) if title == &fixture.song_a.title
                )
            },
        )
        .await;

        let track_a_key = TrackKey {
            queue_item_id: fixture.song_a.queue_item_id,
            song_id: fixture.song_a.song_id,
        };
        let track_b_key = TrackKey {
            queue_item_id: fixture.song_b.queue_item_id,
            song_id: fixture.song_b.song_id,
        };

        // Assert pipeline active current is track A
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| &a.current),
            Some(&track_a_key)
        );

        // Assert registry live contains track A and does NOT contain candidate B
        {
            let reg = fixture.harness.pipeline.registry.lock().unwrap();
            assert!(reg.live.iter().any(|b| b.key == track_a_key), "live must contain track A");
            assert!(!reg.live.iter().any(|b| b.key == track_b_key), "live must NOT contain candidate B");
            assert!(reg.preparing.is_empty(), "preparing must be empty after candidate failure");
            assert!(reg.retiring.is_empty(), "retiring must be empty after teardown");
        }

        let _ = fixture.runtime.shutdown().await;
    }

    #[tokio::test]
    #[ignore]
    async fn forced_roll_commit_failure_rolls_back_candidate_and_preserves_live_and_active_coherence() {
        let mut harness = GstHarness::new().await;
        let (track_a, track_b, track_c) = harness.start_with_current_and_next().await;

        harness
            .pipeline
            .set_pre_commit_hook(move || Err(PipelineError::Pipeline("forced pre-commit hook failure".into())));

        let roll_plan = RollingPlan {
            generation: 1,
            current: track_a.key.clone(),
            change: RollingChange::ReplaceNext {
                expected_next: track_b.key.clone(),
                replacement: Some(PlannedNext {
                    track: track_c.clone(),
                    transition: TransitionPlan::Cut,
                }),
            },
        };

        let result = harness.pipeline.roll(roll_plan).await;
        assert!(result.is_err(), "roll must fail when pre_commit_hook fails");

        // Assert after rollback:
        // 1. live registry matches [A, B] exactly
        let reg = harness.pipeline.registry.lock().unwrap();
        let live_keys: Vec<_> = reg.live.iter().map(|b| b.key.clone()).collect();
        assert_eq!(live_keys, vec![track_a.key.clone(), track_b.key.clone()]);
        assert!(reg.preparing.is_empty(), "preparing must be empty after rollback");
        assert!(reg.retiring.is_empty(), "retiring must be empty after rollback");
        drop(reg);

        // 2. ActivePlan is coherent: current A, next B
        let active = harness.pipeline.active.lock().unwrap();
        assert_eq!(active.as_ref().map(|a| &a.current), Some(&track_a.key));
        assert_eq!(active.as_ref().and_then(|a| a.next.as_ref().map(|(k, _)| k)), Some(&track_b.key));
    }

    #[tokio::test]
    #[ignore]
    async fn handover_during_roll_rejection_leaves_registry_and_active_coherent() {
        let mut harness = GstHarness::new().await;
        let (track_a, track_b, track_c) = harness.start_with_current_and_next().await;

        let pipeline_weak = Arc::downgrade(&harness.pipeline);
        let b_key = track_b.key.clone();

        // Simulate concurrent Handover occurring right before roll's commit boundary
        harness.pipeline.set_pre_commit_hook(move || {
            let Some(pipeline) = pipeline_weak.upgrade() else { return Ok(()) };
            let mut active = pipeline.active.lock().unwrap();
            if let Some(a) = active.as_mut() {
                a.current = b_key.clone();
                a.next = None;
                a.handed_over = true;
            }
            Ok(())
        });

        let roll_plan = RollingPlan {
            generation: 1,
            current: track_a.key.clone(),
            change: RollingChange::ReplaceNext {
                expected_next: track_b.key.clone(),
                replacement: Some(PlannedNext {
                    track: track_c.clone(),
                    transition: TransitionPlan::Cut,
                }),
            },
        };

        let result = harness.pipeline.roll(roll_plan).await;
        assert!(
            matches!(result, Err(PipelineError::StalePlan)),
            "roll must return StalePlan on concurrent handover"
        );

        // Assert after StalePlan rollback:
        // Candidate C is discarded, live registry and active remain coherent, branch B was NOT destroyed
        let reg = harness.pipeline.registry.lock().unwrap();
        assert!(!reg.live.iter().any(|b| b.key == track_c.key), "candidate C must not be in live");
        assert!(
            reg.live.iter().any(|b| b.key == track_b.key),
            "promoted branch B must still be in live"
        );
        assert!(reg.preparing.is_empty(), "preparing must be empty");
    }
    #[tokio::test]
    #[ignore]
    async fn exact_race_error_on_retiring_branch_before_pipeline_remove_is_suppressed() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let track_b = harness.track(Duration::from_secs(4), -8_000, 1);
        let track_c = harness.track(Duration::from_secs(4), 4_000, 2);

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: Some(PlannedNext {
                track: track_b.clone(),
                transition: TransitionPlan::Cut,
            }),
            mode: ReplaceMode::InitialReplaceFromStopped,
        };
        harness.pipeline.replace(initial_plan).await.unwrap();
        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);

        let pipeline_weak = Arc::downgrade(&harness.pipeline);
        let b_key = track_b.key.clone();
        let (hook_executed_tx, hook_executed_rx) = tokio::sync::oneshot::channel();
        let hook_executed_tx = std::sync::Mutex::new(Some(hook_executed_tx));

        // Hook executes inside discard_retired right after branch B was atomically retired from live,
        // before B elements are set to Null or removed from gst::Pipeline.
        harness.pipeline.set_teardown_hook(move |branch| {
            if branch.key == b_key {
                let Some(pipeline) = pipeline_weak.upgrade() else { return };

                // 1. Assert invariant: B is NOT in live branches
                let (is_live, is_retiring) = {
                    let reg = pipeline.registry.lock().unwrap();
                    let live = reg.live.iter().any(|b| b.key == b_key);
                    let retiring = reg.retiring.iter().any(|rb| rb.elements.iter().any(|e| e == &branch.source));
                    (live, retiring)
                };
                assert!(!is_live, "branch B must no longer be in live branches");
                // 2. Assert invariant: B IS in retiring branches
                assert!(is_retiring, "branch B must be present in retiring branches");
                // 3. Assert invariant: B.source is still a child/descendant of gst::Pipeline
                assert!(
                    bus::is_element_or_child(branch.source.upcast_ref(), pipeline.pipeline.upcast_ref()),
                    "branch B source must still be part of gst::Pipeline"
                );

                // 4. Post GstMessage::Error from branch B source element
                let error_msg = gst::message::Error::builder(
                    gst::StreamError::Failed,
                    "simulated error on retiring branch B before pipeline.remove",
                )
                .src(&branch.source)
                .build();
                let _ = pipeline.pipeline.bus().unwrap().post(error_msg);
                if let Some(tx) = hook_executed_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
        });

        let roll_plan = RollingPlan {
            generation: 1,
            current: track_a.key.clone(),
            change: RollingChange::ReplaceNext {
                expected_next: track_b.key.clone(),
                replacement: Some(PlannedNext {
                    track: track_c.clone(),
                    transition: TransitionPlan::Cut,
                }),
            },
        };

        let result = harness.pipeline.roll(roll_plan).await;
        assert!(result.is_ok(), "roll must succeed despite error on retiring branch B");

        hook_executed_rx
            .await
            .expect("teardown hook must have executed for retiring branch B");

        // Verify:
        // 1. Retiring branch error did NOT emit FatalPipeline or DecodeFailed
        assert!(
            harness.try_recv_event().is_none(),
            "error from retiring branch during roll must be suppressed and emit no event"
        );
        // 2. Pipeline remains Playing with current track A and next track C
        assert_eq!(harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
        let active = harness.pipeline.active.lock().unwrap();
        assert_eq!(active.as_ref().map(|a| &a.current), Some(&track_a.key));
        assert_eq!(active.as_ref().and_then(|a| a.next.as_ref().map(|(k, _)| k)), Some(&track_c.key));
    }

    #[tokio::test]
    #[ignore]
    async fn active_replace_with_mismatched_pipeline_epoch_is_rejected_as_stale_plan() {
        let mut harness = GstHarness::new().await;
        let track_a = harness.track(Duration::from_secs(4), 8_000, 0);
        let track_b = harness.track(Duration::from_secs(4), -8_000, 1);

        let initial_plan = PairPlan {
            generation: 1,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: track_a.clone(),
            next: None,
            mode: ReplaceMode::InitialReplaceFromStopped,
        };
        harness.pipeline.replace(initial_plan).await.unwrap();

        assert_eq!(
            harness
                .pipeline
                .active
                .lock()
                .unwrap()
                .as_ref()
                .map(|a| (a.generation, a.pipeline_epoch)),
            Some((1, 1))
        );

        let branches_before: Vec<_> = harness
            .pipeline
            .registry
            .lock()
            .unwrap()
            .live
            .iter()
            .map(|b| (b.generation, b.key.clone()))
            .collect();
        // ActiveReplace plan with generation 2, expected_generation 1 (CORRECT),
        // expected_current track_a (CORRECT), but pipeline_epoch 2 (MISMATCHED - ONLY difference).
        let stale_epoch_plan = PairPlan {
            generation: 2,
            pipeline_epoch: 2,
            fade_out: Duration::ZERO,
            current: track_b,
            next: None,
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: track_a.key.clone(),
            },
        };

        let result = harness.pipeline.replace(stale_epoch_plan).await;
        assert!(
            matches!(result, Err(PipelineError::StalePlan)),
            "ActiveReplace with mismatched pipeline_epoch must be rejected as StalePlan, got {result:?}"
        );

        assert_eq!(
            *harness.pipeline.pending_epoch.lock().unwrap(),
            None,
            "pending_epoch must not be published for rejected stale plan"
        );
        assert_eq!(
            harness
                .pipeline
                .active
                .lock()
                .unwrap()
                .as_ref()
                .map(|a| (a.generation, a.pipeline_epoch)),
            Some((1, 1)),
            "active plan must retain original generation and pipeline_epoch"
        );
        let branches_after: Vec<_> = harness
            .pipeline
            .registry
            .lock()
            .unwrap()
            .live
            .iter()
            .map(|b| (b.generation, b.key.clone()))
            .collect();
        assert_eq!(
            branches_before, branches_after,
            "pipeline branches must not be mutated on rejected plan"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn real_stop_play_lifecycle_resets_pipeline_epoch_and_ignores_stale_fatal_error() {
        let fixture = start_real_runtime_with_two_tracks().await;

        // P1: playing in epoch 1
        assert_eq!(fixture.harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| a.pipeline_epoch),
            Some(1)
        );

        // Stop P1 via FatalPipeline { pipeline_epoch: 1 } event which triggers real
        // PipelineOperation::Stop through the executor driver
        fixture
            .harness
            .pipeline
            .events
            .send(PipelineEvent::FatalPipeline {
                pipeline_epoch: 1,
                message: "fatal error stopping P1".into(),
            })
            .expect("events channel must be open");

        testsupport::wait_for_timeout(Duration::from_secs(5), "pipeline to be stopped and cleared", || {
            fixture.harness.pipeline.snapshot.lock().unwrap().state == PipelineState::Stopped
                && fixture.harness.pipeline.active.lock().unwrap().is_none()
                && fixture.harness.pipeline.registry.lock().unwrap().live.is_empty()
        })
        .await;

        // runtime.play() executes real InitialReplaceFromStopped in epoch 2
        fixture.runtime.play().await.unwrap();

        testsupport::wait_for_timeout(Duration::from_secs(5), "pipeline to be playing in epoch 2", || {
            fixture.harness.pipeline.snapshot.lock().unwrap().state == PipelineState::Playing
                && fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| a.pipeline_epoch) == Some(2)
        })
        .await;

        // Deliver stale FatalPipeline event from old epoch 1 followed by deterministic TestBarrier
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        fixture
            .harness
            .pipeline
            .events
            .send(PipelineEvent::FatalPipeline {
                pipeline_epoch: 1,
                message: "stale fatal error from previous pipeline epoch 1".into(),
            })
            .expect("events channel must be open");
        fixture
            .harness
            .pipeline
            .events
            .send(PipelineEvent::TestBarrier(notify.clone()))
            .expect("events channel must be open");

        // Deterministically await event loop processing of the stale FatalPipeline event
        notify.notified().await;

        // P2 must remain Playing and stale event was ignored
        assert_eq!(
            fixture.runtime.state().await.unwrap(),
            PipelineState::Playing,
            "runtime must remain Playing in epoch 2 after stale event"
        );
        assert_eq!(fixture.harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Playing);
        assert_eq!(
            fixture.harness.pipeline.active.lock().unwrap().as_ref().map(|a| a.pipeline_epoch),
            Some(2)
        );

        // Current epoch 2 FatalPipeline event MUST stop the station
        fixture
            .harness
            .pipeline
            .events
            .send(PipelineEvent::FatalPipeline {
                pipeline_epoch: 2,
                message: "fatal error from current pipeline epoch 2".into(),
            })
            .expect("events channel must be open");

        testsupport::wait_for_async_timeout(
            Duration::from_secs(5),
            "runtime to stop after current epoch fatal error",
            || async {
                matches!(
                    fixture.runtime.status().await,
                    Ok(crate::streamer::StatusEvent::State { playing: false, .. })
                )
            },
        )
        .await;

        assert_eq!(fixture.harness.pipeline.snapshot.lock().unwrap().state, PipelineState::Stopped);

        let _ = fixture.runtime.shutdown().await;
    }
    #[tokio::test]
    async fn backbone_prebuffer_and_mixer_errors_emit_fatal_pipeline() {
        let mut harness = GstHarness::start_playing(1).await;
        let prebuffer = harness.pipeline.prebuffer_element();
        harness.post_error(&prebuffer, "prebuffer internal failure");

        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 1, ref message } if message.contains("prebuffer internal failure")),
            "expected FatalPipeline event for prebuffer error, got {event:?}"
        );

        let mixer = harness.pipeline.mixer_element();
        harness.post_error(&mixer, "mixer buffer drop");
        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 1, ref message } if message.contains("mixer buffer drop")),
            "expected FatalPipeline event for mixer error, got {event:?}"
        );
    }

    /// An initial replace from a stopped pipeline (pipeline epoch 1).
    fn initial_plan(generation: u64, current: PipelineTrack, next: Option<PipelineTrack>, transition: TransitionPlan) -> PairPlan {
        PairPlan {
            mode: ReplaceMode::InitialReplaceFromStopped,
            generation,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current,
            next: next.map(|track| PlannedNext { track, transition }),
        }
    }

    /// A pipeline as in production, together with the reader that paces it.
    struct ReadHarness {
        inner: GstHarness,
        program: Box<dyn PcmSource>,
        metadata: watch::Receiver<Option<TrackMetadata>>,
    }

    impl ReadHarness {
        async fn new() -> Self {
            Self::with_prebuffer(1024)
        }

        fn with_prebuffer(prebuffer_bytes: usize) -> Self {
            let (pipeline, events) = GStreamerPipelineFactory::default()
                .create_pipeline(PipelineConfig {
                    output: OutputConfig { prebuffer_bytes },
                })
                .unwrap();
            Self {
                program: Box::new(output::Program(pipeline.output.clone())),
                metadata: pipeline.metadata.subscribe(),
                inner: GstHarness {
                    pipeline,
                    events,
                    files: Vec::new(),
                },
            }
        }

        /// Reads `samples`, waiting for the decoder but not for a clock.
        async fn read(&mut self, samples: usize) -> Vec<i16> {
            let mut audio = vec![0; samples];
            let mut filled = 0;
            tokio::time::timeout(Duration::from_secs(5), async {
                while filled < samples {
                    // An odd size, so buffers are split between reads.
                    let end = samples.min(filled + 1_234);
                    let count = self.program.read(&mut audio[filled..end]);
                    filled += count;
                    if count == 0 {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("the program ran dry after {filled} of {samples} samples"));
            audio
        }

        async fn elapsed(&self) -> Duration {
            self.inner.pipeline.snapshot().await.unwrap().elapsed
        }

        /// Until the buffers are full and the song stands still.
        async fn settle(&self) -> Duration {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut last = Duration::ZERO;
                loop {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let now = self.inner.pipeline.mixed.get();
                    if now == last && !now.is_zero() {
                        return self.elapsed().await;
                    }
                    last = now;
                }
            })
            .await
            .expect("the buffers do not fill up")
        }
    }

    /// The program of a real engine with clips of 600 ms.
    struct Broadcast {
        engine: ProgramEngine,
        clip: ClipSource,
        /// The left channel.
        program: Arc<Mutex<Vec<i16>>>,
    }

    impl Broadcast {
        const DUCK: f32 = 0.25;
        const CLIP: i16 = 1_000;

        fn start(harness: &mut GstHarness, program: Box<dyn PcmSource>) -> Self {
            let recorded = Arc::<Mutex<Vec<i16>>>::default();
            let record = recorded.clone();
            let process = move |block: &mut [i16; BLOCK_SAMPLES]| record.lock().unwrap().extend(block.iter().step_by(CHANNELS));
            Self {
                engine: ProgramEngine::start(program, capture::channel().0, process, |_| {}).unwrap().0,
                clip: ClipSource {
                    path: harness.wav(Duration::from_secs(2), Self::CLIP),
                    start: Duration::from_millis(500),
                    length: Duration::from_millis(600),
                    gain: 1.0,
                },
                program: recorded,
            }
        }

        fn overlay(&self, cue: Cue) {
            self.engine
                .add_overlay(uuid::Uuid::new_v4(), self.clip.clone(), cue, Self::DUCK, false);
        }

        /// Waits for `seconds` that are not silent.
        async fn heard(&self, seconds: f64) {
            let samples = (seconds * f64::from(SAMPLE_RATE)) as usize;
            let done = || self.program.lock().unwrap().iter().filter(|sample| **sample != 0).count() > samples;
            testsupport::wait_for_timeout(Duration::from_secs(15), "the program", done).await;
        }

        /// The longest time around `near` at which the program stays at
        /// `level`, in milliseconds.
        fn at_level(&self, level: i16, near: std::ops::Range<i64>) -> std::ops::Range<i64> {
            let frame = |ms: i64| ms as usize * SAMPLE_RATE as usize / 1_000;
            let program = self.program.lock().unwrap();
            let part = &program[frame(near.start)..frame(near.end).min(program.len())];
            let mut end = 0;
            let run = part
                .chunk_by(|a, b| (a - level).abs() <= 15 && (b - level).abs() <= 15)
                .map(|run| {
                    end += run.len();
                    end - run.len()..end
                })
                .max_by_key(ExactSizeIterator::len)
                .unwrap();
            let ms = |frame: usize| near.start + frame as i64 * 1_000 / i64::from(SAMPLE_RATE);
            ms(run.start)..ms(run.end)
        }

        /// The clip is heard from `start` on over an item at `level`, which is
        /// turned down.
        fn assert_clip(&self, level: i16, start: i64) {
            let ducked = (f32::from(level) * Self::DUCK) as i16;
            let heard = self.at_level(ducked + Self::CLIP, start - 400..start + 1_000);
            assert!((heard.start - start).abs() <= 50, "{heard:?} instead of {start}");
            assert!((heard.end - start - 600).abs() <= 50, "{heard:?} instead of {start}");
        }

        fn first_sound(&self) -> i64 {
            let first = self.program.lock().unwrap().iter().position(|sample| *sample != 0).unwrap();
            (first * 1_000 / SAMPLE_RATE as usize) as i64
        }
    }

    #[tokio::test]
    #[ignore]
    async fn clips_are_heard_where_the_items_are_heard() {
        let ReadHarness { mut inner, program, .. } = ReadHarness::new().await;
        let pipeline = inner.pipeline.clone();
        let current = inner.track(Duration::from_secs(5), 8_000, 0);
        let next = inner.track(Duration::from_secs(4), 12_000, 1);
        let (a, b) = (current.key.queue_item_id, next.key.queue_item_id);
        let broadcast = Broadcast::start(&mut inner, program);
        let (offset, grace) = (SAMPLE_RATE / 2, None);
        broadcast.overlay(Cue::Beginning { item: a, offset, grace });
        broadcast.overlay(Cue::End { item: a, offset });
        broadcast.overlay(Cue::End { item: b, offset });
        let crossfade = TransitionPlan::NaiveCrossfade {
            requested_fade: Duration::from_secs(1),
        };
        pipeline.replace(initial_plan(1, current, Some(next), crossfade)).await.unwrap();
        broadcast.heard(7.9).await;
        broadcast.engine.stop();
        pipeline.stop().await.unwrap();

        let start = broadcast.first_sound();
        broadcast.assert_clip(8_000, start + 500);
        // Before the transition, not before the end of the file.
        broadcast.assert_clip(8_000, start + 4_000 - 500 - 600);
        broadcast.assert_clip(12_000, start + 8_000 - 500 - 600);
    }

    #[tokio::test]
    #[ignore]
    async fn after_a_skip_a_clip_waits_until_the_new_song_is_heard() {
        let ReadHarness { mut inner, program, .. } = ReadHarness::new().await;
        let pipeline = inner.pipeline.clone();
        let [old, new] = [(8_000, 0), (12_000, 1)].map(|(level, position)| inner.track(Duration::from_secs(10), level, position));
        let broadcast = Broadcast::start(&mut inner, program);
        let (offset, grace) = (SAMPLE_RATE, None);
        for item in [&old, &new] {
            let item = item.key.queue_item_id;
            broadcast.overlay(Cue::Beginning { item, offset, grace });
        }
        let old_key = old.key.clone();
        pipeline.replace(initial_plan(1, old, None, TransitionPlan::Cut)).await.unwrap();
        // The first clip is over, and the program back at its volume.
        broadcast.heard(2.5).await;
        let skip = PairPlan {
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: old_key,
            },
            ..initial_plan(2, new, None, TransitionPlan::Cut)
        };
        pipeline.replace(skip).await.unwrap();
        broadcast.heard(5.5).await;
        broadcast.engine.stop();
        pipeline.stop().await.unwrap();

        // Louder than anything before.
        let change = broadcast.program.lock().unwrap().iter().position(|sample| *sample > 8_100).unwrap();
        let change = (change * 1_000 / SAMPLE_RATE as usize) as i64;
        broadcast.assert_clip(12_000, change + 1_000);
    }

    #[tokio::test]
    async fn a_song_advances_only_as_far_as_it_is_read() {
        let mut harness = ReadHarness::new().await;
        let track = harness.inner.track(Duration::from_secs(10), 8_000, 0);
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(initial_plan(1, track, None, TransitionPlan::Cut)).await.unwrap();

        let unread = harness.settle().await;
        assert!((250..=350).contains(&unread.as_millis()), "{unread:?} buffered");

        // The reader sets the pace, not a clock.
        let started = std::time::Instant::now();
        let audio = harness.read(samples_in_ms(8_000)).await;
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(audio.iter().all(|sample| (7_990..=8_010).contains(sample)), "not one gapless tone");
        let read = harness.settle().await;
        assert!((8_250..=8_350).contains(&read.as_millis()), "{read:?} after reading 8 s");
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    async fn a_pause_holds_the_program_back_without_losing_any() {
        let mut harness = ReadHarness::new().await;
        let length = Duration::from_millis(1_500);
        let track = harness.inner.track(length, 8_000, 0);
        let key = track.key.clone();
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(initial_plan(1, track, None, TransitionPlan::Cut)).await.unwrap();

        let total = samples_in_ms(length.as_millis() as u64);
        // Twice in the song, and once with only its buffered end left.
        let quarter = total / 4 / CHANNELS * CHANNELS;
        let parts = [quarter + CHANNELS, quarter, 2 * quarter - samples_in_ms(100)];
        for part in parts {
            harness.read(part).await;
            pipeline.set_playing(false).await.unwrap();
            assert_eq!(harness.program.read(&mut [0; 100]), 0);
            pipeline.set_playing(true).await.unwrap();
        }
        assert!(harness.inner.try_recv_event().is_none(), "the end was reported before it was read");
        let audio = harness.read(total - parts.iter().sum::<usize>()).await;
        assert!(audio.iter().all(|sample| (7_990..=8_010).contains(sample)));
        assert!(matches!(harness.inner.next_event().await, PipelineEvent::CurrentEos { current, .. } if current == key));
        assert_eq!(harness.program.read(&mut [0; 100]), 0);
        pipeline.stop().await.unwrap();
    }

    /// The levels heard one after another, and for how many ms each.
    fn levels(audio: &[i16]) -> Vec<(i32, i64)> {
        let left = audio.iter().step_by(CHANNELS);
        let rounded: Vec<i32> = left.map(|sample| (f32::from(*sample) / 1_000.0).round() as i32 * 1_000).collect();
        rounded
            .chunk_by(|a, b| a == b)
            .map(|run| (run[0], (run.len() * 1_000 / SAMPLE_RATE as usize) as i64))
            .filter(|(_, ms)| *ms > 0)
            .collect()
    }

    /// How long nothing is heard, in ms, between the tracks of
    /// [`ReadHarness::waiting_pair`], which are heard whole and once.
    fn gap_between(audio: &[i16]) -> i64 {
        let (songs, silences): (Vec<_>, Vec<_>) = levels(audio).into_iter().partition(|(level, _)| *level != 0);
        let expected = [(8_000, 2_000), (6_000, 100), (12_000, 800), (4_000, 100)];
        assert_eq!(songs.len(), expected.len(), "{songs:?}");
        for ((level, ms), (expected_level, expected_ms)) in songs.iter().zip(&expected) {
            assert!(level == expected_level && (ms - expected_ms).abs() <= 1, "{songs:?}");
        }
        assert!(silences.len() <= 1, "{silences:?}");
        silences.first().map_or(0, |(_, ms)| *ms)
    }

    /// `ms` within a block of the engine.
    fn assert_near(ms: i64, expected: i64) {
        assert!((ms - expected).abs() <= 20, "{ms} ms instead of {expected}");
    }

    impl ReadHarness {
        /// A track of two seconds, and one of a second that waits. The second
        /// one has another level at each end, so nothing can be missing.
        fn waiting_pair(&mut self, wait: Duration) -> (PipelineTrack, PipelineTrack) {
            let current = self.inner.track(Duration::from_secs(2), 8_000, 0);
            let file = tempfile::NamedTempFile::new().unwrap();
            let part = |level: i16, ms: usize| std::iter::repeat_n(level, ms * SAMPLE_RATE as usize / 1_000);
            testsupport::write_samples(file.path(), part(6_000, 100).chain(part(12_000, 800)).chain(part(4_000, 100)));
            let next = PipelineTrack {
                wait,
                ..track(file.path(), 1)
            };
            self.inner.files.push(file);
            (current, next)
        }

        /// Stages `next` again, as the controller does when its wait or the
        /// transition to it changed.
        async fn restage(&self, current: &TrackKey, next: &PipelineTrack, transition: TransitionPlan, wait: Duration) {
            let replacement = PlannedNext {
                track: PipelineTrack { wait, ..next.clone() },
                transition,
            };
            let roll = self.inner.pipeline.roll(RollingPlan {
                generation: 1,
                current: current.clone(),
                change: RollingChange::ReplaceNext {
                    expected_next: next.key.clone(),
                    replacement: Some(replacement),
                },
            });
            let rolled = tokio::time::timeout(Duration::from_secs(5), roll).await;
            rolled.expect("the roll hangs").unwrap();
        }

        /// Reads until the last track has ended. Returns the audio, and the
        /// tracks that took over.
        async fn read_to_end(&mut self) -> (Vec<i16>, Vec<TrackKey>) {
            let (mut audio, mut handovers) = (Vec::new(), Vec::new());
            let ended = tokio::time::timeout(Duration::from_secs(10), async {
                let mut chunk = [0; 1_234];
                loop {
                    let count = self.program.read(&mut chunk);
                    audio.extend_from_slice(&chunk[..count]);
                    if count > 0 {
                        continue;
                    }
                    match self.inner.try_recv_event() {
                        Some(PipelineEvent::Handover { current, .. }) => handovers.push(current),
                        Some(PipelineEvent::CurrentEos { .. }) => break,
                        Some(event) => panic!("{event:?}"),
                        None => tokio::time::sleep(Duration::from_millis(1)).await,
                    }
                }
            })
            .await;
            assert!(ended.is_ok(), "the program hangs after {:?}", levels(&audio));
            (audio, handovers)
        }
    }

    #[tokio::test]
    #[ignore]
    async fn a_track_waits_in_silence_and_starts_with_its_first_sample() {
        let crossfade = TransitionPlan::NaiveCrossfade {
            requested_fade: Duration::from_millis(400),
        };
        for transition in [TransitionPlan::Cut, crossfade] {
            let mut harness = ReadHarness::new().await;
            let pipeline = harness.inner.pipeline.clone();
            let (current, next) = harness.waiting_pair(Duration::from_millis(500));
            let next_key = next.key.clone();
            pipeline.replace(initial_plan(1, current, Some(next), transition)).await.unwrap();
            let (audio, handovers) = harness.read_to_end().await;
            if transition == TransitionPlan::Cut {
                assert_near(gap_between(&audio), 500);
            } else {
                // The first one fades out to its end, the second one is not
                // faded in.
                let heard = levels(&audio[samples_in_ms(2_005)..]);
                let order: Vec<i32> = heard.iter().map(|(level, _)| *level).collect();
                assert_eq!(order, [0, 6_000, 12_000, 4_000], "{heard:?}");
                assert_near(heard[0].1 + 5, 500);
                assert!((99..=101).contains(&heard[1].1), "{heard:?}");
            }
            assert_eq!(handovers, [next_key]);
            pipeline.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn a_wait_can_get_longer_shorter_or_go_away_before_it_begins() {
        for wait_ms in [900, 200, 0] {
            let mut harness = ReadHarness::new().await;
            let pipeline = harness.inner.pipeline.clone();
            let (current, next) = harness.waiting_pair(Duration::from_millis(500));
            let current_key = current.key.clone();
            let plan = initial_plan(1, current, Some(next.clone()), TransitionPlan::Cut);
            pipeline.replace(plan).await.unwrap();
            let mut audio = harness.read(samples_in_ms(500)).await;
            harness
                .restage(&current_key, &next, TransitionPlan::Cut, Duration::from_millis(wait_ms))
                .await;
            let (rest, handovers) = harness.read_to_end().await;
            audio.extend(rest);
            assert_near(gap_between(&audio), wait_ms as i64);
            assert_eq!(handovers, [next.key], "{wait_ms} ms");
            pipeline.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn a_wait_can_change_or_end_while_nothing_else_is_heard() {
        for wait_ms in [1_500, 0] {
            let mut harness = ReadHarness::new().await;
            let pipeline = harness.inner.pipeline.clone();
            let (current, next) = harness.waiting_pair(Duration::from_secs(3));
            let current_key = current.key.clone();
            let plan = initial_plan(1, current, Some(next.clone()), TransitionPlan::Cut);
            pipeline.replace(plan).await.unwrap();
            let mut audio = harness.read(samples_in_ms(2_200)).await;
            harness
                .restage(&current_key, &next, TransitionPlan::Cut, Duration::from_millis(wait_ms))
                .await;
            let (rest, handovers) = harness.read_to_end().await;
            audio.extend(rest);
            let gap_ms = gap_between(&audio);
            if wait_ms > 0 {
                assert_near(gap_ms, wait_ms as i64);
            } else {
                // At once, behind what was mixed already.
                assert!((200..900).contains(&gap_ms), "{gap_ms} ms");
            }
            assert_eq!(handovers, [next.key], "{wait_ms} ms");
            pipeline.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn a_skip_during_a_wait_starts_the_next_track_at_once() {
        let mut harness = ReadHarness::new().await;
        let pipeline = harness.inner.pipeline.clone();
        let (current, next) = harness.waiting_pair(Duration::from_secs(3));
        let expected_current = current.key.clone();
        let plan = initial_plan(1, current, Some(next.clone()), TransitionPlan::Cut);
        pipeline.replace(plan).await.unwrap();
        let mut audio = harness.read(samples_in_ms(2_200)).await;
        let skip = PairPlan {
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current,
            },
            // There is nothing left to fade out.
            fade_out: Duration::from_secs(1),
            ..initial_plan(2, next, None, TransitionPlan::Cut)
        };
        let skipped = tokio::time::timeout(Duration::from_secs(5), pipeline.replace(skip)).await;
        skipped.expect("the skip hangs").unwrap();
        let (rest, handovers) = harness.read_to_end().await;
        audio.extend(rest);
        let gap_ms = gap_between(&audio);
        assert!((200..900).contains(&gap_ms), "{gap_ms} ms");
        assert_eq!(handovers, [], "the skip itself announces the track");
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn a_pause_during_a_wait_does_not_change_it() {
        let mut harness = ReadHarness::new().await;
        let pipeline = harness.inner.pipeline.clone();
        let (current, next) = harness.waiting_pair(Duration::from_secs(1));
        let (item, next_key) = (current.key.queue_item_id, next.key.clone());
        pipeline
            .replace(initial_plan(1, current, Some(next), TransitionPlan::Cut))
            .await
            .unwrap();
        let mut audio = harness.read(samples_in_ms(2_200)).await;
        pipeline.set_playing(false).await.unwrap();
        assert_eq!(harness.program.read(&mut [0; 100]), 0);
        // What tells a bridge that it has to stand still, too.
        assert!(harness.program.is_paused());
        tokio::time::sleep(Duration::from_millis(300)).await;
        pipeline.set_playing(true).await.unwrap();
        assert!(!harness.program.is_paused());
        let place = harness.program.place(item).expect("the first track is still known");
        let frames = |ms: i64| ms * i64::from(SAMPLE_RATE) / 1_000;
        assert_eq!((place.over, place.end), (Some(frames(-200)), Some(frames(800))));

        let (rest, handovers) = harness.read_to_end().await;
        audio.extend(rest);
        assert_near(gap_between(&audio), 1_000);
        assert_eq!(handovers, [next_key]);
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    async fn a_stop_leaves_nothing_of_the_old_song_in_the_program() {
        let mut harness = ReadHarness::new().await;
        let pipeline = harness.inner.pipeline.clone();
        for (run, sample) in [8_000, -8_000, 4_000].into_iter().enumerate() {
            let track = harness.inner.track(Duration::from_secs(5), sample, run as i32);
            pipeline
                .replace(initial_plan(run as u64 + 1, track, None, TransitionPlan::Cut))
                .await
                .unwrap();
            let audio = harness.read(samples_in_ms(500) + 2).await;
            let expected = sample - 10..=sample + 10;
            assert!(audio.iter().all(|sample| expected.contains(sample)), "run {run} is mixed up");
            harness.settle().await;

            let started = std::time::Instant::now();
            pipeline.stop().await.unwrap();
            assert!(started.elapsed() < Duration::from_secs(1), "the full buffer blocked the stop");
            assert_eq!(harness.program.read(&mut [0; 100]), 0);
            assert_eq!(*harness.metadata.borrow(), None);
        }
    }

    #[tokio::test]
    async fn the_title_follows_replace_and_handover() {
        let mut harness = ReadHarness::new().await;
        let [first, second, third] = [0, 1, 2].map(|position| harness.inner.track(Duration::from_secs(2), 8_000, position));
        let second_key = second.key.clone();
        let pipeline = harness.inner.pipeline.clone();
        let title = |harness: &mut ReadHarness| harness.metadata.borrow_and_update().as_ref().map(|metadata| metadata.title.clone());
        assert_eq!(title(&mut harness), None);

        pipeline
            .replace(initial_plan(1, first, Some(second), TransitionPlan::Cut))
            .await
            .unwrap();
        assert_eq!(title(&mut harness).as_deref(), Some("Track 0"));
        harness.read(samples_in_ms(1_000)).await;
        assert!(!harness.metadata.has_changed().unwrap());
        harness.read(samples_in_ms(1_500)).await;
        assert_eq!(title(&mut harness).as_deref(), Some("Track 1"));

        pipeline
            .replace(PairPlan {
                mode: ReplaceMode::ActiveReplace {
                    expected_generation: 1,
                    expected_current: second_key,
                },
                generation: 2,
                pipeline_epoch: 1,
                fade_out: Duration::ZERO,
                current: third,
                next: None,
            })
            .await
            .unwrap();
        assert_eq!(title(&mut harness).as_deref(), Some("Track 2"));
        pipeline.stop().await.unwrap();
        assert_eq!(title(&mut harness), None);
    }

    #[tokio::test]
    async fn a_track_without_a_title_keeps_the_one_before() {
        let mut harness = ReadHarness::new().await;
        let [song, mut jingle, mut other_jingle] = [0, 1, 2].map(|position| harness.inner.track(Duration::from_secs(1), 8_000, position));
        jingle.metadata = None;
        other_jingle.metadata = None;
        let jingle_key = jingle.key.clone();
        let pipeline = harness.inner.pipeline.clone();
        let title = |harness: &ReadHarness| harness.metadata.borrow().as_ref().map(|metadata| metadata.title.clone());

        pipeline
            .replace(initial_plan(1, song, Some(jingle), TransitionPlan::Cut))
            .await
            .unwrap();
        harness.read(samples_in_ms(1_500)).await;
        assert!(matches!(harness.inner.next_event().await, PipelineEvent::Handover { current, .. } if current == jingle_key));
        assert_eq!(title(&harness).as_deref(), Some("Track 0"));

        pipeline
            .replace(PairPlan {
                mode: ReplaceMode::ActiveReplace {
                    expected_generation: 1,
                    expected_current: jingle_key,
                },
                generation: 2,
                pipeline_epoch: 1,
                fade_out: Duration::ZERO,
                current: other_jingle,
                next: None,
            })
            .await
            .unwrap();
        assert_eq!(title(&harness).as_deref(), Some("Track 0"));
        pipeline.stop().await.unwrap();
        assert_eq!(title(&harness), None);
    }

    /// The queue got a successor only when the song was already over.
    #[tokio::test]
    async fn a_replace_after_the_end_of_the_song_is_heard() {
        let mut harness = ReadHarness::new().await;
        let first = harness.inner.track(Duration::from_millis(500), 8_000, 0);
        let first_key = first.key.clone();
        let second = harness.inner.track(Duration::from_secs(3), -8_000, 1);
        let second_key = second.key.clone();
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(initial_plan(1, first, None, TransitionPlan::Cut)).await.unwrap();
        harness.read(samples_in_ms(500)).await;
        assert!(matches!(harness.inner.next_event().await, PipelineEvent::CurrentEos { .. }));

        pipeline
            .replace(PairPlan {
                mode: ReplaceMode::ActiveReplace {
                    expected_generation: 1,
                    expected_current: first_key,
                },
                generation: 2,
                pipeline_epoch: 1,
                fade_out: Duration::ZERO,
                current: second,
                next: None,
            })
            .await
            .unwrap();
        let audio = harness.read(samples_in_ms(2_950)).await;
        assert!(audio.iter().all(|sample| (-8_010..=-7_990).contains(sample)));
        harness.program.read(&mut vec![0; samples_in_ms(100)]);
        assert!(matches!(harness.inner.next_event().await, PipelineEvent::CurrentEos { current, .. } if current == second_key));
        pipeline.stop().await.unwrap();
    }

    /// The prebuffer a station has by default: about a second.
    const DEFAULT_PREBUFFER: usize = 16_384;

    /// A song in which every 10 ms have a level of their own, so that its
    /// audio tells the place it was taken from.
    fn staircase(harness: &mut GstHarness, steps: i16, position: i32) -> PipelineTrack {
        let file = tempfile::NamedTempFile::new().unwrap();
        testsupport::write_samples(file.path(), (0..steps).flat_map(|step| std::iter::repeat_n(1_000 + step * 20, 441)));
        let track = track(file.path(), position);
        harness.files.push(file);
        track
    }

    fn step_of(sample: i16) -> i16 {
        (sample - 1_000 + 10).div_euclid(20)
    }

    fn skip_plan(from: &PipelineTrack, current: PipelineTrack, next: Option<PlannedNext>) -> PairPlan {
        PairPlan {
            mode: ReplaceMode::ActiveReplace {
                expected_generation: 1,
                expected_current: from.key.clone(),
            },
            generation: 2,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current,
            next,
        }
    }

    /// Checks that `audio` is a staircase from `first_step` on, without a gap.
    fn assert_staircase(audio: &[i16], first_step: usize, context: &str) {
        for (index, sample) in audio.iter().enumerate() {
            let expected = first_step + index / samples_in_ms(10);
            assert_eq!(usize::from(step_of(*sample) as u16), expected, "{context}: sample {index}");
        }
    }

    /// For a first song of five seconds.
    const CUED: TransitionPlan = TransitionPlan::AutoCue {
        current_start: Duration::from_millis(500),
        fade_start: Duration::from_millis(4_600),
        current_end: Duration::from_millis(4_900),
        next_start: Duration::ZERO,
        fallback_fade: Duration::ZERO,
    };

    /// Every song takes over at full volume, and the one before it is heard to
    /// the end of its fade although the pipeline moves on meanwhile.
    #[tokio::test]
    #[ignore]
    async fn cued_songs_start_at_full_volume_while_the_one_before_fades_out() {
        let cue = |fade_start_ms, current_end_ms, next_start_ms| TransitionPlan::AutoCue {
            current_start: Duration::ZERO,
            fade_start: Duration::from_millis(fade_start_ms),
            current_end: Duration::from_millis(current_end_ms),
            next_start: Duration::from_millis(next_start_ms),
            fallback_fade: Duration::ZERO,
        };
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let [a, b, c, d] = [8_000, -4_000, 2_000, 1_000].map(|level| harness.inner.track(Duration::from_secs(12), level, 0));
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, a, Some(b.clone()), cue(2_000, 6_000, 0)))
            .await
            .unwrap();
        let mut audio = Vec::new();
        for (until_ms, current, next, transition) in [(2_050, &b, &c, cue(5_000, 8_000, 500)), (7_050, &c, &d, TransitionPlan::Cut)] {
            audio.extend(harness.read(samples_in_ms(until_ms) - audio.len()).await);
            let event = harness.inner.next_event().await;
            assert!(
                matches!(event, PipelineEvent::Handover { current: ref key, .. } if *key == current.key),
                "{event:?}"
            );
            harness.settle().await;
            let next = PlannedNext {
                track: next.clone(),
                transition,
            };
            let plan = RollingPlan {
                generation: 1,
                current: current.key.clone(),
                change: RollingChange::Attach(next),
            };
            pipeline.roll(plan).await.unwrap();
        }
        audio.extend(harness.read(samples_in_ms(10_500) - audio.len()).await);
        pipeline.stop().await.unwrap();

        // Both places are met within a millisecond.
        for ms in (0..10_500).filter(|ms| ![2_000, 7_000].contains(ms)) {
            let sample = f32::from(audio[samples_in_ms(ms)]);
            let ms = ms as f32;
            let left = |start: f32, end: f32| (1.0 - (ms - start) / (end - start)).clamp(0.0, 1.0);
            let first = 8_000.0 * left(2_000.0, 6_000.0);
            let second = if ms < 2_000.0 { 0.0 } else { -4_000.0 * left(7_000.0, 10_000.0) };
            // Only the quiet beginning before its cue point is faded in.
            let third = 2_000.0 * (1.0 - left(7_000.0, 7_200.0));
            let expected = first + second + third;
            assert!((sample - expected).abs() < 20.0, "{ms} ms: {sample} instead of {expected}");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn loud_songs_that_overlap_are_turned_down_and_not_distorted() {
        let mut harness = ReadHarness::new().await;
        let [first, second] = [0, 1].map(|position| {
            let file = tempfile::NamedTempFile::new().unwrap();
            let steps = (0..500).flat_map(|step| std::iter::repeat_n(if step % 2 == 0 { 30_000 } else { 10_000 }, 441));
            testsupport::write_samples(file.path(), steps);
            let track = track(file.path(), position);
            harness.inner.files.push(file);
            track
        });
        let pipeline = harness.inner.pipeline.clone();
        let transition = TransitionPlan::AutoCue {
            current_start: Duration::ZERO,
            fade_start: Duration::from_secs(1),
            current_end: Duration::from_secs(5),
            next_start: Duration::ZERO,
            fallback_fade: Duration::ZERO,
        };
        pipeline.replace(initial_plan(1, first, Some(second), transition)).await.unwrap();
        let audio = harness.read(samples_in_ms(1_200)).await;
        pipeline.stop().await.unwrap();
        for step in (100..118).step_by(2) {
            let [loud, quiet] = [step, step + 1].map(|step| f32::from(audio[samples_in_ms(step * 10 + 5)]));
            assert!(loud > 32_000.0, "step {step}: {loud}");
            assert!((quiet / loud - 1.0 / 3.0).abs() < 0.02, "step {step}: {quiet} of {loud}");
        }
    }

    /// Speech and jingles around ads can be shorter than what is mixed ahead of
    /// the listeners: such an item is over in the mixer before it is heard.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn items_shorter_than_the_buffer_follow_each_other() {
        const LEVELS: [i16; 6] = [8_000, 1_000, 2_000, 3_000, 4_000, 5_000];
        for lengths_ms in [[2_500, 2_000, 1_870, 600, 300, 3_000], [2_500, 600, 600, 3_000, 300, 300]] {
            let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
            let mut items = testsupport::queued_songs(&["a", "b", "c", "d", "e", "f"]);
            for ((item, ms), level) in items.iter_mut().zip(lengths_ms).zip(LEVELS) {
                let file = harness.inner.wav(Duration::from_millis(ms), level);
                item.file_path = file.to_str().unwrap().to_owned();
            }
            let controller = crate::streamer::controller::test_controller(harness.inner.pipeline.clone(), items);
            let events = harness.inner.take_events();
            let runtime = StationRuntime::spawn(controller, events, Arc::new(RecordingDeck::default()));
            runtime.play().await.unwrap();

            // At the pace of the engine, and silence where nothing is delivered.
            let blocks = lengths_ms.iter().sum::<u64>() / 20 + 75;
            let mut audio = vec![0; blocks as usize * BLOCK_SAMPLES];
            let mut ticks = tokio::time::interval(Duration::from_millis(20));
            for block in audio.chunks_exact_mut(BLOCK_SAMPLES) {
                ticks.tick().await;
                harness.program.read(block);
            }
            let left: Vec<i16> = audio.into_iter().step_by(CHANNELS).collect();
            let runs: Vec<(i16, u64)> = left
                .chunk_by(|a, b| a == b)
                .map(|run| (run[0], (run.len() as u64 * 1_000).div_ceil(SAMPLE_RATE.into())))
                .collect();
            let heard: Vec<(i16, u64)> = runs.iter().copied().filter(|(level, _)| *level != 0).collect();
            let expected: Vec<(i16, u64)> = LEVELS.into_iter().zip(lengths_ms).collect();
            assert_eq!(heard, expected, "{runs:?}");
            // The program starts again after an item that was over too soon.
            let last = runs.iter().rposition(|(level, _)| *level != 0).unwrap();
            let pause = runs[1..last].iter().filter(|(level, _)| *level == 0).map(|(_, ms)| *ms).max();
            assert!(pause.unwrap_or(0) < 500, "{runs:?}");
            runtime.shutdown().await.unwrap();
        }
    }

    /// The end of the last song is on its way through the buffer by then.
    #[tokio::test]
    #[ignore]
    async fn a_skip_over_the_last_seconds_keeps_the_program_going() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let old = harness.inner.track(Duration::from_secs(2), 8_000, 0);
        let new = harness.inner.track(Duration::from_secs(2), -8_000, 1);
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, old.clone(), None, TransitionPlan::Cut))
            .await
            .unwrap();
        let mut audio = harness.read(samples_in_ms(500)).await;
        testsupport::wait_for_timeout(Duration::from_secs(5), "the end of the mix", || pipeline.mixed.has_ended()).await;

        let skip = tokio::spawn({
            let pipeline = pipeline.clone();
            async move { pipeline.replace(skip_plan(&old, new, None)).await }
        });
        audio.extend(harness.read(samples_in_ms(3_500)).await);
        skip.await.unwrap().unwrap();
        let (tail, start) = audio.split_at(samples_in_ms(2_000));
        assert!(tail.iter().all(|sample| *sample == 8_000), "the old song is heard out");
        assert!(start.iter().all(|sample| *sample == -8_000), "the new one follows from its start");
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn a_skip_keeps_the_start_of_the_new_song() {
        for (case, transition, first_step) in [("alone", None, 0), ("cut", Some(TransitionPlan::Cut), 0), ("cued", Some(CUED), 50)] {
            let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
            let old = harness.inner.track(Duration::from_secs(20), -8_000, 0);
            let new = staircase(&mut harness.inner, 500, 1);
            let next = transition.map(|transition| PlannedNext {
                track: harness.inner.track(Duration::from_secs(5), -8_000, 2),
                transition,
            });
            let pipeline = harness.inner.pipeline.clone();
            pipeline
                .replace(initial_plan(1, old.clone(), None, TransitionPlan::Cut))
                .await
                .unwrap();
            harness.read(samples_in_ms(1_000)).await;
            harness.settle().await;

            pipeline.replace(skip_plan(&old, new, next)).await.unwrap();
            let audio = harness.read(samples_in_ms(5_000)).await;
            let start = audio.iter().position(|sample| *sample > 0).unwrap();
            assert!(
                audio[..start].iter().all(|sample| (-8_010..=-7_990).contains(sample)),
                "{case}: the old song ends without a gap"
            );
            assert_staircase(&audio[start..], first_step, case);
            // The clock of the song starts with the song, not with the skip.
            let ahead = harness.elapsed().await + Duration::from_millis(10);
            let heard = Duration::from_millis(((audio.len() - start) / samples_in_ms(1)) as u64);
            assert!(
                (heard..heard + Duration::from_millis(350)).contains(&ahead),
                "{case}: {ahead:?}, heard {heard:?}"
            );
            pipeline.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn a_skip_changes_the_label_with_the_first_sample_of_the_new_song() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let old = harness.inner.track(Duration::from_secs(20), -8_000, 0);
        let new = staircase(&mut harness.inner, 300, 1);
        let items = [&old, &new].map(|track| track.key.queue_item_id);
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, old.clone(), None, TransitionPlan::Cut))
            .await
            .unwrap();
        harness.read(samples_in_ms(1_000)).await;
        harness.settle().await;
        pipeline.replace(skip_plan(&old, new, None)).await.unwrap();

        let mut heard = [Vec::new(), Vec::new()];
        let read = tokio::time::timeout(Duration::from_secs(5), async {
            while heard[1].len() < samples_in_ms(1_000) {
                let label = harness.program.label().expect("one of both is heard");
                let mut audio = vec![0; label.frames.min(617) * CHANNELS];
                let count = harness.program.read(&mut audio);
                let index = items.iter().position(|item| *item == label.item).expect("no other item");
                heard[index].extend_from_slice(&audio[..count]);
                if count == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        })
        .await;
        read.expect("the program ran dry");
        assert!(heard[0].len() > samples_in_ms(200), "the mixer was ahead of the skip");
        assert!(heard[0].iter().all(|sample| (-8_010..=-7_990).contains(sample)));
        assert_staircase(&heard[1], 0, "the new song");
        pipeline.stop().await.unwrap();
    }

    fn samples(block: &PcmBlock) -> Vec<i16> {
        let bytes = block.map_readable().unwrap();
        bytes
            .chunks_exact(2)
            .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]))
            .collect()
    }

    #[tokio::test]
    #[ignore]
    async fn the_clean_pieces_of_a_show_are_its_songs_without_the_block_between_them() {
        let ReadHarness { mut inner, program, .. } = ReadHarness::new().await;
        let pipeline = inner.pipeline.clone();
        let first = staircase(&mut inner, 200, 0);
        let block = PipelineTrack {
            keep: false,
            ..inner.track(Duration::from_secs(2), -8_000, 1)
        };
        let last = staircase(&mut inner, 200, 2);
        let items = [&first, &block, &last].map(|track| track.key.queue_item_id);
        let on_air = Arc::<Mutex<Vec<i16>>>::default();
        let record = on_air.clone();
        let process = move |block: &mut [i16; BLOCK_SAMPLES]| record.lock().unwrap().extend_from_slice(block);
        let (tap, mut pieces) = capture::channel();
        pieces.want_audio(true);
        let (engine, _events) = ProgramEngine::start(program, tap, process, |_| {}).unwrap();

        let crossfade = TransitionPlan::NaiveCrossfade {
            requested_fade: Duration::from_millis(200),
        };
        pipeline
            .replace(initial_plan(1, first, Some(block.clone()), crossfade))
            .await
            .unwrap();
        assert!(matches!(inner.next_event().await, PipelineEvent::Handover { .. }));
        pipeline.roll(roll_plan(&block, None, last, 200)).await.unwrap();

        let (mut heard, mut full, mut clean) = (Vec::new(), Vec::new(), Vec::new());
        let read = tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(piece) = pieces.next().await {
                match piece.source {
                    Source::Item(item) => heard.push(item),
                    _ if heard.last() == Some(&items[2]) => break,
                    _ => continue,
                }
                assert_eq!(piece.missed_frames, 0);
                let audio = piece.audio.expect("it is wanted");
                full.extend(samples(&audio.full));
                clean.extend(audio.clean.iter().flat_map(samples));
            }
        })
        .await;
        read.expect("the show does not end");
        engine.stop();
        while pieces.next().await.is_some() {}
        pipeline.stop().await.unwrap();

        heard.dedup();
        assert_eq!(heard, items);
        let on_air = on_air.lock().unwrap();
        let start = on_air.iter().position(|sample| *sample != 0).unwrap();
        assert!(on_air[start..].starts_with(&full), "not what was on air");

        // The first song up to where the block begins, and all of the last
        // one, which fades in over the end of the block.
        assert_eq!(clean.len(), samples_in_ms(1_800 + 2_000));
        let (first, last) = clean.split_at(samples_in_ms(1_800));
        assert_staircase(first, 0, "the first song");
        assert_staircase(&last[samples_in_ms(210)..], 21, "the last song");
    }

    /// Reads `seconds` of audio in which the old song at 8000 fades out over
    /// `fade_ms` and the staircase follows.
    async fn assert_faded_skip(harness: &mut ReadHarness, new: PipelineTrack, plan: PairPlan, fade_ms: usize, context: &str) {
        let level = |sample: i16| i32::from(sample);
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(plan).await.unwrap();
        assert_eq!(pipeline.active.lock().unwrap().as_ref().unwrap().current, new.key);
        let audio = harness.read(samples_in_ms(7_000)).await;
        // The old song is negative.
        let start = audio.iter().position(|sample| *sample > 500).unwrap();
        let (old, new) = audio.split_at(start);
        assert_staircase(new, 0, context);

        let full = old.iter().position(|sample| level(*sample) > -7_980).unwrap();
        let faded_ms = (old.len() - full) / samples_in_ms(1);
        // Up to 150 ms were decoded already, at full volume.
        assert!(
            (fade_ms.saturating_sub(150)..=fade_ms + 15).contains(&faded_ms),
            "{context}: faded over {faded_ms} ms"
        );
        let step = old.windows(3).map(|samples| level(samples[2]) - level(samples[0])).max().unwrap();
        assert!(step <= 100, "{context}: a step of {step}");
        assert!(
            old.windows(3).all(|samples| level(samples[2]) - level(samples[0]) >= -3),
            "{context}: the old song gets louder"
        );
        let silent_ms = old.iter().rev().take_while(|sample| level(**sample) > -40).count() / samples_in_ms(1);
        assert!(silent_ms <= fade_ms / 100, "{context}: {silent_ms} ms of silence");
    }

    /// `songs/tagging.rs` replaces files of songs that are on air.
    #[tokio::test]
    #[ignore]
    async fn songs_play_on_from_the_file_they_began_with() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let current = harness.inner.track(Duration::from_secs(20), -8_000, 0);
        let next = harness.inner.track(Duration::from_secs(5), -4_000, 1);
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, current.clone(), Some(next.clone()), TransitionPlan::Cut))
            .await
            .unwrap();
        harness.read(samples_in_ms(1_000)).await;
        harness.settle().await;

        for path in [&current.path, &next.path] {
            let other = tempfile::NamedTempFile::new().unwrap();
            testsupport::write_samples(other.path(), std::iter::repeat_n(8_000, 44_100));
            other.persist(path).unwrap();
        }
        // Into the second song, in parts, because each has a time limit.
        let mut audio = Vec::new();
        for _ in 0..4 {
            audio.extend(harness.read(samples_in_ms(5_500)).await);
        }
        assert!(audio.iter().all(|sample| (-8_010..=10).contains(sample)), "a new file was opened");
        let second = audio.iter().filter(|sample| (-4_010..=-3_990).contains(*sample)).count();
        assert!(second > samples_in_ms(2_500), "the second song is missing");
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn a_skip_with_a_fade_keeps_the_start_of_the_new_song() {
        // Two seconds are left to fade, or only one.
        for old_ms in [20_000, 4_350] {
            let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
            let old = harness.inner.track(Duration::from_millis(old_ms), -8_000, 0);
            let new = staircase(&mut harness.inner, 500, 1);
            let pipeline = harness.inner.pipeline.clone();
            pipeline
                .replace(initial_plan(1, old.clone(), None, TransitionPlan::Cut))
                .await
                .unwrap();
            harness.read(samples_in_ms(1_000)).await;
            harness.settle().await;
            let left_ms = old_ms - pipeline.mixed.get().as_millis() as u64;
            let mut plan = skip_plan(&old, new.clone(), None);
            plan.fade_out = Duration::from_secs(2);
            assert_faded_skip(&mut harness, new, plan, left_ms.min(2_000) as usize, &format!("{left_ms} ms left")).await;
            pipeline.stop().await.unwrap();
        }
    }

    /// Both songs of a crossfade are on air. Their sum fades out.
    #[tokio::test]
    #[ignore]
    async fn a_fade_out_can_begin_in_the_middle_of_a_crossfade() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let first = harness.inner.track(Duration::from_secs(5), -8_000, 0);
        let second = harness.inner.track(Duration::from_secs(20), -8_000, 1);
        let new = staircase(&mut harness.inner, 500, 2);
        let pipeline = harness.inner.pipeline.clone();
        let crossfade = TransitionPlan::NaiveCrossfade {
            requested_fade: Duration::from_secs(3),
        };
        pipeline
            .replace(initial_plan(1, first.clone(), Some(second), crossfade))
            .await
            .unwrap();
        harness.read(samples_in_ms(1_000)).await;
        harness.settle().await;
        let mixed = pipeline.mixed.get();
        assert!((2_100..4_000).contains(&mixed.as_millis()), "{mixed:?}");
        let mut plan = skip_plan(&first, new.clone(), None);
        plan.fade_out = Duration::from_secs(1);
        assert_faded_skip(&mut harness, new, plan, 1_000, "crossfade").await;
        pipeline.stop().await.unwrap();
    }

    /// Whoever asks again while the old song still fades must not make it
    /// longer, or louder.
    #[tokio::test]
    #[ignore]
    async fn a_fade_out_can_be_replaced_while_it_runs() {
        for fade_again in [true, false] {
            let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
            let old = harness.inner.track(Duration::from_secs(20), -8_000, 0);
            let unheard = harness.inner.track(Duration::from_secs(20), 8_000, 1);
            let new = staircase(&mut harness.inner, 500, 2);
            let pipeline = harness.inner.pipeline.clone();
            pipeline
                .replace(initial_plan(1, old.clone(), None, TransitionPlan::Cut))
                .await
                .unwrap();
            harness.read(samples_in_ms(1_000)).await;
            harness.settle().await;
            let faded_from = pipeline.mixed.get();
            let mut plan = skip_plan(&old, unheard.clone(), None);
            plan.fade_out = Duration::from_secs(4);
            pipeline.replace(plan.clone()).await.unwrap();
            harness.read(samples_in_ms(1_500)).await;
            harness.settle().await;
            let mixed = pipeline.mixed.get() - faded_from;
            assert!((1_000..3_000).contains(&mixed.as_millis()), "{mixed:?}");

            let mut again = skip_plan(&unheard, new, None);
            again.mode = ReplaceMode::ActiveReplace {
                expected_generation: 2,
                expected_current: unheard.key.clone(),
            };
            again.generation = 3;
            if fade_again {
                again.fade_out = plan.fade_out;
            }
            pipeline.replace(again).await.unwrap();
            let audio = harness.read(samples_in_ms(7_000)).await;
            let start = audio.iter().position(|sample| *sample > 500).unwrap();
            assert_staircase(&audio[start..], 0, "again");
            // Where the new song starts, counted from the start of the fade.
            let fade_ms = 2_500 + start / samples_in_ms(1) - faded_from.as_millis() as usize;
            let expected = if fade_again { 4_000 } else { mixed.as_millis() as usize };
            assert!(fade_ms.abs_diff(expected) <= 20, "faded for {fade_ms} ms, not {expected}");
            pipeline.stop().await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore]
    async fn the_program_goes_on_after_a_fade_out() {
        for failing in [false, true] {
            let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
            let old = harness.inner.track(Duration::from_secs(20), -8_000, 0);
            let short = harness.inner.track(Duration::from_secs(3), 8_000, 1);
            let next = staircase(&mut harness.inner, 500, 2);
            let pipeline = harness.inner.pipeline.clone();
            pipeline
                .replace(initial_plan(1, old.clone(), None, TransitionPlan::Cut))
                .await
                .unwrap();
            harness.read(samples_in_ms(1_000)).await;
            harness.settle().await;
            let mut plan = skip_plan(&old, short.clone(), None);
            plan.fade_out = Duration::from_secs(3);
            pipeline.replace(plan).await.unwrap();
            let leaving = pipeline.registry.lock().unwrap().leaving[0].source.clone();
            if failing {
                harness.inner.post_error(&leaving, "the old song is broken");
                assert!(harness.inner.try_recv_event().is_none(), "the song is not on air any more");
            }
            harness.read(samples_in_ms(3_500)).await;
            harness.settle().await;

            let mut attach = roll_plan(&short, None, next, 0);
            attach.generation = 2;
            pipeline.roll(attach).await.unwrap();
            assert!(pipeline.registry.lock().unwrap().leaving.is_empty());
            let audio = harness.read(samples_in_ms(7_000)).await;
            let loud = audio.iter().position(|sample| *sample > 7_980).unwrap();
            let next_start = loud + samples_in_ms(3_000);
            assert!(audio[loud..next_start].iter().all(|sample| (7_990..=8_010).contains(sample)));
            assert_staircase(&audio[next_start..], 0, "attached");
            pipeline.stop().await.unwrap();
        }
    }

    fn roll_plan(current: &PipelineTrack, expected_next: Option<&PipelineTrack>, track: PipelineTrack, fade_ms: u64) -> RollingPlan {
        let next = PlannedNext {
            track,
            transition: TransitionPlan::NaiveCrossfade {
                requested_fade: Duration::from_millis(fade_ms),
            },
        };
        RollingPlan {
            generation: 1,
            current: current.key.clone(),
            change: match expected_next {
                Some(expected) => RollingChange::ReplaceNext {
                    expected_next: expected.key.clone(),
                    replacement: Some(next),
                },
                None => RollingChange::Attach(next),
            },
        }
    }

    /// The mixer is more than two seconds ahead of the listeners, so it can
    /// be past the start of a fade that nobody has heard yet.
    #[tokio::test]
    #[ignore]
    async fn a_song_attached_after_its_fade_would_have_begun_keeps_its_start() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let first = harness.inner.track(Duration::from_secs(1), -8_000, 0);
        let second = harness.inner.track(Duration::from_secs(3), -8_000, 1);
        let third = staircase(&mut harness.inner, 500, 2);
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, first, Some(second.clone()), TransitionPlan::Cut))
            .await
            .unwrap();
        harness.read(samples_in_ms(800)).await;
        harness.settle().await;
        assert!(matches!(harness.inner.next_event().await, PipelineEvent::Handover { .. }));
        let mixed = pipeline.mixed.get();
        assert!((3_000..4_000).contains(&mixed.as_millis()), "{mixed:?}");

        pipeline.roll(roll_plan(&second, None, third, 1_000)).await.unwrap();
        let audio = harness.read(samples_in_ms(5_000)).await;
        let (old, new) = audio.split_at(samples_in_ms(3_200));
        assert!(old.iter().all(|sample| (-8_010..=-7_990).contains(sample)));
        assert_staircase(new, 0, "attached");
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn a_replaced_next_song_keeps_its_start() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let first = harness.inner.track(Duration::from_secs(6), -8_000, 0);
        let second = harness.inner.track(Duration::from_secs(5), -4_000, 1);
        let third = staircase(&mut harness.inner, 500, 2);
        let fourth = harness.inner.track(Duration::from_secs(5), -2_000, 3);
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, first.clone(), Some(second.clone()), TransitionPlan::Cut))
            .await
            .unwrap();
        harness.read(samples_in_ms(1_000)).await;
        harness.settle().await;
        let mut plan = roll_plan(&first, Some(&second), third.clone(), 0);
        if let RollingChange::ReplaceNext {
            replacement: Some(next), ..
        } = &mut plan.change
        {
            next.transition = TransitionPlan::Cut;
        }
        pipeline.roll(plan).await.unwrap();
        harness.read(samples_in_ms(4_000)).await;
        harness.settle().await;

        // Its start is mixed already, so another replacement comes too late.
        let late = pipeline.roll(roll_plan(&first, Some(&third), fourth, 500)).await;
        assert!(matches!(late, Err(PipelineError::StalePlan)));
        let audio = harness.read(samples_in_ms(4_000)).await;
        let (old, new) = audio.split_at(samples_in_ms(1_000));
        assert!(old.iter().all(|sample| (-8_010..=-7_990).contains(sample)));
        assert_staircase(new, 0, "replaced");
        pipeline.stop().await.unwrap();
    }

    /// As after a change of the settings, or when a song was analyzed late.
    #[tokio::test]
    #[ignore]
    async fn a_new_transition_leaves_nothing_of_the_one_before() {
        let crossfade = TransitionPlan::NaiveCrossfade {
            requested_fade: Duration::from_millis(300),
        };
        // The last three count from the first second on: the step heard then,
        // and the ms until the next song starts and the first one is over.
        for (case, before, after, first_step, next_start, first_end) in [
            ("autocue to cut", CUED, TransitionPlan::Cut, 150, 3_400, 3_400),
            ("autocue to crossfade", CUED, crossfade, 150, 3_100, 3_400),
            ("cut to autocue", TransitionPlan::Cut, CUED, 100, 3_600, 3_900),
        ] {
            let mut harness = ReadHarness::new().await;
            let first = staircase(&mut harness.inner, 500, 0);
            let first_key = first.key.clone();
            let next = harness.inner.track(Duration::from_secs(5), -8_000, 1);
            let pipeline = harness.inner.pipeline.clone();
            let plan = initial_plan(1, first, Some(next.clone()), before);
            pipeline.replace(plan).await.unwrap();
            harness.read(samples_in_ms(1_000)).await;
            harness.restage(&first_key, &next, after, Duration::ZERO).await;
            let audio = harness.read(samples_in_ms(4_500)).await;

            // Within a millisecond of both places.
            assert_staircase(&audio[..samples_in_ms(next_start - 1)], first_step, case);
            let alone = &audio[samples_in_ms(first_end + 1)..];
            let wrong = alone.iter().position(|sample| !(-8_010..=-7_990).contains(sample));
            assert_eq!(wrong, None, "{case}: the next song is not alone at its full level");
            if next_start < first_end {
                // Half of 10500, and half of -8000 or all of it.
                let expected = if after == CUED { -2_750 } else { 1_250 };
                let middle = audio[samples_in_ms((next_start + first_end) / 2)];
                assert!((middle - expected).abs() <= 200, "{case}: {middle} in the middle of the fade");
            }
            let event = harness.inner.next_event().await;
            assert!(
                matches!(event, PipelineEvent::Handover { generation: 1, ref current } if *current == next.key),
                "{case}: {event:?}"
            );
            assert!(harness.inner.try_recv_event().is_none(), "{case}: one handover");
            pipeline.stop().await.unwrap();
        }
    }

    /// Eight seconds of a 1 kHz tone at 8192, as a constant bitrate MP3
    /// without a Xing header.
    fn headerless_mp3(harness: &mut GstHarness, position: i32) -> PipelineTrack {
        let file = tempfile::Builder::new().suffix(".mp3").tempfile().unwrap();
        let encoder = gst::parse::launch(
            "audiotestsrc num-buffers=800 samplesperbuffer=441 freq=1000 volume=0.25 ! audio/x-raw,rate=44100,channels=2 \
             ! audioconvert ! lamemp3enc target=bitrate cbr=true bitrate=320 ! mpegaudioparse ! filesink name=output",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let output = encoder.by_name("output").unwrap();
        output.set_property("location", file.path().to_str().unwrap());
        encoder.set_state(gst::State::Playing).unwrap();
        let message = encoder
            .bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos, gst::MessageType::Error])
            .expect("the encoder hangs");
        encoder.set_state(gst::State::Null).unwrap();
        assert_eq!(message.type_(), gst::MessageType::Eos, "{message:?}");
        let track = track(file.path(), position);
        harness.files.push(file);
        track
    }

    /// The song as if it was analyzed: 4.4 s, of which the last 0.3 s fade.
    fn cued(track: PipelineTrack) -> PipelineTrack {
        PipelineTrack {
            cue_in: Duration::from_millis(500),
            cross_start_next: Duration::from_millis(4_600),
            cue_out: Duration::from_millis(4_900),
            analyzed: true,
            ..track
        }
    }

    #[tokio::test]
    #[ignore]
    async fn an_mp3_without_a_header_has_no_duration_behind_its_gate() {
        let mut harness = GstHarness::new().await;
        let song = cued(headerless_mp3(&mut harness, 0));
        let pipeline = harness.pipeline.clone();
        let events = pipeline.events.clone();
        let branch = branch::attach_paused(&pipeline.pipeline, &pipeline.mixer, None, events, &song, 1, 0.0).unwrap();
        branch.source.state(gst::ClockTime::from_seconds(5)).0.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!branch.source.src_pads().is_empty(), "the file is not open");
        assert_eq!(branch::duration(&branch), None);

        let asked = std::time::Instant::now();
        assert_eq!(branch::wait_next_duration(&branch).await, Some(song.cue_out));
        assert!(asked.elapsed() < Duration::from_millis(500), "{:?}", asked.elapsed());
        assert_eq!(branch::duration(&branch), None, "the analyzed end is not the duration");
        branch::discard(&pipeline.pipeline, &pipeline.mixer, &branch);
    }

    #[tokio::test]
    #[ignore]
    async fn a_song_of_unknown_duration_gets_its_analyzed_fade() {
        #[derive(Clone, Copy, Debug)]
        enum Staged {
            AtStart,
            AtSkip,
            WhilePlaying,
        }
        let config = TransitionConfig {
            mode: TransitionMode::AutoCue,
            requested_fade: Duration::ZERO,
            autocue_cap: Duration::from_secs(5),
        };
        // When the fade begins, counted from the start of the first song. One
        // that plays already began at the start of its file.
        for (staged, fade_ms) in [(Staged::AtStart, 4_100), (Staged::AtSkip, 4_100), (Staged::WhilePlaying, 4_600)] {
            for first_is_mp3 in [false, true] {
                let case = format!("{staged:?}, MP3 first: {first_is_mp3}");
                let mut harness = ReadHarness::new().await;
                let pipeline = harness.inner.pipeline.clone();
                let mp3 = cued(headerless_mp3(&mut harness.inner, 0));
                let wav = cued(harness.inner.track(Duration::from_secs(8), 8_000, 1));
                let (first, next) = if first_is_mp3 { (mp3, wav) } else { (wav, mp3) };
                let next_key = next.key.clone();
                let planned = PlannedNext {
                    transition: TransitionPlanner::plan(config, &first, Some(&next)),
                    track: next,
                };
                let mut audio = Vec::new();
                match staged {
                    Staged::AtStart => {
                        let plan = initial_plan(1, first, Some(planned.track), planned.transition);
                        pipeline.replace(plan).await.unwrap();
                    }
                    Staged::AtSkip => {
                        let old = harness.inner.track(Duration::from_secs(20), -8_000, 2);
                        let plan = initial_plan(1, old.clone(), None, TransitionPlan::Cut);
                        pipeline.replace(plan).await.unwrap();
                        audio.extend(harness.read(samples_in_ms(1_000)).await);
                        pipeline.replace(skip_plan(&old, first, Some(planned))).await.unwrap();
                    }
                    Staged::WhilePlaying => {
                        let current = first.key.clone();
                        let plan = initial_plan(1, first, None, TransitionPlan::Cut);
                        pipeline.replace(plan).await.unwrap();
                        audio.extend(harness.read(samples_in_ms(1_000)).await);
                        let change = RollingChange::Attach(planned);
                        let plan = RollingPlan {
                            generation: 1,
                            current,
                            change,
                        };
                        pipeline.roll(plan).await.unwrap();
                    }
                }
                let rest = samples_in_ms(7_000) - audio.len();
                audio.extend(harness.read(rest).await);

                // The levels of the WAV and of the MP3 in every 10 ms: one is
                // constant, and the other swings around zero.
                let heard: Vec<[i32; 2]> = audio
                    .chunks_exact(samples_in_ms(10))
                    .map(|step| {
                        let left: Vec<i32> = step.iter().step_by(CHANNELS).map(|sample| i32::from(*sample)).collect();
                        let swing = left.iter().max().unwrap() - left.iter().min().unwrap();
                        [left.iter().sum::<i32>() / left.len() as i32, swing / 2]
                    })
                    .collect();
                let (first, next) = if first_is_mp3 { (1, 0) } else { (0, 1) };
                // The skipped song is negative.
                let start = heard.iter().position(|levels| levels[0] > -4_000).unwrap() + 1;
                let next_from = heard[start..].iter().position(|levels| levels[next] > 400);
                let first_until = heard.iter().rposition(|levels| levels[first] > 400).unwrap() - start;
                let next_from = next_from.unwrap_or_else(|| panic!("{case}: the next song is not heard"));
                for (place, steps, expected_ms) in [("next from", next_from, fade_ms), ("first until", first_until, fade_ms + 300)] {
                    let ms = steps as i64 * 10;
                    assert!((ms - expected_ms).abs() <= 60, "{case}: {place} {ms} ms, not {expected_ms}");
                }
                assert!(
                    heard.last().unwrap()[next] > 7_500,
                    "{case}: the next song is not at its full level"
                );
                let event = harness.inner.next_event().await;
                assert!(
                    matches!(event, PipelineEvent::Handover { ref current, .. } if *current == next_key),
                    "{case}: {event:?}"
                );
                pipeline.stop().await.unwrap();
            }
        }
    }

    /// Six seconds of a 1 kHz tone, measured like a song of the library.
    async fn tone(harness: &mut GstHarness, amplitude: f64, position: i32, loudness: LoudnessConfig) -> PipelineTrack {
        let file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        let samples = (0..44_100 * 6).map(|frame| {
            let phase = f64::from(frame) * std::f64::consts::TAU * 1_000.0 / 44_100.0;
            (phase.sin() * amplitude * f64::from(i16::MAX)).round() as i16
        });
        testsupport::write_samples(file.path(), samples);
        let measured = crate::songs::analysis::analyze_audio(file.path().to_str().unwrap()).await;
        let mut track = track(file.path(), position);
        track.gain = loudness.gain(measured.loudness, measured.true_peak_db);
        harness.files.push(file);
        track
    }

    #[tokio::test]
    #[ignore]
    async fn quiet_and_loud_songs_end_up_at_the_target() {
        let loudness = LoudnessConfig {
            enabled: true,
            target: -16.0,
        };
        for amplitude in [0.05, 0.9] {
            let mut harness = ReadHarness::new().await;
            let track = tone(&mut harness.inner, amplitude, 0, loudness).await;
            assert!(track.gain.is_measured);
            let pipeline = harness.inner.pipeline.clone();
            pipeline.replace(initial_plan(1, track, None, TransitionPlan::Cut)).await.unwrap();
            let audio = harness.read(samples_in_ms(5_000)).await;
            pipeline.stop().await.unwrap();

            let heard = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
            testsupport::write_samples(heard.path(), audio.iter().copied().step_by(2));
            let measured = crate::songs::analysis::analyze_audio(heard.path().to_str().unwrap()).await;
            let measured = measured.loudness.unwrap();
            assert!((measured + 16.0).abs() < 1.0, "amplitude {amplitude} ends up at {measured} LUFS");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn a_crossfade_neither_wraps_nor_goes_over_the_peak() {
        let loudness = LoudnessConfig {
            enabled: true,
            target: -8.0,
        };
        let fade = TransitionPlan::NaiveCrossfade {
            requested_fade: Duration::from_secs(2),
        };
        let mut harness = ReadHarness::new().await;
        let first = tone(&mut harness.inner, 1.0, 0, loudness).await;
        let second = tone(&mut harness.inner, 0.3, 1, loudness).await;
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(initial_plan(1, first, Some(second), fade)).await.unwrap();
        let audio = harness.read(samples_in_ms(9_000)).await;
        let peak = audio.iter().map(|sample| i32::from(*sample).abs()).max().unwrap();
        assert!((10_000..=29_210).contains(&peak), "{peak} is over -1 dBFS");
        pipeline.stop().await.unwrap();

        // Two songs far over full scale: the mix is limited, not wrapped.
        let mut harness = ReadHarness::new().await;
        let [first, second] = [0, 1].map(|position| {
            let mut track = harness.inner.track(Duration::from_secs(4), 30_000, position);
            track.gain.factor = 2.0;
            track
        });
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(initial_plan(1, first, Some(second), fade)).await.unwrap();
        let audio = harness.read(samples_in_ms(5_000)).await;
        assert!(audio.iter().all(|sample| *sample > 32_000));
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn without_a_gain_the_samples_stay_as_they_are() {
        let mut harness = ReadHarness::new().await;
        let track = staircase(&mut harness.inner, 1_500, 0);
        let pipeline = harness.inner.pipeline.clone();
        pipeline.replace(initial_plan(1, track, None, TransitionPlan::Cut)).await.unwrap();
        let audio = harness.read(samples_in_ms(14_000)).await;
        for (index, sample) in audio.iter().enumerate() {
            let original = 1_000 + (index / samples_in_ms(10)) as i32 * 20;
            // The output is dithered by one step.
            assert!(
                (i32::from(*sample) - original).abs() <= 1,
                "sample {index}: {sample}, not {original}"
            );
        }
        pipeline.stop().await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn a_new_gain_changes_the_staged_song_but_not_the_current_one() {
        let mut harness = ReadHarness::with_prebuffer(DEFAULT_PREBUFFER);
        let first = harness.inner.track(Duration::from_secs(5), 8_000, 0);
        let second = harness.inner.track(Duration::from_secs(5), 8_000, 1);
        let second_key = second.key.clone();
        let keys = [first.key.clone(), second_key.clone()];
        let pipeline = harness.inner.pipeline.clone();
        pipeline
            .replace(initial_plan(1, first, Some(second), TransitionPlan::Cut))
            .await
            .unwrap();
        harness.read(samples_in_ms(1_000)).await;
        harness.settle().await;
        assert!(!harness.program.label().unwrap().is_measured);
        let half = Gain {
            factor: 0.5,
            is_measured: true,
        };
        pipeline.set_gains(keys.map(|key| (key, half)).into()).await.unwrap();
        assert!(!harness.program.label().unwrap().is_measured, "nothing changes for the current one");
        harness.read(samples_in_ms(3_000)).await;
        harness.settle().await;
        // The second song is mixed by now, though not heard yet.
        pipeline.set_gains(vec![(second_key, Gain { factor: 2.0, ..half })]).await.unwrap();

        let audio = harness.read(samples_in_ms(5_000)).await;
        assert!(harness.program.label().unwrap().is_measured);
        let (current, next) = audio.split_at(samples_in_ms(1_000));
        assert!(current.iter().all(|sample| (7_990..=8_010).contains(sample)));
        assert!(
            next.iter().all(|sample| (3_990..=4_010).contains(sample)),
            "from its first sample on"
        );
        pipeline.stop().await.unwrap();
    }

    #[test]
    fn old_terminal_cancels_matching_staged_replacement() {
        let current = TrackKey {
            queue_item_id: uuid::Uuid::new_v4(),
            song_id: uuid::Uuid::new_v4(),
        };
        let replacement = ReplaceCancellation {
            expected_generation: 7,
            expected_current: current.clone(),
            cancelled: Arc::new(AtomicBool::new(false)),
        };

        assert!(!replacement.cancel_if_matches(8, &current));
        assert!(replacement.cancel_if_matches(7, &current));
        assert!(replacement.is_cancelled());
    }

    #[tokio::test]
    async fn an_empty_pipeline_can_be_paused_and_stopped() {
        let harness = GstHarness::new().await;
        assert_eq!(harness.pipeline.snapshot().await.unwrap().state, PipelineState::Stopped);
        harness.pipeline.set_playing(false).await.unwrap();
        assert_eq!(harness.pipeline.snapshot().await.unwrap().state, PipelineState::Paused);
        harness.stop().await;
    }

    #[tokio::test]
    async fn decodes_a_wav_branch_without_a_second_playback_backend() {
        let mut harness = GstHarness::new().await;
        let file = harness.wav(Duration::from_millis(200), 0);
        let key = testsupport::track_key();
        harness
            .pipeline
            .replace(initial_plan(
                1,
                PipelineTrack {
                    key: key.clone(),
                    metadata: None,
                    path: file,
                    cue_in: Duration::ZERO,
                    cue_out: Duration::ZERO,
                    cross_start_next: Duration::ZERO,
                    analyzed: false,
                    kind: crate::stations::models::QueueItemKind::Song,
                    gain: Gain::NONE,
                    wait: Duration::ZERO,
                    keep: true,
                },
                None,
                TransitionPlan::Cut,
            ))
            .await
            .unwrap();
        assert_eq!(harness.pipeline.snapshot().await.unwrap().state, PipelineState::Playing);
        assert!(matches!(
            harness.next_event().await,
            PipelineEvent::CurrentEos { generation: 1, current } if current == key
        ));
        harness.stop().await;
    }

    #[tokio::test]
    async fn schedules_next_branch_and_handover_on_the_clocked_fade_midpoint() {
        let mut harness = GstHarness::new().await;
        let current = harness.track(Duration::from_secs(1), 8_000, 0);
        let next = harness.track(Duration::from_secs(1), -8_000, 1);
        let next_key = next.key.clone();
        let started = std::time::Instant::now();

        harness
            .pipeline
            .replace(initial_plan(
                7,
                current,
                Some(next),
                TransitionPlan::NaiveCrossfade {
                    requested_fade: Duration::from_millis(400),
                },
            ))
            .await
            .unwrap();

        let event = harness.next_event().await;
        assert!(
            matches!(
                event,
                PipelineEvent::Handover { generation: 7, ref current }
                    if current == &next_key
            ),
            "{event:?}"
        );
        assert!(started.elapsed() >= Duration::from_millis(500));
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn schedules_each_replacement_on_its_own_running_time() {
        let mut harness = GstHarness::new().await;
        let first = harness.track(Duration::from_secs(1), 8_000, 0);
        let second = harness.track(Duration::from_secs(1), -8_000, 1);
        let third = harness.track(Duration::from_secs(1), 4_000, 2);
        let fourth = harness.track(Duration::from_secs(1), -4_000, 3);
        let third_key = third.key.clone();
        let fourth_key = fourth.key.clone();
        let pipeline = harness.pipeline.clone();
        let plan = |generation, mode, current, next| PairPlan {
            mode,
            generation,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current,
            next: Some(PlannedNext {
                track: next,
                transition: TransitionPlan::NaiveCrossfade {
                    requested_fade: Duration::from_millis(400),
                },
            }),
        };

        pipeline
            .replace(plan(1, ReplaceMode::InitialReplaceFromStopped, first, second.clone()))
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 1, .. }))
            .await;

        let started = std::time::Instant::now();
        pipeline
            .replace(plan(
                2,
                ReplaceMode::ActiveReplace {
                    expected_generation: 1,
                    expected_current: second.key.clone(),
                },
                second,
                third,
            ))
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 2, ref current } if current == &third_key))
            .await;
        assert!(pipeline.snapshot().await.unwrap().elapsed < Duration::from_millis(250));
        assert!(started.elapsed() >= Duration::from_millis(500));
        let rolling_started = std::time::Instant::now();
        pipeline
            .roll(RollingPlan {
                generation: 2,
                current: third_key,
                change: RollingChange::Attach(PlannedNext {
                    track: fourth,
                    transition: TransitionPlan::NaiveCrossfade {
                        requested_fade: Duration::from_millis(400),
                    },
                }),
            })
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 2, ref current } if current == &fourth_key))
            .await;
        assert!(rolling_started.elapsed() >= Duration::from_millis(500));
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn applies_autocue_seeks_before_the_clocked_handover() {
        let mut harness = GstHarness::new().await;
        let current = harness.track(Duration::from_millis(1_500), 8_000, 0);
        let next = harness.track(Duration::from_millis(1_500), -8_000, 1);
        let next_key = next.key.clone();
        let started = std::time::Instant::now();

        harness
            .pipeline
            .replace(initial_plan(
                8,
                current,
                Some(next),
                TransitionPlan::AutoCue {
                    current_start: Duration::from_millis(200),
                    fade_start: Duration::from_millis(800),
                    current_end: Duration::from_millis(1_200),
                    next_start: Duration::from_millis(100),
                    fallback_fade: Duration::from_millis(300),
                },
            ))
            .await
            .unwrap();

        let event = harness.next_event().await;
        assert!(
            matches!(event, PipelineEvent::Handover { generation: 8, ref current } if current == &next_key),
            "{event:?}"
        );
        assert!(started.elapsed() >= Duration::from_millis(500));
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn rolling_attach_promotes_handover_and_schedules_the_following_track() {
        let mut harness = GstHarness::new().await;
        let first_file = harness.wav(Duration::from_secs(1), 8_000);
        let second_file = harness.wav(Duration::from_secs(1), -8_000);
        let third_file = harness.wav(Duration::from_secs(1), 4_000);
        let first = track(&first_file, 0);
        let second = track(&second_file, 1);
        let third = track(&third_file, 2);
        let second_key = second.key.clone();
        let third_key = third.key.clone();

        harness
            .pipeline
            .replace(initial_plan(
                1,
                first,
                Some(second),
                TransitionPlan::NaiveCrossfade {
                    requested_fade: Duration::from_millis(400),
                },
            ))
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 1, ref current } if current == &second_key))
            .await;
        let second_started = std::time::Instant::now();

        harness
            .pipeline
            .roll(RollingPlan {
                generation: 1,
                current: second_key,
                change: RollingChange::Attach(PlannedNext {
                    track: third,
                    transition: TransitionPlan::NaiveCrossfade {
                        requested_fade: Duration::from_millis(400),
                    },
                }),
            })
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 1, ref current } if current == &third_key))
            .await;
        let second_elapsed = second_started.elapsed();
        assert!(
            second_elapsed >= Duration::from_millis(500),
            "rolling handover fired after {second_elapsed:?}, before the promoted track reached its fade window"
        );
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn rolling_attach_accepts_a_single_current_branch() {
        let mut harness = GstHarness::new().await;
        let current_file = harness.wav(Duration::from_secs(1), 8_000);
        let next_file = harness.wav(Duration::from_secs(1), -8_000);
        let current = track(&current_file, 0);
        let current_key = current.key.clone();
        let next = track(&next_file, 1);
        let next_key = next.key.clone();

        harness
            .pipeline
            .replace(initial_plan(1, current, None, TransitionPlan::Cut))
            .await
            .unwrap();
        harness
            .pipeline
            .roll(RollingPlan {
                generation: 1,
                current: current_key,
                change: RollingChange::Attach(PlannedNext {
                    track: next,
                    transition: TransitionPlan::NaiveCrossfade {
                        requested_fade: Duration::from_millis(400),
                    },
                }),
            })
            .await
            .unwrap();

        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 1, ref current } if current == &next_key))
            .await;
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn rolling_replace_next_rejects_a_stale_terminal_key() {
        let mut harness = GstHarness::new().await;
        let first_file = harness.wav(Duration::from_secs(1), 8_000);
        let second_file = harness.wav(Duration::from_secs(1), -8_000);
        let replacement_file = harness.wav(Duration::from_secs(1), 4_000);
        let first = track(&first_file, 0);
        let second = track(&second_file, 1);
        let replacement = track(&replacement_file, 2);
        let first_key = first.key.clone();

        harness
            .pipeline
            .replace(initial_plan(1, first, Some(second), TransitionPlan::Cut))
            .await
            .unwrap();
        let result = harness
            .pipeline
            .roll(RollingPlan {
                generation: 1,
                current: first_key,
                change: RollingChange::ReplaceNext {
                    expected_next: TrackKey {
                        queue_item_id: uuid::Uuid::new_v4(),
                        song_id: uuid::Uuid::new_v4(),
                    },
                    replacement: Some(PlannedNext {
                        track: replacement,
                        transition: TransitionPlan::Cut,
                    }),
                },
            })
            .await;
        assert!(matches!(result, Err(PipelineError::StalePlan)));
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn replacing_a_branch_releases_its_mixer_request_pad() {
        let mut harness = GstHarness::new().await;
        let file = harness.wav(Duration::from_millis(100), 0);
        let instance_pipeline = harness.pipeline.clone();
        let plan = |generation, mode| PairPlan {
            mode,
            generation,
            pipeline_epoch: 1,
            fade_out: Duration::ZERO,
            current: PipelineTrack {
                key: testsupport::track_key(),
                metadata: None,
                path: file.clone(),
                cue_in: Duration::ZERO,
                cue_out: Duration::ZERO,
                cross_start_next: Duration::ZERO,
                analyzed: false,
                kind: crate::stations::models::QueueItemKind::Song,
                gain: Gain::NONE,
                wait: Duration::ZERO,
                keep: true,
            },
            next: None,
        };
        let first = plan(1, ReplaceMode::InitialReplaceFromStopped);
        let first_key = first.current.key.clone();
        instance_pipeline.replace(first).await.unwrap();
        instance_pipeline
            .replace(plan(
                2,
                ReplaceMode::ActiveReplace {
                    expected_generation: 1,
                    expected_current: first_key,
                },
            ))
            .await
            .unwrap();
        harness.stop().await;
    }

    #[tokio::test]
    #[ignore]
    async fn rolling_replace_next_swaps_only_the_terminal_branch() {
        let mut harness = GstHarness::new().await;
        let first_file = harness.wav(Duration::from_secs(2), 8_000);
        let second_file = harness.wav(Duration::from_secs(1), -8_000);
        let replacement_file = harness.wav(Duration::from_secs(1), 4_000);
        let first = track(&first_file, 0);
        let second = track(&second_file, 1);
        let replacement = track(&replacement_file, 2);
        let first_key = first.key.clone();
        let second_key = second.key.clone();
        let replacement_key = replacement.key.clone();

        harness
            .pipeline
            .replace(initial_plan(1, first, Some(second), TransitionPlan::Cut))
            .await
            .unwrap();
        harness
            .pipeline
            .roll(RollingPlan {
                generation: 1,
                current: first_key,
                change: RollingChange::ReplaceNext {
                    expected_next: second_key,
                    replacement: Some(PlannedNext {
                        track: replacement,
                        transition: TransitionPlan::Cut,
                    }),
                },
            })
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 1, ref current } if current == &replacement_key))
            .await;
        harness.stop().await;
    }
    #[test]
    fn libav_wma_file_decodes_to_raw_audio() {
        use tempfile::TempDir;

        fn run_to_eos(pipeline: gst::Pipeline) {
            pipeline.set_state(gst::State::Playing).unwrap();
            let message = pipeline
                .bus()
                .unwrap()
                .timed_pop_filtered(gst::ClockTime::from_seconds(10), &[gst::MessageType::Eos, gst::MessageType::Error])
                .expect("pipeline must reach EOS");
            pipeline.set_state(gst::State::Null).unwrap();
            assert_eq!(message.type_(), gst::MessageType::Eos, "{message:?}");
        }

        graph::init().unwrap();
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("fixture.wma");
        let location = path.to_str().unwrap();
        let encoder = gst::parse::launch(&format!(
            "audiotestsrc num-buffers=128 ! audioconvert ! avenc_wmav2 ! asfmux ! filesink location={location}"
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        run_to_eos(encoder);

        let uri = gst::glib::filename_to_uri(&path, None).unwrap();
        let decoder = gst::parse::launch(&format!(
            "uridecodebin uri={} ! audioconvert ! audio/x-raw,format=F32LE,rate=44100,channels=2 ! fakesink sync=false",
            uri
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        run_to_eos(decoder);
    }

    #[tokio::test]
    async fn roll_replace_next_mid_stream_does_not_interrupt_the_output() {
        use std::sync::Arc;
        use std::sync::Mutex as StdMutex;
        use std::time::Instant;

        let mut harness = GstHarness::new().await;
        let current_file = harness.wav(Duration::from_secs(1), 8_000);
        let next_file = harness.wav(Duration::from_secs(1), -8_000);
        let replacement_file = harness.wav(Duration::from_secs(1), 4_000);
        let current = track(&current_file, 0);
        let next = track(&next_file, 1);
        let replacement = track(&replacement_file, 2);
        let current_key = current.key.clone();
        let next_key = next.key.clone();
        let replacement_key = replacement.key.clone();
        let mut titles = harness.pipeline.metadata.subscribe();
        let mut pipeline_events = harness.take_events();
        let pipeline = &harness.pipeline;
        // Buffers pass the clock gate every 10ms: a mid-track stall longer than
        // the ~64ms prebuffer shows up here as a gap.
        let clock_gate = pipeline.pipeline.by_name("clock_gate").expect("clock gate present");
        let gate_src = clock_gate.static_pad("src").expect("clock gate src pad");
        let arrivals: Arc<StdMutex<Vec<Instant>>> = Arc::new(StdMutex::new(Vec::new()));
        {
            let arrivals = arrivals.clone();
            gate_src
                .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                    if info.buffer().is_some() {
                        arrivals.lock().unwrap_or_else(|error| error.into_inner()).push(Instant::now());
                    }
                    gst::PadProbeReturn::Ok
                })
                .expect("probe installed");
        }

        // Seconds 0-1: tone A. 300ms in we replace the staged next (B) with
        // the moved track X, exactly like a reorder during playback.
        pipeline
            .replace(initial_plan(17, current, Some(next), TransitionPlan::Cut))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let roll_started = std::time::Instant::now();
        pipeline
            .roll(RollingPlan {
                generation: 17,
                current: current_key,
                change: RollingChange::ReplaceNext {
                    expected_next: next_key,
                    replacement: Some(PlannedNext {
                        track: replacement,
                        transition: TransitionPlan::Cut,
                    }),
                },
            })
            .await
            .unwrap();
        let roll_elapsed = roll_started.elapsed();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(
                pipeline_events.recv().await,
                Some(PipelineEvent::Handover { ref current, .. }) if current == &replacement_key
            ) {}
        })
        .await
        .expect("replacement handover");
        assert_eq!(titles.borrow_and_update().as_ref().unwrap().title, "Track 2");
        tokio::time::sleep(Duration::from_millis(100)).await;
        pipeline.stop().await.unwrap();

        let arrivals = arrivals.lock().unwrap_or_else(|error| error.into_inner());
        let max_gap = arrivals
            .windows(2)
            .map(|pair| pair[1].duration_since(pair[0]))
            .max()
            .unwrap_or_default();
        tracing::info!(
            ?roll_elapsed,
            ?max_gap,
            samples = arrivals.len(),
            "mid-stream replace next output gaps"
        );
        // Any regression that pauses the pipeline mid-track (or decodes the
        // replacement slowly) trips this.
        assert!(
            max_gap < Duration::from_millis(50),
            "audible output gap {max_gap:?} during a mid-stream replace (roll took {roll_elapsed:?})"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn roll_replace_next_mid_rotation_keeps_the_promoted_track_playing() {
        let mut harness = GstHarness::new().await;
        let first_file = harness.wav(Duration::from_secs(1), 8_000);
        let second_file = harness.wav(Duration::from_secs(1), -8_000);
        let third_file = harness.wav(Duration::from_secs(1), 4_000);
        let replacement_file = harness.wav(Duration::from_secs(1), -4_000);
        let first = track(&first_file, 0);
        let second = track(&second_file, 1);
        let third = track(&third_file, 2);
        let replacement = track(&replacement_file, 3);
        let second_key = second.key.clone();
        let third_key = third.key.clone();
        let replacement_key = replacement.key.clone();

        // A plays, B staged. After the handover B is the current track and the
        // Attach roll prunes A, so B plays from the first mixer slot.
        harness
            .pipeline
            .replace(initial_plan(23, first, Some(second), TransitionPlan::Cut))
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 23, ref current } if current == &second_key))
            .await;
        harness
            .pipeline
            .roll(RollingPlan {
                generation: 23,
                current: second_key.clone(),
                change: RollingChange::Attach(PlannedNext {
                    track: third,
                    transition: TransitionPlan::Cut,
                }),
            })
            .await
            .unwrap();

        // Reorder mid-B: move X to the head of the upcoming queue while the
        // promoted second track is the one playing.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let replaced = std::time::Instant::now();
        harness
            .pipeline
            .roll(RollingPlan {
                generation: 23,
                current: second_key.clone(),
                change: RollingChange::ReplaceNext {
                    expected_next: third_key,
                    replacement: Some(PlannedNext {
                        track: replacement,
                        transition: TransitionPlan::Cut,
                    }),
                },
            })
            .await
            .unwrap();
        harness
            .wait_for_event(|event| matches!(event, PipelineEvent::Handover { generation: 23, ref current } if current == &replacement_key))
            .await;
        // B is a 1s track; the swap happened 200ms into it. The replacement
        // must start at B's end, not immediately.
        assert!(
            replaced.elapsed() >= Duration::from_millis(500),
            "replacement handover fired too early: {replaced:?}"
        );
        harness.stop().await;
    }
}
