//! Clips heard over the program: speech and jingles that take no turn in the
//! queue. The program is turned down before a clip starts and comes back after
//! it. Pure sample arithmetic like [`super::mixer`], which it is a part of;
//! the clips are decoded elsewhere ([`super::clip`]).
//!
//! Lengths and times are in frames.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use tokio::sync::mpsc;
use uuid::Uuid;

use super::mixer::{MixerEvent, PcmSource};
use super::processing::Samples;
use super::{samples_in_ms, BLOCK_FRAMES, BLOCK_SAMPLES, CHANNELS};

/// How long it takes to turn the program down or up.
pub(crate) const FADE: usize = samples_in_ms(400) / CHANNELS;
/// How long a clip that is cut off takes to fade out.
pub(crate) const RELEASE: usize = samples_in_ms(100) / CHANNELS;
/// Blocks that must be decoded before a clip starts, unless it is shorter.
const PREROLL: usize = 5;
/// How long a clip that fell due during another one may wait for its turn, 2
/// minutes. As much as `schedule` rules allow.
const FOLLOW_LIMIT: u64 = 120 * super::SAMPLE_RATE as u64;
/// Decoded blocks that wait for the mixer, 10 s. Bounds the memory of a clip,
/// however long it is.
pub(super) const DECODED_BLOCKS: usize = 500;

/// Where an item of the playout lies, counted from the frame that is read
/// next. Negative values have passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub start: i64,
    /// Where the next item starts, or this one ends. `None` while unknown.
    pub end: Option<i64>,
}

/// When a clip starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cue {
    /// This long after it was added, whatever plays then.
    After(u64),
    /// `offset` after the beginning of an item, at most `grace` later.
    Beginning { item: Uuid, offset: u32, grace: Option<u32> },
    /// So that it ends `offset` before the end of an item. At once when there
    /// is not enough time left.
    End { item: Uuid, offset: u32 },
}

/// Decoded audio that arrives while it is played.
pub(crate) struct Clip {
    blocks: mpsc::Receiver<Samples>,
    /// An estimate until everything is decoded.
    length: Arc<AtomicU64>,
    block: Samples,
    /// Frames of `block` that were heard.
    heard: usize,
}

enum Supply {
    /// So many frames are there in one piece.
    Ready(usize),
    /// The decoder is behind.
    Late,
    Ended,
}

impl Clip {
    /// The end of `blocks` is the end of the clip.
    pub(super) fn new(blocks: mpsc::Receiver<Samples>, length: Arc<AtomicU64>) -> Self {
        Self {
            blocks,
            length,
            block: [0; BLOCK_SAMPLES],
            heard: BLOCK_FRAMES,
        }
    }

    fn can_start(&self) -> bool {
        let decoded = self.blocks.len();
        decoded >= PREROLL || (decoded > 0 && self.blocks.is_closed())
    }

    fn length(&self) -> i64 {
        self.length.load(Ordering::Relaxed) as i64
    }

    fn supply(&mut self) -> Supply {
        if self.heard == BLOCK_FRAMES {
            match self.blocks.try_recv() {
                Ok(block) => {
                    self.block = block;
                    self.heard = 0;
                }
                Err(mpsc::error::TryRecvError::Empty) => return Supply::Late,
                Err(mpsc::error::TryRecvError::Disconnected) => return Supply::Ended,
            }
        }
        Supply::Ready(BLOCK_FRAMES - self.heard)
    }
}

pub(crate) struct Overlay {
    pub id: Uuid,
    pub cue: Cue,
    /// Linear volume of the program underneath.
    pub duck: f32,
    pub clip: Clip,
}

struct Waiting {
    overlay: Overlay,
    /// Set once it fell due during another clip: it follows that one, even if
    /// what it was meant for is over by then. In frames.
    expires_in: Option<u64>,
}

struct Playing {
    overlay: Overlay,
    /// What is left of the fade before the clip.
    lead: usize,
    /// What is left of the clip once it was cut off.
    release: Option<usize>,
    /// Whether the clip delivers now.
    sounds: bool,
}

