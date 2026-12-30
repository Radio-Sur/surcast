//! Jingles started by hand: heard at once over whatever is on air, a DJ
//! included. A voice of its own, mixed after everything else, so nothing that
//! happens to the program ends it. Pure sample arithmetic like
//! [`super::mixer`], which it is a part of.
//!
//! Lengths and times are in frames.

use super::mixer::MixerEvent;
use super::overlay::{Clip, Layer, Supply, RELEASE};
use super::{BLOCK_FRAMES, CHANNELS};

pub(crate) struct DeckClip {
    /// Linear volume of everything underneath.
    pub duck: f32,
    /// Whether it is part of a clean recording.
    pub keep: bool,
    pub clip: Clip,
}

struct Playing {
    clip: Clip,
    keep: bool,
    /// What is left of the clip once it was cut off.
    release: Option<usize>,
    /// Whether the clip delivers now.
    sounds: bool,
}

/// At most one clip is heard at a time.
pub(crate) struct Deck {
    /// Begins as soon as enough of it is decoded and nothing else is heard.
    next: Option<DeckClip>,
    playing: Option<Playing>,
    program: Layer,
    /// The DJ as sent, while the program has them faded.
    dj: Layer,
    /// What is heard with only the clips that are kept.
    clean: Layer,
}

impl Deck {
    pub fn new() -> Self {
        Self {
            next: None,
            playing: None,
            program: Layer::CLEAR,
            dj: Layer::CLEAR,
            clean: Layer::CLEAR,
        }
    }

    /// Replaces the clip that is heard. Returns the one that did not begin
    /// because of this.
    pub fn play(&mut self, clip: DeckClip) -> Option<DeckClip> {
        self.cut_off();
        self.next.replace(clip)
    }

    /// Fades out the clip that is heard. Returns the one that did not begin
    /// because of this.
    pub fn stop(&mut self) -> Option<DeckClip> {
        self.cut_off();
        self.next.take()
    }

    fn cut_off(&mut self) {
        if let Some(playing) = &mut self.playing {
            playing.release.get_or_insert(RELEASE);
        }
    }

    /// Whether a clip that is kept is heard from the next frame on.
    pub fn is_kept_heard(&self) -> bool {
        self.playing.as_ref().is_some_and(|playing| playing.keep)
    }

    /// Lays the clip over `out`, whole frames of the finished program, not more
    /// than the last [`Self::advance`] allowed. `dj` and `clean` are the same
    /// frames for recordings, if there are any.
    pub fn mix(&mut self, out: &mut [i16], dj: Option<&mut [i16]>, clean: Option<&mut [i16]>) {
        let frames = out.len() / CHANNELS;
        let (voice, release, keep) = match &mut self.playing {
            Some(playing) => {
                let release = playing.release;
                playing.release = release.map(|left| left.saturating_sub(frames));
                let voice: &[i16] = if playing.sounds { playing.clip.take(frames) } else { &[] };
                (voice, release, playing.keep)
            }
            None => (&[][..], None, false),
        };
        let volume = self.program.volume;
        self.program.mix(out, voice, release);
        match dj {
            Some(dj) => {
                self.dj.volume = volume;
                self.dj.mix(dj, voice, release);
            }
            // Goes on from there once a DJ is heard.
            None => self.dj = self.program,
        }
        self.clean.mix_kept(clean, frames, keep.then_some((voice, release)));
    }

    /// Applies every change that is due before the next frame. Returns after
    /// how many frames the next one may be.
    pub fn advance(&mut self, events: &mut Vec<MixerEvent>) -> usize {
        if let Some(playing) = &mut self.playing {
            if let Some(frames) = playing.unchanged_frames() {
                return frames;
            }
            events.push(MixerEvent::DeckOver);
            self.playing = None;
        }
        if let Some(next) = self.next.take_if(|next| next.clip.can_start()) {
            events.push(MixerEvent::DeckBegun);
            self.program.volume.fade_to(next.duck);
            self.clean.turn_down_for(next.keep, next.duck);
            let playing = self.playing.insert(Playing {
                clip: next.clip,
                keep: next.keep,
                release: None,
                sounds: false,
            });
            // A clip that can start has something to play.
            return playing.unchanged_frames().unwrap_or(1);
        }
        self.next.take_if(|next| next.clip.has_failed());
        // Not held down for the next clip: it may never be ready.
        self.program.volume.restore();
        self.clean.volume.restore();
        usize::MAX
    }
}

