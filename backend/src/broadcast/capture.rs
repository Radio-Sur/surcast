//! The program in labelled pieces, for recordings of shows: what is heard, and
//! the audio with and without the clips that do not belong in a recording.
//!
//! The mixer notes the pieces of each block in [`Parts`]; [`Tap`] hands them
//! over to a reader who may be slow, without ever waiting for it.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use super::processing::Samples;
use super::{pcm_block, PcmBlock, BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};

/// Pieces that wait for the reader, about 10 s.
const QUEUED_PIECES: usize = 500;

/// What is heard, whatever clips lie over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// A row of the queue that takes a turn: from where it begins to where the
    /// next one begins, a wait for a bridge included.
    Item(Uuid),
    /// A DJ, by broadcast: from their first sample to their last.
    Live(Uuid),
    /// A pause, an empty queue, an emergency song, a DJ whose signal is
    /// missing, or a playout that delivers too late.
    Nothing,
}

#[derive(Debug)]
pub(crate) struct Piece {
    /// When its first frame was rendered, or would have been if the station had
    /// not stopped.
    pub at: DateTime<Utc>,
    pub source: Source,
    /// Frames dropped right before it, because the reader was behind.
    pub missed_frames: u64,
    /// Always `None` while nobody wants audio, and for `Nothing`.
    pub audio: Option<PieceAudio>,
}

/// At most one block (20 ms), interleaved, before Stereo Tool.
#[derive(Debug)]
pub(crate) struct PieceAudio {
    pub full: PcmBlock,
    /// `None`: this piece is cut out of a clean recording.
    pub clean: Option<PcmBlock>,
}

/// Frames in a row that are treated alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Part {
    pub source: Source,
    /// Whether they belong in a clean recording.
    pub is_clean: bool,
    pub frames: usize,
}

/// Where the mixer writes the audio of some frames.
pub(super) struct Audio<'a> {
    pub full: &'a mut [i16],
    /// Means nothing where a part is not clean.
    pub clean: &'a mut [i16],
}

/// What the mixer notes about one block.
pub(super) struct Parts {
    /// Whether the audio is wanted.
    has_audio: bool,
    full: Samples,
    clean: Samples,
    list: Vec<Part>,
}

impl Parts {
    pub fn new() -> Self {
        Self {
            has_audio: false,
            full: [0; BLOCK_SAMPLES],
            clean: [0; BLOCK_SAMPLES],
            list: Vec::with_capacity(8),
        }
    }

    /// Begins the next block.
    pub fn begin(&mut self, has_audio: bool) {
        self.has_audio = has_audio;
        self.list.clear();
    }

    /// `None` when nobody wants the audio.
    pub fn audio(&mut self, samples: Range<usize>) -> Option<Audio<'_>> {
        if !self.has_audio {
            return None;
        }
        Some(Audio {
            full: &mut self.full[samples.clone()],
            clean: &mut self.clean[samples],
        })
    }

    pub fn push(&mut self, part: Part) {
        if part.frames == 0 {
            return;
        }
        match self.list.last_mut() {
            Some(last) if last.source == part.source && last.is_clean == part.is_clean => last.frames += part.frames,
            _ => self.list.push(part),
        }
    }
}

/// The audio thread's end; never blocks.
pub(crate) struct Tap {
    pieces: mpsc::Sender<Piece>,
    wants_audio: Arc<AtomicBool>,
    /// The source that the reader knows of for certain.
    reported: Option<Source>,
    missed_frames: u64,
    rest: oneshot::Sender<Rest>,
}

/// The reader's end. The stream ends with the engine.
pub(crate) struct Pieces {
    pieces: mpsc::Receiver<Piece>,
    wants_audio: Arc<AtomicBool>,
    /// Arrives before the stream of `pieces` ends, if at all.
    ending: oneshot::Receiver<Rest>,
    rest: Option<Rest>,
}

/// What nobody heard of the DJ who was on air when the station stopped. Does
/// not wait in the queue, which may be shorter.
struct Rest {
    dj: Uuid,
    samples: VecDeque<i16>,
    at: DateTime<Utc>,
    missed_frames: u64,
}

