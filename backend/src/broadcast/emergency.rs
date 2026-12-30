//! Songs that stand in while the playout delivers nothing. Pure sample
//! arithmetic like [`super::mixer`], which it is a part of; which songs these
//! are is decided elsewhere ([`crate::emergency::supply`]).
//!
//! Lengths and times are in frames.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use uuid::Uuid;

use super::clip;
use super::mixer::MixerEvent;
use super::overlay::{Clip, Supply};
use super::{samples_in_ms, BLOCK_SAMPLES, CHANNELS};

/// How long a song takes to fade out once the playout is back.
const FADE: usize = samples_in_ms(400) / CHANNELS;
/// How long before it is needed the first song is asked for. Its decoder has
/// to start, and it may turn out to be broken.
const LEAD: usize = samples_in_ms(2_000) / CHANNELS;
/// A decoder that delivers nothing for this long is given up.
const PATIENCE: usize = samples_in_ms(5_000) / CHANNELS;

/// What listeners are told about a song that stands in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EmergencyTrack {
    pub song_id: Uuid,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    /// Seconds.
    pub duration: i32,
    pub has_cover: bool,
}

/// What the mixer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Demand {
    Song,
    /// The last one could not be played.
    Replacement,
}

struct Song {
    track: Arc<EmergencyTrack>,
    clip: Clip,
    /// How long its decoder has been behind.
    waited: usize,
}

/// Counts how long nothing was delivered, and fills in after that.
pub(crate) struct Emergency {
    /// `None` while it is turned off.
    after: Option<usize>,
    /// Paused by the user: the silence is wanted.
    is_paused: bool,
    silence: usize,
    /// A song was asked for and is not here yet.
    is_asked: bool,
    next: Option<Song>,
    current: Option<Song>,
    /// From the first song until the playout is back, also between two songs.
    is_on: bool,
    /// The song that fades out, and how much of that is left.
    leaving: Option<(Clip, usize)>,
}

impl Emergency {
    pub fn new() -> Self {
        Self {
            after: None,
            is_paused: false,
            silence: 0,
            is_asked: false,
            next: None,
            current: None,
            is_on: false,
            leaving: None,
        }
    }

    /// `None` turns it off.
    pub fn configure(&mut self, after: Option<Duration>) {
        self.after = after.map(|after| clip::frames(after) as usize);
    }

    pub fn set_paused(&mut self, is_paused: bool) {
        self.is_paused = is_paused;
    }

    /// The song that was asked for. Returned when it is not needed any more.
    pub fn supply(&mut self, track: Arc<EmergencyTrack>, clip: Clip) -> Option<Clip> {
        if !std::mem::take(&mut self.is_asked) {
            return Some(clip);
        }
        self.next = Some(Song { track, clip, waited: 0 });
        None
    }

    /// The song that is heard.
    pub fn track(&self) -> Option<Arc<EmergencyTrack>> {
        self.current.as_ref().map(|song| song.track.clone())
    }

    /// A DJ is on air. What was heard before them has been faded out already.
    pub fn yield_to_dj(&mut self, events: &mut Vec<MixerEvent>) {
        self.step_down(events);
        self.leaving = None;
    }

    /// Adds a song to `out`, of which the playout has just `delivered` so many
    /// samples; the rest is silent. At most one block.
    pub fn render(&mut self, delivered: usize, out: &mut [i16], events: &mut Vec<MixerEvent>) {
        match self.after.filter(|_| delivered == 0 && !self.is_paused) {
            Some(after) => {
                let frames = out.len() / CHANNELS;
                self.silence = self.silence.saturating_add(frames);
                self.look_after_next(after, frames, events);
                if self.silence > after {
                    self.play(out, events);
                }
            }
            None => self.step_down(events),
        }
        self.fade_out(out);
    }

    fn step_down(&mut self, events: &mut Vec<MixerEvent>) {
        self.silence = 0;
        self.is_asked = false;
        self.next = None;
        if let Some(song) = self.current.take() {
            self.leaving = Some((song.clip, FADE));
        }
        if std::mem::take(&mut self.is_on) {
            events.push(MixerEvent::EmergencyOver);
        }
    }

