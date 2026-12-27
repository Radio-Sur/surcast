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
use crate::broadcast::mixer::PcmSource;
use crate::broadcast::overlay::Place;
use crate::broadcast::{samples_in_ms, CHANNELS, SAMPLE_RATE};

/// Length of the buffers the audio mixer produces.
pub(super) const MIXER_BUFFER: gst::ClockTime = gst::ClockTime::from_mseconds(10);
const BUFFERED_MS: u64 = 300;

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
        sink.set_property("max-bytes", samples_in_ms(BUFFERED_MS) as u64 * 2);
    } else {
        // GStreamer before 1.24 counts buffers only.
        sink.set_max_buffers((BUFFERED_MS / MIXER_BUFFER.mseconds()) as u32);
    }
    Ok(sink)
}

pub(super) fn caps() -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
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
    /// Running time of the frame that is read next, in frames. `None` until
    /// something was read.
    position: Option<u64>,
    schedule: Vec<Slot>,
}

struct Chunk {
    buffer: gst::MappedBuffer<gst::buffer::Readable>,
    offset: usize,
    /// Running time in frames.
    starts_at: u64,
}

/// When an item is in the mixed audio, as running time of the pipeline.
pub(super) struct Slot {
    pub item: Uuid,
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
        self.reading().schedule = schedule;
    }

    /// The same after an item was `removed` or another one attached. What is
    /// still being read of the items before stays known.
    pub(super) fn update_schedule(&self, schedule: Vec<Slot>, removed: Option<Uuid>) {
        let mut reading = self.reading();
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
}

pub(super) struct Program(pub(super) Arc<Output>);

impl PcmSource for Program {
    fn read(&mut self, out: &mut [i16]) -> usize {
        // Held while pulling, so nothing of a stopped song gets past `close`.
        let mut reading = self.0.reading();
        if !reading.open {
            return 0;
        }
        let mut written = 0;
        while written < out.len() {
            let Some(mut chunk) = reading.rest.take().or_else(|| self.0.pull()) else {
                break;
            };
            let samples = chunk.buffer[chunk.offset..].chunks_exact(2);
            let count = samples.len().min(out.len() - written);
            for (target, sample) in out[written..].iter_mut().zip(samples) {
                *target = i16::from_le_bytes([sample[0], sample[1]]);
            }
            written += count;
            chunk.offset += count * 2;
            reading.position = Some(chunk.starts_at + (chunk.offset / (CHANNELS * 2)) as u64);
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
}