/// The clips of one station. At most one is heard at a time; another one that
/// is due follows it.
pub(super) struct Overlays {
    /// Those that follow the one that is heard come first, in their order.
    waiting: Vec<Waiting>,
    playing: Option<Playing>,
    /// The last one that began, which must not begin again.
    begun: Option<Uuid>,
    program: Volume,
    limiter: Limiter,
}

impl Overlays {
    pub fn new() -> Self {
        Self {
            waiting: Vec::new(),
            playing: None,
            begun: None,
            program: Volume::FULL,
            limiter: Limiter { gain: 1.0 },
        }
    }

    pub fn add(&mut self, overlay: Overlay) {
        let is_known = self.begun == Some(overlay.id) || self.waiting.iter().any(|waiting| waiting.overlay.id == overlay.id);
        if !is_known {
            self.waiting.push(Waiting { overlay, expires_in: None });
        }
    }

    /// Takes back a clip, unless it is heard or will follow the one that is.
    pub fn remove(&mut self, id: Uuid) -> Option<Overlay> {
        let is_free = |waiting: &Waiting| waiting.overlay.id == id && waiting.expires_in.is_none();
        let index = self.waiting.iter().position(is_free)?;
        Some(self.waiting.remove(index).overlay)
    }

    /// A DJ is on air. What was to follow the clip that is heard is given up.
    pub fn yield_to_dj(&mut self, events: &mut Vec<MixerEvent>) {
        self.cut_off();
        self.waiting.retain(|waiting| {
            if waiting.expires_in.is_some() {
                events.push(MixerEvent::OverlayOver(waiting.overlay.id));
            }
            waiting.expires_in.is_none()
        });
    }

    /// Fades out the clip that is heard, and stops turning the program down at
    /// once: what comes next is not what the clip was laid over.
    pub fn cut_off(&mut self) {
        if let Some(playing) = &mut self.playing {
            playing.release.get_or_insert(RELEASE);
        }
        self.program = Volume::FULL;
    }

    /// Applies every change that is due before the next frame, which `playout`
    /// is about to deliver. Returns after how many frames the next one may be.
    pub fn advance(&mut self, playout: &dyn PcmSource, may_begin: bool, events: &mut Vec<MixerEvent>) -> usize {
        if self.playing.is_none() && self.waiting.is_empty() {
            return usize::MAX;
        }
        while let Some(index) = self.waiting.iter().position(|waiting| waiting.expires_in == Some(0)) {
            events.push(MixerEvent::OverlayOver(self.waiting.remove(index).overlay.id));
        }
        let is_open = playout.is_open();
        if !is_open && self.playing.as_ref().is_some_and(|playing| playing.release.is_none()) {
            self.cut_off();
        }
        if let Some(playing) = &mut self.playing {
            match playing.unchanged_frames() {
                Some(frames) => {
                    self.line_up(playout, events);
                    return frames;
                }
                None => {
                    events.push(MixerEvent::OverlayOver(playing.overlay.id));
                    self.playing = None;
                }
            }
        }
        let next = if is_open && may_begin { self.next(playout) } else { None };
        match next {
            Some((0, index, lead)) => {
                let Waiting { overlay, .. } = self.waiting.remove(index);
                events.push(MixerEvent::OverlayBegun(overlay.id));
                self.begun = Some(overlay.id);
                self.program.fade_to(overlay.duck);
                let playing = self.playing.insert(Playing {
                    overlay,
                    lead,
                    release: None,
                    sounds: false,
                });
                // A clip that can start has something to play.
                let frames = playing.unchanged_frames().unwrap_or(1);
                self.line_up(playout, events);
                frames
            }
            _ => {
                if self.program.target != 1.0 {
                    self.program.fade_to(1.0);
                }
                next.map_or(usize::MAX, |(frames, ..)| frames)
            }
        }
    }

