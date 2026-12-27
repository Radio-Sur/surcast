//! Decides what is heard: AutoDJ, the DJ, or a transition between them, the
//! clips over AutoDJ, and the jingles over everything.
//! Pure sample arithmetic without threads, clocks or GStreamer.

use std::collections::VecDeque;
use std::time::Duration;

use uuid::Uuid;

use super::deck::Deck;
use super::emergency::Emergency;
use super::overlay::{Overlay, Overlays, Place};
use super::{samples_in_ms, BLOCK_SAMPLES, CHANNELS};

/// A source of interleaved program samples.
pub(crate) trait PcmSource: Send {
    /// Fills the beginning of `out` and returns the number of samples
    /// written. Never blocks: fewer than `out.len()` means it ran dry.
    fn read(&mut self, out: &mut [i16]) -> usize;

    /// False while it is paused or stopped, whatever it still holds.
    fn is_open(&self) -> bool {
        true
    }

    /// Whether it was paused in the middle of something that will go on.
    fn is_paused(&self) -> bool {
        false
    }

    /// Where an item lies. `None` for one that is not known (any more).
    fn place(&self, _item: Uuid) -> Option<Place> {
        None
    }
}

/// A source that is always dry.
#[cfg(test)]
pub(crate) struct Silence;

#[cfg(test)]
impl PcmSource for Silence {
    fn read(&mut self, _out: &mut [i16]) -> usize {
        0
    }
}

/// How a DJ takes over and hands back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LiveTransition {
    /// Signal kept in reserve against network hiccups.
    pub buffer: Duration,
    /// Fade the song out first. The DJ is delayed by this much on top of
    /// `buffer`, so the first words are not lost. `None` cuts straight over.
    pub before: Option<Duration>,
    /// Fade the next song in under the end of the DJ's signal.
    pub after: Option<Duration>,
}

/// More than this on top of the intended delay is dropped (clock drift,
/// bursts after a network stall).
const MAX_SURPLUS: Duration = Duration::from_secs(5);

/// What changed during a block, in the order it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MixerEvent {
    /// The DJ is heard from now on. The playout is not read again before
    /// [`ProgramMixer::playout_held`] confirms that it dropped its song.
    OnAir(Uuid),
    /// The DJ on air left: the next song is needed soon.
    PlayoutNeeded,
    /// Nothing is left of this DJ. Not sent for a DJ replaced by the next one.
    Over(Uuid),
    /// This clip will be heard, very soon or after the one that is heard now.
    /// Nothing but a DJ or a skip takes its turn away.
    OverlayTaken(Uuid),
    /// The program is being turned down for this clip.
    OverlayBegun(Uuid),
    /// This clip is over, was cut off, or did not get its turn in time.
    OverlayOver(Uuid),
    /// A jingle started by hand is heard from now on.
    DeckBegun,
    /// It is over, or was replaced or stopped. Always follows `DeckBegun`.
    DeckOver,
    /// A song that can stand in for the playout is needed soon.
    EmergencyNeeded,
    /// The one supplied last cannot be played. Another one is needed.
    EmergencyUnplayable,
    /// It is heard from now on, see [`Emergency::track`].
    EmergencyBegun,
    /// The playout, or a DJ, is heard again. Follows the last `EmergencyBegun`.
    EmergencyOver,
}

/// A linear change of volume, counted in frames.
#[derive(Clone, Copy)]
struct Ramp {
    position: usize,
    length: usize,
}

impl Ramp {
    const DONE: Self = Self { position: 0, length: 0 };

    fn new(samples: usize) -> Self {
        Self {
            position: 0,
            length: samples / CHANNELS,
        }
    }

    fn remaining_samples(&self) -> usize {
        (self.length - self.position) * CHANNELS
    }

    /// From silence to full volume. Samples after the end stay as they are.
    fn fade_in(&mut self, samples: &mut [i16]) {
        self.apply(samples, |position, _| position);
    }

    /// From full volume to silence. `samples` must not exceed the ramp.
    fn fade_out(&mut self, samples: &mut [i16]) {
        self.apply(samples, |position, length| length - position);
    }

    fn apply(&mut self, samples: &mut [i16], gain: impl Fn(i64, i64) -> i64) {
        let length = self.length as i64;
        for frame in samples.chunks_exact_mut(CHANNELS).take(self.length - self.position) {
            let gain = gain(self.position as i64, length);
            for sample in frame {
                // The gain is at most 1, so the result always fits.
                *sample = (i64::from(*sample) * gain / length) as i16;
            }
            self.position += 1;
        }
    }
}

