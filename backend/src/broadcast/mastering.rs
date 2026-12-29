//! Masters the program with master_me on the audio thread, without a delay.
//!
//! It processes either the whole program, clips included, or only what has no
//! measured loudness, before clips are laid over it: DJs above all. Measured
//! items were brought to the same loudness by their gain, so nothing stands
//! out either way.

use std::time::Duration;

use master_me::{Levels, MasterMe};

use super::limiter::Limiter;
use super::{samples_in_ms, BLOCK_FRAMES, BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};

/// How long the change between the original and the mastered signal takes, in
/// frames. The next song may begin in it, at a level that is meant for the one
/// before, so it is too short to be heard.
const FADE: usize = samples_in_ms(10) / CHANNELS;
/// The same for a song after a DJ, who needed another gain. The leveler gives
/// it up slowly, and what is left of it must not be heard.
const ADAPTATION: usize = samples_in_ms(8_000) / CHANNELS;
/// Full scale of master_me in units of the program.
const SCALE: f32 = 32_768.0;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    /// One for each of [`master_me::parameters`].
    pub values: Vec<f32>,
    /// Leaves items alone that have a measured loudness.
    pub only_unmeasured: bool,
}

/// Whose audio it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Live,
    /// See the fields of `Label`.
    Playout {
        is_measured: bool,
        overlap: usize,
    },
}