    /// Clips that would have to begin while another one is heard follow it.
    fn line_up(&mut self, playout: &dyn PcmSource, events: &mut Vec<MixerEvent>) {
        if self.playing.as_ref().is_none_or(|playing| playing.release.is_some()) {
            return;
        }
        let mut following = self.waiting.iter().take_while(|waiting| waiting.expires_in.is_some()).count();
        let others = following..self.waiting.len();
        for index in others {
            let until = self.frames_until(index, playout).map(|until| u64::try_from(until).unwrap_or(0));
            let Some(until) = until.filter(|until| *until <= FADE as u64) else {
                continue;
            };
            let mut next = self.waiting.remove(index);
            next.overlay.cue = Cue::After(until);
            next.expires_in = Some(FOLLOW_LIMIT);
            events.push(MixerEvent::OverlayTaken(next.overlay.id));
            self.waiting.insert(following, next);
            following += 1;
        }
    }

    /// The clip that begins first: in how many frames, its index, and how much
    /// of it is the fade before it sounds.
    fn next(&self, playout: &dyn PcmSource) -> Option<(usize, usize, usize)> {
        let ready = self
            .waiting
            .iter()
            .enumerate()
            .filter(|(_, waiting)| waiting.overlay.clip.can_start());
        ready
            .filter_map(|(index, waiting)| {
                let until = usize::try_from(self.frames_until(index, playout)?).unwrap_or(0);
                // A program that is down already stays there until then.
                let lead = if self.program.is_at(waiting.overlay.duck) {
                    until.min(FADE)
                } else {
                    FADE
                };
                Some((until.saturating_sub(lead), index, lead))
            })
            .min()
    }

    /// When a waiting clip has to sound. `None` while that is not known, and
    /// when it is too late.
    fn frames_until(&self, index: usize, playout: &dyn PcmSource) -> Option<i64> {
        let is_heard = |place: &Place| place.end.is_none_or(|end| end > 0);
        match self.waiting[index].overlay.cue {
            Cue::After(frames) => i64::try_from(frames).ok(),
            Cue::Beginning { item, offset, grace } => {
                let place = playout.place(item).filter(is_heard)?;
                let at = place.start + i64::from(offset);
                if grace.is_some_and(|grace| at < -i64::from(grace)) {
                    return None;
                }
                // Not later than the last moment of a short item.
                Some(place.end.map_or(at, |end| at.min(end - 1)))
            }
            Cue::End { item, offset } => {
                let place = playout.place(item).filter(is_heard)?;
                // Those that follow over the same end need their time, too.
                let lengths: i64 = self.waiting[index..]
                    .iter()
                    .map(|waiting| &waiting.overlay)
                    .filter(|overlay| matches!(overlay.cue, Cue::End { item: other, .. } if other == item))
                    .filter(|overlay| overlay.clip.can_start())
                    .map(|overlay| overlay.clip.length())
                    .sum();
                Some((place.end? - i64::from(offset) - lengths).max(place.start))
            }
        }
    }

    /// Lays the clips over the program. `out` holds whole frames, not more
    /// than the last [`Self::advance`] allowed.
    pub fn mix(&mut self, out: &mut [i16]) {
        let frames = out.len() / CHANNELS;
        for waiting in &mut self.waiting {
            if let Cue::After(left) = &mut waiting.overlay.cue {
                *left = left.saturating_sub(frames as u64);
            }
            if let Some(left) = &mut waiting.expires_in {
                *left = left.saturating_sub(frames as u64);
            }
        }
        if self.playing.is_none() && self.program.is_full() && self.limiter.gain == 1.0 {
            return;
        }
        // Counts down to silence once the clip was cut off.
        let mut release = self.playing.as_ref().and_then(|playing| playing.release);
        let voice = self.playing.as_mut().map_or(&[][..], |playing| playing.take(frames));
        let mut voice = voice.chunks_exact(CHANNELS);
        for frame in out.chunks_exact_mut(CHANNELS) {
            let volume = self.program.next();
            let voice = voice.next().unwrap_or(&[0; CHANNELS]);
            let fade = release.map_or(1.0, |left| left as f32 / RELEASE as f32);
            release = release.map(|left| left.saturating_sub(1));
            let sum = [0, 1].map(|channel| f32::from(frame[channel]) * volume + f32::from(voice[channel]) * fade);
            frame.copy_from_slice(&self.limiter.limit(sum));
        }
        if let Some(playing) = &mut self.playing {
            playing.release = release;
        }
    }
}