/// One connection of a DJ and what is still unheard of it. Lengths are in
/// samples.
struct Dj {
    id: Uuid,
    connected: bool,
    samples: VecDeque<i16>,
    buffer: usize,
    before: usize,
    after: usize,
    limit: usize,
}

impl Dj {
    fn new(id: Uuid, transition: LiveTransition) -> Self {
        let samples = |duration: Duration| samples_in_ms(duration.as_millis() as u64);
        let buffer = samples(transition.buffer);
        let before = transition.before.map_or(0, samples);
        Self {
            id,
            connected: true,
            samples: VecDeque::new(),
            buffer,
            before,
            after: transition.after.map_or(0, samples),
            limit: buffer + before + samples(MAX_SURPLUS),
        }
    }

    fn push(&mut self, samples: &[i16]) {
        let samples = &samples[samples.len().saturating_sub(self.limit)..];
        let surplus = (self.samples.len() + samples.len()).saturating_sub(self.limit);
        self.samples.drain(..surplus);
        self.samples.extend(samples);
    }

    /// Whether there is enough to start, or to resume after running dry.
    fn is_ready(&self) -> bool {
        !self.connected || self.samples.len() >= self.buffer
    }

    /// Moves as much as there is to the beginning of `out`.
    fn read(&mut self, out: &mut [i16]) -> usize {
        let count = out.len().min(self.samples.len());
        let (head, tail) = self.samples.as_slices();
        let from_head = count.min(head.len());
        out[..from_head].copy_from_slice(&head[..from_head]);
        out[from_head..count].copy_from_slice(&tail[..count - from_head]);
        self.samples.drain(..count);
        count
    }
}

enum Delivery {
    Flowing,
    /// Ran dry; silent until the buffer is filled again.
    Refilling,
    /// The DJ left. The last `fade` samples are faded out.
    Leaving {
        fade: Ramp,
    },
}

struct OnAir {
    dj: Dj,
    delivery: Delivery,
}

/// Renders the program. The DJ on air hides the playout; DJs who are not
/// heard yet wait in line. Only the last one in line can still be connected.
pub(crate) struct ProgramMixer {
    on_air: Option<OnAir>,
    waiting: VecDeque<Dj>,
    /// Fades out what is heard now, for the first DJ in line.
    takeover: Option<Ramp>,
    /// Fades the playout in after a DJ. It advances with the samples the
    /// playout delivers, so a song that is late still starts from silence.
    fade_in: Ramp,
    /// Takeovers after which the playout has not dropped its song yet.
    pending_holds: usize,
    /// Never begin over a DJ, or while one is about to be heard.
    overlays: Overlays,
    /// Laid over everything else.
    pub deck: Deck,
    /// Heard while neither a DJ nor the playout delivers.
    pub emergency: Emergency,
}

impl ProgramMixer {
    pub fn new() -> Self {
        Self {
            on_air: None,
            waiting: VecDeque::new(),
            takeover: None,
            fade_in: Ramp::DONE,
            pending_holds: 0,
            overlays: Overlays::new(),
            deck: Deck::new(),
            emergency: Emergency::new(),
        }
    }

    /// Lays a clip over the program when it is due.
    pub fn add_overlay(&mut self, overlay: Overlay) {
        self.overlays.add(overlay);
    }

    /// Takes back a clip, unless it is heard or will be for certain.
    pub fn remove_overlay(&mut self, id: Uuid) -> Option<Overlay> {
        self.overlays.remove(id)
    }

    /// The previous DJ must have left.
    pub fn connect(&mut self, id: Uuid, transition: LiveTransition) {
        self.waiting.push_back(Dj::new(id, transition));
    }

    /// Buffers whole frames of the connected DJ.
    pub fn push(&mut self, samples: &[i16]) {
        if let Some(dj) = self.connected() {
            dj.push(samples);
        }
    }

    /// The connected DJ left. What is buffered is still played.
    pub fn leave(&mut self) {
        if let Some(dj) = self.connected() {
            dj.connected = false;
        }
    }

    fn connected(&mut self) -> Option<&mut Dj> {
        self.waiting
            .back_mut()
            .or(self.on_air.as_mut().map(|on_air| &mut on_air.dj))
            .filter(|dj| dj.connected)
    }

    /// The playout dropped the song that was interrupted by the last
    /// [`MixerEvent::OnAir`] and may be read again.
    pub fn playout_held(&mut self) {
        self.pending_holds = self.pending_holds.saturating_sub(1);
    }

