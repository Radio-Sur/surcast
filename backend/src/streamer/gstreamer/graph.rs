use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::AppSink;

use super::super::pipeline::{OutputConfig, PipelineError};
use super::output;

const REQUIRED_ELEMENTS: &[&str] = &[
    "uridecodebin",
    "queue",
    "audioconvert",
    "audioresample",
    "capsfilter",
    "volume",
    "audiomixer",
    "identity",
    "appsink",
];

/// Bytes per second of the 128 kbit/s stream the prebuffer setting is
/// expressed in.
const PREBUFFER_BYTES_PER_SECOND: u64 = 128_000 / 8;

static GST_INIT: LazyLock<Result<(), String>> = LazyLock::new(|| gst::init().map_err(|error| error.to_string()));

pub(super) struct Backbone {
    pub(super) pipeline: gst::Pipeline,
    pub(super) mixer: gst::Element,
    pub(super) mixed: MixPosition,
    pub(super) prebuffer: gst::Element,
    pub(super) clock_gate: gst::Element,
    pub(super) sink: AppSink,
}

/// Up to where the mixer has produced audio, in its running time. Listeners
/// are behind this by the prebuffer and the sink, more than two seconds by
/// default. Audio scheduled before this position is dropped by the mixer.
#[derive(Clone, Default)]
pub(super) struct MixPosition(Arc<Mix>);

#[derive(Default)]
struct Mix {
    position: AtomicU64,
    /// The mixer had nothing left to mix and said so.
    ended: AtomicBool,
    /// That end is on its way through the prebuffer. The queue stops for good
    /// at an end with audio behind it, so nothing may follow until it is out.
    draining: AtomicBool,
}

impl MixPosition {
    fn follow(&self, mixer: &gst::Element) -> Result<(), PipelineError> {
        let mix = self.0.clone();
        let types = gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM;
        mixer
            .static_pad("src")
            .ok_or_else(|| PipelineError::Pipeline("mixer has no source pad".into()))?
            .add_probe(types, move |_, info| {
                // A mixer that is being shut down may send a time close to the largest one.
                if let Some(end) = info.buffer().and_then(|buffer| buffer.pts()?.checked_add(buffer.duration()?)) {
                    mix.position.store(end.nseconds(), Ordering::Release);
                    mix.ended.store(false, Ordering::Release);
                } else if info.event().is_some_and(|event| event.type_() == gst::EventType::Eos) {
                    mix.draining.store(true, Ordering::Release);
                    mix.ended.store(true, Ordering::Release);
                }
                gst::PadProbeReturn::Ok
            });
        Ok(())
    }

    pub(super) fn get(&self) -> Duration {
        Duration::from_nanos(self.0.position.load(Ordering::Acquire))
    }

    /// Whether the mixer is done with everything it had. Listeners may still
    /// hear the rest of it.
    pub(super) fn has_ended(&self) -> bool {
        self.0.ended.load(Ordering::Acquire)
    }

    pub(super) fn is_draining(&self) -> bool {
        self.0.draining.load(Ordering::Acquire)
    }

    /// Everything up to the end was read.
    pub(super) fn drained(&self) {
        self.0.draining.store(false, Ordering::Release);
    }

    /// The running time starts again when a stopped pipeline is started.
    pub(super) fn reset(&self) {
        self.0.position.store(0, Ordering::Release);
        self.0.ended.store(false, Ordering::Release);
        self.0.draining.store(false, Ordering::Release);
    }
}

pub(super) fn init() -> Result<(), PipelineError> {
    GST_INIT
        .as_ref()
        .map(|_| ())
        .map_err(|message| PipelineError::Initialization(message.clone()))
}

pub(super) fn element(name: &'static str) -> Result<gst::Element, PipelineError> {
    gst::ElementFactory::make(name)
        .build()
        .map_err(|_| PipelineError::MissingElement(name))
}

/// Songs advance as fast as the sink is read, or in real time without a
/// reader when `paced_by_clock` is set (tests).
pub(super) fn build_backbone(output: OutputConfig, paced_by_clock: bool) -> Result<Backbone, PipelineError> {
    init()?;
    for name in REQUIRED_ELEMENTS {
        if gst::ElementFactory::find(name).is_none() {
            return Err(PipelineError::MissingElement(name));
        }
    }

    let pipeline = gst::Pipeline::new();
    let mixer = element("audiomixer")?;
    mixer.set_property("ignore-inactive-pads", true);
    mixer.set_property("output-buffer-duration", output::MIXER_BUFFER);
    let mixed = MixPosition::default();
    mixed.follow(&mixer)?;
    let prebuffer = element("queue")?;
    configure_prebuffer(&prebuffer, output);
    let convert = element("audioconvert")?;
    let resample = element("audioresample")?;
    let capsfilter = element("capsfilter")?;
    capsfilter.set_property("caps", output::caps());
    let clock_gate = element("identity")?;
    clock_gate.set_property("name", "clock_gate");
    clock_gate.set_property("sync", paced_by_clock);
    let sink = output::build(paced_by_clock)?;

    let elements = [&mixer, &prebuffer, &convert, &resample, &capsfilter, &clock_gate, sink.upcast_ref()];
    pipeline
        .add_many(elements)
        .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
    gst::Element::link_many(elements).map_err(|error| PipelineError::Pipeline(error.to_string()))?;

    Ok(Backbone {
        pipeline,
        mixer,
        mixed,
        prebuffer,
        clock_gate,
        sink,
    })
}

pub(super) fn configure_prebuffer(queue: &gst::Element, output: OutputConfig) {
    let threshold_ns = (output.prebuffer_bytes.max(1024) as u64).saturating_mul(1_000_000_000) / PREBUFFER_BYTES_PER_SECOND;
    queue.set_property("min-threshold-time", threshold_ns);
    queue.set_property("max-size-time", threshold_ns.saturating_mul(2));
    queue.set_property("max-size-bytes", 0u32);
    queue.set_property("max-size-buffers", 0u32);
}