impl Origin {
    /// Nothing, or a song that stands in.
    pub const UNKNOWN: Self = Self::Playout {
        is_measured: false,
        overlap: 0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Status {
    Off,
    /// `is_heard` is false while a measured item is left alone.
    Running {
        is_heard: bool,
        levels: Levels,
    },
    /// The processor is not fast enough, so the original is heard.
    TooSlow,
}

pub(crate) struct Mastering {
    settings: Option<Settings>,
    chain: Option<Chain>,
    is_too_slow: bool,
}

/// What a new configuration needs. Made without holding up the audio thread.
pub(crate) struct Prepared {
    settings: Option<Settings>,
    dsp: Option<MasterMe>,
}

impl Prepared {
    pub fn new(settings: Option<Settings>) -> Self {
        Self {
            dsp: settings.as_ref().map(|settings| MasterMe::new(&settings.values)),
            settings,
        }
    }
}

struct Chain {
    dsp: MasterMe,
    limiter: Limiter,
    /// How much of the mastered signal is heard, from 0 to 1.
    share: f32,
    /// How much it changes with each frame.
    step: f32,
    /// Of what was processed last.
    was_live: bool,
    was_wanted: bool,
    load: Load,
}

impl Mastering {
    pub const fn new() -> Self {
        Self {
            settings: None,
            chain: None,
            is_too_slow: false,
        }
    }

    /// A change of the settings goes on with the levels it has. Drop what is
    /// returned elsewhere.
    pub fn configure(&mut self, prepared: Prepared) -> Option<MasterMe> {
        let Prepared { settings, dsp } = prepared;
        self.is_too_slow = false;
        self.settings = settings;
        let settings = self.settings.as_ref()?;
        if let Some(chain) = &mut self.chain {
            chain.dsp.set(&settings.values);
            return dsp;
        }
        self.chain = dsp.map(|dsp| Chain {
            dsp,
            limiter: Limiter::OPEN,
            share: 0.0,
            step: 0.0,
            was_live: false,
            was_wanted: false,
            load: Load::default(),
        });
        None
    }

    pub fn status(&self) -> Status {
        match &self.chain {
            _ if self.is_too_slow => Status::TooSlow,
            Some(chain) if self.settings.is_some() => Status::Running {
                is_heard: chain.share > 0.0,
                levels: chain.dsp.levels(),
            },
            _ => Status::Off,
        }
    }

    /// The next frames of one item or DJ, before anything is laid over them.
    pub fn process_source(&mut self, samples: &mut [i16], origin: Origin) {
        if !self.settings.as_ref().is_some_and(|settings| settings.only_unmeasured) {
            return;
        }
        let is_wanted = !matches!(origin, Origin::Playout { is_measured: true, .. });
        if let Some(chain) = &mut self.chain {
            chain.turn_to(origin, is_wanted);
        }
        self.process(samples, is_wanted);
    }

    /// The next frames as they would be heard.
    pub fn process_program(&mut self, samples: &mut [i16]) {
        // Fades out when it was turned off.
        let is_wanted = match &self.settings {
            Some(settings) if settings.only_unmeasured => return,
            settings => settings.is_some(),
        };
        if let Some(chain) = &mut self.chain {
            chain.step = 1.0 / FADE as f32;
        }
        self.process(samples, is_wanted);
    }

    /// At most one block. The mastered signal is made even while it is not
    /// heard, so that it has the right level at once when it is.
    fn process(&mut self, samples: &mut [i16], is_wanted: bool) {
        let Some(chain) = &mut self.chain else { return };
        if self.settings.is_none() && chain.share == 0.0 {
            self.chain = None;
            return;
        }
        chain.process(samples, is_wanted);
        if chain.load.is_too_high() {
            tracing::warn!("this processor is too slow for master_me; the original signal is on air");
            self.is_too_slow = true;
            self.settings = None;
        }
    }
}

impl Chain {
    /// Decides how the original and the mastered signal follow each other.
    fn turn_to(&mut self, origin: Origin, is_wanted: bool) {
        let is_live = origin == Origin::Live;
        if is_live != self.was_live {
            // Nothing of the one is left in the other, so there is nothing to
            // fade; but the gain for a DJ is not meant for the song after them.
            self.share = if is_live { 1.0 } else { 0.0 };
            self.step = 1.0 / ADAPTATION as f32;
        } else if is_wanted != self.was_wanted {
            let length = match origin {
                // Something loud that was turned down fades out by now, and
                // must not become loud again before it is gone.
                Origin::Playout { overlap, .. } if !is_wanted && self.dsp.levels().gain < 0.0 => overlap.max(FADE),
                _ => FADE,
            };
            self.step = 1.0 / length as f32;
        }
        self.was_live = is_live;
        self.was_wanted = is_wanted;
    }

    fn process(&mut self, samples: &mut [i16], is_wanted: bool) {
        let mut mastered = [0.0; BLOCK_SAMPLES];
        let mastered = &mut mastered[..samples.len()];
        for (target, sample) in mastered.iter_mut().zip(&*samples) {
            *target = f32::from(*sample) / SCALE;
        }
        let began = cpu_time();
        self.dsp.process(mastered);
        self.load.add(cpu_time().saturating_sub(began), samples.len() / CHANNELS);

        for (frame, mastered) in samples.chunks_exact_mut(CHANNELS).zip(mastered.chunks_exact(CHANNELS)) {
            let step = if is_wanted { self.step } else { -self.step };
            self.share = (self.share + step).clamp(0.0, 1.0);
            if self.share == 0.0 {
                self.limiter.recover(1);
                continue;
            }
            let mixed = [0, 1].map(|channel| {
                let original = f32::from(frame[channel]);
                original + (mastered[channel] * SCALE - original) * self.share
            });
            frame.copy_from_slice(&self.limiter.limit(mixed));
        }
    }
}

/// What the calculation costs. Only its own time counts: other programs that
/// keep the processor busy are no reason to turn it off.
#[derive(Default)]
struct Load {
    spent: Duration,
    frames: usize,
    is_too_high: bool,
}

impl Load {
    /// 2 s.
    const WINDOW: usize = 100 * BLOCK_FRAMES;
    /// Of real time. The rest of the audio thread needs some, too.
    const LIMIT: f64 = 0.6;

    fn add(&mut self, spent: Duration, frames: usize) {
        self.spent += spent;
        self.frames += frames;
        if self.frames >= Self::WINDOW {
            let available = self.frames as f64 / f64::from(SAMPLE_RATE);
            self.is_too_high = self.spent.as_secs_f64() > available * Self::LIMIT;
            self.spent = Duration::ZERO;
            self.frames = 0;
        }
    }

    fn is_too_high(&self) -> bool {
        self.is_too_high
    }
}

/// Of this thread.
fn cpu_time() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is valid for writes. The clock exists on every Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    use master_me::{parameters, Preset, PRESETS};
    use tokio::sync::mpsc;
    use uuid::Uuid;

    use super::*;
    use crate::broadcast::capture::Parts;
    use crate::broadcast::deck::DeckClip;
    use crate::broadcast::mixer::{Label, LiveTransition, PcmSource, ProgramMixer};
    use crate::broadcast::overlay::Clip;

    const TARGET: f32 = -16.0;

    fn tone(loudness: f32, frame: usize) -> [i16; CHANNELS] {
        let peak = 10f32.powf(loudness / 20.0) * SCALE;
        let phase = (frame * 997 % SAMPLE_RATE as usize) as f32 / SAMPLE_RATE as f32;
        [(peak * (phase * TAU).sin()) as i16; CHANNELS]
    }

    /// The loudness of a tone at 997 Hz is that of its peak.
    fn loudness(samples: &[i16]) -> f32 {
        let power = samples.iter().map(|sample| (f32::from(*sample) / SCALE).powi(2)).sum::<f32>();
        10.0 * (2.0 * power / samples.len() as f32).log10()
    }

    fn settings(preset: &str, only_unmeasured: bool) -> Settings {
        let mut values = Preset::find(preset).unwrap().values();
        let target = parameters().iter().position(|parameter| parameter.name == "target").unwrap();
        values[target] = TARGET;
        Settings { values, only_unmeasured }
    }

    fn one_second() -> usize {
        SAMPLE_RATE as usize * CHANNELS
    }

    struct Song {
        loudness: f32,
        is_measured: bool,
        overlap: usize,
        position: usize,
    }

    impl PcmSource for Song {
        fn read(&mut self, out: &mut [i16]) -> usize {
            for frame in out.chunks_exact_mut(CHANNELS) {
                frame.copy_from_slice(&tone(self.loudness, self.position));
                self.position += 1;
            }
            out.len()
        }

        fn label(&mut self) -> Option<Label> {
            Some(Label {
                item: Uuid::nil(),
                keep: true,
                is_measured: self.is_measured,
                overlap: self.overlap,
                frames: usize::MAX,
            })
        }
    }

    struct Studio {
        mixer: ProgramMixer,
        song: Song,
    }

    impl Studio {
        fn new(settings: Option<Settings>) -> Self {
            let mut mixer = ProgramMixer::new();
            mixer.mastering.configure(Prepared::new(settings));
            let song = Song {
                loudness: TARGET,
                is_measured: true,
                overlap: 0,
                position: 0,
            };
            Self { mixer, song }
        }

        fn render(&mut self, seconds: usize) -> Vec<i16> {
            let mut out = vec![0; seconds * one_second()];
            for block in out.chunks_mut(BLOCK_SAMPLES) {
                self.mixer.render(&mut self.song, block, &mut Parts::new(), &mut Vec::new());
            }
            out
        }

        fn connect_dj(&mut self, loudness: f32, seconds: usize) {
            let transition = LiveTransition {
                buffer: Duration::ZERO,
                before: None,
                after: Some(Duration::from_secs(1)),
            };
            self.mixer.connect(Uuid::new_v4(), transition);
            for second in 0..seconds {
                let frames = second * SAMPLE_RATE as usize..(second + 1) * SAMPLE_RATE as usize;
                self.mixer.push(&frames.flat_map(|frame| tone(loudness, frame)).collect::<Vec<_>>());
            }
        }

        fn status(&self) -> Status {
            self.mixer.mastering.status()
        }
    }

    fn is_heard(status: Status) -> bool {
        matches!(status, Status::Running { is_heard: true, .. })
    }

    #[test]
    fn a_quiet_dj_becomes_as_loud_as_the_songs_which_stay_as_they_are() {
        let mut direct = Studio::new(None);
        let mut studio = Studio::new(Some(settings("speech_general", true)));
        let song = studio.render(2);
        assert_eq!(song, direct.render(2), "a measured song");
        assert!(!is_heard(studio.status()));

        studio.connect_dj(TARGET - 12.0, 6);
        let mut show = studio.render(5);
        assert!(is_heard(studio.status()));
        for _ in 0..5 {
            // More than a few seconds would not fit into the buffer.
            studio.mixer.push(
                &(0..5 * SAMPLE_RATE as usize)
                    .flat_map(|frame| tone(TARGET - 12.0, frame))
                    .collect::<Vec<_>>(),
            );
            show.extend(studio.render(5));
        }
        let end = loudness(&show[show.len() - one_second()..]);
        assert!((end - TARGET).abs() < 2.0, "{end} LUFS");

        // The jingle was measured, so it has the right level already.
        let (sender, receiver) = mpsc::channel(64);
        for _ in 0..50 {
            sender.try_send([2_000; BLOCK_SAMPLES]).unwrap();
        }
        drop(sender);
        let clip = Clip::new(receiver, Arc::new(AtomicU64::new(50 * BLOCK_FRAMES as u64)));
        studio.mixer.deck.play(DeckClip {
            duck: 0.0,
            keep: false,
            clip,
        });
        studio.mixer.push(
            &(0..2 * SAMPLE_RATE as usize)
                .flat_map(|frame| tone(TARGET - 12.0, frame))
                .collect::<Vec<_>>(),
        );
        let jingle = studio.render(1);
        assert!(
            jingle.contains(&2_000) && !jingle.iter().any(|sample| *sample > 9_000),
            "the DJ is turned down"
        );

        // They leave: nothing of their gain reaches the song.
        studio.mixer.playout_held();
        studio.mixer.leave();
        let after = studio.render(4);
        let allowed = 10f32.powf((TARGET + 1.0) / 20.0) * SCALE * 2.0;
        assert!(after.iter().all(|sample| f32::from(*sample).abs() < allowed));
        let end = &after[after.len() - one_second()..];
        assert_eq!(loudness(end), loudness(&song[one_second()..]));
        assert!(!is_heard(studio.status()));
    }

    #[test]
    fn a_song_without_a_measurement_is_mastered_until_a_measured_one_follows() {
        let mut studio = Studio::new(Some(settings("speech_general", true)));
        studio.song.is_measured = false;
        studio.song.loudness = TARGET + 8.0;
        let heard = studio.render(15);
        let end = loudness(&heard[heard.len() - one_second()..]);
        assert!((end - TARGET).abs() < 1.0, "{end} LUFS");

        studio.song.is_measured = true;
        studio.song.loudness = TARGET;
        let next = studio.render(1);
        let faded = FADE * CHANNELS;
        assert!(
            (loudness(&next[faded..]) - TARGET).abs() < 0.1,
            "it does not get the gain of the one before"
        );
    }

    #[test]
    fn a_loud_song_stays_turned_down_until_it_has_faded_out() {
        let mut studio = Studio::new(Some(settings("speech_general", true)));
        studio.song.is_measured = false;
        studio.song.loudness = TARGET + 8.0;
        studio.render(15);
        // The next one begins, but for two seconds most of what is heard is this one.
        studio.song.is_measured = true;
        studio.song.overlap = 2 * SAMPLE_RATE as usize;
        let heard = studio.render(2);
        let levels: Vec<_> = heard.chunks(one_second() / 4).map(loudness).collect();
        assert!(levels[0] < TARGET + 1.5, "{levels:?}");
        assert!(
            levels.windows(2).all(|pair| (0.0..2.5).contains(&(pair[1] - pair[0]))),
            "{levels:?}"
        );
        assert!((loudness(&studio.render(1)) - TARGET - 8.0).abs() < 0.1);
    }

    #[test]
    fn a_song_does_not_get_the_gain_of_the_dj_before_it() {
        let mut studio = Studio::new(Some(settings("speech_general", true)));
        studio.connect_dj(TARGET - 20.0, 5);
        studio.render(4);
        for _ in 0..6 {
            studio.mixer.push(
                &(0..5 * SAMPLE_RATE as usize)
                    .flat_map(|frame| tone(TARGET - 20.0, frame))
                    .collect::<Vec<_>>(),
            );
            studio.render(5);
        }
        let Status::Running { levels, .. } = studio.status() else {
            panic!("it is on")
        };
        assert!(levels.gain > 8.0, "{levels:?}");
        studio.mixer.playout_held();
        studio.mixer.leave();
        studio.song.is_measured = false;
        let after = studio.render(8);
        let levels: Vec<_> = after.chunks(one_second() / 4).map(loudness).collect();
        // The DJ takes up to 2 s more.
        assert!(levels[4..].iter().all(|level| *level < TARGET + 4.0), "{levels:?}");
        assert!((levels.last().unwrap() - TARGET).abs() < 2.0, "{levels:?}");
        assert!(is_heard(studio.status()));
    }

    #[test]
    fn the_whole_program_is_mastered_and_the_original_comes_back_unchanged() {
        for preset in &PRESETS {
            let mut studio = Studio::new(Some(settings(preset.id, false)));
            studio.song.loudness = TARGET + 6.0;
            let heard = studio.render(12);
            let end = loudness(&heard[heard.len() - one_second()..]);
            assert!((end - TARGET).abs() < 1.5, "{}: {end} LUFS", preset.id);
            let Status::Running { is_heard: true, levels } = studio.status() else {
                panic!("{:?}", studio.status());
            };
            assert!((levels.input - TARGET - 6.0).abs() < 0.2, "{levels:?}");
            assert!((levels.output - end).abs() < 1.0 && levels.gain < -3.0, "{levels:?}");

            // Changed while it plays: no jump, and no start from the beginning.
            let mut changed = settings(preset.id, false);
            changed.values[0] = TARGET - 1.0;
            assert!(studio.mixer.mastering.configure(Prepared::new(Some(changed))).is_some());
            let next = loudness(&studio.render(1));
            assert!((next - end).abs() < 1.0, "{}: {next} after {end} LUFS", preset.id);

            studio.mixer.mastering.configure(Prepared::new(None));
            assert_eq!(studio.status(), Status::Off);
            let position = studio.song.position;
            let original = studio.render(1);
            let expected: Vec<i16> = (position..studio.song.position)
                .flat_map(|frame| tone(TARGET + 6.0, frame))
                .collect();
            assert_eq!(original[FADE * CHANNELS..], expected[FADE * CHANNELS..]);
            assert!(studio.mixer.mastering.chain.is_none(), "the memory is given back");
        }
    }

    #[test]
    fn a_processor_that_is_too_slow_gets_the_original_back() {
        let mut mastering = Mastering::new();
        mastering.configure(Prepared::new(Some(settings("music_general", false))));
        let mut block = [1_000; BLOCK_SAMPLES];
        for _ in 0..99 {
            mastering.process_program(&mut block);
        }
        assert!(matches!(mastering.status(), Status::Running { .. }));
        mastering.chain.as_mut().unwrap().load.spent = Duration::from_secs(2);
        mastering.process_program(&mut block);
        assert_eq!(mastering.status(), Status::TooSlow);
        mastering.process_program(&mut block);
        let mut block = [1_000; BLOCK_SAMPLES];
        mastering.process_program(&mut block);
        assert_eq!(block, [1_000; BLOCK_SAMPLES]);

        // Saving again gives it another chance.
        mastering.configure(Prepared::new(Some(settings("music_general", false))));
        mastering.process_program(&mut block);
        assert!(is_heard(mastering.status()));
    }

    #[test]
    fn every_preset_has_a_value_in_range_for_every_parameter() {
        for preset in &PRESETS {
            let values = preset.values();
            assert_eq!(values.len(), 60);
            for (parameter, value) in parameters().iter().zip(values) {
                assert!(
                    (parameter.min..=parameter.max).contains(&value),
                    "{} {}: {value}",
                    preset.id,
                    parameter.name
                );
            }
        }
    }
}
