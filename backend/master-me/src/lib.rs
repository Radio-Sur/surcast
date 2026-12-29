//! master_me, the automatic mastering plugin for live streams and radio by
//! Klaus Scheuermann, <https://github.com/trummerschlunk/master_me>, as a
//! library: version 1.3.1 at 44.1 kHz.
//!
//! `src/generated.rs` is what Faust makes of `dsp/master_me.dsp`, see
//! `generate.sh`. It adds no delay.

#[rustfmt::skip]
#[allow(warnings, clippy::all)]
mod generated;
mod presets;

use std::sync::LazyLock;

use generated::{ParamIndex, UI};
pub use presets::{Preset, PRESETS};

/// Of the plugin.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: usize = 2;
/// Frames that are processed at once.
const BLOCK: usize = 882;
/// Frequency ranges of the multiband compressor.
pub const BANDS: usize = 8;

/// Something that can be set.
pub struct Parameter {
    /// As in the presets of the plugin, for example `leveler_speed`.
    pub name: String,
    /// `dB`, `ms`, `Hz`, `%` or empty.
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    /// 0 is off and 1 is on.
    pub is_switch: bool,
    /// Whether equal distances on a scale are equal ratios.
    pub is_logarithmic: bool,
    index: ParamIndex,
}

/// Which meter is which.
struct Places {
    input: ParamIndex,
    output: ParamIndex,
    gain: ParamIndex,
    brake: ParamIndex,
    leveler_bypass: ParamIndex,
    /// In the order of [`Extremes::reductions`], each with the switch that
    /// takes its step out of the way.
    reductions: Vec<(ParamIndex, ParamIndex)>,
}

/// Everything the generated code tells about itself.
#[derive(Default)]
struct Description {
    parameters: Vec<Parameter>,
    meters: Vec<(String, ParamIndex)>,
    /// Of the element that is added next.
    name: String,
    unit: String,
    is_logarithmic: bool,
}

impl Description {
    fn add(&mut self, index: ParamIndex, (min, max, step): (f32, f32, f32), is_switch: bool) {
        self.parameters.push(Parameter {
            name: std::mem::take(&mut self.name),
            unit: std::mem::take(&mut self.unit),
            min,
            max,
            step,
            is_switch,
            is_logarithmic: std::mem::take(&mut self.is_logarithmic),
            index,
        });
    }

    fn add_meter(&mut self, index: ParamIndex) {
        self.meters.push((std::mem::take(&mut self.name), index));
        self.unit.clear();
    }
}

impl UI<f32> for Description {
    fn open_tab_box(&mut self, _: &str) {}
    fn open_horizontal_box(&mut self, _: &str) {}
    fn open_vertical_box(&mut self, _: &str) {}
    fn close_box(&mut self) {}
    fn add_button(&mut self, _: &str, index: ParamIndex) {
        self.add(index, (0.0, 1.0, 1.0), true);
    }
    fn add_check_button(&mut self, _: &str, index: ParamIndex) {
        self.add(index, (0.0, 1.0, 1.0), true);
    }
    fn add_vertical_slider(&mut self, _: &str, index: ParamIndex, _: f32, min: f32, max: f32, step: f32) {
        self.add(index, (min, max, step), false);
    }
    fn add_horizontal_slider(&mut self, _: &str, index: ParamIndex, _: f32, min: f32, max: f32, step: f32) {
        self.add(index, (min, max, step), false);
    }
    fn add_num_entry(&mut self, _: &str, index: ParamIndex, _: f32, min: f32, max: f32, step: f32) {
        self.add(index, (min, max, step), false);
    }
    fn add_horizontal_bargraph(&mut self, _: &str, index: ParamIndex, _: f32, _: f32) {
        self.add_meter(index);
    }
    fn add_vertical_bargraph(&mut self, _: &str, index: ParamIndex, _: f32, _: f32) {
        self.add_meter(index);
    }
    fn declare(&mut self, param: Option<ParamIndex>, key: &str, value: &str) {
        match key {
            _ if param.is_none() => {}
            "symbol" => value.clone_into(&mut self.name),
            "unit" => value.clone_into(&mut self.unit),
            "scale" => self.is_logarithmic = value == "log",
            _ => {}
        }
    }
}

