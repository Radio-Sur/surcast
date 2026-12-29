//! The end of the pipeline: decoded audio waits here until the program engine
//! reads it. A full buffer blocks the pipeline, which is what paces the songs.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::AppSink;
use uuid::Uuid;

use super::super::pipeline::PipelineError;
use crate::broadcast::clip::frames;
use crate::broadcast::limiter::Limiter;
use crate::broadcast::mixer::{Label, PcmSource};
use crate::broadcast::overlay::Place;
use crate::broadcast::{samples_in_ms, CHANNELS, SAMPLE_RATE};

/// Length of the buffers the audio mixer produces.
pub(super) const MIXER_BUFFER: gst::ClockTime = gst::ClockTime::from_mseconds(10);
const BUFFERED_MS: u64 = 300;
const SAMPLE_BYTES: usize = size_of::<f32>();
const FRAME_BYTES: usize = SAMPLE_BYTES * CHANNELS;

pub(super) fn build(paced_by_clock: bool) -> Result<AppSink, PipelineError> {
    let sink = gst::ElementFactory::make("appsink")
        .build()
        .map_err(|_| PipelineError::MissingElement("appsink"))?
        .downcast::<AppSink>()
        .expect("the appsink factory creates an AppSink");
    sink.set_property("sync", false);
    sink.set_property("async", false);
    // Audio left in the buffer still belongs to the last song, so its end is
    // reported only after that was read. Nobody reads a clocked test pipeline.
    sink.set_drop(paced_by_clock);
    sink.set_wait_on_eos(!paced_by_clock);
    if sink.has_property("max-bytes") {
        sink.set_property("max-bytes", (samples_in_ms(BUFFERED_MS) * SAMPLE_BYTES) as u64);
    } else {
        // GStreamer before 1.24 counts buffers only.
        sink.set_max_buffers((BUFFERED_MS / MIXER_BUFFER.mseconds()) as u32);
    }
    Ok(sink)
}

/// Songs that overlap can add up to more than an integer sample holds, which
/// [`Program`] has to see.
pub(super) fn caps() -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("rate", SAMPLE_RATE as i32)
        .field("channels", CHANNELS as i32)
        .field("layout", "interleaved")
        .build()
}

/// The buffered audio, shared by the pipeline and the reader.
pub(super) struct Output {
    sink: AppSink,
    reading: Mutex<Reading>,
}

#[derive(Default)]
struct Reading {
    /// Whether the audio may be heard. Follows play, pause and stop, not the
    /// short pauses the pipeline makes to change its branches.
    open: bool,
    rest: Option<Chunk>,
    limiter: Limiter,
    /// Running time of the frame that is read next, in frames. `None` until
    /// something was read.
    position: Option<u64>,
    schedule: Vec<Slot>,
    /// The items from the one that is read next on. Unlike in `schedule`, one
    /// that was skipped stays until the last of its audio was read.
    heard: Vec<Slot>,
}

struct Chunk {
    buffer: gst::MappedBuffer<gst::buffer::Readable>,
    offset: usize,
    /// Running time in frames.
    starts_at: u64,
}

impl Chunk {
    /// Running time of its next frame, in frames.
    fn position(&self) -> u64 {
        self.starts_at + (self.offset / FRAME_BYTES) as u64
    }
}

/// When an item is in the mixed audio, as running time of the pipeline.
#[derive(Clone)]
pub(super) struct Slot {
    pub item: Uuid,
    /// See `PipelineTrack::keep`.
    pub keep: bool,
    /// See `Gain::is_measured`.
    pub is_measured: bool,
    pub start: Duration,
    /// The start of the next item, whether both overlap or it waits.
    pub end: Option<Duration>,
    /// The end of this item itself.
    pub over: Option<Duration>,
}

impl Output {
    pub(super) fn new(sink: AppSink) -> Arc<Self> {
        Arc::new(Self {
            sink,
            reading: Mutex::default(),
        })
    }

    pub(super) fn open(&self) {
        self.reading().open = true;
    }

    /// Holds the audio back. [`Self::open`] continues at the same sample.
    pub(super) fn hold_back(&self) {
        self.reading().open = false;
    }

    /// Holds the audio back for good: the caller stops the pipeline next,
    /// which empties the sink.
    pub(super) fn close(&self) {
        *self.reading() = Reading::default();
    }