impl Playing {
    /// How long nothing changes. `None` when it is over.
    fn unchanged_frames(&mut self) -> Option<usize> {
        self.sounds = false;
        if self.lead > 0 {
            // Cut off before it was heard.
            return self.release.is_none().then_some(self.lead);
        }
        let release = self.release.unwrap_or(usize::MAX);
        if release == 0 {
            return None;
        }
        match self.overlay.clip.supply() {
            Supply::Ready(frames) => {
                self.sounds = true;
                Some(frames.min(release))
            }
            // Looks again with the next block of the program.
            Supply::Late => Some(BLOCK_FRAMES.min(release)),
            Supply::Ended => None,
        }
    }

    /// The next frames of the clip; none while it is not heard.
    fn take(&mut self, frames: usize) -> &[i16] {
        self.lead = self.lead.saturating_sub(frames);
        if !self.sounds {
            return &[];
        }
        let clip = &mut self.overlay.clip;
        let from = clip.heard;
        clip.heard += frames;
        &clip.block[from * CHANNELS..clip.heard * CHANNELS]
    }
}

/// Volume of the program, changed in a straight line.
struct Volume {
    target: f32,
    /// Frames until the target is reached.
    left: usize,
    step: f32,
}

impl Volume {
    const FULL: Self = Self {
        target: 1.0,
        left: 0,
        step: 0.0,
    };

    fn is_full(&self) -> bool {
        self.is_at(1.0)
    }

    fn is_at(&self, volume: f32) -> bool {
        self.left == 0 && self.target == volume
    }

    fn fade_to(&mut self, target: f32) {
        let now = self.now();
        self.left = if self.is_at(target) { 0 } else { FADE };
        self.step = (target - now) / FADE as f32;
        self.target = target;
    }

    fn now(&self) -> f32 {
        // Counted from the target, so rounding does not add up.
        self.target - self.step * self.left as f32
    }

    fn next(&mut self) -> f32 {
        self.left = self.left.saturating_sub(1);
        self.now()
    }
}

/// Keeps the sum of program and clip within what a sample can hold. Turns
/// everything down at once when it would not fit, and slowly up again.
struct Limiter {
    gain: f32,
}

impl Limiter {
    const MAX: f32 = i16::MAX as f32;
    /// Per frame; from silence to full volume in a second.
    const RECOVERY: f32 = 1.0 / super::SAMPLE_RATE as f32;

    fn limit(&mut self, frame: [f32; CHANNELS]) -> [i16; CHANNELS] {
        let peak = frame.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        self.gain = (self.gain + Self::RECOVERY).min(1.0);
        if peak * self.gain > Self::MAX {
            self.gain = Self::MAX / peak;
        }
        // The conversion saturates.
        frame.map(|sample| (sample * self.gain).round() as i16)
    }
}

#[cfg(test)]
mod tests {
    use super::super::mixer::{LiveTransition, ProgramMixer};
    use super::*;

    const SONG: i16 = 10_000;
    const SECOND: usize = super::super::SAMPLE_RATE as usize;

    /// Items at a constant level, one after the other.
    struct Playout {
        level: i16,
        open: bool,
        position: i64,
        places: Vec<(Uuid, i64, Option<i64>)>,
    }

    impl PcmSource for Playout {
        fn read(&mut self, out: &mut [i16]) -> usize {
            if !self.open {
                return 0;
            }
            out.fill(self.level);
            self.position += (out.len() / CHANNELS) as i64;
            out.len()
        }

        fn is_open(&self) -> bool {
            self.open
        }

        fn place(&self, item: Uuid) -> Option<Place> {
            let (_, start, end) = self.places.iter().find(|(id, ..)| *id == item)?;
            Some(Place {
                start: start - self.position,
                end: end.map(|end| end - self.position),
            })
        }
    }

    struct Studio {
        mixer: ProgramMixer,
        playout: Playout,
        events: Vec<MixerEvent>,
    }

    impl Studio {
        fn new() -> Self {
            Self {
                mixer: ProgramMixer::new(),
                playout: Playout {
                    level: SONG,
                    open: true,
                    position: 0,
                    places: Vec::new(),
                },
                events: Vec::new(),
            }
        }