    fn look_after_next(&mut self, after: usize, frames: usize, events: &mut Vec<MixerEvent>) {
        let Some(next) = &mut self.next else {
            if !self.is_asked && self.silence + LEAD >= after {
                self.is_asked = true;
                events.push(MixerEvent::EmergencyNeeded);
            }
            return;
        };
        if next.clip.can_start() {
            return;
        }
        next.waited += frames;
        if next.clip.has_failed() || next.waited > PATIENCE {
            self.next = None;
            // The answer is another song.
            self.is_asked = true;
            events.push(MixerEvent::EmergencyUnplayable);
        }
    }

    fn play(&mut self, out: &mut [i16], events: &mut Vec<MixerEvent>) {
        let mut filled = 0;
        while filled < out.len() {
            let Some(song) = &mut self.current else {
                let Some(next) = self.next.take_if(|next| next.clip.can_start()) else {
                    return;
                };
                self.current = Some(Song { waited: 0, ..next });
                self.is_on = true;
                events.push(MixerEvent::EmergencyBegun);
                continue;
            };
            let rest = &mut out[filled..];
            match song.clip.supply() {
                Supply::Ready(frames) => {
                    let samples = song.clip.take(frames.min(rest.len() / CHANNELS));
                    rest[..samples.len()].copy_from_slice(samples);
                    filled += samples.len();
                    song.waited = 0;
                }
                Supply::Late => {
                    song.waited += rest.len() / CHANNELS;
                    if song.waited <= PATIENCE {
                        return;
                    }
                    self.current = None;
                }
                Supply::Ended => self.current = None,
            }
        }
    }

