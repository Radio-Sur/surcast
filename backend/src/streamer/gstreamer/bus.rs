use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::{AppSink, AppSinkCallbacks};
use tokio::sync::{mpsc, watch};

use super::super::pipeline::{PipelineError, PipelineEvent, TrackKey, TrackMetadata};
use super::branch::{Branch, BranchRegistry};
use super::graph::MixPosition;
use super::{ActivePlan, ReplaceCancellation};

pub(super) fn is_element_or_child(src: &gst::Object, element: &gst::Element) -> bool {
    src == element.upcast_ref::<gst::Object>() || src.has_as_ancestor(element)
}

pub(super) fn find_branch_for_element(src: Option<&gst::Object>, branches: &[Arc<Branch>]) -> Option<(u64, TrackKey)> {
    let src = src?;
    branches
        .iter()
        .find(|branch| branch.elements.iter().any(|elem| is_element_or_child(src, elem)))
        .map(|branch| (branch.generation, branch.key.clone()))
}

pub(super) fn find_preparing_for_element(
    src: Option<&gst::Object>,
    preparing: &[super::branch::PreparingBranch],
) -> Option<(u64, TrackKey)> {
    let src = src?;
    preparing
        .iter()
        .find(|branch| branch.elements.iter().any(|elem| is_element_or_child(src, elem)))
        .map(|branch| (branch.generation, branch.key.clone()))
}

pub(super) fn handle_error_message(
    src: Option<&gst::Object>,
    error_message: &str,
    pipeline: Option<&gst::Pipeline>,
    registry: &Mutex<BranchRegistry>,
    active: &Mutex<Option<ActivePlan>>,
    replacing: &Mutex<Option<ReplaceCancellation>>,
    pending_epoch: &Mutex<Option<u64>>,
    events: &mpsc::UnboundedSender<PipelineEvent>,
) -> bool {
    let (branch_info, is_retiring, leaving) = {
        let mut reg = registry.lock().unwrap_or_else(|error| error.into_inner());
        let mut branch_info = find_branch_for_element(src, &reg.live);
        if let Some((_, key)) = &branch_info {
            for branch in reg.live.iter().filter(|branch| branch.key == *key) {
                branch.failed.store(true, Ordering::Release);
            }
            if let Some(replacing) = replacing.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
                replacing.cancel();
            }
        } else {
            let prep = find_preparing_for_element(src, &reg.preparing);
            if let Some((_, ref key)) = prep {
                reg.mark_preparing_failed(key);
                if let Some(replacing) = replacing.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
                    replacing.cancel();
                }
            }
            branch_info = prep;
        }
        let is_retiring = src.is_some_and(|src| {
            reg.retiring
                .iter()
                .any(|b| b.elements.iter().any(|elem| is_element_or_child(src, elem)))
        });
        let leaving = find_branch_for_element(src, &reg.leaving)
            .and_then(|(_, key)| reg.leaving.iter().find(|branch| branch.key == key))
            .and_then(|branch| Some((branch.source.clone(), branch.mixer_pad.clone()?)));
        (branch_info, is_retiring, leaving)
    };
    if let Some((source, mixer_pad)) = leaving {
        // The mixer would wait for the rest of it for ever. Not from this
        // thread: the pad takes the event only when it has room.
        tracing::debug!(error = %error_message, "a song failed while it faded out");
        source.call_async(move |_| {
            mixer_pad.send_event(gst::event::Eos::new());
        });
        return true;
    }
    if let Some((generation, track)) = branch_info {
        let _ = events.send(PipelineEvent::DecodeFailed {
            generation,
            track,
            message: error_message.to_string(),
        });
        return true;
    }

    if is_retiring {
        tracing::debug!(
            src = ?src.map(|s| s.name().to_string()),
            error = %error_message,
            "error from retiring branch suppressed"
        );
        return true;
    }
    let pending_epoch = *pending_epoch.lock().unwrap_or_else(|error| error.into_inner());
    let active_epoch = active
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .map(|a| a.pipeline_epoch);

    let Some(pipeline_epoch) = active_epoch.or(pending_epoch) else {
        tracing::warn!(
            src = ?src.map(|s| s.name().to_string()),
            error = %error_message,
            "pipeline error ignored while inactive"
        );
        return false;
    };

    if pipeline.is_none_or(|p| src.is_some_and(|s| is_element_or_child(s, p.upcast_ref()))) {
        let _ = events.send(PipelineEvent::FatalPipeline {
            pipeline_epoch,
            message: error_message.to_string(),
        });
        true
    } else {
        tracing::warn!(
            src = ?src.map(|s| s.name().to_string()),
            error = %error_message,
            "error from non-pipeline element ignored"
        );
        false
    }
}

