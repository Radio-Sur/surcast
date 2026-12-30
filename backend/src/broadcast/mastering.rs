//! Masters the finished program with master_me on the audio thread, without a
//! delay: songs, DJs, jingles and speech together.

use std::time::Duration;

use master_me::{Levels, MasterMe, Meters};

use super::limiter::Limiter;
use super::{samples_in_ms, BLOCK_FRAMES, BLOCK_SAMPLES, CHANNELS, SAMPLE_RATE};

/// How long the change between the original and the mastered signal takes when
/// it is turned on or off, in frames.
const FADE: usize = samples_in_ms(10) / CHANNELS;
/// Full scale of master_me in units of the program.
const SCALE: f32 = 32_768.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Status {
    Off,
    Running {
        levels: Levels,
        meters: Meters,
    },
    /// The processor is not fast enough, so the original is heard.
    TooSlow,
}

pub(crate) struct Mastering {
    is_on: bool,
    /// Also while it fades out.
    chain: Option<Chain>,
    is_too_slow: bool,
}

/// What a new configuration needs. Made without holding up the audio thread.
pub(crate) struct Prepared(Option<(Vec<f32>, MasterMe)>);

impl Prepared {
    /// With one value for each of [`master_me::parameters`]; `None` turns it
    /// off.
    pub fn new(values: Option<Vec<f32>>) -> Self {
        Self(values.map(|values| {
            let dsp = MasterMe::new(&values);
            (values, dsp)
        }))
    }
}

struct Chain {
    dsp: MasterMe,
    limiter: Limiter,
    /// How much of the mastered signal is heard, from 0 to 1.
    share: f32,
    load: Load,
}

impl Mastering {
    pub const fn new() -> Self {
        Self {
            is_on: false,
            chain: None,
            is_too_slow: false,
        }
    }

    /// A change of the settings goes on with the levels it has. Drop what is
    /// returned elsewhere.
    pub fn configure(&mut self, Prepared(prepared): Prepared) -> Option<MasterMe> {
        self.is_too_slow = false;
        self.is_on = prepared.is_some();
        let (values, dsp) = prepared?;
        if let Some(chain) = &mut self.chain {
            chain.dsp.set(&values);
            return Some(dsp);
        }
        self.chain = Some(Chain {
            dsp,
            limiter: Limiter::OPEN,
            share: 0.0,
            load: Load::default(),
        });
        None
    }

    pub fn status(&self) -> Status {
        match &self.chain {
            _ if self.is_too_slow => Status::TooSlow,
            Some(chain) if self.is_on => Status::Running {
                levels: chain.dsp.levels(),
                meters: chain.dsp.meters(),
            },
            _ => Status::Off,
        }
    }

    /// The next frames of the program, at most one block.
    pub fn process(&mut self, samples: &mut [i16]) {
        let Some(chain) = &mut self.chain else { return };
        if !self.is_on && chain.share == 0.0 {
            self.chain = None;
            return;
        }
        chain.process(samples, self.is_on);
        if chain.load.is_too_high() {
            tracing::warn!("this processor is too slow for master_me; the original signal is on air");
            self.is_too_slow = true;
            self.is_on = false;
        }
    }
}