impl Rest {
    fn next(&mut self) -> Option<Piece> {
        let count = self.samples.len().min(BLOCK_SAMPLES);
        if count == 0 {
            return None;
        }
        let mut block: Samples = [0; BLOCK_SAMPLES];
        for (target, sample) in block.iter_mut().zip(self.samples.drain(..count)) {
            *target = sample;
        }
        let full = pcm_block(&block[..count]);
        let at = self.at;
        self.at += TimeDelta::microseconds((count / CHANNELS) as i64 * 1_000_000 / i64::from(SAMPLE_RATE));
        Some(Piece {
            at,
            source: Source::Live(self.dj),
            missed_frames: std::mem::take(&mut self.missed_frames),
            audio: Some(PieceAudio {
                clean: Some(full.clone()),
                full,
            }),
        })
    }
}

pub(crate) fn channel() -> (Tap, Pieces) {
    let (sender, receiver) = mpsc::channel(QUEUED_PIECES);
    let (rest, ending) = oneshot::channel();
    let wants_audio = Arc::new(AtomicBool::new(false));
    let tap = Tap {
        pieces: sender,
        wants_audio: wants_audio.clone(),
        reported: None,
        missed_frames: 0,
        rest,
    };
    let pieces = Pieces {
        pieces: receiver,
        wants_audio,
        ending,
        rest: None,
    };
    (tap, pieces)
}

impl Pieces {
    pub async fn next(&mut self) -> Option<Piece> {
        if let Some(piece) = self.pieces.recv().await {
            return Some(piece);
        }
        if self.rest.is_none() {
            self.rest = self.ending.try_recv().ok();
        }
        self.rest.as_mut()?.next()
    }

    /// Without it only changes of the source are reported, one piece each.
    pub fn want_audio(&self, wanted: bool) {
        self.wants_audio.store(wanted, Ordering::Relaxed);
    }
}

impl Tap {
    pub(super) fn wants_audio(&self) -> bool {
        self.wants_audio.load(Ordering::Relaxed) && !self.pieces.is_closed()
    }

    /// Hands over the block that was rendered `at` this time. What the reader
    /// has no room for is dropped.
    pub(super) fn push(&mut self, parts: &Parts, at: DateTime<Utc>) {
        let mut from = 0;
        for part in &parts.list {
            let samples = from * CHANNELS..(from + part.frames) * CHANNELS;
            let at = at + TimeDelta::microseconds(from as i64 * 1_000_000 / i64::from(SAMPLE_RATE));
            from += part.frames;
            if !parts.has_audio && self.reported == Some(part.source) {
                continue;
            }
            // Reserved first, so nothing is copied for a reader who is behind.
            let permit = match self.pieces.try_reserve() {
                Ok(permit) => permit,
                Err(mpsc::error::TrySendError::Full(())) => {
                    self.missed_frames += part.frames as u64;
                    // Whatever is heard next is told, changed or not.
                    self.reported = None;
                    continue;
                }
                Err(mpsc::error::TrySendError::Closed(())) => return,
            };
            let has_audio = parts.has_audio && part.source != Source::Nothing;
            permit.send(Piece {
                at,
                source: part.source,
                missed_frames: std::mem::take(&mut self.missed_frames),
                audio: has_audio.then(|| PieceAudio {
                    full: pcm_block(&parts.full[samples.clone()]),
                    clean: part.is_clean.then(|| pcm_block(&parts.clean[samples])),
                }),
            });
            self.reported = Some(part.source);
        }
    }

