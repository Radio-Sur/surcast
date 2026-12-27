//! Turns the PCM program into an encoded byte stream.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use tokio::sync::mpsc;

use super::format::{AudioFormat, Container, EncoderSpec};
use super::{PcmBlock, CHANNELS, SAMPLE_RATE};

/// PCM waiting for the encoder plus encoded data waiting for the consumer,
/// each in this many seconds at most. Reaching it means the consumer is stuck.
const MAX_BACKLOG_SECONDS: u64 = 10;
const MAX_PCM: u64 = SAMPLE_RATE as u64 * CHANNELS as u64 * 2 * MAX_BACKLOG_SECONDS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncoderError {
    Unavailable(String),
    Failed(String),
    /// The consumer does not keep up.
    Overflow,
}

impl std::fmt::Display for EncoderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(message) => write!(f, "encoder unavailable: {message}"),
            Self::Failed(message) => write!(f, "encoder failed: {message}"),
            Self::Overflow => write!(f, "encoded audio is not consumed fast enough"),
        }
    }
}

impl std::error::Error for EncoderError {}

type Output = mpsc::UnboundedSender<Result<Bytes, EncoderError>>;

struct Running {
    pipeline: gst::Pipeline,
    pending_bytes: Arc<AtomicUsize>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// The input half. Dropping it ends the stream: audio already pushed is still
/// encoded and delivered, then [`EncodedStream::next`] returns `None`.
pub struct Encoder {
    source: AppSrc,
    frames: u64,
    max_pending_bytes: usize,
    running: Arc<Running>,
}

pub struct EncodedStream {
    output: mpsc::UnboundedReceiver<Result<Bytes, EncoderError>>,
    running: Arc<Running>,
}

impl Encoder {
    pub fn start(spec: EncoderSpec) -> Result<(Self, EncodedStream), EncoderError> {
        gst::init().map_err(|error| EncoderError::Unavailable(error.to_string()))?;
        let input = format!("audio/x-raw,format=S16LE,layout=interleaved,rate={SAMPLE_RATE},channels={CHANNELS}");
        let description = format!(
            "appsrc name=source format=time is-live=false caps={input} \
             ! audioconvert ! audioresample ! audio/x-raw,rate={},channels={} ! audioconvert ! {} \
             ! appsink name=sink sync=false async=false",
            spec.sample_rate,
            spec.channels,
            elements(spec),
        );
        let pipeline = gst::parse::launch(&description)
            .map_err(|error| EncoderError::Unavailable(error.to_string()))?
            .downcast::<gst::Pipeline>()
            .expect("several elements always parse into a pipeline");
        let source = pipeline
            .by_name("source")
            .and_then(|element| element.downcast::<AppSrc>().ok())
            .expect("named in the description");
        let sink = pipeline
            .by_name("sink")
            .and_then(|element| element.downcast::<AppSink>().ok())
            .expect("named in the description");
        // Bounded by `push` instead, which can report the overflow.
        source.set_max_bytes(0);

        let running = Arc::new(Running {
            pipeline,
            pending_bytes: Arc::default(),
        });
        let (sender, output) = mpsc::unbounded_channel();
        connect(&running, &sink, sender);
        running
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(|error| EncoderError::Unavailable(error.to_string()))?;

        let bytes_per_second = match spec.format {
            AudioFormat::Flac => SAMPLE_RATE as usize * CHANNELS * 2,
            _ => spec.bitrate_kbps as usize * 125,
        };
        Ok((
            Self {
                source,
                frames: 0,
                max_pending_bytes: bytes_per_second * MAX_BACKLOG_SECONDS as usize,
                running: running.clone(),
            },
            EncodedStream { output, running },
        ))
    }

    /// Queues one block. Never blocks.
    pub fn push(&mut self, block: &PcmBlock) -> Result<(), EncoderError> {
        if self.source.current_level_bytes() > MAX_PCM || self.running.pending_bytes.load(Ordering::Relaxed) > self.max_pending_bytes {
            return Err(EncoderError::Overflow);
        }
        // Copies the header only; the samples stay shared between encoders.
        let mut buffer = block.copy();
        let frames = (block.size() / (CHANNELS * 2)) as u64;
        let time = |frames: u64| gst::ClockTime::from_nseconds(frames * 1_000_000_000 / u64::from(SAMPLE_RATE));
        {
            let header = buffer.make_mut();
            header.set_pts(time(self.frames));
            header.set_duration(time(self.frames + frames) - time(self.frames));
        }
        self.frames += frames;
        self.source
            .push_buffer(buffer)
            .map(|_| ())
            .map_err(|error| EncoderError::Failed(error.to_string()))
    }