impl Chain {
    fn process(&mut self, samples: &mut [i16], is_wanted: bool) {
        let mut mastered = [0.0; BLOCK_SAMPLES];
        let mastered = &mut mastered[..samples.len()];
        for (target, sample) in mastered.iter_mut().zip(&*samples) {
            *target = f32::from(*sample) / SCALE;
        }
        let began = cpu_time();
        self.dsp.process(mastered);
        self.load.add(cpu_time().saturating_sub(began), samples.len() / CHANNELS);

        let step = if is_wanted { 1.0 } else { -1.0 } / FADE as f32;
        let (samples, _) = samples.as_chunks_mut::<CHANNELS>();
        let (mastered, _) = mastered.as_chunks::<CHANNELS>();
        for (frame, mastered) in samples.iter_mut().zip(mastered) {
            self.share = (self.share + step).clamp(0.0, 1.0);
            if self.share == 0.0 {
                self.limiter.recover(1);
                continue;
            }
            let mixed = [0, 1].map(|channel| {
                let original = f32::from(frame[channel]);
                original + (mastered[channel] * SCALE - original) * self.share
            });
            *frame = self.limiter.limit(mixed);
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

    use master_me::{parameters, Preset, PRESETS};
    use uuid::Uuid;

    use super::*;
    use crate::broadcast::capture::Parts;
    use crate::broadcast::mixer::{LiveTransition, PcmSource, ProgramMixer};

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

    fn values(preset: &str) -> Vec<f32> {
        let mut values = Preset::find(preset).unwrap().values();
        let target = parameters().iter().position(|parameter| parameter.name == "target").unwrap();
        values[target] = TARGET;
        values
    }

    fn one_second() -> usize {
        SAMPLE_RATE as usize * CHANNELS
    }

    struct Song {
        loudness: f32,
        position: usize,
    }

    impl PcmSource for Song {
        fn read(&mut self, out: &mut [i16]) -> usize {
            for frame in out.as_chunks_mut::<CHANNELS>().0 {
                *frame = tone(self.loudness, self.position);
                self.position += 1;
            }
            out.len()
        }
    }

    struct Studio {
        mixer: ProgramMixer,
        song: Song,
    }

    impl Studio {
        fn new(values: Option<Vec<f32>>) -> Self {
            let mut mixer = ProgramMixer::new();
            mixer.mastering.configure(Prepared::new(values));
            let song = Song {
                loudness: TARGET,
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

    #[test]
    fn a_quiet_dj_becomes_as_loud_as_the_songs() {
        let mut studio = Studio::new(Some(values("speech_general")));
        let song = studio.render(15);
        assert!((loudness(&song[song.len() - one_second()..]) - TARGET).abs() < 1.5);

        studio.connect_dj(TARGET - 12.0, 6);
        let mut show = studio.render(5);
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
    }

    #[test]
    fn the_whole_program_is_mastered_and_the_original_comes_back_unchanged() {
        for preset in &PRESETS {
            let mut studio = Studio::new(Some(values(preset.id)));
            studio.song.loudness = TARGET + 6.0;
            let heard = studio.render(12);
            let end = loudness(&heard[heard.len() - one_second()..]);
            assert!((end - TARGET).abs() < 1.5, "{}: {end} LUFS", preset.id);
            let Status::Running { levels, .. } = studio.status() else {
                panic!("{:?}", studio.status());
            };
            assert!((levels.input - TARGET - 6.0).abs() < 0.2, "{levels:?}");
            assert!((levels.output - end).abs() < 1.0 && levels.gain < -3.0, "{levels:?}");

            // Changed while it plays: no jump, and no start from the beginning.
            let mut changed = values(preset.id);
            changed[0] = TARGET - 1.0;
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
        mastering.configure(Prepared::new(Some(values("music_general"))));
        let mut block = [1_000; BLOCK_SAMPLES];
        for _ in 0..99 {
            mastering.process(&mut block);
        }
        assert!(matches!(mastering.status(), Status::Running { .. }));
        mastering.chain.as_mut().unwrap().load.spent = Duration::from_secs(2);
        mastering.process(&mut block);
        assert_eq!(mastering.status(), Status::TooSlow);
        mastering.process(&mut block);
        let mut block = [1_000; BLOCK_SAMPLES];
        mastering.process(&mut block);
        assert_eq!(block, [1_000; BLOCK_SAMPLES]);

        // Saving again gives it another chance.
        mastering.configure(Prepared::new(Some(values("music_general"))));
        mastering.process(&mut block);
        assert!(matches!(mastering.status(), Status::Running { .. }));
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

    /// The meters after some seconds of a tone on both channels, with only one
    /// step at work.
    fn meters_of(step: &str, changes: &[(&str, f32)], loudness: f32, seconds: usize) -> (MasterMe, Meters) {
        let mut values = Preset::find("music_general").unwrap().values();
        for (value, parameter) in values.iter_mut().zip(parameters()) {
            if parameter.name.ends_with("_bypass") {
                *value = f32::from(u8::from(parameter.name != format!("{step}_bypass")));
            }
            if let Some((_, changed)) = changes.iter().find(|(name, _)| *name == parameter.name) {
                *value = *changed;
            }
        }
        let mut dsp = MasterMe::new(&values);
        play(&mut dsp, loudness, seconds);
        let meters = dsp.meters();
        (dsp, meters)
    }

    fn play(dsp: &mut MasterMe, loudness: f32, seconds: usize) {
        let mut samples: Vec<f32> = (0..seconds * SAMPLE_RATE as usize)
            .flat_map(|frame| tone(loudness, frame))
            .map(|sample| f32::from(sample) / SCALE)
            .collect();
        dsp.process(&mut samples);
    }

    fn assert_near(value: f32, expected: f32) {
        assert!((value - expected).abs() < 0.2, "{value} instead of {expected}");
    }

    #[test]
    fn meters_show_the_strongest_reduction_of_the_last_second() {
        let (mut dsp, meters) = meters_of("brickwall", &[("brickwall_ceiling", -6.0), ("dc_blocker", 0.0)], -0.1, 2);
        assert_near(meters.brickwall, -5.9);
        for channel in 0..CHANNELS {
            assert_near(meters.peak_in[channel], -0.1);
            assert_near(meters.peak_out[channel], -6.0);
        }
        // Everything that is off does nothing, whatever it calculates.
        assert_eq!((meters.gate, meters.limiter, meters.leveler_brake), (0.0, 0.0, 0.0));
        assert_eq!((meters.kneecomp, meters.mscomp), ([0.0; 2], [[0.0; 2]; 8]));

        // It is over, and forgotten after a second.
        play(&mut dsp, -30.0, 2);
        assert_near(dsp.meters().brickwall, 0.0);
        assert_near(dsp.meters().peak_in[0], -30.0);
    }

    #[test]
    fn meters_tell_the_steps_and_ranges_apart() {
        // A tone at 997 Hz that is the same on both channels has no sides. The
        // link would turn them down together with the middle.
        let unlinked = [("mscomp_low_link", 0.0), ("mscomp_high_link", 0.0)];
        let (_, meters) = meters_of("mscomp", &unlinked, -6.0, 2);
        let middle = meters.mscomp.map(|[middle, _]| middle);
        let strongest = (0..8).min_by(|a, b| middle[*a].total_cmp(&middle[*b])).unwrap();
        // From 60 Hz to 8 kHz in equal ratios.
        assert!((3..=5).contains(&strongest) && middle[strongest] < -0.5, "{middle:?}");
        assert!(middle[0] > middle[strongest] && middle[7] > middle[strongest], "{middle:?}");
        assert!(meters.mscomp.iter().all(|[_, sides]| *sides == 0.0), "{meters:?}");

        let (_, meters) = meters_of("limiter", &[], -3.0, 2);
        assert!((-13.0..-1.0).contains(&meters.limiter), "{meters:?}");
        let (_, meters) = meters_of("kneecomp", &[("kneecomp_link", 0.0)], -6.0, 2);
        assert!(meters.kneecomp[0] < -0.5 && meters.kneecomp[1] == 0.0, "{meters:?}");
        let (_, meters) = meters_of("gate", &[("gate_threshold", -30.0)], -50.0, 5);
        assert!(meters.gate < -20.0, "{meters:?}");
        // Quiet enough to rest, and loud enough not to.
        assert!(meters_of("leveler", &[], -60.0, 2).1.leveler_brake > 90.0);
        assert!(meters_of("leveler", &[], -3.0, 2).1.leveler_brake < 10.0);
    }
}