        fn item(&mut self, start: i64, end: Option<i64>) -> Uuid {
            let id = Uuid::new_v4();
            self.playout.places.push((id, start, end));
            id
        }

        /// Adds a clip at a constant level, and returns its id.
        fn overlay(&mut self, cue: Cue, duck: f32, level: i16, blocks: usize) -> Uuid {
            let (id, _) = self.unfinished_overlay(cue, duck, level, blocks);
            id
        }

        fn unfinished_overlay(&mut self, cue: Cue, duck: f32, level: i16, blocks: usize) -> (Uuid, mpsc::Sender<Samples>) {
            let (sender, receiver) = mpsc::channel(DECODED_BLOCKS);
            for _ in 0..blocks {
                sender.try_send([level; BLOCK_SAMPLES]).unwrap();
            }
            let id = Uuid::new_v4();
            self.mixer.add_overlay(Overlay {
                id,
                cue,
                duck,
                clip: Clip::new(receiver, Arc::new(AtomicU64::new((blocks * BLOCK_FRAMES) as u64))),
            });
            (id, sender)
        }

        /// The left channel of the next frames.
        fn render(&mut self, frames: usize) -> Vec<i16> {
            let mut out = vec![0; frames * CHANNELS];
            for block in out.chunks_mut(BLOCK_SAMPLES) {
                self.mixer.render(&mut self.playout, block, &mut self.events);
            }
            out.chunks_exact(CHANNELS).map(|frame| frame[0]).collect()
        }

        fn events(&mut self) -> Vec<MixerEvent> {
            std::mem::take(&mut self.events)
        }
    }

    /// The range in which a clip at `level` is added to a program at `under`.
    /// Fades pass through the same value for a few frames.
    fn sounding(program: &[i16], under: i16, level: i16) -> std::ops::Range<usize> {
        let mut start = 0;
        program
            .chunk_by(|a, b| a == b)
            .map(|run| {
                start += run.len();
                (run[0], start - run.len()..start)
            })
            .filter(|(sample, _)| *sample == under + level)
            .map(|(_, range)| range)
            .max_by_key(ExactSizeIterator::len)
            .expect("the clip is heard")
    }

    #[test]
    fn a_clip_starts_at_the_exact_frame_with_the_program_already_turned_down() {
        let mut studio = Studio::new();
        // Began 100 frames ago.
        let item = studio.item(-100, None);
        let cue = Cue::Beginning {
            item,
            offset: SECOND as u32,
            grace: None,
        };
        let id = studio.overlay(cue, 0.25, 700, 7);
        let program = studio.render(3 * SECOND);

        let start = SECOND - 100;
        let end = start + 7 * BLOCK_FRAMES;
        assert_eq!(sounding(&program, SONG / 4, 700), start..end);
        assert!(program[..start - FADE].iter().all(|sample| *sample == SONG));
        assert_eq!(program[start - 1], SONG / 4);
        let fading_down = &program[start - FADE - 1..start];
        assert!(
            fading_down.windows(2).all(|pair| pair[0] >= pair[1] && pair[0] - pair[1] <= 1),
            "no step in the fade"
        );
        let fading_up = &program[end..end + FADE];
        assert!(
            fading_up.windows(2).all(|pair| pair[0] <= pair[1] && pair[1] - pair[0] <= 1),
            "no step in the fade"
        );
        assert!(program[end + FADE - 1..].iter().all(|sample| *sample == SONG));
        assert_eq!(studio.events(), [MixerEvent::OverlayBegun(id), MixerEvent::OverlayOver(id)]);
    }

    #[test]
    fn a_clip_over_the_end_finishes_the_offset_before_it() {
        let mut studio = Studio::new();
        let item = studio.item(0, Some(4 * SECOND as i64 + 7));
        studio.overlay(
            Cue::End {
                item,
                offset: SECOND as u32,
            },
            0.5,
            300,
            20,
        );
        let program = studio.render(5 * SECOND);
        let end = 3 * SECOND + 7;
        assert_eq!(sounding(&program, SONG / 2, 300), end - 20 * BLOCK_FRAMES..end);
    }