static DESCRIPTION: LazyLock<(Vec<Parameter>, Places)> = LazyLock::new(|| {
    let mut description = Description::default();
    generated::MasterMe::build_user_interface_static(&mut description);
    let meter = |name: &str| {
        let meter = description.meters.iter().find(|(meter, _)| meter == name);
        meter.expect("generated from the same source").1
    };
    let bypass = |step: &str| {
        let parameter = description
            .parameters
            .iter()
            .find(|parameter| parameter.name.strip_suffix("_bypass") == Some(step));
        parameter.expect("generated from the same source").index
    };
    let mut reductions = vec![(meter("gate_meter"), bypass("gate"))];
    reductions.extend((0..PARTS).map(|part| (meter(&format!("kneecomp_meter_{part}")), bypass("kneecomp"))));
    for band in 0..BANDS {
        reductions.extend((0..PARTS).map(|part| (meter(&format!("mscomp_meter_{band}{part}")), bypass("mscomp"))));
    }
    reductions.extend(["limiter", "brickwall"].map(|step| (meter(&format!("{step}_meter")), bypass(step))));
    let places = Places {
        input: meter("lufs_in"),
        output: meter("lufs_out"),
        gain: meter("leveler_gain"),
        brake: meter("leveler_brake"),
        leveler_bypass: bypass("leveler"),
        reductions,
    };
    // In the order of the presets, which is that of the plugin.
    let place = |parameter: &Parameter| presets::VALUES.iter().position(|(name, _)| *name == parameter.name);
    description.parameters.sort_by_key(place);
    (description.parameters, places)
});

pub fn parameters() -> &'static [Parameter] {
    &DESCRIPTION.0
}

/// Loudness over the last three seconds (LUFS), and what the leveler adds (dB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub input: f32,
    pub output: f32,
    pub gain: f32,
}

/// The middle and the sides, which the compressors treat apart.
const PARTS: usize = 2;
/// Those of [`Meters`]: of the gate, the compressors, the limiter and the
/// brickwall.
const REDUCTIONS: usize = 1 + PARTS + BANDS * PARTS + 2;

/// What every step does to the sound. Reductions are gains in dB, so at most 0:
/// the strongest one of the last second. That of a step that is off is 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meters {
    /// The highest peaks of the last second in dBFS, left and right.
    pub peak_in: [f32; CHANNELS],
    pub peak_out: [f32; CHANNELS],
    pub gate: f32,
    /// How much the leveler rests now, because it is quiet, in percent.
    pub leveler_brake: f32,
    /// Of the middle and the sides.
    pub kneecomp: [f32; PARTS],
    /// The same for every frequency range, the lowest one first.
    pub mscomp: [[f32; PARTS]; BANDS],
    pub limiter: f32,
    pub brickwall: f32,
}

/// The strongest values of some time.
#[derive(Clone, Copy)]
struct Extremes {
    /// Full scale is 1.
    peak_in: [f32; CHANNELS],
    peak_out: [f32; CHANNELS],
    /// dB.
    reductions: [f32; REDUCTIONS],
}

impl Extremes {
    const NONE: Self = Self {
        peak_in: [0.0; CHANNELS],
        peak_out: [0.0; CHANNELS],
        reductions: [0.0; REDUCTIONS],
    };

    fn add(&mut self, other: &Self) {
        let peaks = self.peak_in.iter_mut().chain(&mut self.peak_out);
        for (peak, other) in peaks.zip(other.peak_in.iter().chain(&other.peak_out)) {
            *peak = peak.max(*other);
        }
        for (reduction, other) in self.reductions.iter_mut().zip(&other.reductions) {
            *reduction = reduction.min(*other);
        }
    }
}

/// The extremes of the last half second to second, for readers that look twice
/// a second.
struct Window {
    now: Extremes,
    before: Extremes,
    /// In `now`.
    frames: usize,
}

impl Window {
    const LENGTH: usize = SAMPLE_RATE as usize / 2;

    fn add(&mut self, extremes: &Extremes, frames: usize) {
        if self.frames >= Self::LENGTH {
            self.before = std::mem::replace(&mut self.now, Extremes::NONE);
            self.frames = 0;
        }
        self.now.add(extremes);
        self.frames += frames;
    }
}

