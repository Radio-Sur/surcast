use std::sync::atomic::{AtomicU64, Ordering};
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
pub(super) struct MixPosition(Arc<AtomicU64>);

impl MixPosition {
    fn follow(&self, mixer: &gst::Element) -> Result<(), PipelineError> {
        let position = self.0.clone();
        mixer
            .static_pad("src")
            .ok_or_else(|| PipelineError::Pipeline("mixer has no source pad".into()))?
            .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                if let Some(end) = info.buffer().and_then(|buffer| Some(buffer.pts()? + buffer.duration()?)) {
                    position.store(end.nseconds(), Ordering::Release);
                }
                gst::PadProbeReturn::Ok
            });
        Ok(())
    }

    pub(super) fn get(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Acquire))
    }

    /// The running time starts again when a stopped pipeline is started.
    pub(super) fn reset(&self) {
        self.0.store(0, Ordering::Release);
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