    #[test]
    fn a_clip_longer_than_the_rest_starts_at_once_but_not_over_the_item_before() {
        let mut studio = Studio::new();
        let current = studio.item(-(SECOND as i64), Some(SECOND as i64));
        let next = studio.item(SECOND as i64, Some(2 * SECOND as i64));
        for item in [current, next] {
            studio.overlay(Cue::End { item, offset: 0 }, 0.5, 300, 60);
        }
        let program = studio.render(5 * SECOND);
        // The program is still being turned down when it is needed.
        assert_eq!(sounding(&program, SONG / 2, 300), FADE..FADE + 120 * BLOCK_FRAMES);

        let mut studio = Studio::new();
        let next = studio.item(SECOND as i64, Some(2 * SECOND as i64));
        studio.overlay(Cue::End { item: next, offset: 0 }, 0.5, 300, 60);
        let program = studio.render(5 * SECOND);
        assert_eq!(sounding(&program, SONG / 2, 300).start, SECOND);
    }

    #[test]
    fn clips_over_the_same_end_follow_each_other_without_a_gap() {
        let mut studio = Studio::new();
        let item = studio.item(0, Some(4 * SECOND as i64));
        let cue = Cue::End { item, offset: 0 };
        let first = studio.overlay(cue, 0.5, 300, 20);
        let second = studio.overlay(cue, 0.5, 400, 30);
        let program = studio.render(5 * SECOND);
        let end = 4 * SECOND;
        let change = end - 30 * BLOCK_FRAMES;
        assert_eq!(sounding(&program, SONG / 2, 300), change - 20 * BLOCK_FRAMES..change);
        assert_eq!(sounding(&program, SONG / 2, 400), change..end);
        assert_eq!(
            studio.events(),
            [
                MixerEvent::OverlayBegun(first),
                MixerEvent::OverlayTaken(second),
                MixerEvent::OverlayOver(first),
                MixerEvent::OverlayBegun(second),
                MixerEvent::OverlayOver(second)
            ]
        );
    }

    #[test]
    fn a_clip_that_falls_due_during_another_one_follows_it() {
        let mut studio = Studio::new();
        // Both end long before the first clip does.
        let short = studio.item(0, Some(SECOND as i64));
        let next = studio.item(SECOND as i64, Some(2 * SECOND as i64));
        let first = studio.overlay(Cue::After(FADE as u64), 0.5, 300, 300);
        let over_the_end = studio.overlay(Cue::End { item: next, offset: 0 }, 0.5, 400, 20);
        let grace = Some(0);
        let over_the_beginning = studio.overlay(
            Cue::Beginning {
                item: short,
                offset: 9_000,
                grace,
            },
            0.5,
            500,
            20,
        );
        let mut program = studio.render(3 * SECOND);
        // The queue has moved on meanwhile.
        for id in [over_the_end, over_the_beginning] {
            assert!(studio.mixer.remove_overlay(id).is_none());
        }
        program.extend(studio.render(5 * SECOND));

        let end = FADE + 300 * BLOCK_FRAMES;
        assert_eq!(sounding(&program, SONG / 2, 300), FADE..end);
        assert_eq!(
            sounding(&program, SONG / 2, 500),
            end..end + 20 * BLOCK_FRAMES,
            "in the order they fell due"
        );
        assert_eq!(sounding(&program, SONG / 2, 400), end + 20 * BLOCK_FRAMES..end + 40 * BLOCK_FRAMES);
        assert_eq!(
            studio.events()[..3],
            [
                MixerEvent::OverlayBegun(first),
                MixerEvent::OverlayTaken(over_the_beginning),
                MixerEvent::OverlayTaken(over_the_end)
            ]
        );
    }