    /// Replaces what is known about the items in the audio.
    pub(super) fn set_schedule(&self, schedule: Vec<Slot>) {
        let mut reading = self.reading();
        reading.follow(&schedule);
        reading.schedule = schedule;
    }

    /// The same after an item was `removed` or another one attached. What is
    /// still being read of the items before stays known.
    pub(super) fn update_schedule(&self, schedule: Vec<Slot>, removed: Option<Uuid>) {
        let mut reading = self.reading();
        reading.follow(&schedule);
        let position = reading.running_time();
        let is_known = |item: Uuid| schedule.iter().any(|slot| slot.item == item);
        reading.schedule.retain(|slot| {
            let is_read = slot.over.max(slot.end).is_some_and(|until| until > position);
            is_read && Some(slot.item) != removed && !is_known(slot.item)
        });
        reading.schedule.extend(schedule);
    }

    /// Running time up to which the audio was read.
    pub(super) fn position(&self) -> Duration {
        self.reading().running_time()
    }

    fn reading(&self) -> MutexGuard<'_, Reading> {
        self.reading.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn pull(&self) -> Option<Chunk> {
        let sample = self.sink.try_pull_sample(gst::ClockTime::ZERO)?;
        let buffer = sample.buffer_owned()?;
        let starts_at = frames(Duration::from_nanos(buffer.pts()?.nseconds()));
        let buffer = buffer.into_mapped_buffer_readable().ok()?;
        Some(Chunk {
            buffer,
            offset: 0,
            starts_at,
        })
    }
}

impl Reading {
    fn running_time(&self) -> Duration {
        Duration::from_nanos(self.position.unwrap_or_default() * 1_000_000_000 / u64::from(SAMPLE_RATE))
    }

    /// From the first item of `schedule` on, that is what will be read.
    fn follow(&mut self, schedule: &[Slot]) {
        let Some(first) = schedule.iter().map(|slot| slot.start).min() else {
            return;
        };
        self.heard.retain(|slot| slot.start < first);
        self.heard.extend_from_slice(schedule);
        let position = self.position.unwrap_or_default();
        let current = self.heard.iter().rposition(|slot| frames(slot.start) <= position);
        self.heard.drain(..current.unwrap_or_default());
    }
}

/// What is read at `position` of the `items`, which are in play order.
fn label_at(items: &[Slot], position: u64) -> Option<Label> {
    let index = items.iter().rposition(|slot| frames(slot.start) <= position)?;
    let current = &items[index];
    let next = items.iter().map(|slot| frames(slot.start)).find(|start| *start > position);
    // The next one waits. Nobody knows that before it is staged.
    let over = current.over.map(frames).filter(|over| next.is_some_and(|next| *over < next));
    let is_waiting = over.is_some_and(|over| over <= position);
    let changes_at = if is_waiting { next } else { over.or(next) };
    Some(Label {
        item: current.item,
        keep: current.keep && !is_waiting,
        is_measured: current.is_measured,
        overlap: items[..index]
            .iter()
            .filter_map(|slot| slot.over.map(frames))
            .max()
            .map_or(0, |over| over.saturating_sub(position) as usize),
        frames: changes_at.map_or(usize::MAX, |at| (at - position) as usize),
    })
}

pub(super) struct Program(pub(super) Arc<Output>);

/// Full scale of the pipeline in units of the program.
const SCALE: f32 = 32_768.0;

impl PcmSource for Program {
    fn read(&mut self, out: &mut [i16]) -> usize {
        // Held while pulling, so nothing of a stopped song gets past `close`.
        let mut reading = self.0.reading();
        if !reading.open {
            return 0;
        }
        let mut written = 0;
        while out.len() - written >= CHANNELS {
            let Some(mut chunk) = reading.rest.take().or_else(|| self.0.pull()) else {
                break;
            };
            let (frames, _) = chunk.buffer[chunk.offset..].as_chunks::<FRAME_BYTES>();
            let targets = out[written..].chunks_exact_mut(CHANNELS);
            let count = frames.len().min(targets.len());
            for (target, frame) in targets.zip(frames) {
                let [a, b, c, d, e, f, g, h] = *frame;
                let samples = [[a, b, c, d], [e, f, g, h]].map(|bytes| f32::from_le_bytes(bytes) * SCALE);
                target.copy_from_slice(&reading.limiter.limit(samples));
            }
            written += count * CHANNELS;
            chunk.offset += count * FRAME_BYTES;
            reading.position = Some(chunk.position());
            if chunk.offset < chunk.buffer.len() {
                reading.rest = Some(chunk);
            }
        }
        written
    }

