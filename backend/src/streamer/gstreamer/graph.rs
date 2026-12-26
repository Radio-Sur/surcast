use std::sync::LazyLock;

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
    pub(super) prebuffer: gst::Element,
    pub(super) clock_gate: gst::Element,
    pub(super) sink: AppSink,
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