    #[test]
    fn a_clip_does_not_follow_another_one_for_ever() {
        for (blocks, is_heard) in [(5_900, true), (6_100, false)] {
            let mut studio = Studio::new();
            let (first, sender) = studio.unfinished_overlay(Cue::After(0), 0.5, 300, PREROLL);
            let second = studio.overlay(Cue::After(0), 0.5, 400, 10);
            for _ in PREROLL..blocks {
                studio.render(BLOCK_FRAMES);
                sender.try_send([300; BLOCK_SAMPLES]).unwrap();
            }
            drop(sender);
            studio.render(2 * FADE);
            let events = studio.events();
            assert_eq!(events[..2], [MixerEvent::OverlayBegun(first), MixerEvent::OverlayTaken(second)]);
            assert_eq!(
                events.contains(&MixerEvent::OverlayBegun(second)),
                is_heard,
                "after {blocks} blocks"
            );
            assert!(events.contains(&MixerEvent::OverlayOver(second)));
        }
    }

    #[test]
    fn a_clip_right_after_another_one_is_still_on_time() {
        let mut studio = Studio::new();
        studio.overlay(Cue::After(FADE as u64), 0.5, 300, 20);
        let start = FADE + 20 * BLOCK_FRAMES + 1_000;
        studio.overlay(Cue::After(start as u64), 0.5, 400, 20);
        let program = studio.render(2 * SECOND);
        assert_eq!(sounding(&program, SONG / 2, 400).start, start);
    }

    #[test]
    fn a_loud_sum_is_turned_down_instead_of_wrapping() {
        for level in [30_000, -30_000] {
            let mut studio = Studio::new();
            studio.playout.level = level;
            studio.overlay(Cue::After(0), 1.0, level, 10);
            let program = studio.render(10 * BLOCK_FRAMES);
            assert!(program.iter().all(|sample| sample.signum() == level.signum()), "it wrapped");
            assert!(program.iter().all(|sample| sample.unsigned_abs() >= i16::MAX as u16 - 1));
            // Recovers to the exact samples of the program.
            studio.render(SECOND);
            assert_eq!(studio.render(BLOCK_FRAMES), [level; BLOCK_FRAMES]);
        }
    }

    #[test]
    fn a_dj_or_a_pause_cuts_a_clip_off_quickly() {
        let mut studio = Studio::new();
        let id = studio.overlay(Cue::After(0), 0.5, 3_000, 200);
        let waiting = studio.overlay(Cue::After(3 * SECOND as u64), 0.5, 3_000, 200);
        let following = studio.overlay(Cue::After(0), 0.5, 3_000, 200);
        studio.render(FADE + BLOCK_FRAMES);
        let dj = Uuid::new_v4();
        let transition = LiveTransition {
            buffer: std::time::Duration::ZERO,
            before: None,
            after: None,
        };
        studio.mixer.connect(dj, transition);
        studio.mixer.push(&vec![1_000; SECOND * CHANNELS]);
        let program = studio.render(SECOND / 2);
        assert_eq!(program[0], 4_000, "neither a click nor a DJ who is turned down");
        assert!(program[..RELEASE]
            .windows(2)
            .all(|pair| pair[0] >= pair[1] && pair[0] - pair[1] <= 1));
        assert!(program[RELEASE..].iter().all(|sample| *sample == 1_000));
        assert_eq!(
            studio.events(),
            [
                MixerEvent::OverlayBegun(id),
                MixerEvent::OverlayTaken(following),
                MixerEvent::OnAir(dj),
                MixerEvent::OverlayOver(following),
                MixerEvent::OverlayOver(id)
            ]
        );
        studio.render(3 * SECOND);
        assert_eq!(studio.events(), [], "nothing begins over a DJ");
        assert!(studio.mixer.remove_overlay(waiting).is_some());

        let mut studio = Studio::new();
        let id = studio.overlay(Cue::After(0), 0.5, 3_000, 200);
        let waiting = studio.overlay(Cue::After(0), 0.5, 3_000, 200);
        studio.render(FADE + BLOCK_FRAMES);
        studio.playout.open = false;
        let program = studio.render(SECOND);
        assert!(program[0] > 2_900 && program[RELEASE..].iter().all(|sample| *sample == 0));
        assert_eq!(
            studio.events(),
            [
                MixerEvent::OverlayBegun(id),
                MixerEvent::OverlayTaken(waiting),
                MixerEvent::OverlayOver(id)
            ]
        );
        studio.playout.open = true;
        studio.render(BLOCK_FRAMES);
        assert_eq!(studio.events(), [MixerEvent::OverlayBegun(waiting)]);
    }

