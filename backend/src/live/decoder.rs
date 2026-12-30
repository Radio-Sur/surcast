//! Decodes what DJ software sends into program samples.
//!
//! Every connection has a pipeline of its own, so a broken stream cannot
//! disturb the station.

use std::sync::Arc;

use futures::StreamExt;
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::{app_sink::AppSinkStream, AppSink, AppSrc, AppSrcCallbacks};
use tokio::sync::Notify;

use crate::broadcast::{PcmBlock, CHANNELS, SAMPLE_RATE};

/// Encoded audio waiting for the decoder. When it is full the socket is not
/// read, which slows the sender down.
const MAX_QUEUED_BYTES: u64 = 32 * 1024;
/// Decoded buffers waiting for the session, a few hundred milliseconds.
const MAX_DECODED_BUFFERS: u32 = 16;

/// What decodebin may take apart. It also knows playlists and adaptive
/// streaming, which would let a DJ make the server fetch any URL.
const ACCEPTED: [&str; 9] = [
    "application/ogg",
    "audio/ogg",
    "application/x-id3",
    "application/x-apetag",
    "audio/mpeg",
    "audio/x-flac",
    "audio/x-opus",
    "audio/x-vorbis",
    "audio/x-raw",
];

#[derive(Debug)]
pub(super) enum Decoded {
    Audio(PcmBlock),
    /// "Artist - Title" from the tags inside the stream.
    Title(String),
}

struct Running(gst::Pipeline);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}

/// Takes the encoded stream.
pub(super) struct DecoderInput {
    source: AppSrc,
    drained: Arc<Notify>,
    _running: Arc<Running>,
}

/// Gives the decoded audio.
pub(super) struct DecodedStream {
    samples: AppSinkStream,
    messages: gst::bus::BusStream,
    _running: Arc<Running>,
}

pub(super) fn start() -> Result<(DecoderInput, DecodedStream), String> {
    let error = |error: &dyn std::fmt::Display| format!("decoder unavailable: {error}");
    gst::init().map_err(|cause| error(&cause))?;
    let output = format!("audio/x-raw,format=S16LE,layout=interleaved,rate={SAMPLE_RATE},channels={CHANNELS}");
    let pipeline = gst::parse::launch(&format!(
        "appsrc name=source format=bytes is-live=false ! decodebin name=decode \
         audioconvert name=convert ! audioresample ! {output} \
         ! appsink name=sink sync=false async=false max-buffers={MAX_DECODED_BUFFERS}"
    ))
    .map_err(|cause| error(&cause))?
    .downcast::<gst::Pipeline>()
    .expect("several elements always parse into a pipeline");
    let element = |name: &str| pipeline.by_name(name).expect("named in the description");
    let source = element("source").downcast::<AppSrc>().expect("an appsrc");
    let sink = element("sink").downcast::<AppSink>().expect("an appsink");
    connect_decoder(&element("decode"), &element("convert"));

    let drained = Arc::new(Notify::new());
    source.set_callbacks(
        AppSrcCallbacks::builder()
            .need_data({
                let drained = drained.clone();
                move |_, _| drained.notify_one()
            })
            .build(),
    );
    let samples = sink.stream();
    let messages = pipeline.bus().expect("a pipeline has a bus").stream();
    let running = Arc::new(Running(pipeline));
    running.0.set_state(gst::State::Playing).map_err(|cause| error(&cause))?;
    Ok((
        DecoderInput {
            source,
            drained,
            _running: running.clone(),
        },
        DecodedStream {
            samples,
            messages,
            _running: running,
        },
    ))
}

fn connect_decoder(decode: &gst::Element, convert: &gst::Element) {
    decode.connect("autoplug-continue", false, |values| {
        let caps = values[2].get::<gst::Caps>().expect("the third argument is the caps");
        let accepted = caps
            .structure(0)
            .is_some_and(|structure| ACCEPTED.contains(&structure.name().as_str()));
        Some(accepted.to_value())
    });
    let target = convert.static_pad("sink").expect("audioconvert has a sink pad");
    let input = target.clone();
    decode.connect_pad_added(move |_, pad| {
        let audio = pad
            .current_caps()
            .is_some_and(|caps| caps.structure(0).is_some_and(|structure| structure.name() == "audio/x-raw"));
        if !audio {
            return;
        }
        // An Ogg stream starts over with every title.
        if let Some(previous) = input.peer() {
            let _ = previous.unlink(&input);
        }
        let _ = pad.link(&input);
    });
    decode.connect_no_more_pads(move |decode| {
        if !target.is_linked() {
            gst::element_error!(
                decode,
                gst::StreamError::WrongType,
                ("the stream contains no MP3, AAC, Ogg or FLAC audio")
            );
        }
    });
}