    fn fade_out(&mut self, out: &mut [i16]) {
        let Some((clip, left)) = &mut self.leaving else {
            return;
        };
        let mut song = [0; BLOCK_SAMPLES];
        let song = &mut song[..out.len().min(*left * CHANNELS)];
        let mut filled = 0;
        while filled < song.len() {
            // A decoder that is behind now has missed its chance.
            let Supply::Ready(frames) = clip.supply() else { break };
            let samples = clip.take(frames.min((song.len() - filled) / CHANNELS));
            song[filled..filled + samples.len()].copy_from_slice(samples);
            filled += samples.len();
        }
        let (out, _) = out.as_chunks_mut::<CHANNELS>();
        let (song, _) = song.as_chunks::<CHANNELS>();
        for (frame, song) in out.iter_mut().zip(song) {
            for (sample, song) in frame.iter_mut().zip(song) {
                // The fade is at most 1, so the faded sample always fits.
                *sample = sample.saturating_add((i64::from(*song) * *left as i64 / FADE as i64) as i16);
            }
            *left -= 1;
        }
        if *left == 0 {
            self.leaving = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use tokio::sync::mpsc;

    use super::super::capture::Parts;
    use super::super::mixer::{LiveTransition, PcmSource, ProgramMixer};
    use super::super::overlay::DECODED_BLOCKS;
    use super::super::processing::Samples;
    use super::super::{BLOCK_FRAMES, SAMPLE_RATE};
    use super::*;

    const SONG: i16 = 10_000;
    const STAND_IN: i16 = 5_000;
    const SECOND: usize = SAMPLE_RATE as usize;
    /// Blocks in a second.
    const SECOND_BLOCKS: usize = 50;
    const AFTER: usize = 3 * SECOND;

    /// A song at a constant level, or nothing.
    struct Playout(Option<i16>);

    impl PcmSource for Playout {
        fn read(&mut self, out: &mut [i16]) -> usize {
            let Some(level) = self.0 else { return 0 };
            out.fill(level);
            out.len()
        }

        fn is_open(&self) -> bool {
            self.0.is_some()
        }
    }

    struct Studio {
        mixer: ProgramMixer,
        playout: Playout,
        events: Vec<MixerEvent>,
    }

    impl Studio {
        /// A station that has just gone silent.
        fn new() -> Self {
            let mut mixer = ProgramMixer::new();
            mixer.emergency.configure(Some(Duration::from_secs(3)));
            Self {
                mixer,
                playout: Playout(None),
                events: Vec::new(),
            }
        }

        /// The left channel of the next frames.
        fn render(&mut self, frames: usize) -> Vec<i16> {
            let mut out = vec![i16::MAX; frames * CHANNELS];
            for block in out.chunks_mut(BLOCK_SAMPLES) {
                self.mixer.render(&mut self.playout, block, &mut Parts::new(), &mut self.events);
            }
            out.as_chunks::<CHANNELS>().0.iter().map(|frame| frame[0]).collect()
        }

        fn events(&mut self) -> Vec<MixerEvent> {
            std::mem::take(&mut self.events)
        }

        /// Hands over a song at a constant level that is decoded already.
        /// Whether it was needed.
        fn supply(&mut self, title: &str, level: i16, blocks: usize) -> bool {
            self.supply_unfinished(title, level, blocks).0
        }

        fn supply_unfinished(&mut self, title: &str, level: i16, blocks: usize) -> (bool, mpsc::Sender<Samples>) {
            let (sender, receiver) = mpsc::channel(DECODED_BLOCKS);
            for _ in 0..blocks {
                sender.try_send([level; BLOCK_SAMPLES]).unwrap();
            }
            let clip = Clip::new(receiver, Arc::new(AtomicU64::new(0)));
            let track = Arc::new(EmergencyTrack {
                song_id: Uuid::nil(),
                title: title.into(),
                artist: String::new(),
                artists: Vec::new(),
                album: String::new(),
                duration: 0,
                has_cover: false,
            });
            (self.mixer.emergency.supply(track, clip).is_none(), sender)
        }

        /// Waits until a song is asked for, and hands it over.
        fn stand_in(&mut self) {
            self.render(SECOND);
            assert_eq!(self.events(), [MixerEvent::EmergencyNeeded]);
            assert!(self.supply("First", STAND_IN, 5 * SECOND_BLOCKS));
            self.render(AFTER - SECOND + 2 * BLOCK_FRAMES);
            assert_eq!(self.events(), [MixerEvent::EmergencyBegun, MixerEvent::EmergencyNeeded]);
        }

        fn connect(&mut self) -> Uuid {
            let id = Uuid::new_v4();
            let transition = LiveTransition {
                buffer: Duration::from_millis(20),
                before: None,
                after: None,
            };
            self.mixer.connect(id, transition);
            id
        }
    }

    fn all(program: &[i16], level: i16) -> bool {
        !program.is_empty() && program.iter().all(|sample| *sample == level)
    }

    #[test]
    fn a_song_is_heard_after_the_delay_and_not_before() {
        let mut studio = Studio::new();
        let early = studio.render(SECOND - BLOCK_FRAMES);
        assert!(all(&early, 0));
        assert_eq!(studio.events(), [], "a short gap starts no decoder");
        studio.render(BLOCK_FRAMES);
        assert_eq!(studio.events(), [MixerEvent::EmergencyNeeded]);
        assert!(studio.supply("First", STAND_IN, SECOND_BLOCKS));
        assert!(!studio.supply("Second", STAND_IN, SECOND_BLOCKS), "asked for once");

        assert!(all(&studio.render(AFTER - SECOND), 0));
        assert_eq!(studio.events(), []);
        assert!(all(&studio.render(BLOCK_FRAMES), STAND_IN));
        assert_eq!(studio.events(), [MixerEvent::EmergencyBegun]);
        assert_eq!(studio.mixer.emergency.track().unwrap().title, "First");
    }

    #[test]
    fn songs_follow_each_other_without_a_gap_for_as_long_as_it_takes() {
        let mut studio = Studio::new();
        studio.stand_in();
        for _ in 0..5 {
            assert!(studio.supply("Next", STAND_IN, 5 * SECOND_BLOCKS));
            assert!(all(&studio.render(5 * SECOND), STAND_IN));
            assert_eq!(studio.events(), [MixerEvent::EmergencyBegun, MixerEvent::EmergencyNeeded]);
        }
    }

    #[test]
    fn the_playout_takes_over_at_once_and_the_song_fades_out() {
        let mut studio = Studio::new();
        studio.stand_in();
        studio.playout.0 = Some(SONG);
        let program = studio.render(SECOND);
        assert_eq!(studio.events(), [MixerEvent::EmergencyOver]);
        assert_eq!(program[0], SONG + STAND_IN, "no jump");
        assert!(program.windows(2).all(|pair| pair[1] <= pair[0]));
        assert!(all(&program[SECOND / 2..], SONG), "within half a second");
        assert!(!studio.supply("Late", STAND_IN, SECOND_BLOCKS), "not needed any more");

        // The next failure counts from the beginning.
        studio.playout.0 = None;
        assert!(all(&studio.render(AFTER), 0));
        assert_eq!(studio.events(), [MixerEvent::EmergencyNeeded]);
    }

    #[test]
    fn short_gaps_never_add_up() {
        let mut studio = Studio::new();
        for _ in 0..10 {
            studio.playout.0 = None;
            studio.render(2 * SECOND);
            studio.supply("First", STAND_IN, SECOND_BLOCKS);
            studio.playout.0 = Some(SONG);
            assert!(all(&studio.render(BLOCK_FRAMES), SONG));
        }
        assert!(studio.events().iter().all(|event| *event == MixerEvent::EmergencyNeeded));
    }

    #[test]
    fn a_pause_is_silent_and_ends_the_song() {
        let mut studio = Studio::new();
        studio.mixer.emergency.set_paused(true);
        assert!(all(&studio.render(3 * AFTER), 0));
        assert_eq!(studio.events(), []);

        studio.mixer.emergency.set_paused(false);
        studio.stand_in();
        studio.mixer.emergency.set_paused(true);
        let program = studio.render(SECOND);
        assert_eq!(program[0], STAND_IN);
        assert!(all(&program[SECOND / 2..], 0));
        assert_eq!(studio.events(), [MixerEvent::EmergencyOver]);
        assert!(all(&studio.render(3 * AFTER), 0));
    }

    #[test]
    fn a_dj_is_never_covered_and_the_silence_after_them_counts_anew() {
        let mut studio = Studio::new();
        studio.stand_in();
        let dj = studio.connect();
        studio.mixer.push(&[7; BLOCK_SAMPLES]);
        assert!(all(&studio.render(BLOCK_FRAMES), 7));
        assert_eq!(studio.events(), [MixerEvent::EmergencyOver, MixerEvent::OnAir(dj)]);

        // Their connection is stuck.
        assert!(all(&studio.render(3 * AFTER), 0));
        assert_eq!(studio.events(), []);

        studio.mixer.playout_held();
        studio.mixer.leave();
        assert!(all(&studio.render(SECOND - BLOCK_FRAMES), 0));
        assert_eq!(studio.events(), [MixerEvent::PlayoutNeeded, MixerEvent::Over(dj)]);
        studio.render(2 * BLOCK_FRAMES);
        assert_eq!(studio.events(), [MixerEvent::EmergencyNeeded]);
    }

    #[test]
    fn nothing_happens_while_it_is_turned_off() {
        let mut studio = Studio::new();
        studio.stand_in();
        studio.mixer.emergency.configure(None);
        assert!(all(&studio.render(SECOND)[SECOND / 2..], 0));
        assert_eq!(studio.events(), [MixerEvent::EmergencyOver]);
        assert!(all(&studio.render(3 * AFTER), 0));
        assert_eq!(studio.events(), []);
    }

    #[test]
    fn a_broken_song_is_reported_once_and_its_replacement_is_heard() {
        let mut studio = Studio::new();
        studio.render(SECOND);
        studio.events();
        assert!(studio.supply("Broken", STAND_IN, 0));
        studio.render(SECOND);
        assert_eq!(studio.events(), [MixerEvent::EmergencyUnplayable]);
        // Nobody answers for a while.
        assert!(all(&studio.render(3 * AFTER), 0));
        assert_eq!(studio.events(), [], "asking again and again would not help");

        assert!(studio.supply("Works", STAND_IN, SECOND_BLOCKS));
        assert!(all(&studio.render(BLOCK_FRAMES), STAND_IN));
        assert_eq!(studio.events(), [MixerEvent::EmergencyBegun]);
    }

    #[test]
    fn a_decoder_that_hangs_is_given_up() {
        let mut studio = Studio::new();
        studio.render(SECOND);
        studio.events();
        let (_, never_starts) = studio.supply_unfinished("Hangs", STAND_IN, 0);
        studio.render(6 * SECOND);
        assert_eq!(studio.events(), [MixerEvent::EmergencyUnplayable]);

        // In the middle of a song, with the next one ready.
        let (_, stops) = studio.supply_unfinished("Stops", STAND_IN, SECOND_BLOCKS);
        studio.render(SECOND);
        assert_eq!(studio.events(), [MixerEvent::EmergencyBegun, MixerEvent::EmergencyNeeded]);
        assert!(studio.supply("Next", 3_000, SECOND_BLOCKS));
        assert_eq!(studio.render(6 * SECOND).last(), Some(&3_000));
        assert_eq!(studio.events(), [MixerEvent::EmergencyBegun, MixerEvent::EmergencyNeeded]);
        drop((never_starts, stops));
    }
}