    /// Fills `out`, whole frames of at most one block, and appends what
    /// happened to `events`.
    pub fn render(&mut self, playout: &mut dyn PcmSource, out: &mut [i16], events: &mut Vec<MixerEvent>) {
        let mut rest = &mut *out;
        while !rest.is_empty() {
            self.advance(events);
            let may_begin = self.on_air.is_none() && self.takeover.is_none() && self.pending_holds == 0;
            let overlay = self.overlays.advance(playout, may_begin, events);
            let length = rest.len().min(self.unchanged_samples()).min(overlay.saturating_mul(CHANNELS));
            let (segment, following) = rest.split_at_mut(length);
            self.render_segment(playout, segment, events);
            self.overlays.mix(segment);
            if let Some(takeover) = &mut self.takeover {
                takeover.fade_out(segment);
            }
            rest = following;
        }
        self.deck.mix(out, events);
    }

    /// Applies every change that is due before the next sample.
    fn advance(&mut self, events: &mut Vec<MixerEvent>) {
        loop {
            if let Some(on_air) = &mut self.on_air {
                if !on_air.dj.connected && !matches!(on_air.delivery, Delivery::Leaving { .. }) {
                    let fade = Ramp::new(on_air.dj.after.min(on_air.dj.samples.len()));
                    on_air.delivery = Delivery::Leaving { fade };
                    self.fade_in = Ramp::new(on_air.dj.after);
                    events.push(MixerEvent::PlayoutNeeded);
                }
                if !on_air.dj.connected && on_air.dj.samples.is_empty() {
                    events.push(MixerEvent::Over(on_air.dj.id));
                    self.on_air = None;
                }
            }
            let Some(next) = self.waiting.front() else { return };
            if self.takeover.is_none() {
                if !next.connected && next.samples.is_empty() {
                    events.push(MixerEvent::Over(next.id));
                    self.waiting.pop_front();
                    continue;
                }
                if !next.is_ready() {
                    return;
                }
                self.takeover = Some(Ramp::new(next.before));
            }
            if self.takeover.is_some_and(|ramp| ramp.remaining_samples() > 0) {
                return;
            }
            let dj = self.waiting.pop_front().expect("checked above");
            self.emergency.yield_to_dj(events);
            events.push(MixerEvent::OnAir(dj.id));
            self.overlays.yield_to_dj(events);
            self.takeover = None;
            self.fade_in = Ramp::DONE;
            self.pending_holds += 1;
            self.on_air = Some(OnAir {
                dj,
                delivery: Delivery::Flowing,
            });
        }
    }

    /// How long nothing changes that [`Self::advance`] has to act on.
    fn unchanged_samples(&self) -> usize {
        let takeover = self.takeover.map_or(usize::MAX, |ramp| ramp.remaining_samples());
        let on_air = match &self.on_air {
            Some(OnAir {
                dj,
                delivery: Delivery::Leaving { fade },
            }) => match dj.samples.len() - fade.remaining_samples() {
                0 => dj.samples.len(),
                before_fade => before_fade,
            },
            _ => usize::MAX,
        };
        takeover.min(on_air)
    }

