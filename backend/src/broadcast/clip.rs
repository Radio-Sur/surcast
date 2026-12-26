//! Decodes a clip into program samples while it is played.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::AppSink;
use tokio::sync::mpsc;

use super::overlay::{Clip, DECODED_BLOCKS};
use super::{BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};

/// How often the decoder looks whether it failed or is not needed any more
/// while nothing arrives.
const POLL: gst::ClockTime = gst::ClockTime::from_mseconds(200);

/// The part of a file that is played, and how loud.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClipSource {
    pub path: PathBuf,
    pub start: Duration,
    pub length: Duration,
    /// Linear.
    pub gain: f64,
}

/// Frames in `duration`.
pub(crate) fn frames(duration: Duration) -> u64 {
    (duration.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u64
}

/// Starts to decode in a thread of its own, which ends with the clip.
pub(crate) fn decode(source: ClipSource) -> std::io::Result<Clip> {
    let (blocks, receiver) = mpsc::channel(DECODED_BLOCKS);
    let length = Arc::new(AtomicU64::new(frames(source.length)));
    let clip = Clip::new(receiver, length.clone());
    std::thread::Builder::new().name("overlay".into()).spawn(move || {
        let path = source.path.clone();
        if let Err(error) = run(source, &blocks, &length) {
            tracing::warn!(path = %path.display(), %error, "a clip cannot be decoded");
        }
    })?;
    Ok(clip)
}

struct Running(gst::Pipeline);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

fn run(source: ClipSource, blocks: &mpsc::Sender<[i16; BLOCK_SAMPLES]>, length: &AtomicU64) -> Result<(), Box<dyn std::error::Error>> {
    gst::init()?;
    // Ignores pictures and everything else in the file.
    let pipeline = gst::parse::launch(&format!(
        "uridecodebin name=source expose-all-streams=false caps=audio/x-raw ! audioconvert ! audioresample \
         ! audio/x-raw,format=F32LE,layout=interleaved,rate={SAMPLE_RATE},channels={CHANNELS} \
         ! appsink name=sink sync=false max-buffers=16"
    ))?
    .downcast::<gst::Pipeline>()
    .expect("several elements always parse into a pipeline");
    let element = |name: &str| pipeline.by_name(name).expect("named in the description");
    element("source").set_property("uri", gst::glib::filename_to_uri(&source.path, None)?.as_str());
    let sink = element("sink").downcast::<AppSink>().expect("an appsink");
    let bus = pipeline.bus().expect("a pipeline has a bus");
    let running = Running(pipeline);
    running.0.set_state(gst::State::Playing)?;

    // In samples.
    let mut to_skip = frames(source.start) as usize * CHANNELS;
    let mut left = length.load(Ordering::Relaxed) as usize * CHANNELS;
    let mut decoded = 0;
    let mut block = [0; BLOCK_SAMPLES];
    let mut filled = 0;
    while left > 0 {
        let Some(sample) = sink.try_pull_sample(POLL) else {
            if let Some(message) = bus.pop_filtered(&[gst::MessageType::Error]) {
                if let gst::MessageView::Error(error) = message.view() {
                    return Err(error.error().into());
                }
            }
            if sink.is_eos() || blocks.is_closed() {
                break;
            }
            continue;
        };
        let Some(buffer) = sample.buffer() else { continue };
        let bytes = buffer.map_readable()?;
        let samples = bytes.chunks_exact(size_of::<f32>());
        let skipped = to_skip.min(samples.len());
        to_skip -= skipped;
        for bytes in samples.skip(skipped).take(left) {
            let sample = f32::from_le_bytes(bytes.try_into().expect("four bytes"));
            // The conversion saturates.
            block[filled] = (f64::from(sample) * source.gain * 32_768.0).round() as i16;
            filled += 1;
            decoded += 1;
            if filled == BLOCK_SAMPLES {
                if blocks.blocking_send(block).is_err() {
                    return Ok(());
                }
                filled = 0;
            }
        }
        left = left.saturating_sub(bytes.len() / size_of::<f32>() - skipped);
    }
    length.store((decoded / CHANNELS) as u64, Ordering::Relaxed);
    if filled > 0 {
        block[filled..].fill(0);
        let _ = blocks.blocking_send(block);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::samples_in_ms;
    use crate::streamer::testsupport::write_samples;

    fn read(source: ClipSource) -> (Vec<i16>, u64) {
        let (blocks, mut receiver) = mpsc::channel(DECODED_BLOCKS);
        let length = AtomicU64::new(frames(source.length));
        run(source, &blocks, &length).unwrap();
        drop(blocks);
        let mut left = Vec::new();
        while let Some(block) = receiver.blocking_recv() {
            left.extend(block.chunks_exact(CHANNELS).map(|frame| {
                assert_eq!(frame[0], frame[1]);
                frame[0]
            }));
        }
        (left, length.into_inner())
    }

    #[test]
    fn a_clip_is_cut_and_leveled_to_the_sample() {
        let file = tempfile::NamedTempFile::new().unwrap();
        write_samples(file.path(), (0..44_100).map(|frame| (frame / 10) as i16));
        let source = ClipSource {
            path: file.path().into(),
            start: Duration::from_millis(100),
            length: Duration::from_millis(310),
            gain: 2.0,
        };
        let (samples, length) = read(source.clone());
        let count = samples_in_ms(310) / CHANNELS;
        assert_eq!(length as usize, count);
        assert_eq!(samples.len() % (BLOCK_SAMPLES / CHANNELS), 0);
        for (index, sample) in samples.iter().enumerate() {
            let expected = if index < count { (4_410 + index as i32) / 10 * 2 } else { 0 };
            assert!(
                (i32::from(*sample) - expected).abs() <= 1,
                "{index}: {sample} instead of {expected}"
            );
        }

        // The file is shorter than expected, and too loud for the gain.
        let (samples, length) = read(ClipSource {
            length: Duration::from_secs(5),
            gain: 1_000.0,
            ..source
        });
        assert_eq!(length, 44_100 - 4_410);
        assert_eq!(samples[1_000], i16::MAX);
    }

    #[test]
    fn a_broken_file_never_starts() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"not audio at all").unwrap();
        let (blocks, mut receiver) = mpsc::channel(DECODED_BLOCKS);
        let source = ClipSource {
            path: file.path().into(),
            start: Duration::ZERO,
            length: Duration::from_secs(1),
            gain: 1.0,
        };
        assert!(run(source, &blocks, &AtomicU64::new(44_100)).is_err());
        drop(blocks);
        assert!(receiver.blocking_recv().is_none());
    }
}