fn decibels(factor: f32) -> f32 {
    20.0 * factor.max(f32::MIN_POSITIVE).log10()
}

/// The highest one of each channel.
fn peaks(block: &[[f32; BLOCK]; CHANNELS]) -> [f32; CHANNELS] {
    block.map(|channel| channel.iter().fold(0.0, |peak, sample| sample.abs().max(peak)))
}

/// Processes one stereo signal.
pub struct MasterMe {
    dsp: Box<generated::MasterMe>,
    window: Window,
}

impl MasterMe {
    /// With one value for each of [`parameters`].
    pub fn new(values: &[f32]) -> Self {
        // It has 20 MB, too many for the stack.
        // SAFETY: it consists of numbers and arrays of them.
        let mut dsp = unsafe { Box::<generated::MasterMe>::new_zeroed().assume_init() };
        dsp.init(SAMPLE_RATE as i32);
        let window = Window {
            now: Extremes::NONE,
            before: Extremes::NONE,
            frames: 0,
        };
        let mut created = Self { dsp, window };
        created.set(values);
        created
    }

    /// Changes glide where they would be heard.
    pub fn set(&mut self, values: &[f32]) {
        for (parameter, value) in parameters().iter().zip(values) {
            self.dsp.set_param(parameter.index, value.clamp(parameter.min, parameter.max));
        }
    }

    /// Replaces interleaved samples; full scale is 1.
    pub fn process(&mut self, samples: &mut [f32]) {
        for block in samples.chunks_mut(BLOCK * CHANNELS) {
            let frames = block.len() / CHANNELS;
            let mut input = [[0.0; BLOCK]; CHANNELS];
            let mut output = [[0.0; BLOCK]; CHANNELS];
            for (index, frame) in block.chunks_exact(CHANNELS).enumerate() {
                input[0][index] = frame[0];
                input[1][index] = frame[1];
            }
            self.dsp.compute(frames, &input, &mut output);
            if output.iter().any(|channel| !channel.iter().sum::<f32>().is_finite()) {
                // It would never recover by itself.
                self.dsp.instance_clear();
                continue;
            }
            for (index, frame) in block.chunks_exact_mut(CHANNELS).enumerate() {
                frame[0] = output[0][index];
                frame[1] = output[1][index];
            }
            let mut extremes = Extremes {
                peak_in: peaks(&input),
                peak_out: peaks(&output),
                reductions: [0.0; REDUCTIONS],
            };
            for (reduction, (meter, _)) in extremes.reductions.iter_mut().zip(&DESCRIPTION.1.reductions) {
                *reduction = self.dsp.get_param(*meter).unwrap_or_default();
            }
            // The only one that is no gain in dB, but a factor.
            extremes.reductions[0] = decibels(extremes.reductions[0]);
            self.window.add(&extremes, frames);
        }
    }

    pub fn levels(&self) -> Levels {
        let read = |index| self.dsp.get_param(index).unwrap_or_default();
        let places = &DESCRIPTION.1;
        Levels {
            input: read(places.input),
            output: read(places.output),
            gain: read(places.gain),
        }
    }

    pub fn meters(&self) -> Meters {
        let read = |index| self.dsp.get_param(index).unwrap_or_default();
        let places = &DESCRIPTION.1;
        let mut extremes = self.window.now;
        extremes.add(&self.window.before);
        // The steps go on calculating while they are off.
        for (reduction, (_, bypass)) in extremes.reductions.iter_mut().zip(&places.reductions) {
            if read(*bypass) == 1.0 {
                *reduction = 0.0;
            }
        }
        let [gate, middle, sides, bands @ .., limiter, brickwall] = extremes.reductions;
        Meters {
            peak_in: extremes.peak_in.map(decibels),
            peak_out: extremes.peak_out.map(decibels),
            gate,
            leveler_brake: if read(places.leveler_bypass) == 1.0 {
                0.0
            } else {
                read(places.brake)
            },
            kneecomp: [middle, sides],
            mscomp: std::array::from_fn(|band| [bands[PARTS * band], bands[PARTS * band + 1]]),
            limiter,
            brickwall,
        }
    }
}