    fn render_segment(&mut self, playout: &mut dyn PcmSource, out: &mut [i16], events: &mut Vec<MixerEvent>) {
        let held = self.pending_holds > 0;
        let fade_in = &mut self.fade_in;
        let mut read_playout = |out: &mut [i16]| {
            if held {
                return 0;
            }
            let count = playout.read(out);
            fade_in.fade_in(&mut out[..count]);
            count
        };
        let Some(OnAir { dj, delivery }) = &mut self.on_air else {
            let count = read_playout(out);
            out[count..].fill(0);
            self.emergency.render(count, out, events);
            return;
        };
        if matches!(delivery, Delivery::Refilling) && dj.is_ready() {
            *delivery = Delivery::Flowing;
        }
        match delivery {
            Delivery::Refilling => out.fill(0),
            Delivery::Flowing => {
                let count = dj.read(out);
                if count < out.len() {
                    out[count..].fill(0);
                    *delivery = Delivery::Refilling;
                }
            }
            Delivery::Leaving { fade } => {
                let fading = dj.samples.len() == fade.remaining_samples();
                dj.read(out);
                if fading {
                    fade.fade_out(out);
                    let mut song = [0; BLOCK_SAMPLES];
                    let count = read_playout(&mut song[..out.len()]);
                    for (sample, song) in out.iter_mut().zip(&song[..count]) {
                        *sample = sample.saturating_add(*song);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::BLOCK_FRAMES;

    const SONG: i16 = 10_000;

    /// A song at a constant level that counts what was read of it.
    struct Song {
        available: usize,
        frames_read: usize,
    }

    impl PcmSource for Song {
        fn read(&mut self, out: &mut [i16]) -> usize {
            let frames = (out.len() / CHANNELS).min(self.available);
            out[..frames * CHANNELS].copy_from_slice(&stereo(std::iter::repeat_n(SONG, frames)));
            self.available -= frames;
            self.frames_read += frames;
            frames * CHANNELS
        }
    }

    /// The right channel is the inverted left one, so swapped or lost
    /// channels are noticed.
    fn stereo(left: impl Iterator<Item = i16>) -> Vec<i16> {
        left.flat_map(|sample| [sample, -sample]).collect()
    }

    /// The n-th frame of a DJ, different from its neighbours.
    fn voice(frame: usize) -> i16 {
        (frame % 20_000) as i16 + 1
    }

    const fn frames(ms: u64) -> usize {
        samples_in_ms(ms) / CHANNELS
    }

    fn transition(buffer: u64, before: Option<u64>, after: Option<u64>) -> LiveTransition {
        LiveTransition {
            buffer: Duration::from_millis(buffer),
            before: before.map(Duration::from_millis),
            after: after.map(Duration::from_millis),
        }
    }

    struct Studio {
        mixer: ProgramMixer,
        song: Song,
        events: Vec<MixerEvent>,
        /// Frames sent by the connected DJ.
        sent: usize,
    }

    impl Studio {
        fn new() -> Self {
            Self {
                mixer: ProgramMixer::new(),
                song: Song {
                    available: usize::MAX,
                    frames_read: 0,
                },
                events: Vec::new(),
                sent: 0,
            }
        }

        fn connect(&mut self, transition: LiveTransition) -> Uuid {
            let id = Uuid::new_v4();
            self.mixer.connect(id, transition);
            self.sent = 0;
            id
        }

        fn send(&mut self, frames: usize) {
            self.mixer.push(&stereo((self.sent..self.sent + frames).map(voice)));
            self.sent += frames;
        }

        /// A DJ who cut in with `frames` still unheard.
        fn on_air(transition: LiveTransition, frames: usize) -> (Self, Uuid) {
            let mut studio = Self::new();
            let id = studio.connect(LiveTransition {
                before: None,
                ..transition
            });
            studio.send(BLOCK_FRAMES);
            studio.render(BLOCK_FRAMES);
            assert_eq!(studio.take_events(), [MixerEvent::OnAir(id)]);
            studio.mixer.playout_held();
            studio.send(frames);
            (studio, id)
        }

        /// The left channel of the next frames.
        fn render(&mut self, frames: usize) -> Vec<i16> {
            let mut out = vec![i16::MAX; frames * CHANNELS];
            for block in out.chunks_mut(BLOCK_SAMPLES) {
                self.mixer.render(&mut self.song, block, &mut self.events);
            }
            out.chunks_exact(CHANNELS)
                .map(|frame| {
                    assert_eq!(frame[1], -frame[0]);
                    frame[0]
                })
                .collect()
        }

        fn take_events(&mut self) -> Vec<MixerEvent> {
            std::mem::take(&mut self.events)
        }
    }

    fn scaled(sample: i16, gain: usize, length: usize) -> i16 {
        (i64::from(sample) * gain as i64 / length as i64) as i16
    }

    fn heard(from: usize, count: usize) -> Vec<i16> {
        (from..from + count).map(voice).collect()
    }

    #[test]
    fn without_a_transition_the_dj_cuts_in_once_the_buffer_is_filled() {
        let mut studio = Studio::new();
        let id = studio.connect(transition(30, None, None));

        studio.send(frames(30) - 1);
        assert_eq!(studio.render(BLOCK_FRAMES), [SONG; BLOCK_FRAMES]);
        assert_eq!(studio.take_events(), []);

        studio.send(1);
        assert_eq!(studio.render(frames(30)), heard(0, frames(30)));
        assert_eq!(studio.take_events(), [MixerEvent::OnAir(id)]);
        assert_eq!(
            studio.song.frames_read, BLOCK_FRAMES,
            "the playout must not be read while a DJ is on air"
        );
    }

    #[test]
    fn the_song_fades_out_before_the_very_first_sample_of_the_dj() {
        let mut studio = Studio::new();
        // The fade ends in the middle of a block.
        let fade = frames(30);
        let id = studio.connect(transition(40, Some(30), None));
        let mut program = Vec::new();
        for _ in 0..5 {
            studio.send(BLOCK_FRAMES);
            program.extend(studio.render(BLOCK_FRAMES));
        }

        // The first block passes until 40 ms are buffered.
        let mut expected = vec![SONG; BLOCK_FRAMES];
        expected.extend((0..fade).map(|frame| scaled(SONG, fade - frame, fade)));
        expected.extend(heard(0, program.len() - expected.len()));
        assert_eq!(program, expected);
        assert_eq!(studio.take_events(), [MixerEvent::OnAir(id)]);
        assert_eq!(studio.song.frames_read, BLOCK_FRAMES + fade);
    }

    #[test]
    fn the_next_song_fades_in_under_the_end_of_the_dj() {
        let fade = frames(30);
        let left = frames(50);
        let (mut studio, id) = Studio::on_air(transition(20, None, Some(30)), left);
        let read_before = studio.song.frames_read;
        studio.mixer.leave();

        let mut expected = heard(BLOCK_FRAMES, left - fade);
        for frame in 0..fade {
            let dj = voice(BLOCK_FRAMES + left - fade + frame);
            expected.push(scaled(dj, fade - frame, fade) + scaled(SONG, frame, fade));
        }
        expected.resize(4 * BLOCK_FRAMES, SONG);

        let mut program = studio.render(BLOCK_FRAMES);
        assert_eq!(
            studio.take_events(),
            [MixerEvent::PlayoutNeeded],
            "announced at once, not at the fade"
        );
        program.extend(studio.render(BLOCK_FRAMES));
        assert_eq!(studio.take_events(), []);
        program.extend(studio.render(2 * BLOCK_FRAMES));
        assert_eq!(studio.take_events(), [MixerEvent::Over(id)]);
        assert_eq!(program, expected);
        assert_eq!(studio.song.frames_read - read_before, 4 * BLOCK_FRAMES - (left - fade));
    }

    #[test]
    fn a_short_remainder_fades_out_faster_than_the_song_fades_in() {
        let fade = frames(30);
        let left = 100;
        let (mut studio, id) = Studio::on_air(transition(20, None, Some(30)), left);
        studio.mixer.leave();

        let expected: Vec<i16> = (0..2 * BLOCK_FRAMES)
            .map(|frame| {
                let dj = if frame < left {
                    scaled(voice(BLOCK_FRAMES + frame), left - frame, left)
                } else {
                    0
                };
                dj + scaled(SONG, frame.min(fade), fade)
            })
            .collect();
        assert_eq!(studio.render(2 * BLOCK_FRAMES), expected);
        assert_eq!(studio.take_events(), [MixerEvent::PlayoutNeeded, MixerEvent::Over(id)]);
    }

    #[test]
    fn a_song_that_is_late_after_an_empty_remainder_still_starts_from_silence() {
        let fade = frames(30);
        let (mut studio, id) = Studio::on_air(transition(20, None, Some(30)), 0);
        studio.mixer.leave();
        studio.song.available = 0;

        assert_eq!(studio.render(BLOCK_FRAMES), [0; BLOCK_FRAMES]);
        assert_eq!(studio.take_events(), [MixerEvent::PlayoutNeeded, MixerEvent::Over(id)]);

        studio.song.available = usize::MAX;
        let expected: Vec<i16> = (0..2 * BLOCK_FRAMES).map(|frame| scaled(SONG, frame.min(fade), fade)).collect();
        assert_eq!(studio.render(2 * BLOCK_FRAMES), expected);
    }

    #[test]
    fn without_a_transition_the_dj_is_heard_to_the_end() {
        let left = BLOCK_FRAMES + 100;
        let (mut studio, id) = Studio::on_air(transition(20, None, None), left);
        studio.mixer.leave();

        let mut expected = heard(BLOCK_FRAMES, left);
        expected.resize(2 * BLOCK_FRAMES, SONG);
        assert_eq!(studio.render(2 * BLOCK_FRAMES), expected);
        assert_eq!(studio.take_events(), [MixerEvent::PlayoutNeeded, MixerEvent::Over(id)]);
    }

    #[test]
    fn a_dry_buffer_is_silent_until_it_is_filled_again() {
        let (mut studio, _) = Studio::on_air(transition(20, None, None), 100);
        let read_before = studio.song.frames_read;

        let mut expected = heard(BLOCK_FRAMES, 100);
        expected.resize(BLOCK_FRAMES, 0);
        assert_eq!(studio.render(BLOCK_FRAMES), expected);

        studio.send(BLOCK_FRAMES - 1);
        assert_eq!(studio.render(BLOCK_FRAMES), [0; BLOCK_FRAMES]);

        studio.send(1);
        assert_eq!(studio.render(BLOCK_FRAMES), heard(BLOCK_FRAMES + 100, BLOCK_FRAMES));
        assert_eq!(studio.take_events(), []);
        assert_eq!(studio.song.frames_read, read_before);
    }

    #[test]
    fn a_dj_who_leaves_while_the_buffer_refills_is_heard_to_the_end() {
        let (mut studio, id) = Studio::on_air(transition(20, None, None), 0);
        studio.render(BLOCK_FRAMES);
        studio.send(100);
        studio.mixer.leave();

        let mut expected = heard(BLOCK_FRAMES, 100);
        expected.resize(BLOCK_FRAMES, SONG);
        assert_eq!(studio.render(BLOCK_FRAMES), expected);
        assert_eq!(studio.take_events(), [MixerEvent::PlayoutNeeded, MixerEvent::Over(id)]);
    }

    #[test]
    fn the_oldest_samples_above_the_limit_are_dropped() {
        let limit = frames(20 + 5_000);
        let (mut studio, _) = Studio::on_air(transition(20, None, None), limit);
        assert_eq!(studio.render(1), heard(BLOCK_FRAMES, 1), "nothing is dropped up to the limit");

        studio.send(1 + 300);
        let oldest = studio.sent - limit;
        assert_eq!(studio.render(1), heard(oldest, 1));

        // More than everything at once.
        studio.send(limit + 500);
        let oldest = studio.sent - limit;
        assert_eq!(studio.render(limit), heard(oldest, limit));
    }

    #[test]
    fn a_new_dj_takes_over_from_the_remainder_of_the_previous_one() {
        let (mut studio, _) = Studio::on_air(transition(20, None, Some(20)), 5 * BLOCK_FRAMES);
        let read_before = studio.song.frames_read;
        studio.mixer.leave();
        let fade = frames(10);
        let next = studio.connect(transition(20, Some(10), None));
        studio.send(2 * BLOCK_FRAMES);

        let mut expected: Vec<i16> = (0..fade)
            .map(|frame| scaled(voice(BLOCK_FRAMES + frame), fade - frame, fade))
            .collect();
        expected.extend(heard(0, 2 * BLOCK_FRAMES - fade));
        assert_eq!(studio.render(2 * BLOCK_FRAMES), expected);
        assert_eq!(studio.take_events(), [MixerEvent::PlayoutNeeded, MixerEvent::OnAir(next)]);
        assert_eq!(studio.song.frames_read, read_before);
    }

    #[test]
    fn a_dj_who_is_gone_before_being_heard_is_not_lost() {
        let mut studio = Studio::new();
        let silent = studio.connect(transition(1_000, Some(10), None));
        studio.mixer.leave();
        let short = studio.connect(transition(1_000, None, None));
        studio.send(100);
        studio.mixer.leave();
        let last = studio.connect(transition(20, None, None));
        studio.send(BLOCK_FRAMES);

        // The last one is ready at once and ends the remainder of the second.
        assert_eq!(studio.render(BLOCK_FRAMES), heard(0, BLOCK_FRAMES));
        assert_eq!(
            studio.take_events(),
            [
                MixerEvent::Over(silent),
                MixerEvent::OnAir(short),
                MixerEvent::PlayoutNeeded,
                MixerEvent::OnAir(last)
            ]
        );
    }

    #[test]
    fn the_interrupted_song_does_not_come_back() {
        let mut studio = Studio::new();
        let id = studio.connect(transition(1_000, None, None));
        studio.send(100);
        studio.mixer.leave();

        let mut expected = heard(0, 100);
        expected.resize(BLOCK_FRAMES, 0);
        assert_eq!(studio.render(BLOCK_FRAMES), expected);
        assert_eq!(
            studio.take_events(),
            [MixerEvent::OnAir(id), MixerEvent::PlayoutNeeded, MixerEvent::Over(id)]
        );
        assert_eq!(studio.song.frames_read, 0);

        studio.mixer.playout_held();
        assert_eq!(studio.render(BLOCK_FRAMES), [SONG; BLOCK_FRAMES]);
    }
}
