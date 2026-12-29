use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;
use tokio::sync::mpsc;

use super::super::pipeline::{Gain, PipelineError, PipelineEvent, PipelineTrack, TrackKey};
use super::graph;
use super::output::Slot;

pub(super) struct Branch {
    pub(super) generation: u64,
    pub(super) key: TrackKey,
    /// See `PipelineTrack::keep`.
    keep: bool,
    /// See `Gain::is_measured`.
    is_measured: AtomicBool,
    pub(super) elements: Vec<gst::Element>,
    pub(super) source: gst::Element,
    pub(super) volume: gst::Element,
    pub(super) timing_pad: gst::Pad,
    gate: Mutex<Option<gst::PadProbeId>>,
    /// The place in the file, in nanoseconds, up to which audio has passed
    /// `volume`. The mixer takes it some buffers later.
    decoded: Arc<AtomicU64>,
    /// Set once decoding failed: nothing more comes out of it.
    pub(super) failed: AtomicBool,
    media_start: Mutex<Duration>,
    /// Where it stops before the end of the file.
    media_end: Mutex<Option<Duration>>,
    /// Where it is over for the listeners, as the transition to the next item
    /// has it.
    over: Mutex<Option<Duration>>,
    /// Where the fade over its end begins, while a transition has one planned.
    fade_start: Mutex<Option<Duration>>,
    duration: Mutex<Option<Duration>>,
    /// Where the analysis found the end of the song.
    analyzed_end: Option<Duration>,
    pub(super) mixer_pad: Option<gst::Pad>,
}

impl Branch {
    pub(super) fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
impl Branch {
    pub(super) fn for_test(
        generation: u64,
        key: TrackKey,
        elements: Vec<gst::Element>,
        source: gst::Element,
        volume: gst::Element,
        timing_pad: gst::Pad,
    ) -> Self {
        Self {
            generation,
            key,
            keep: true,
            is_measured: AtomicBool::new(false),
            elements,
            source,
            volume,
            timing_pad,
            gate: Mutex::new(None),
            failed: AtomicBool::new(false),
            decoded: Arc::default(),
            media_start: Mutex::new(Duration::ZERO),
            media_end: Mutex::new(None),
            over: Mutex::new(None),
            fade_start: Mutex::new(None),
            duration: Mutex::new(None),
            analyzed_end: None,
            mixer_pad: None,
        }
    }
}
#[derive(Clone)]
pub(super) struct PreparingBranch {
    pub(super) generation: u64,
    pub(super) key: TrackKey,
    pub(super) elements: Vec<gst::Element>,
    pub(super) failed: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(super) struct RetiringBranch {
    pub(super) retirement_id: u64,
    pub(super) elements: Vec<gst::Element>,
}

/// Streaming threads take its lock to report errors. Whoever waits for such a
/// thread, as a seek does, must not hold it, but clone the branch.
pub(super) struct BranchRegistry {
    pub(super) live: Vec<Arc<Branch>>,
    /// Songs that fade out: replaced ones before the live ones start, and the
    /// one before the current while they overlap.
    pub(super) leaving: Vec<Arc<Branch>>,
    pub(super) preparing: Vec<PreparingBranch>,
    pub(super) retiring: Vec<RetiringBranch>,
    next_retirement_id: u64,
}

impl BranchRegistry {
    pub(super) fn new() -> Self {
        Self {
            live: Vec::new(),
            leaving: Vec::new(),
            preparing: Vec::new(),
            retiring: Vec::new(),
            next_retirement_id: 1,
        }
    }

    /// How much is left after `mixed` of the songs on air, also of one that
    /// fades out already.
    pub(super) fn remaining(&self, mixed: Duration) -> Duration {
        let on_air = self.live.iter().chain(&self.leaving);
        on_air.map(|branch| remaining(branch, mixed)).max().unwrap_or_default()
    }