    fn is_open(&self) -> bool {
        self.0.reading().open
    }

    fn is_paused(&self) -> bool {
        let reading = self.0.reading();
        // A stop also forgets the items.
        !reading.open && !reading.schedule.is_empty()
    }

    fn place(&self, item: Uuid) -> Option<Place> {
        let reading = self.0.reading();
        let position = reading.position? as i64;
        let slot = reading.schedule.iter().find(|slot| slot.item == item)?;
        let relative = |at: Duration| frames(at) as i64 - position;
        Some(Place {
            start: relative(slot.start),
            end: slot.end.map(relative),
            over: slot.over.map(relative),
        })
    }

    fn label(&mut self) -> Option<Label> {
        let mut reading = self.0.reading();
        if !reading.open {
            return None;
        }
        // Only the audio itself tells where the first frame, or the one after
        // a skip, lies.
        if reading.rest.is_none() {
            reading.rest = self.0.pull();
        }
        let position = reading.rest.as_ref().map(Chunk::position).or(reading.position);
        label_at(&reading.heard, position.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = SAMPLE_RATE as u64;

    fn slot(item: Uuid, keep: bool, start_ms: u64, over_ms: u64) -> Slot {
        let over = Some(Duration::from_millis(over_ms));
        Slot {
            item,
            keep,
            is_measured: true,
            start: Duration::from_millis(start_ms),
            end: over,
            over,
        }
    }

    /// Every label from the position on, and for how long it holds.
    fn labels(reading: &Reading) -> Vec<(Uuid, bool, usize)> {
        let mut position = reading.position.unwrap_or_default();
        let mut labels = Vec::new();
        while let Some(Label { item, keep, frames, .. }) = label_at(&reading.heard, position) {
            labels.push((item, keep, frames));
            if frames == usize::MAX {
                break;
            }
            position += frames as u64;
        }
        labels
    }

    const FOREVER: usize = usize::MAX;

    #[test]
    fn an_item_lasts_until_the_next_one_begins_whether_they_overlap_or_it_waits() {
        let [a, b, c] = [(); 3].map(|()| Uuid::new_v4());
        let mut reading = Reading::default();
        assert_eq!(label_at(&reading.heard, 0), None);

        // The second one overlaps the first by 250 ms, the third one waits.
        reading.follow(&[slot(a, true, 0, 2_000), slot(b, false, 1_750, 3_000), slot(c, true, 4_000, 9_000)]);
        let ms = |ms: u64| (ms * SECOND / 1_000) as usize;
        assert_eq!(
            labels(&reading),
            [
                (a, true, ms(1_750)),
                (b, false, ms(1_250)),
                (b, false, ms(1_000)),
                (c, true, FOREVER)
            ]
        );

        // The silence behind a song that is kept is not kept.
        let mut reading = Reading::default();
        reading.follow(&[slot(a, true, 0, 2_000), slot(b, true, 2_500, 3_000)]);
        assert_eq!(labels(&reading), [(a, true, ms(2_000)), (a, false, ms(500)), (b, true, FOREVER)]);
    }

    #[test]
    fn a_skipped_item_is_known_until_its_last_sample_was_read() {
        let [before, old, staged, new, next] = [(); 5].map(|()| Uuid::new_v4());
        let mut reading = Reading::default();
        reading.follow(&[slot(before, true, 0, 1_000), slot(old, false, 1_000, 9_000)]);
        reading.follow(&[slot(old, false, 1_000, 9_000), slot(staged, true, 9_000, 12_000)]);
        reading.position = Some(SECOND / 2);

        // It was mixed up to 3 s when the skip came.
        reading.follow(&[slot(new, true, 3_000, 6_000)]);
        let second = SECOND as usize;
        assert_eq!(
            labels(&reading),
            [(before, true, second / 2), (old, false, 2 * second), (new, true, FOREVER)]
        );

        // Skipped again before anything of it was mixed.
        reading.follow(&[slot(next, true, 3_000, 6_000)]);
        assert_eq!(labels(&reading).last(), Some(&(next, true, FOREVER)));
        assert!(labels(&reading).iter().all(|(item, ..)| *item != new));

        reading.position = Some(2 * SECOND);
        reading.follow(&[slot(next, true, 3_000, 6_000)]);
        assert_eq!(reading.heard.len(), 2, "what was read is forgotten");
    }
}