    /// The station stops `at` this time. Hands over what is left of the DJ on
    /// air, all at once and however far the reader is behind.
    pub(super) fn finish(self, dj: Uuid, samples: VecDeque<i16>, at: DateTime<Utc>) {
        if self.wants_audio() {
            let _ = self.rest.send(Rest {
                dj,
                samples,
                at,
                missed_frames: self.missed_frames,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;

    use super::super::deck::DeckClip;
    use super::super::emergency::EmergencyTrack;
    use super::super::mixer::{Label, LiveTransition, MixerEvent, PcmSource, ProgramMixer};
    use super::super::overlay::{Clip, Cue, Overlay, Place, DECODED_BLOCKS, FADE};
    use super::super::BLOCK_FRAMES;
    use super::*;

    /// An item of the playout, in frames.
    #[derive(Clone, Copy)]
    struct Item {
        id: Uuid,
        keep: bool,
        start: usize,
        over: usize,
    }

    /// Items whose frames are numbered through, and silence where one waits.
    struct Playout {
        items: Vec<Item>,
        level: fn(usize) -> i16,
        position: usize,
        is_open: bool,
    }

    impl Playout {
        fn current(&self) -> Option<Item> {
            self.items.iter().rfind(|item| item.start <= self.position).copied()
        }

        fn next_start(&self) -> Option<usize> {
            self.items.iter().map(|item| item.start).find(|start| *start > self.position)
        }
    }

    impl PcmSource for Playout {
        fn read(&mut self, out: &mut [i16]) -> usize {
            let mut count = 0;
            for frame in out.chunks_exact_mut(CHANNELS) {
                let Some(item) = self.current().filter(|_| self.is_open) else {
                    break;
                };
                let is_over = self.position >= item.over;
                if is_over && self.next_start().is_none() {
                    break;
                }
                frame.fill(if is_over { 0 } else { (self.level)(self.position) });
                self.position += 1;
                count += CHANNELS;
            }
            count
        }

        fn is_open(&self) -> bool {
            self.is_open
        }

        fn place(&self, id: Uuid) -> Option<Place> {
            let index = self.items.iter().position(|item| item.id == id)?;
            let item = self.items[index];
            let relative = |at: usize| at as i64 - self.position as i64;
            let end = self.items.get(index + 1).map_or(item.over, |next| next.start);
            Some(Place {
                start: relative(item.start),
                end: Some(relative(end)),
                over: Some(relative(item.over)),
            })
        }

        fn label(&mut self) -> Option<Label> {
            let item = self.current().filter(|_| self.is_open)?;
            let is_waiting = self.position >= item.over;
            let changes_at = if is_waiting {
                self.next_start()?
            } else {
                self.next_start().map_or(item.over, |next| next.min(item.over))
            };
            Some(Label {
                item: item.id,
                keep: item.keep && !is_waiting,
                is_measured: true,
                overlap: 0,
                frames: changes_at - self.position,
            })
        }
    }

    fn quiet(frame: usize) -> i16 {
        (frame % 9_973) as i16 + 1
    }

    /// Leaves no room for a voice.
    fn loud(frame: usize) -> i16 {
        32_000 - (frame % 1_009) as i16
    }

    fn voice(frame: usize) -> i16 {
        -((frame % 7_919) as i16) - 1
    }

    /// Both channels of these frames.
    fn stereo(level: fn(usize) -> i16, frames: Range<usize>) -> Vec<i16> {
        frames.flat_map(|frame| [level(frame); CHANNELS]).collect()
    }

    fn clip(level: i16, blocks: usize) -> Clip {
        let (sender, receiver) = mpsc::channel(DECODED_BLOCKS);
        for _ in 0..blocks {
            sender.try_send([level; BLOCK_SAMPLES]).unwrap();
        }
        Clip::new(receiver, Arc::new(AtomicU64::new((blocks * BLOCK_FRAMES) as u64)))
    }

    /// A reader that joins everything it gets.
    struct Studio {
        mixer: ProgramMixer,
        playout: Playout,
        parts: Parts,
        is_recording: bool,
        events: Vec<MixerEvent>,
        /// What was on air.
        program: Vec<i16>,
        runs: Vec<Part>,
        full: Vec<i16>,
        clean: Vec<i16>,
    }

    impl Studio {
        /// Whether each item is kept, where it starts and where it is over.
        fn new(items: &[(bool, usize, usize)]) -> Self {
            let item = |&(keep, start, over): &(bool, usize, usize)| Item {
                id: Uuid::new_v4(),
                keep,
                start,
                over,
            };
            Self {
                mixer: ProgramMixer::new(),
                playout: Playout {
                    items: items.iter().map(item).collect(),
                    level: quiet,
                    position: 0,
                    is_open: true,
                },
                parts: Parts::new(),
                is_recording: true,
                events: Vec::new(),
                program: Vec::new(),
                runs: Vec::new(),
                full: Vec::new(),
                clean: Vec::new(),
            }
        }

        fn item(&self, index: usize) -> Uuid {
            self.playout.items[index].id
        }

        fn overlay(&mut self, cue: Cue, duck: f32, keep: bool, level: i16, blocks: usize) {
            self.mixer.add_overlay(Overlay {
                id: Uuid::new_v4(),
                cue,
                duck,
                keep,
                clip: clip(level, blocks),
            });
        }

        fn press(&mut self, duck: f32, keep: bool, level: i16, blocks: usize) {
            let clip = clip(level, blocks);
            self.mixer.deck.play(DeckClip { duck, keep, clip });
        }

        /// A DJ who has sent so many frames.
        fn connect(&mut self, before_ms: Option<u64>, after_ms: Option<u64>, frames: usize) -> Uuid {
            let id = Uuid::new_v4();
            let transition = LiveTransition {
                buffer: Duration::from_millis(20),
                before: before_ms.map(Duration::from_millis),
                after: after_ms.map(Duration::from_millis),
            };
            self.mixer.connect(id, transition);
            self.mixer.push(&stereo(voice, 0..frames));
            id
        }

        fn render(&mut self, frames: usize) {
            let mut out = vec![i16::MAX; frames * CHANNELS];
            for block in out.chunks_mut(BLOCK_SAMPLES) {
                self.parts.begin(self.is_recording);
                self.mixer.render(&mut self.playout, block, &mut self.parts, &mut self.events);
                let mut from = 0;
                for part in &self.parts.list {
                    let samples = from..from + part.frames * CHANNELS;
                    from = samples.end;
                    if self.is_recording && part.source != Source::Nothing {
                        self.full.extend_from_slice(&self.parts.full[samples.clone()]);
                        if part.is_clean {
                            self.clean.extend_from_slice(&self.parts.clean[samples]);
                        }
                    }
                    match self.runs.last_mut() {
                        Some(last) if (last.source, last.is_clean) == (part.source, part.is_clean) => last.frames += part.frames,
                        _ => self.runs.push(*part),
                    }
                }
                assert_eq!(from, block.len(), "every frame has a label");
            }
            self.program.extend(out);
        }
    }

    fn part(source: Source, is_clean: bool, frames: usize) -> Part {
        Part { source, is_clean, frames }
    }

    #[test]
    fn a_recording_gets_what_is_on_air_and_changes_nothing_about_it() {
        let show = |is_recording: bool| {
            let mut studio = Studio::new(&[(true, 0, 30_000), (false, 29_000, 40_000), (true, 45_000, 300_000)]);
            studio.is_recording = is_recording;
            studio.overlay(Cue::After(5_000), 0.5, false, 3_000, 20);
            let bridge = Cue::Bridge {
                item: studio.item(1),
                start: -2_000,
            };
            studio.overlay(bridge, 0.25, true, 2_500, 8);
            // The blocks of the clips and of the program do not match.
            studio.render(60_123);
            studio.press(0.5, false, 4_000, 30);
            studio.render(100_000);
            studio
        };
        let (with, without) = (show(true), show(false));
        assert!(with.program == without.program, "the recording is heard");
        assert!(with.full == with.program, "not what was on air");
        assert!(without.full.is_empty() && without.clean.is_empty());
        let labels = |studio: &Studio| studio.runs.iter().map(|run| (run.is_clean, run.frames)).collect::<Vec<_>>();
        assert_eq!(labels(&with), labels(&without));
    }

    #[test]
    fn a_clip_leaves_no_trace_unless_it_is_kept() {
        for level in [quiet, loud] {
            for keep in [false, true] {
                let mut studio = Studio::new(&[(true, 0, 500_000)]);
                studio.playout.level = level;
                // Together with a loud song this makes the limiter work.
                studio.overlay(Cue::After(20_000), 0.8, keep, 20_000, 20);
                studio.render(130_000);
                assert!(studio.full == studio.program);
                let song = stereo(level, 0..130_000);
                assert!(studio.full != song, "the clip is on air");
                assert!(studio.clean == if keep { studio.full } else { song }, "kept: {keep}");
                assert_eq!(studio.runs, [part(Source::Item(studio.playout.items[0].id), true, 130_000)]);
            }
        }
    }

    #[test]
    fn a_clip_that_is_not_kept_does_not_change_the_one_before_or_after_it() {
        const BLOCKS: usize = 10;
        const LENGTH: usize = BLOCKS * BLOCK_FRAMES;
        let render = |clips: &[(u64, bool)]| {
            let mut studio = Studio::new(&[(true, 0, 500_000)]);
            for (at, keep) in clips {
                studio.overlay(Cue::After(*at), 0.25, *keep, 3_000, BLOCKS);
            }
            studio.render(100_000);
            studio
        };
        let first = FADE as u64;
        // The second one falls due during the first, and follows it.
        let kept_first = render(&[(first, true), (first + 100, false)]);
        assert!(kept_first.clean == render(&[(first, true)]).clean);
        assert!(kept_first.clean != kept_first.full);

        let kept_last = render(&[(first, false), (first + 100, true)]);
        let song = stereo(quiet, 0..100_000);
        let begins = (FADE + LENGTH) * CHANNELS;
        assert!(kept_last.clean[..begins] == song[..begins], "the first one left a trace");
        assert!(kept_last.clean[begins] > song[begins] + 2_900, "heard from its first frame on");
        let up_again = (FADE + 2 * LENGTH + FADE) * CHANNELS;
        assert!(kept_last.clean[up_again..] == song[up_again..]);
    }

    #[test]
    fn the_wait_for_a_bridge_is_cut_out_unless_the_bridge_is_kept() {
        for keep in [false, true] {
            let mut studio = Studio::new(&[(true, 0, 40_000), (true, 60_000, 500_000)]);
            let [a, b] = [0, 1].map(|index| Source::Item(studio.item(index)));
            let bridge = Cue::Bridge {
                item: studio.item(0),
                start: -5_000,
            };
            studio.overlay(bridge, 0.5, keep, 3_000, 30);
            studio.render(100_000);
            assert!(studio.full == studio.program);
            if keep {
                assert!(studio.clean == studio.full);
                assert_eq!(studio.runs, [part(a, true, 60_000), part(b, true, 40_000)]);
            } else {
                let mut songs = stereo(quiet, 0..40_000);
                songs.extend(stereo(quiet, 60_000..100_000));
                assert!(studio.clean == songs);
                assert_eq!(studio.runs, [part(a, true, 40_000), part(a, false, 20_000), part(b, true, 40_000)]);
            }
        }
    }

    #[test]
    fn a_block_between_two_songs_is_cut_out_to_the_frame() {
        // The block and the last song begin over the end of the one before.
        let mut studio = Studio::new(&[(true, 0, 1_100), (false, 1_000, 3_050), (true, 3_000, 500_000)]);
        let [a, block, b] = [0, 1, 2].map(|index| Source::Item(studio.item(index)));
        studio.render(8_000);
        assert_eq!(studio.runs, [part(a, true, 1_000), part(block, false, 2_000), part(b, true, 5_000)]);
        let mut songs = stereo(quiet, 0..1_000);
        songs.extend(stereo(quiet, 3_000..8_000));
        assert_eq!(studio.clean, songs);
        assert_eq!(studio.full, studio.program);
    }

    #[test]
    fn a_kept_clip_over_a_block_that_is_cut_out_is_heard_alone() {
        let mut studio = Studio::new(&[(true, 0, 20_000), (false, 20_000, 80_000), (true, 80_000, 500_000)]);
        let cue = Cue::Beginning {
            item: studio.item(1),
            offset: 20_000,
            grace: None,
        };
        studio.overlay(cue, 0.5, true, 3_000, 10);
        studio.render(90_000);
        let mut expected = stereo(quiet, 0..20_000);
        expected.extend([3_000; 10 * BLOCK_SAMPLES]);
        expected.extend(stereo(quiet, 80_000..90_000));
        assert!(studio.clean == expected);
        assert!(studio.full == studio.program);
    }

    #[test]
    fn a_dj_is_recorded_as_sent_to_the_last_sample() {
        let mut studio = Studio::new(&[(true, 0, 500_000)]);
        let live = Source::Live(studio.connect(None, Some(300), 50_000));
        studio.render(10_000);
        studio.mixer.playout_held();
        studio.mixer.leave();
        studio.render(60_000);

        let song = Source::Item(studio.item(0));
        assert_eq!(studio.runs, [part(live, true, 50_000), part(song, true, 20_000)]);
        // Neither faded nor over the song that comes in underneath, which was
        // read for the length of the fade by then.
        let fade = 300 * SAMPLE_RATE as usize / 1_000;
        let mut expected = stereo(voice, 0..50_000);
        assert!(studio.program[..expected.len()] != expected, "they fade out on air");
        expected.extend(stereo(quiet, fade..fade + 20_000));
        assert!(studio.full == expected);
        assert!(studio.clean == expected);
    }

    #[test]
    fn a_jingle_of_the_deck_over_a_dj_is_in_the_clean_recording_only_when_kept() {
        for keep in [false, true] {
            let mut studio = Studio::new(&[]);
            studio.connect(None, None, 100_000);
            studio.render(5_000);
            studio.press(0.25, keep, 2_000, 50);
            studio.render(90_000);
            assert!(studio.full == studio.program);
            let dj = stereo(voice, 0..95_000);
            assert!(studio.full != dj, "the jingle is on air");
            assert!(studio.clean == if keep { studio.full } else { dj }, "kept: {keep}");
        }
    }

    #[test]
    fn a_jingle_of_the_deck_goes_on_from_a_dj_into_the_next_song() {
        let mut studio = Studio::new(&[(true, 0, 500_000)]);
        studio.connect(None, Some(300), 50_000);
        studio.render(10_000);
        studio.mixer.playout_held();
        studio.mixer.leave();
        // Without ducking, so it can be told from what is underneath.
        studio.press(1.0, true, 2_000, 200);
        studio.render(60_000);
        let fade = 300 * SAMPLE_RATE as usize / 1_000;
        let mut expected = stereo(voice, 0..50_000);
        expected.extend(stereo(quiet, fade..fade + 20_000));
        for sample in &mut expected[10_000 * CHANNELS..] {
            *sample += 2_000;
        }
        assert!(studio.full == expected);
        assert!(studio.clean == expected);
    }

    #[test]
    fn the_fade_before_a_dj_belongs_to_the_song() {
        let mut studio = Studio::new(&[(true, 0, 500_000)]);
        let live = Source::Live(studio.connect(Some(100), None, 50_000));
        studio.render(20_000);
        let fade = SAMPLE_RATE as usize / 10;
        let song = Source::Item(studio.item(0));
        assert_eq!(studio.runs, [part(song, true, fade), part(live, true, 20_000 - fade)]);
        assert!(studio.full == studio.program);
        assert!(studio.clean == studio.program);
        assert!(studio.full[(fade - 1) * CHANNELS] <= 3, "faded out");
    }

    #[test]
    fn a_dj_whose_signal_is_missing_is_nothing_until_it_is_back() {
        let mut studio = Studio::new(&[(true, 0, 500_000)]);
        let live = Source::Live(studio.connect(None, None, 1_000));
        studio.render(2_000);
        studio.mixer.push(&stereo(voice, 1_000..2_000));
        studio.render(500);
        assert_eq!(
            studio.runs,
            [part(live, true, 1_000), part(Source::Nothing, false, 1_000), part(live, true, 500)]
        );
        assert_eq!(studio.full, stereo(voice, 0..1_500));

        // The song that was interrupted is not dropped yet.
        studio.mixer.leave();
        studio.render(1_500);
        assert_eq!(studio.runs[2..], [part(live, true, 1_000), part(Source::Nothing, false, 1_000)]);
    }

    #[test]
    fn a_pause_a_skip_and_the_end_of_the_queue_change_the_label_to_the_frame() {
        let mut studio = Studio::new(&[(true, 0, 500_000)]);
        let old = Source::Item(studio.item(0));
        studio.render(100);
        studio.playout.is_open = false;
        studio.render(1_000);
        studio.playout.is_open = true;
        studio.render(500);
        // The new song begins behind what was mixed already.
        studio.playout.items.push(Item {
            id: Uuid::new_v4(),
            keep: true,
            start: 900,
            over: 2_900,
        });
        let new = Source::Item(studio.item(1));
        studio.render(5_000);
        assert_eq!(
            studio.runs,
            [
                part(old, true, 100),
                part(Source::Nothing, false, 1_000),
                part(old, true, 800),
                part(new, true, 2_000),
                part(Source::Nothing, false, 2_700)
            ]
        );
        assert_eq!(studio.clean, stereo(quiet, 0..2_900));
        assert_eq!(studio.full, studio.clean);
    }

    #[test]
    fn an_emergency_song_is_nothing_and_its_end_is_not_in_a_clean_recording() {
        let mut studio = Studio::new(&[(true, 0, 500_000)]);
        studio.playout.is_open = false;
        studio.mixer.emergency.configure(Some(Duration::from_millis(20)));
        studio.render(5_000);
        let track = EmergencyTrack {
            song_id: Uuid::new_v4(),
            title: String::new(),
            artist: String::new(),
            artists: Vec::new(),
            album: String::new(),
            duration: 0,
            has_cover: false,
        };
        assert!(
            studio.mixer.emergency.supply(Arc::new(track), clip(5_000, 100)).is_none(),
            "asked for"
        );
        studio.render(5_000);
        assert_eq!(studio.program.last(), Some(&5_000));
        assert_eq!(studio.runs, [part(Source::Nothing, false, 10_000)]);

        studio.playout.is_open = true;
        studio.render(30_000);
        assert_eq!(studio.runs[1..], [part(Source::Item(studio.item(0)), true, 30_000)]);
        assert!(studio.full[..] == studio.program[10_000 * CHANNELS..]);
        assert!(studio.clean == stereo(quiet, 0..30_000));
        assert!(studio.clean != studio.full, "it fades out on air");
    }

    /// A tap with a reader, and one block after another.
    struct Line {
        tap: Tap,
        pieces: Pieces,
        parts: Parts,
        blocks: i64,
    }

    impl Line {
        fn new() -> Self {
            gstreamer::init().unwrap();
            let (tap, pieces) = channel();
            Self {
                tap,
                pieces,
                parts: Parts::new(),
                blocks: 0,
            }
        }

        fn start_of(block: i64) -> DateTime<Utc> {
            DateTime::UNIX_EPOCH + TimeDelta::milliseconds(20 * block)
        }

        fn push(&mut self, parts: &[Part]) {
            self.parts.begin(self.tap.wants_audio());
            for part in parts {
                self.parts.push(*part);
            }
            self.tap.push(&self.parts, Self::start_of(self.blocks));
            self.blocks += 1;
        }

        fn read(&mut self) -> Vec<Piece> {
            std::iter::from_fn(|| self.pieces.pieces.try_recv().ok()).collect()
        }
    }

    fn sources(pieces: &[Piece]) -> Vec<Source> {
        pieces.iter().map(|piece| piece.source).collect()
    }

    #[test]
    fn only_changes_are_told_until_audio_is_wanted() {
        let mut line = Line::new();
        let [a, b] = [(); 2].map(|()| Source::Item(Uuid::new_v4()));
        for _ in 0..3 {
            line.push(&[part(a, true, BLOCK_FRAMES)]);
        }
        // Whether it is part of a clean recording is no change of the source.
        line.push(&[part(a, false, 441), part(b, true, BLOCK_FRAMES - 441)]);
        let pieces = line.read();
        assert_eq!(sources(&pieces), [a, b]);
        assert!(pieces.iter().all(|piece| piece.audio.is_none() && piece.missed_frames == 0));
        assert_eq!(pieces[0].at, Line::start_of(0));
        assert_eq!(pieces[1].at, Line::start_of(3) + TimeDelta::milliseconds(10));

        line.pieces.want_audio(true);
        line.push(&[part(b, true, 100), part(b, false, BLOCK_FRAMES - 100)]);
        line.push(&[part(Source::Nothing, false, BLOCK_FRAMES)]);
        let pieces = line.read();
        assert_eq!(sources(&pieces), [b, b, Source::Nothing]);
        let audio = |index: usize| pieces[index].audio.as_ref().unwrap();
        let bytes = |frames: usize| frames * CHANNELS * 2;
        assert_eq!(audio(0).full.size(), bytes(100));
        assert_eq!(audio(0).clean.as_ref().unwrap().size(), bytes(100));
        assert_eq!(audio(1).full.size(), bytes(BLOCK_FRAMES - 100));
        assert!(audio(1).clean.is_none());
        assert!(pieces[2].audio.is_none());

        line.pieces.want_audio(false);
        line.push(&[part(Source::Nothing, false, BLOCK_FRAMES)]);
        line.push(&[part(a, true, BLOCK_FRAMES)]);
        line.push(&[part(a, true, BLOCK_FRAMES)]);
        let pieces = line.read();
        assert_eq!(sources(&pieces), [a]);
        assert!(pieces[0].audio.is_none());
    }

    #[test]
    fn what_a_slow_reader_misses_is_counted_and_the_label_is_right_afterwards() {
        let mut line = Line::new();
        let [a, b] = [(); 2].map(|()| Source::Item(Uuid::new_v4()));
        line.pieces.want_audio(true);
        for _ in 0..QUEUED_PIECES + 2 {
            line.push(&[part(a, true, BLOCK_FRAMES)]);
        }
        // The change itself is dropped, too.
        line.push(&[part(a, true, 100), part(b, true, BLOCK_FRAMES - 100)]);
        let pieces = line.read();
        assert_eq!(pieces.len(), QUEUED_PIECES);
        assert!(pieces.iter().all(|piece| piece.missed_frames == 0));
        line.push(&[part(b, true, BLOCK_FRAMES)]);
        line.push(&[part(b, true, BLOCK_FRAMES)]);
        let pieces = line.read();
        assert_eq!(sources(&pieces), [b, b]);
        assert_eq!([0, 1].map(|index| pieces[index].missed_frames), [3 * BLOCK_FRAMES as u64, 0]);
    }

    #[tokio::test]
    async fn the_rest_of_a_dj_reaches_a_reader_who_is_behind() {
        for is_wanted in [true, false] {
            let mut line = Line::new();
            let dj = Uuid::new_v4();
            line.pieces.want_audio(is_wanted);
            // One more than there is room for.
            for _ in 0..=QUEUED_PIECES {
                line.push(&[part(Source::Live(dj), true, BLOCK_FRAMES)]);
            }
            // Longer than the queue, and no whole number of blocks.
            let sent = stereo(voice, 0..20 * SAMPLE_RATE as usize + 7);
            let Line {
                tap, mut pieces, blocks, ..
            } = line;
            tap.finish(dj, sent.clone().into(), Line::start_of(blocks));

            let queued = if is_wanted { QUEUED_PIECES } else { 1 };
            for _ in 0..queued {
                assert!(pieces.next().await.is_some());
            }
            let (mut full, mut clean, mut missed) = (Vec::new(), Vec::new(), Vec::new());
            while let Some(piece) = pieces.next().await {
                assert_eq!(piece.source, Source::Live(dj));
                assert_eq!(piece.at, Line::start_of(blocks + missed.len() as i64));
                missed.push(piece.missed_frames);
                let audio = piece.audio.unwrap();
                full.extend_from_slice(&audio.full.map_readable().unwrap());
                clean.extend_from_slice(&audio.clean.unwrap().map_readable().unwrap());
            }
            if is_wanted {
                let bytes: Vec<u8> = sent.iter().flat_map(|sample| sample.to_le_bytes()).collect();
                assert!(full == bytes && clean == bytes);
                assert_eq!(missed[0], BLOCK_FRAMES as u64);
                assert!(missed[1..].iter().all(|frames| *frames == 0));
            } else {
                assert!(full.is_empty(), "nobody asked for it");
            }
        }
    }

    #[test]
    fn a_change_that_was_dropped_is_told_as_soon_as_there_is_room() {
        let mut line = Line::new();
        let [a, b] = [(); 2].map(|()| Source::Item(Uuid::new_v4()));
        for index in 0..QUEUED_PIECES {
            line.push(&[part(if index % 2 == 0 { a } else { b }, true, BLOCK_FRAMES)]);
        }
        for _ in 0..2 {
            line.push(&[part(Source::Nothing, false, BLOCK_FRAMES)]);
        }
        assert_eq!(line.read().len(), QUEUED_PIECES);
        for _ in 0..2 {
            line.push(&[part(Source::Nothing, false, BLOCK_FRAMES)]);
        }
        let pieces = line.read();
        assert_eq!(sources(&pieces), [Source::Nothing]);
        assert_eq!(pieces[0].missed_frames, 2 * BLOCK_FRAMES as u64);
    }
}