impl DecoderInput {
    /// Waits while the decoder is busy. Fails once it stopped; the reason
    /// comes from [`DecodedStream::next`].
    pub async fn push(&self, data: Vec<u8>) -> Result<(), DecoderStopped> {
        while self.source.current_level_bytes() >= MAX_QUEUED_BYTES {
            self.drained.notified().await;
        }
        self.source
            .push_buffer(gst::Buffer::from_slice(data))
            .map(|_| ())
            .map_err(|_| DecoderStopped)
    }

    /// Everything pushed so far is still decoded, then the stream ends.
    pub fn finish(&self) {
        let _ = self.source.end_of_stream();
    }
}

#[derive(Debug)]
pub(super) struct DecoderStopped;

impl DecodedStream {
    /// `None` at the end of the stream. After an error nothing follows.
    pub async fn next(&mut self) -> Option<Result<Decoded, String>> {
        loop {
            tokio::select! {
                biased;
                Some(message) = self.messages.next() => match message.view() {
                    gst::MessageView::Error(error) => return Some(Err(error.error().to_string())),
                    gst::MessageView::Tag(tag) => {
                        if let Some(title) = title(&tag.tags()) {
                            return Some(Ok(Decoded::Title(title)));
                        }
                    }
                    _ => {}
                },
                sample = self.samples.next() => {
                    let sample = sample?;
                    if let Some(buffer) = sample.buffer_owned() {
                        return Some(Ok(Decoded::Audio(buffer)));
                    }
                }
            }
        }
    }
}