    pub(super) fn register_preparing(&mut self, branch: &Branch) {
        self.preparing.push(PreparingBranch {
            generation: branch.generation,
            key: branch.key.clone(),
            elements: branch.elements.clone(),
            failed: Arc::new(AtomicBool::new(false)),
        });
    }

    pub(super) fn unregister_preparing(&mut self, key: &TrackKey) {
        self.preparing.retain(|b| b.key != *key);
    }

    pub(super) fn mark_preparing_failed(&mut self, key: &TrackKey) {
        for p in &self.preparing {
            if p.key == *key {
                p.failed.store(true, Ordering::Release);
            }
        }
    }

    pub(super) fn is_preparing_failed(&self, key: &TrackKey) -> bool {
        self.preparing
            .iter()
            .find(|b| b.key == *key)
            .is_some_and(|b| b.failed.load(Ordering::Acquire))
    }

    pub(super) fn alloc_retirement_id(&mut self) -> u64 {
        let id = self.next_retirement_id;
        self.next_retirement_id = self.next_retirement_id.wrapping_add(1);
        id
    }
}
/// Takes the branch out of the pipeline. Nothing else may use it any more.
pub(super) fn discard(pipeline: &gst::Pipeline, mixer: &gst::Element, branch: &Branch) {
    if let Some(mixer_pad) = &branch.mixer_pad {
        let _ = branch.timing_pad.unlink(mixer_pad);
        mixer.release_request_pad(mixer_pad);
    }
    if let Some(action) = take_paused_release(branch) {
        apply_paused_release(action);
    }
    // The pipeline changes the state of its elements from threads of its own,
    // for example once the last one it waited for is taken out. That would
    // start one again that was stopped here, and it would be freed while its
    // thread runs. The pipeline leaves locked elements alone.
    for element in &branch.elements {
        element.set_locked_state(true);
    }
    for element in branch.elements.iter().rev() {
        let _ = element.set_state(gst::State::Null);
        let _ = pipeline.remove(element);
    }
}
pub(super) fn attach(
    pipeline: &gst::Pipeline,
    mixer: &gst::Element,
    registry: Option<&Mutex<BranchRegistry>>,
    events: mpsc::UnboundedSender<PipelineEvent>,
    track: &PipelineTrack,
    generation: u64,
    initial_volume: f64,
) -> Result<Branch, PipelineError> {
    let mut branch = attach_inner(pipeline, events, track, generation, initial_volume)?;
    if let Some(reg) = registry {
        reg.lock().unwrap_or_else(|error| error.into_inner()).register_preparing(&branch);
    }
    if let Err(error) = link_mixer(mixer, &mut branch, track.gain) {
        if let Some(reg) = registry {
            reg.lock().unwrap_or_else(|e| e.into_inner()).unregister_preparing(&branch.key);
        }
        discard(pipeline, mixer, &branch);
        return Err(error);
    }
    for element in branch.elements.iter().rev() {
        if let Err(error) = element.sync_state_with_parent() {
            if let Some(reg) = registry {
                reg.lock().unwrap_or_else(|e| e.into_inner()).unregister_preparing(&branch.key);
            }
            discard(pipeline, mixer, &branch);
            return Err(PipelineError::Pipeline(error.to_string()));
        }
    }
    Ok(branch)
}
pub(super) fn attach_paused(
    pipeline: &gst::Pipeline,
    mixer: &gst::Element,
    registry: Option<&Mutex<BranchRegistry>>,
    events: mpsc::UnboundedSender<PipelineEvent>,
    track: &PipelineTrack,
    generation: u64,
    initial_volume: f64,
) -> Result<Branch, PipelineError> {
    let mut branch = attach_inner(pipeline, events, track, generation, initial_volume)?;
    if let Some(reg) = registry {
        reg.lock().unwrap_or_else(|error| error.into_inner()).register_preparing(&branch);
    }
    if let Err(error) = link_mixer(mixer, &mut branch, track.gain) {
        if let Some(reg) = registry {
            reg.lock().unwrap_or_else(|e| e.into_inner()).unregister_preparing(&branch.key);
        }
        discard(pipeline, mixer, &branch);
        return Err(error);
    }
    let Some(gate) = branch
        .timing_pad
        .add_probe(gst::PadProbeType::BLOCK_DOWNSTREAM, |_, _| gst::PadProbeReturn::Ok)
    else {
        if let Some(reg) = registry {
            reg.lock().unwrap_or_else(|e| e.into_inner()).unregister_preparing(&branch.key);
        }
        discard(pipeline, mixer, &branch);
        return Err(PipelineError::Pipeline("failed to install branch gate".into()));
    };
    branch.gate = Mutex::new(Some(gate));
    if let Err(error) = lock_paused(&branch) {
        if let Some(reg) = registry {
            reg.lock().unwrap_or_else(|e| e.into_inner()).unregister_preparing(&branch.key);
        }
        discard(pipeline, mixer, &branch);
        return Err(error);
    }
    Ok(branch)
}

fn lock_paused(branch: &Branch) -> Result<(), PipelineError> {
    for element in branch.elements.iter().rev() {
        element.set_locked_state(true);
        element
            .set_state(gst::State::Paused)
            .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
    }
    Ok(())
}

/// Unlocks the branch and syncs it to the parent's current state (PAUSED at
/// startup, PLAYING for a mid-stream roll). The mixer pad offset must already
/// be applied before this runs, so the first decoded buffer is scheduled at
/// its handover time instead of crossing immediately.
pub(super) fn prepare(branch: &Branch) -> Result<(), PipelineError> {
    for element in branch.elements.iter().rev() {
        element.set_locked_state(false);
        if let Err(error) = element.sync_state_with_parent() {
            let message = error.to_string();
            let _ = lock_paused(branch);
            return Err(PipelineError::Pipeline(message));
        }
    }
    Ok(())
}

pub(super) struct ReleasePausedAction {
    pub(super) timing_pad: gst::Pad,
    pub(super) gate: gst::PadProbeId,
}

pub(super) fn take_paused_release(branch: &Branch) -> Option<ReleasePausedAction> {
    let gate = branch.gate.lock().unwrap_or_else(|error| error.into_inner()).take();
    gate.map(|gate| ReleasePausedAction {
        timing_pad: branch.timing_pad.clone(),
        gate,
    })
}

pub(super) fn apply_paused_release(action: ReleasePausedAction) {
    action.timing_pad.remove_probe(action.gate);
}

fn attach_inner(
    pipeline: &gst::Pipeline,
    events: mpsc::UnboundedSender<PipelineEvent>,
    track: &PipelineTrack,
    generation: u64,
    initial_volume: f64,
) -> Result<Branch, PipelineError> {
    // The only place that opens a song by its path, before any of it is heard.
    // `songs/tagging.rs` replaces files while they play and relies on that.
    let uri = gst::glib::filename_to_uri(&track.path, None).map_err(|error| PipelineError::Pipeline(error.to_string()))?;
    let source = graph::element("uridecodebin")?;
    source.set_property("uri", uri.as_str());
    let queue = graph::element("queue")?;
    let convert = graph::element("audioconvert")?;
    let resample = graph::element("audioresample")?;
    let capsfilter = graph::element("capsfilter")?;
    capsfilter.set_property(
        "caps",
        gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("rate", 44_100i32)
            .field("channels", 2i32)
            .field("layout", "interleaved")
            .build(),
    );
    let volume = graph::element("volume")?;
    volume.set_property("volume", initial_volume);
    let timing = graph::element("identity")?;
    pipeline
        .add_many([&source, &queue, &convert, &resample, &capsfilter, &volume, &timing])
        .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
    gst::Element::link_many([&queue, &convert, &resample, &capsfilter, &volume, &timing])
        .map_err(|error| PipelineError::Pipeline(error.to_string()))?;
    let queue_sink = queue
        .static_pad("sink")
        .ok_or_else(|| PipelineError::Pipeline("queue has no sink pad".into()))?;
    let audio_sink = queue_sink.clone();
    source.connect_pad_added(move |_, pad| {
        let is_audio = pad
            .current_caps()
            .or_else(|| Some(pad.query_caps(None)))
            .and_then(|caps| caps.structure(0).map(|structure| structure.name().starts_with("audio/x-raw")))
            .unwrap_or(false);
        if is_audio && !audio_sink.is_linked() {
            let _ = pad.link(&audio_sink);
        }
    });
    let no_audio_sink = queue_sink;
    let key = track.key.clone();
    source.connect_no_more_pads(move |_| {
        if !no_audio_sink.is_linked() {
            let _ = events.send(PipelineEvent::DecodeFailed {
                generation,
                track: key.clone(),
                message: "decoder exposed no audio/x-raw pad".into(),
            });
        }
    });
    let timing_pad = timing
        .static_pad("src")
        .ok_or_else(|| PipelineError::Pipeline("timing element has no source pad".into()))?;
    let decoded = Arc::new(AtomicU64::new(0));
    timing_pad.add_probe(gst::PadProbeType::BUFFER, {
        let decoded = decoded.clone();
        move |_, info| {
            if let Some(end) = info.buffer().and_then(|buffer| Some(buffer.pts()? + buffer.duration()?)) {
                decoded.store(end.nseconds(), Ordering::Release);
            }
            gst::PadProbeReturn::Ok
        }
    });
    let elements = vec![source.clone(), queue, convert, resample, capsfilter, volume.clone(), timing.clone()];
    Ok(Branch {
        generation,
        key: track.key.clone(),
        keep: track.keep,
        is_measured: AtomicBool::new(track.gain.is_measured),
        elements,
        source,
        volume,
        timing_pad,
        gate: Mutex::new(None),
        failed: AtomicBool::new(false),
        decoded,
        media_start: Mutex::new(Duration::ZERO),
        media_end: Mutex::new(None),
        over: Mutex::new(None),
        fade_start: Mutex::new(None),
        duration: Mutex::new(None),
        analyzed_end: (track.analyzed && track.cue_out > track.cue_in).then_some(track.cue_out),
        mixer_pad: None,
    })
}

fn link_mixer(mixer: &gst::Element, branch: &mut Branch, gain: Gain) -> Result<(), PipelineError> {
    let mixer_pad = mixer
        .request_pad_simple("sink_%u")
        .ok_or_else(|| PipelineError::Pipeline("mixer rejected request pad".into()))?;
    mixer_pad.set_property("volume", gain.factor);
    if let Err(error) = branch.timing_pad.link(&mixer_pad) {
        mixer.release_request_pad(&mixer_pad);
        return Err(PipelineError::Pipeline(error.to_string()));
    }
    branch.mixer_pad = Some(mixer_pad);
    Ok(())
}

/// For a song that starts at once, or is on air already. See
/// [`known_duration`].
pub(super) async fn wait_branch_duration(branch: &Branch) -> Option<Duration> {
    for _ in 0..100 {
        let dur = duration(branch);
        if dur.is_some() {
            return dur;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    known_duration(branch)
}

/// For a song that waits behind its gate. One that is open but has no duration
/// gets none before it plays, so the analyzed end is taken without waiting.
pub(super) async fn wait_next_duration(branch: &Branch) -> Option<Duration> {
    for _ in 0..100 {
        // Asked first: the duration may arrive together with the pad.
        let is_open = !branch.source.src_pads().is_empty();
        if duration(branch).is_some() || (is_open && branch.analyzed_end.is_some()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    known_duration(branch)
}

/// The duration of the file, or else the analyzed end of the song. The
/// pipeline cannot tell the duration of an MP3 without a Xing header, or of
/// raw AAC, until it has played for a while.
pub(super) fn known_duration(branch: &Branch) -> Option<Duration> {
    duration(branch).or(branch.analyzed_end)
}

pub(super) fn duration(branch: &Branch) -> Option<Duration> {
    let mut cached = branch.duration.lock().unwrap_or_else(|error| error.into_inner());
    if cached.is_none() {
        *cached = branch
            .source
            .query_duration::<gst::ClockTime>()
            .or_else(|| branch.volume.query_duration::<gst::ClockTime>())
            .map(|duration| Duration::from_nanos(duration.nseconds()));
    }
    *cached
}

pub(super) fn seekable(branch: &Branch) -> bool {
    [&branch.volume, &branch.source].into_iter().any(|element| {
        let mut query = gst::query::Seeking::new(gst::Format::Time);
        element.query(&mut query) && query.result().0
    })
}

pub(super) fn seek(branch: &Branch, start: Duration, end: Option<Duration>) -> Result<(), PipelineError> {
    if start.is_zero() && end.is_none() {
        return Ok(());
    }
    seek_to(branch, start, end)?;
    *branch.media_start.lock().unwrap_or_else(|error| error.into_inner()) = start;
    *branch.media_end.lock().unwrap_or_else(|error| error.into_inner()) = end;
    Ok(())
}

fn seek_to(branch: &Branch, start: Duration, end: Option<Duration>) -> Result<(), PipelineError> {
    branch
        .source
        .seek(
            1.0,
            gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            gst::SeekType::Set,
            gst::ClockTime::from_nseconds(start.as_nanos() as u64),
            end.map_or(gst::SeekType::None, |_| gst::SeekType::Set),
            end.map(|end| gst::ClockTime::from_nseconds(end.as_nanos() as u64)),
        )
        .map_err(|error| PipelineError::Pipeline(error.to_string()))
}

pub(super) fn media_start(branch: &Branch) -> Duration {
    *branch.media_start.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) fn set_offset(branch: &Branch, offset: Duration) {
    if let Some(mixer_pad) = branch.mixer_pad.as_ref() {
        mixer_pad.set_offset(offset.as_nanos().min(i64::MAX as u128) as i64);
    }
}

/// The gain is applied while mixing, so that it also reaches audio which the
/// branch has decoded already, and stays apart from the fades of `volume`.
pub(super) fn set_gain(branch: &Branch, gain: Gain) {
    branch.is_measured.store(gain.is_measured, Ordering::Release);
    if let Some(mixer_pad) = branch.mixer_pad.as_ref() {
        mixer_pad.set_property("volume", gain.factor);
    }
}

/// The place in the file that is mixed at `mixed`.
fn media_position(branch: &Branch, mixed: Duration) -> Duration {
    media_start(branch) + mixed.saturating_sub(offset(branch))
}

/// How much of the song on air is left after `mixed`. Zero for one that has
/// not started, or that cannot go on.
pub(super) fn remaining(branch: &Branch, mixed: Duration) -> Duration {
    let ended = |pad: &gst::Pad| pad.sticky_event::<gst::event::Eos>(0).is_some();
    if branch.has_failed() || !started(branch, mixed) || branch.mixer_pad.as_ref().is_none_or(ended) {
        return Duration::ZERO;
    }
    media_over(branch).unwrap_or_default().saturating_sub(media_position(branch, mixed))
}

/// Fades the branch out from its present volume, and ends it then. The mixer
/// waits for every pad that has not ended.
pub(super) fn fade_out(branch: &Branch, mixed: Duration, length: Duration) -> Result<(), PipelineError> {
    let end = media_position(branch, mixed) + length;
    // What was decoded already keeps its volume. A fade that ignores it would
    // begin with a step.
    let start = media_position(branch, mixed)
        .max(Duration::from_nanos(branch.decoded.load(Ordering::Acquire)))
        .min(end);
    // It may be in a crossfade already.
    let volume = branch
        .volume
        .value("volume", gst::ClockTime::from_nseconds(start.as_nanos() as u64))
        .and_then(|value| value.get::<f64>().ok())
        .unwrap_or_else(|| branch.volume.property("volume"));
    super::transition::fade(&branch.volume, (start, volume), (end, 0.0))?;
    *branch.media_end.lock().unwrap_or_else(|error| error.into_inner()) = Some(end);
    stop_at(branch, end);
    Ok(())
}

/// Ends the branch where its fade does, instead of decoding the rest of the
/// file unheard. Its transition can no longer change then.
pub(super) fn end_with_fade(branch: &Branch) {
    if let Some(over) = media_over(branch) {
        stop_at(branch, over);
    }
}

fn stop_at(branch: &Branch, end: Duration) {
    let end = gst::ClockTime::from_nseconds(end.as_nanos() as u64);
    branch.timing_pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        if info.buffer().and_then(|buffer| buffer.pts()).is_none_or(|pts| pts < end) {
            return gst::PadProbeReturn::Ok;
        }
        pad.push_event(gst::event::Eos::new());
        // Stops the decoder, which would go on for the rest of the file.
        info.flow_res = Err(gst::FlowError::Eos);
        gst::PadProbeReturn::Handled
    });
}

/// Whether any of the branch is in the audio mixed up to `mixed`.
pub(super) fn started(branch: &Branch, mixed: Duration) -> bool {
    mixed > offset(branch)
}

pub(super) fn offset(branch: &Branch) -> Duration {
    branch
        .mixer_pad
        .as_ref()
        .map_or(Duration::ZERO, |mixer_pad| Duration::from_nanos(mixer_pad.offset().max(0) as u64))
}

/// Fades the branch out over its end, between two places in the file.
pub(super) fn fade_end(branch: &Branch, start: Duration, end: Duration) -> Result<(), PipelineError> {
    super::transition::fade(&branch.volume, (start, 1.0), (end, 0.0))?;
    *branch.fade_start.lock().unwrap_or_else(|error| error.into_inner()) = Some(start);
    Ok(())
}

/// Takes the fade of [`fade_end`] back. It stays once any of it was decoded,
/// or the level would jump up in the middle.
pub(super) fn cancel_fade_end(branch: &Branch) {
    let mut fade_start = branch.fade_start.lock().unwrap_or_else(|error| error.into_inner());
    let decoded = Duration::from_nanos(branch.decoded.load(Ordering::Acquire));
    if fade_start.is_none_or(|start| start < decoded) {
        return;
    }
    *fade_start = None;
    if let Some(binding) = branch.volume.control_binding("volume") {
        branch.volume.remove_control_binding(&binding);
    }
    branch.volume.set_property("volume", 1.0f64);
}

/// Where the branch stops, when that is before the end of the file.
pub(super) fn media_end(branch: &Branch) -> Option<Duration> {
    *branch.media_end.lock().unwrap_or_else(|error| error.into_inner())
}

/// `over` is a place in the file.
pub(super) fn set_over(branch: &Branch, over: Duration) {
    *branch.over.lock().unwrap_or_else(|error| error.into_inner()) = Some(over);
}

fn media_over(branch: &Branch) -> Option<Duration> {
    let over = *branch.over.lock().unwrap_or_else(|error| error.into_inner());
    [over, media_end(branch), known_duration(branch)].into_iter().flatten().min()
}

/// When the branches are heard. Expects them in play order.
pub(super) fn schedule(branches: &[Arc<Branch>]) -> Vec<Slot> {
    let slot = |(index, branch): (usize, &Arc<Branch>)| {
        let start = offset(branch);
        let over = media_over(branch).map(|over| start + over.saturating_sub(media_start(branch)));
        let end = branches
            .get(index + 1)
            .map(|next| offset(next))
            .or_else(|| Some(start + known_duration(branch)?.saturating_sub(media_start(branch))));
        Slot {
            item: branch.key.queue_item_id,
            keep: branch.keep,
            is_measured: branch.is_measured.load(Ordering::Acquire),
            start,
            end,
            over,
        }
    };
    branches.iter().enumerate().map(slot).collect()
}