    #[test]
    fn a_pause_during_the_fade_before_a_clip_drops_it_unheard() {
        let mut studio = Studio::new();
        let id = studio.overlay(Cue::After(0), 0.5, 3_000, 200);
        studio.render(FADE / 2);
        studio.playout.open = false;
        assert!(studio.render(SECOND).iter().all(|sample| *sample == 0));
        assert_eq!(studio.events(), [MixerEvent::OverlayBegun(id), MixerEvent::OverlayOver(id)]);
        studio.playout.open = true;
        assert!(studio.render(SECOND).iter().all(|sample| *sample == SONG));
    }

    #[test]
    fn a_slow_decoder_makes_a_gap_and_not_an_end() {
        let mut studio = Studio::new();
        let (id, sender) = studio.unfinished_overlay(Cue::After(0), 0.5, 3_000, PREROLL - 1);
        assert_eq!(studio.render(SECOND), vec![SONG; SECOND], "waits for the decoder");
        sender.try_send([3_000; BLOCK_SAMPLES]).unwrap();
        studio.render(FADE + PREROLL * BLOCK_FRAMES);
        assert_eq!(studio.render(3 * BLOCK_FRAMES), [SONG / 2; 3 * BLOCK_FRAMES]);
        assert_eq!(studio.events(), [MixerEvent::OverlayBegun(id)]);
        sender.try_send([3_000; BLOCK_SAMPLES]).unwrap();
        drop(sender);
        assert_eq!(studio.render(BLOCK_FRAMES), [SONG / 2 + 3_000; BLOCK_FRAMES]);
        studio.render(BLOCK_FRAMES);
        assert_eq!(studio.events(), [MixerEvent::OverlayOver(id)]);
    }

    #[test]
    fn an_overlay_of_a_gone_item_or_one_that_is_too_late_stays_silent() {
        let mut studio = Studio::new();
        let over = studio.item(-10 * SECOND as i64, Some(0));
        let long_ago = studio.item(-10 * SECOND as i64, None);
        for (item, grace) in [(Uuid::new_v4(), None), (over, None), (long_ago, Some(9 * SECOND as u32 - 1))] {
            let offset = SECOND as u32;
            studio.overlay(Cue::Beginning { item, offset, grace }, 0.5, 300, 10);
            studio.overlay(Cue::End { item, offset }, 0.5, 300, 10);
        }
        assert_eq!(studio.render(SECOND), vec![SONG; SECOND]);
        assert_eq!(studio.events(), []);

        let id = studio.overlay(
            Cue::Beginning {
                item: long_ago,
                offset: SECOND as u32,
                grace: None,
            },
            0.5,
            300,
            10,
        );
        studio.render(BLOCK_FRAMES);
        assert_eq!(studio.events(), [MixerEvent::OverlayBegun(id)], "one inserted by hand may be late");
    }

    #[test]
    fn an_offset_beyond_a_short_item_still_starts_over_it() {
        let mut studio = Studio::new();
        let item = studio.item(0, Some(SECOND as i64));
        studio.overlay(
            Cue::Beginning {
                item,
                offset: 60 * SECOND as u32,
                grace: None,
            },
            0.5,
            300,
            10,
        );
        assert_eq!(sounding(&studio.render(2 * SECOND), SONG / 2, 300).start, SECOND - 1);
    }

    #[test]
    fn an_overlay_that_began_is_out_of_reach_and_does_not_repeat() {
        let mut studio = Studio::new();
        let id = studio.overlay(Cue::After(0), 1.0, 300, 10);
        studio.render(BLOCK_FRAMES);
        assert!(studio.mixer.remove_overlay(id).is_none());
        // The queue has not heard of the start yet.
        let (_, receiver) = mpsc::channel(1);
        studio.mixer.add_overlay(Overlay {
            id,
            cue: Cue::After(0),
            duck: 1.0,
            clip: Clip::new(receiver, Arc::default()),
        });
        assert!(studio.mixer.remove_overlay(id).is_none());
        assert_eq!(studio.render(BLOCK_FRAMES), [SONG + 300; BLOCK_FRAMES]);
    }
}