    /// Whether half of what [`Self::push`] accepts is waiting already.
    pub fn is_behind(&self) -> bool {
        self.source.current_level_bytes() > MAX_PCM / 2 || self.running.pending_bytes.load(Ordering::Relaxed) > self.max_pending_bytes / 2
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.source.end_of_stream();
    }
}

impl EncodedStream {
    /// The next piece of the stream. `None` once everything was delivered.
    pub async fn next(&mut self) -> Option<Result<Bytes, EncoderError>> {
        let item = self.output.recv().await;
        if let Some(Ok(bytes)) = &item {
            self.running.pending_bytes.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
        item
    }
}

fn elements(spec: EncoderSpec) -> String {
    let bitrate = spec.bitrate_kbps;
    let bits = u64::from(bitrate) * 1000;
    match (spec.format, spec.container) {
        // Without the caps, LAME lowers the sample rate at low bitrates.
        (AudioFormat::Mp3, _) => format!(
            "lamemp3enc target=bitrate cbr=true bitrate={bitrate} ! audio/mpeg,rate={} ! mpegaudioparse",
            spec.sample_rate
        ),
        (AudioFormat::Aac, _) => {
            format!("avenc_aac bitrate={bits} ! aacparse ! audio/mpeg,mpegversion=4,stream-format=adts")
        }
        // `bitrate` ends at 250 kbit/s and ignores anything above. These are
        // the quality levels with the nominal bitrate wanted.
        (AudioFormat::Vorbis, _) if bitrate == 256 => "vorbisenc quality=0.8 ! oggmux".to_owned(),
        (AudioFormat::Vorbis, _) if bitrate == 320 => "vorbisenc quality=0.9 ! oggmux".to_owned(),
        (AudioFormat::Vorbis, _) => format!("vorbisenc bitrate={bits} ! oggmux"),
        (AudioFormat::Opus, _) => format!("opusenc bitrate={bits} ! oggmux"),
        (AudioFormat::Flac, Container::Stream) => "flacenc ! oggmux".to_owned(),
        (AudioFormat::Flac, Container::File) => "flacenc".to_owned(),
    }
}

fn connect(running: &Arc<Running>, sink: &AppSink, sender: Output) {
    // Taken at the end of the stream, which closes the channel.
    let sender = Arc::new(Mutex::new(Some(sender)));
    let send = {
        let sender = sender.clone();
        move |item| {
            let guard = sender.lock().unwrap_or_else(|error| error.into_inner());
            guard.as_ref().is_some_and(|sender| sender.send(item).is_ok())
        }
    };
    // Only the counter: the pipeline owns the callbacks, and must not be
    // stopped by one of its own threads.
    let pending_bytes = running.pending_bytes.clone();
    let deliver = send.clone();
    let close = sender.clone();
    sink.set_callbacks(
        AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let Some(map) = sample.buffer().and_then(|buffer| buffer.map_readable().ok()) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                if map.is_empty() {
                    return Ok(gst::FlowSuccess::Ok);
                }
                pending_bytes.fetch_add(map.len(), Ordering::Relaxed);
                if deliver(Ok(Bytes::copy_from_slice(&map))) {
                    Ok(gst::FlowSuccess::Ok)
                } else {
                    Err(gst::FlowError::Eos)
                }
            })
            .eos(move |_| {
                close.lock().unwrap_or_else(|error| error.into_inner()).take();
            })
            .build(),
    );
    if let Some(bus) = running.pipeline.bus() {
        bus.set_sync_handler(move |_, message| {
            if let gst::MessageView::Error(error) = message.view() {
                send(Err(EncoderError::Failed(error.error().to_string())));
                sender.lock().unwrap_or_else(|error| error.into_inner()).take();
            }
            gst::BusSyncReply::Drop
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::BLOCK_SAMPLES;

    fn tone(phase: &mut f64) -> PcmBlock {
        let mut samples = Vec::with_capacity(BLOCK_SAMPLES * 2);
        for _ in 0..BLOCK_SAMPLES / CHANNELS {
            let value = ((*phase).sin() * 12_000.0) as i16;
            *phase += 440.0 * std::f64::consts::TAU / f64::from(SAMPLE_RATE);
            for _ in 0..CHANNELS {
                samples.extend_from_slice(&value.to_le_bytes());
            }
        }
        gst::init().unwrap();
        gst::Buffer::from_slice(samples)
    }

    async fn encode(spec: EncoderSpec, blocks: usize) -> Vec<u8> {
        let (mut encoder, mut stream) = Encoder::start(spec).unwrap_or_else(|error| panic!("{spec:?}: {error}"));
        let mut phase = 0.0;
        for _ in 0..blocks {
            encoder.push(&tone(&mut phase)).unwrap();
        }
        drop(encoder);
        let mut bytes = Vec::new();
        while let Some(chunk) = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next())
            .await
            .unwrap_or_else(|_| panic!("{spec:?}: the stream did not end"))
        {
            bytes.extend_from_slice(&chunk.unwrap_or_else(|error| panic!("{spec:?}: {error}")));
        }
        bytes
    }

    struct Decoded {
        seconds: f64,
        /// `rate,channels`
        layout: String,
    }

    fn decode(bytes: &[u8], extension: &str) -> Decoded {
        let file = tempfile::Builder::new().suffix(&format!(".{extension}")).tempfile().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        let run = |program: &str, before: &[&str], after: &[&str]| {
            std::process::Command::new(program)
                .args(["-v", "error"])
                .args(before)
                .arg(file.path())
                .args(after)
                .output()
                .unwrap()
                .stdout
        };
        let pcm = run("ffmpeg", &["-i"], &["-f", "s16le", "-ar", "8000", "-ac", "1", "-"]);
        let layout = run("ffprobe", &["-show_entries", "stream=sample_rate,channels", "-of", "csv=p=0"], &[]);
        Decoded {
            seconds: pcm.len() as f64 / 2.0 / 8000.0,
            layout: String::from_utf8(layout).unwrap().trim().to_owned(),
        }
    }

    /// Everything offered to the user must really start and decode.
    #[tokio::test]
    async fn every_offered_combination_produces_playable_audio() {
        for format in AudioFormat::ALL {
            let bitrates = if format.bitrates().is_empty() {
                &[0][..]
            } else {
                format.bitrates()
            };
            for &bitrate_kbps in bitrates {
                for &sample_rate in format.sample_rates() {
                    for channels in [1, 2] {
                        let spec = EncoderSpec {
                            format,
                            container: Container::Stream,
                            bitrate_kbps,
                            sample_rate,
                            channels,
                        };
                        spec.validate().unwrap();
                        let Decoded { seconds, layout } = decode(&encode(spec, 50).await, format.extension());
                        assert!((0.9..1.2).contains(&seconds), "{spec:?} decoded to {seconds} s");
                        assert_eq!(layout, format!("{sample_rate},{channels}"), "{spec:?}");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn vorbis_has_the_bitrate_that_was_asked_for() {
        for &bitrate_kbps in AudioFormat::Vorbis.bitrates() {
            let spec = EncoderSpec {
                format: AudioFormat::Vorbis,
                container: Container::Stream,
                bitrate_kbps,
                sample_rate: 44_100,
                channels: 2,
            };
            let bytes = encode(spec, 5).await;
            // Magic, version, channels, rate and maximum come before it.
            let header = bytes.windows(7).position(|window| window == b"\x01vorbis").unwrap();
            let nominal = u32::from_le_bytes(bytes[header + 20..header + 24].try_into().unwrap());
            assert_eq!(nominal, bitrate_kbps * 1000);
        }
    }

    #[tokio::test]
    async fn a_recording_is_a_native_file() {
        let spec = EncoderSpec {
            format: AudioFormat::Flac,
            container: Container::File,
            bitrate_kbps: 0,
            sample_rate: 44_100,
            channels: 2,
        };
        assert!(encode(spec, 10).await.starts_with(b"fLaC"));
    }

    #[tokio::test]
    async fn a_stuck_consumer_is_reported_instead_of_filling_memory() {
        let spec = EncoderSpec {
            format: AudioFormat::Mp3,
            container: Container::Stream,
            bitrate_kbps: 128,
            sample_rate: 44_100,
            channels: 2,
        };
        let (mut encoder, _stream) = Encoder::start(spec).unwrap();
        let mut phase = 0.0;
        let result = (0..5_000).try_for_each(|_| {
            std::thread::sleep(std::time::Duration::from_micros(100));
            encoder.push(&tone(&mut phase))
        });
        assert_eq!(result, Err(EncoderError::Overflow));
    }

    #[test]
    fn unsupported_parameters_are_refused() {
        let spec = EncoderSpec {
            format: AudioFormat::Opus,
            container: Container::Stream,
            bitrate_kbps: 96,
            sample_rate: 44_100,
            channels: 2,
        };
        assert_eq!(spec.validate().unwrap_err().code(), "AUDIO_FORMAT_UNSUPPORTED");
    }
}