impl Playing {
    /// How long nothing changes. `None` when it is over.
    fn unchanged_frames(&mut self) -> Option<usize> {
        let release = self.release.unwrap_or(usize::MAX);
        if release == 0 {
            return None;
        }
        let supply = self.clip.supply();
        self.sounds = matches!(supply, Supply::Ready(_));
        match supply {
            Supply::Ready(frames) => Some(frames.min(release)),
            // Looks again with the next block of the program.
            Supply::Late => Some(BLOCK_FRAMES.min(release)),
            Supply::Ended => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::mpsc;
    use uuid::Uuid;

    use super::super::capture::Parts;
    use super::super::mixer::{LiveTransition, PcmSource, ProgramMixer};
    use super::super::overlay::{Cue, Overlay, DECODED_BLOCKS, FADE};
    use super::super::processing::Samples;
    use super::super::{BLOCK_SAMPLES, SAMPLE_RATE};
    use super::*;

    const SONG: i16 = 10_000;
    const DJ: i16 = 8_000;
    const JINGLE: i16 = 5_000;
    const SECOND: usize = SAMPLE_RATE as usize;
    /// Blocks in a second.
    const SECOND_BLOCKS: usize = 50;

    /// A song at a constant level, or nothing.
    struct Playout(Option<i16>);

    impl PcmSource for Playout {
        fn read(&mut self, out: &mut [i16]) -> usize {
            let Some(level) = self.0 else { return 0 };
            out.fill(level);
            out.len()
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
                playout: Playout(Some(SONG)),
                events: Vec::new(),
            }
        }

        /// Starts a clip at a constant level that is decoded already.
        fn press(&mut self, duck: f32, level: i16, blocks: usize) {
            drop(self.press_unfinished(duck, level, blocks));
        }

        fn press_unfinished(&mut self, duck: f32, level: i16, blocks: usize) -> mpsc::Sender<Samples> {
            let (clip, sender) = clip(level, blocks);
            self.mixer.deck.play(DeckClip { duck, keep: false, clip });
            sender
        }

        fn connect(&mut self) -> Uuid {
            let id = Uuid::new_v4();
            let fade = Some(Duration::from_millis(200));
            self.mixer.connect(
                id,
                LiveTransition {
                    buffer: Duration::from_millis(20),
                    before: fade,
                    after: fade,
                },
            );
            id
        }

        fn send(&mut self, frames: usize) {
            self.mixer.push(&vec![DJ; frames * CHANNELS]);
        }

        /// The left channel of the next frames.
        fn render(&mut self, frames: usize) -> Vec<i16> {
            let mut out = vec![0; frames * CHANNELS];
            for block in out.chunks_mut(BLOCK_SAMPLES) {
                self.mixer.render(&mut self.playout, block, &mut Parts::new(), &mut self.events);
            }
            out.as_chunks::<CHANNELS>()
                .0
                .iter()
                .map(|frame| {
                    assert_eq!(frame[0], frame[1]);
                    frame[0]
                })
                .collect()
        }

        fn events(&mut self) -> Vec<MixerEvent> {
            std::mem::take(&mut self.events)
        }
    }

    fn clip(level: i16, blocks: usize) -> (Clip, mpsc::Sender<Samples>) {
        let (sender, receiver) = mpsc::channel(DECODED_BLOCKS);
        for _ in 0..blocks {
            sender.try_send([level; BLOCK_SAMPLES]).unwrap();
        }
        let length = Arc::new(AtomicU64::new((blocks * BLOCK_FRAMES) as u64));
        (Clip::new(receiver, length), sender)
    }

    fn all(program: &[i16], level: i16) -> bool {
        !program.is_empty() && program.iter().all(|sample| *sample == level)
    }

    /// Checks that `with` is `without` and the jingle for `heard` frames, and
    /// the same afterwards.
    fn assert_adds_jingle(with: &[i16], without: &[i16], heard: usize) {
        assert_eq!(with.len(), without.len());
        for (index, (with, without)) in with.iter().zip(without).enumerate() {
            let jingle = if index < heard { JINGLE } else { 0 };
            assert_eq!(*with, without + jingle, "frame {index}");
        }
    }

    #[test]
    fn a_clip_begins_at_once_and_the_song_is_turned_down_until_it_ends() {
        let mut studio = Studio::new();
        studio.render(BLOCK_FRAMES);
        studio.press(0.25, JINGLE, SECOND_BLOCKS);
        let program = studio.render(2 * SECOND);
        assert!(program[0] > SONG + JINGLE - 10, "{}", program[0]);
        assert!(program[..FADE].windows(2).all(|pair| pair[1] <= pair[0]), "turned down smoothly");
        assert!(all(&program[FADE..SECOND], 2_500 + JINGLE));
        assert!(program[SECOND] < 2_600, "the clip has ended");
        assert!(program[SECOND..].windows(2).all(|pair| pair[1] >= pair[0]), "turned up smoothly");
        assert!(all(&program[SECOND + FADE..], SONG));
        assert_eq!(studio.events(), [MixerEvent::DeckBegun, MixerEvent::DeckOver]);
    }

    #[test]
    fn a_clip_is_heard_when_nothing_else_is() {
        let mut studio = Studio::new();
        studio.playout = Playout(None);
        studio.press(0.25, JINGLE, 10);
        // The blocks of the program and of the clip need not match.
        studio.render(100);
        let program = studio.render(10 * BLOCK_FRAMES);
        assert!(all(&program[..10 * BLOCK_FRAMES - 100], JINGLE));
        assert!(all(&program[10 * BLOCK_FRAMES - 100..], 0));
    }

    #[test]
    fn a_dj_is_turned_down_and_comes_back() {
        let mut studio = Studio::new();
        let dj = studio.connect();
        studio.send(5 * SECOND);
        studio.render(SECOND);
        assert_eq!(studio.events(), [MixerEvent::OnAir(dj)]);

        studio.press(0.25, JINGLE, SECOND_BLOCKS);
        let program = studio.render(2 * SECOND);
        assert!(program[0] > DJ + JINGLE - 10, "heard at once");
        assert!(all(&program[FADE..SECOND], 2_000 + JINGLE));
        assert!(all(&program[SECOND + FADE..], DJ));
        assert_eq!(studio.events(), [MixerEvent::DeckBegun, MixerEvent::DeckOver]);
    }

    #[test]
    fn a_dj_who_comes_and_leaves_changes_nothing_about_the_clip() {
        let show = |studio: &mut Studio| {
            let dj = studio.connect();
            studio.send(SECOND);
            let mut program = studio.render(SECOND / 2);
            assert!(studio.events().contains(&MixerEvent::OnAir(dj)));
            studio.mixer.playout_held();
            studio.mixer.leave();
            program.extend(studio.render(5 * SECOND / 2));
            assert!(studio.events().contains(&MixerEvent::Over(dj)));
            program
        };
        let without = show(&mut Studio::new());
        let mut studio = Studio::new();
        // Without ducking, so the program can be compared.
        studio.press(1.0, JINGLE, 2 * SECOND_BLOCKS);
        assert_adds_jingle(&show(&mut studio), &without, 2 * SECOND);
    }

    #[test]
    fn a_second_press_replaces_the_first_and_keeps_the_song_down() {
        let mut studio = Studio::new();
        studio.press(0.25, JINGLE, 3 * SECOND_BLOCKS);
        assert_eq!(studio.render(SECOND).last(), Some(&(2_500 + JINGLE)));
        // Only the last one counts.
        studio.press(0.25, 3_000, SECOND_BLOCKS);
        studio.press(0.25, 1_000, SECOND_BLOCKS);
        let program = studio.render(3 * SECOND);
        assert_eq!(program[0], 2_500 + JINGLE);
        assert!(program[..RELEASE].windows(2).all(|pair| pair[1] <= pair[0]), "fades out");
        assert!(program[RELEASE - 1] < 2_510, "the first one is gone");
        assert!(all(&program[RELEASE..RELEASE + SECOND], 2_500 + 1_000));
        assert!(all(&program[RELEASE + SECOND + FADE..], SONG));
        assert_eq!(
            studio.events(),
            [
                MixerEvent::DeckBegun,
                MixerEvent::DeckOver,
                MixerEvent::DeckBegun,
                MixerEvent::DeckOver
            ]
        );
    }

    #[test]
    fn stopping_fades_out_and_takes_back_what_was_to_follow() {
        let mut studio = Studio::new();
        assert!(studio.mixer.deck.stop().is_none(), "nothing to stop");
        studio.press(0.25, JINGLE, 3 * SECOND_BLOCKS);
        studio.render(SECOND);
        studio.press(0.25, 1_000, SECOND_BLOCKS);
        assert!(studio.mixer.deck.stop().is_some());
        let program = studio.render(SECOND);
        assert_eq!(program[0], 2_500 + JINGLE, "not cut");
        assert!(program[..RELEASE].windows(2).all(|pair| pair[1] <= pair[0]));
        assert!(program[RELEASE - 1] < 2_510);
        assert!(program[RELEASE..].windows(2).all(|pair| pair[1] >= pair[0]));
        assert!(all(&program[RELEASE + FADE..], SONG));
        assert_eq!(studio.events(), [MixerEvent::DeckBegun, MixerEvent::DeckOver]);
    }

    #[test]
    fn an_overlay_that_is_due_meanwhile_behaves_as_without_the_clip() {
        let overlaid = |studio: &mut Studio| {
            let id = Uuid::new_v4();
            studio.mixer.add_overlay(Overlay {
                id,
                cue: Cue::After(SECOND as u64 / 2),
                duck: 0.25,
                keep: false,
                clip: clip(3_000, SECOND_BLOCKS / 2).0,
            });
            let program = studio.render(3 * SECOND);
            let mut events = studio.events();
            events.retain(|event| !matches!(event, MixerEvent::DeckBegun | MixerEvent::DeckOver));
            assert_eq!(events, [MixerEvent::OverlayBegun(id), MixerEvent::OverlayOver(id)]);
            program
        };
        let without = overlaid(&mut Studio::new());
        assert!(without.contains(&(2_500 + 3_000)), "the overlay is heard");
        let mut studio = Studio::new();
        studio.press(1.0, JINGLE, 2 * SECOND_BLOCKS);
        assert_adds_jingle(&overlaid(&mut studio), &without, 2 * SECOND);
    }

    #[test]
    fn a_clip_that_cannot_be_decoded_leaves_nothing_turned_down() {
        let mut studio = Studio::new();
        studio.press(0.25, JINGLE, 0);
        assert!(all(&studio.render(SECOND), SONG));
        assert_eq!(studio.events(), []);

        // It fails in the middle, after a pause.
        let decoder = studio.press_unfinished(0.25, JINGLE, 10);
        let program = studio.render(SECOND);
        assert!(program[10 * BLOCK_FRAMES - 1] >= program[10 * BLOCK_FRAMES] + JINGLE);
        drop(decoder);
        assert!(all(&studio.render(SECOND)[FADE..], SONG));
        assert_eq!(studio.events(), [MixerEvent::DeckBegun, MixerEvent::DeckOver]);

        // It was to replace one that is heard.
        studio.press(0.25, JINGLE, 3 * SECOND_BLOCKS);
        studio.render(SECOND);
        studio.press(0.25, JINGLE, 0);
        assert!(all(&studio.render(SECOND)[RELEASE + FADE..], SONG));
        assert_eq!(studio.events(), [MixerEvent::DeckBegun, MixerEvent::DeckOver]);
    }

    #[test]
    fn a_clip_waits_until_enough_of_it_is_decoded() {
        let mut studio = Studio::new();
        let decoder = studio.press_unfinished(0.25, JINGLE, 1);
        assert!(all(&studio.render(SECOND), SONG));
        for _ in 0..SECOND_BLOCKS {
            decoder.try_send([JINGLE; BLOCK_SAMPLES]).unwrap();
        }
        assert!(studio.render(1)[0] > SONG);
        assert_eq!(studio.events(), [MixerEvent::DeckBegun]);
    }
}