/// Publishes the title of a track that becomes audible.
pub(super) fn show_title(shown: &watch::Sender<Option<TrackMetadata>>, title: Option<TrackMetadata>) {
    if title.is_some() {
        shown.send_replace(title);
    }
}

pub(super) fn install(
    pipeline: &gst::Pipeline,
    clock_gate: &gst::Element,
    sink: &AppSink,
    mixed: MixPosition,
    registry: Arc<Mutex<BranchRegistry>>,
    metadata: watch::Sender<Option<TrackMetadata>>,
    active: Arc<Mutex<Option<ActivePlan>>>,
    replacing: Arc<Mutex<Option<ReplaceCancellation>>>,
    pending_epoch: Arc<Mutex<Option<u64>>>,
    events: mpsc::UnboundedSender<PipelineEvent>,
) -> Result<(), PipelineError> {
    let handover_active = active.clone();
    let handover_events = events.clone();
    let clock_gate_src = clock_gate
        .static_pad("src")
        .ok_or_else(|| PipelineError::Pipeline("clock gate has no source pad".into()))?;
    clock_gate_src.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        let Some(gst::PadProbeData::Buffer(buffer)) = &info.data else {
            return gst::PadProbeReturn::Ok;
        };
        let mut active = handover_active.lock().unwrap_or_else(|error| error.into_inner());
        let Some(plan) = active.as_mut() else {
            return gst::PadProbeReturn::Ok;
        };
        let due = buffer.pts().is_some_and(|pts| {
            // Zero while the song before a replacement is still coming out
            // of the prebuffer.
            let elapsed = pts.saturating_sub(plan.timeline_origin);
            plan.last_elapsed = elapsed;
            plan.handover_at.is_some_and(|handover_at| elapsed >= handover_at)
        });
        if due && !plan.handed_over {
            plan.handed_over = true;
            if let Some((next, title)) = plan.next.take() {
                plan.current = next.clone();
                plan.current_epoch = plan.last_elapsed;
                show_title(&metadata, title);
                let _ = handover_events.send(PipelineEvent::Handover {
                    generation: plan.generation,
                    current: next,
                });
            }
        }
        gst::PadProbeReturn::Ok
    });

    // The end passes the gate while the last audio is still buffered. It is
    // reported once that was read, with the identity it had here.
    let ended = Arc::new(Mutex::new(None::<(u64, TrackKey)>));
    let gate_ended = ended.clone();
    let eos_active = active.clone();
    let eos_replacing = replacing.clone();
    clock_gate_src.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
        if let Some(gst::PadProbeData::Event(event)) = &info.data {
            if event.type_() == gst::EventType::Eos {
                if let Some(plan) = eos_active.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
                    if let Some(replacing) = eos_replacing.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
                        replacing.cancel_if_matches(plan.generation, &plan.current);
                    }
                    *gate_ended.lock().unwrap_or_else(|error| error.into_inner()) = Some((plan.generation, plan.current.clone()));
                }
            }
        }
        gst::PadProbeReturn::Ok
    });
    let eos_events = events.clone();
    sink.set_callbacks(
        AppSinkCallbacks::builder()
            .eos(move |_| {
                mixed.drained();
                if let Some((generation, current)) = ended.lock().unwrap_or_else(|error| error.into_inner()).take() {
                    let _ = eos_events.send(PipelineEvent::CurrentEos { generation, current });
                }
            })
            .build(),
    );

    let bus = pipeline
        .bus()
        .ok_or_else(|| PipelineError::Pipeline("pipeline has no bus".into()))?;
    // The bus belongs to the pipeline, so a strong reference would keep both
    // alive for good.
    let bus_pipeline = pipeline.downgrade();
    bus.set_sync_handler(move |_, message| {
        let gst::MessageView::Error(error) = message.view() else {
            // Nobody reads them, and each would keep its element alive.
            return gst::BusSyncReply::Drop;
        };
        handle_error_message(
            message.src(),
            &error.error().to_string(),
            bus_pipeline.upgrade().as_ref(),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events,
        );
        // Kept for `GStreamerPipeline::set_state`.
        gst::BusSyncReply::Pass
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streamer::gstreamer::branch::RetiringBranch;

    fn test_active_plan(generation: u64, pipeline_epoch: u64) -> ActivePlan {
        ActivePlan {
            generation,
            pipeline_epoch,
            current: TrackKey {
                queue_item_id: uuid::Uuid::new_v4(),
                song_id: uuid::Uuid::new_v4(),
            },
            timeline_origin: gst::ClockTime::ZERO,
            current_epoch: gst::ClockTime::ZERO,
            handover_at: None,
            handed_over: false,
            last_elapsed: gst::ClockTime::ZERO,
            next: None,
        }
    }

    #[test]
    fn handle_error_message_routes_by_lifecycle_state() {
        gst::init().unwrap();
        let pipeline = gst::Pipeline::new();
        let other = gst::ElementFactory::make("fakesink").build().unwrap();
        let branch_elem = gst::ElementFactory::make("identity").build().unwrap();
        pipeline.add_many([&other, &branch_elem]).unwrap();
        let branch_key = TrackKey {
            queue_item_id: uuid::Uuid::new_v4(),
            song_id: uuid::Uuid::new_v4(),
        };
        let branch = Branch::for_test(
            3,
            branch_key.clone(),
            vec![branch_elem.clone()],
            branch_elem.clone(),
            branch_elem.clone(),
            branch_elem.static_pad("src").unwrap(),
        );
        let registry = Mutex::new(BranchRegistry::new());
        registry.lock().unwrap().live.push(Arc::new(branch));
        let active = Mutex::new(Some(test_active_plan(3, 2)));
        let pending_epoch = Mutex::new(None);
        let replacing = Mutex::new(None);
        let (events, mut rx) = mpsc::unbounded_channel();

        // 1. Media branch element -> returns true and emits DecodeFailed
        assert!(handle_error_message(
            Some(branch_elem.upcast_ref()),
            "decode corrupt",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events
        ));
        let event = rx.try_recv().expect("event must be sent");
        assert!(
            matches!(event, PipelineEvent::DecodeFailed { generation: 3, ref track, ref message } if track == &branch_key && message == "decode corrupt")
        );
        // 2. Backbone element -> returns true and emits FatalPipeline
        assert!(handle_error_message(
            Some(other.upcast_ref()),
            "mixer failed",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events
        ));
        let _event = rx.try_recv().expect("event must be sent");

        // 3. Branch error uses branch's own generation even if active generation is different
        *active.lock().unwrap() = Some(test_active_plan(99, 1));
        assert!(handle_error_message(
            Some(branch_elem.upcast_ref()),
            "decode corrupt on branch gen 3",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events
        ));
        let event = rx.try_recv().expect("event must be sent");
        assert!(
            matches!(event, PipelineEvent::DecodeFailed { generation: 3, ref track, ref message } if track == &branch_key && message == "decode corrupt on branch gen 3"),
            "branch error must preserve branch's generation 3, not active generation 99, got {event:?}"
        );

        // 4. Backbone error when active is epoch 2 and pending_epoch is 42 -> active epoch 2 is used
        let mixer_elem = gst::ElementFactory::make("identity").build().unwrap();
        pipeline.add(&mixer_elem).unwrap();
        *active.lock().unwrap() = Some(test_active_plan(3, 2));
        *pending_epoch.lock().unwrap() = Some(42);
        assert!(handle_error_message(
            Some(mixer_elem.upcast_ref()),
            "mixer failed during replace while active",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events,
        ));
        let event = rx.try_recv().expect("event must be sent");
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 2, ref message } if message == "mixer failed during replace while active"),
            "backbone error during active session must carry active epoch 2, got {event:?}"
        );
        // 5. Backbone error when active is None but pending_epoch is Some(42)
        *active.lock().unwrap() = None;
        *pending_epoch.lock().unwrap() = Some(42);
        assert!(handle_error_message(
            Some(mixer_elem.upcast_ref()),
            "mixer failed during initial replace",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events,
        ));
        let event = rx.try_recv().expect("event must be sent");
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 42, ref message } if message == "mixer failed during initial replace"),
            "backbone error during pending initial replace must carry pending epoch 42, got {event:?}"
        );
        *pending_epoch.lock().unwrap() = None;
        assert!(!handle_error_message(
            Some(mixer_elem.upcast_ref()),
            "spurious error while inactive",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events
        ));
        assert!(rx.try_recv().is_err(), "inactive error must not emit any event");
        // 6. Backbone error when active is epoch 2 and pending_epoch is None (e.g. stale replace rejected) -> uses active epoch 2
        *active.lock().unwrap() = Some(test_active_plan(3, 2));
        *pending_epoch.lock().unwrap() = None;
        assert!(handle_error_message(
            Some(mixer_elem.upcast_ref()),
            "mixer failed on active epoch 2 without pending operation",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events,
        ));
        let event = rx.try_recv().expect("event must be sent");
        assert!(
            matches!(event, PipelineEvent::FatalPipeline { pipeline_epoch: 2, ref message } if message == "mixer failed on active epoch 2 without pending operation"),
            "backbone error on active epoch 2 without pending operation must carry active epoch 2, got {event:?}"
        );
        // 7. Retiring branch error -> returns true and emits NO event
        let retiring_elem = gst::ElementFactory::make("identity").build().unwrap();
        pipeline.add(&retiring_elem).unwrap();
        registry.lock().unwrap().retiring.push(RetiringBranch {
            retirement_id: 1,
            elements: vec![retiring_elem.clone()],
        });
        assert!(handle_error_message(
            Some(retiring_elem.upcast_ref()),
            "retiring branch error during teardown",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events,
        ));

        // 8. Preparing branch error -> marks preparing failed, cancels replacing, emits DecodeFailed
        let prep_elem = gst::ElementFactory::make("identity").build().unwrap();
        pipeline.add(&prep_elem).unwrap();
        let prep_key = TrackKey {
            queue_item_id: uuid::Uuid::new_v4(),
            song_id: uuid::Uuid::new_v4(),
        };
        let prep_branch = Branch::for_test(
            4,
            prep_key.clone(),
            vec![prep_elem.clone()],
            prep_elem.clone(),
            prep_elem.clone(),
            prep_elem.static_pad("src").unwrap(),
        );
        registry.lock().unwrap().register_preparing(&prep_branch);
        let cancel_token = ReplaceCancellation {
            expected_generation: 3,
            expected_current: branch_key.clone(),
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        *replacing.lock().unwrap() = Some(cancel_token.clone());
        assert!(handle_error_message(
            Some(prep_elem.upcast_ref()),
            "preparing candidate decode corrupt",
            Some(&pipeline),
            &registry,
            &active,
            &replacing,
            &pending_epoch,
            &events,
        ));
        assert!(
            registry.lock().unwrap().is_preparing_failed(&prep_key),
            "preparing branch must be marked as failed"
        );
        assert!(cancel_token.is_cancelled(), "replacing token must be cancelled");
        let event = rx.try_recv().expect("DecodeFailed must be emitted");
        assert!(
            matches!(event, PipelineEvent::DecodeFailed { generation: 4, ref track, ref message } if track == &prep_key && message == "preparing candidate decode corrupt")
        );
    }
}