fn title(tags: &gst::TagList) -> Option<String> {
    let title = tags.get::<gst::tags::Title>()?;
    let artist = tags.get::<gst::tags::Artist>();
    Some(super::format_title(artist.as_ref().map_or("", |artist| artist.get()), title.get()))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::live::testsupport::encode;

    #[derive(Default, Debug)]
    struct Outcome {
        seconds: f64,
        peak: i16,
        titles: Vec<String>,
        error: Option<String>,
    }

    async fn collect(mut stream: DecodedStream) -> Outcome {
        let mut outcome = Outcome::default();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
            match next.expect("the decoder neither ended nor failed") {
                Some(Ok(Decoded::Audio(buffer))) => {
                    let map = buffer.map_readable().unwrap();
                    outcome.seconds += map.len() as f64 / 4.0 / 44_100.0;
                    let peak = map
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|sample| i16::from_le_bytes(*sample).saturating_abs());
                    outcome.peak = outcome.peak.max(peak.max().unwrap_or(0));
                }
                Some(Ok(Decoded::Title(title))) => outcome.titles.push(title),
                Some(Err(error)) => {
                    outcome.error = Some(error);
                    return outcome;
                }
                None => return outcome,
            }
        }
    }

    async fn decode(data: &[u8]) -> Outcome {
        let (input, stream) = start().unwrap();
        let feed = async {
            for chunk in data.chunks(1000) {
                if input.push(chunk.to_vec()).await.is_err() {
                    return;
                }
            }
            input.finish();
        };
        // After an error nobody empties the queue any more.
        tokio::pin!(feed);
        let collect = collect(stream);
        tokio::pin!(collect);
        tokio::select! {
            outcome = &mut collect => outcome,
            () = &mut feed => collect.await,
        }
    }

    #[tokio::test]
    async fn every_format_of_dj_software_is_decoded_to_the_end() {
        for args in [
            &["-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"][..],
            &["-c:a", "libmp3lame", "-ar", "48000", "-ac", "1", "-f", "mp3"],
            &["-c:a", "aac", "-b:a", "128k", "-f", "adts"],
            &["-c:a", "libvorbis", "-f", "ogg"],
            &["-c:a", "libopus", "-ar", "48000", "-f", "ogg"],
            &["-c:a", "flac", "-f", "ogg"],
            &["-c:a", "flac", "-f", "flac"],
        ] {
            let outcome = decode(&encode(3.0, args)).await;
            assert_eq!(outcome.error, None, "{args:?}");
            assert!((2.9..3.2).contains(&outcome.seconds), "{args:?}: {} s", outcome.seconds);
            assert!(outcome.peak > 1000, "{args:?} is silent");
        }
    }

    /// BUTT and others start a new logical stream for every title.
    #[tokio::test]
    async fn a_chained_ogg_stream_continues_with_the_next_title() {
        for codec in ["libvorbis", "libopus", "flac"] {
            let part = |title: &str| {
                encode(
                    2.0,
                    &[
                        "-c:a",
                        codec,
                        "-ar",
                        "48000",
                        "-metadata",
                        "artist=Zażółć",
                        "-metadata",
                        &format!("title={title}"),
                        "-f",
                        "ogg",
                    ],
                )
            };
            let mut data = part("One");
            data.extend(part("Two"));
            data.extend(part("Three"));
            let outcome = decode(&data).await;
            assert_eq!(outcome.error, None, "{codec}");
            assert!((5.8..6.3).contains(&outcome.seconds), "{codec}: {} s", outcome.seconds);
            let mut titles = outcome.titles;
            titles.dedup();
            assert_eq!(titles, ["Zażółć - One", "Zażółć - Two", "Zażółć - Three"], "{codec}");
        }
    }

    #[tokio::test]
    async fn joining_in_the_middle_of_an_mp3_frame_works() {
        let data = encode(3.0, &["-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"]);
        let outcome = decode(&data[5_555..]).await;
        assert_eq!(outcome.error, None);
        assert!(outcome.seconds > 2.4, "{} s", outcome.seconds);
    }

    #[tokio::test]
    async fn anything_else_is_an_error() {
        let playlist = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\nhttp://127.0.0.1:1/secret.ts\n".repeat(20);
        let video = encode(
            1.0,
            &["-f", "lavfi", "-i", "testsrc=d=1", "-map", "1", "-c:v", "libtheora", "-f", "ogg"],
        );
        let noise: Vec<u8> = (0..400_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 & 0x7f)
            .collect();
        for (name, data) in [
            ("playlist", playlist),
            ("video", video),
            ("noise", noise),
            ("text", b"hello ".repeat(5000)),
        ] {
            let outcome = decode(&data).await;
            assert!(outcome.error.is_some(), "{name}: {outcome:?}");
            assert_eq!(outcome.seconds, 0.0, "{name}");
        }
    }

    /// Fed at real-time pace, audio must come out soon, not after some large
    /// internal buffer has filled.
    #[tokio::test]
    async fn a_live_stream_is_decoded_with_little_delay() {
        for args in [
            &["-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3"][..],
            &["-c:a", "aac", "-b:a", "128k", "-f", "adts"],
            &["-c:a", "libopus", "-b:a", "128k", "-page_duration", "20000", "-f", "ogg"],
        ] {
            let data = encode(4.0, args);
            let per_tick = data.len() / 200;
            let (input, mut stream) = start().unwrap();
            let began = Instant::now();
            let feed = async {
                let mut ticks = tokio::time::interval(Duration::from_millis(20));
                for chunk in data.chunks(per_tick) {
                    ticks.tick().await;
                    input.push(chunk.to_vec()).await.unwrap();
                }
                std::future::pending::<()>().await;
            };
            let listen = async {
                let mut heard = 0.0;
                let mut worst: f64 = 0.0;
                while heard < 3.0 {
                    if let Decoded::Audio(buffer) = stream.next().await.unwrap().unwrap() {
                        heard += buffer.size() as f64 / 4.0 / 44_100.0;
                        worst = worst.max(began.elapsed().as_secs_f64() - heard);
                    }
                }
                worst
            };
            let delay = tokio::select! {
                () = feed => unreachable!(),
                delay = listen => delay,
            };
            assert!(delay < 1.0, "{args:?}: {delay} s behind");
        }
    }
}
