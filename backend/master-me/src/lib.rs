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
struct Meters {
    input: ParamIndex,
    output: ParamIndex,
    gain: ParamIndex,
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

static DESCRIPTION: LazyLock<(Vec<Parameter>, Meters)> = LazyLock::new(|| {
    let mut description = Description::default();
    generated::MasterMe::build_user_interface_static(&mut description);
    let meter = |name: &str| {
        let meter = description.meters.iter().find(|(meter, _)| meter == name);
        meter.expect("generated from the same source").1
    };
    let meters = Meters {
        input: meter("lufs_in"),
        output: meter("lufs_out"),
        gain: meter("leveler_gain"),
    };
    // In the order of the presets, which is that of the plugin.
    let place = |parameter: &Parameter| presets::VALUES.iter().position(|(name, _)| *name == parameter.name);
    description.parameters.sort_by_key(place);
    (description.parameters, meters)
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

/// Processes one stereo signal.
pub struct MasterMe {
    dsp: Box<generated::MasterMe>,
}

impl MasterMe {
    /// With one value for each of [`parameters`].
    pub fn new(values: &[f32]) -> Self {
        // It has 20 MB, too many for the stack.
        // SAFETY: it consists of numbers and arrays of them.
        let mut dsp = unsafe { Box::<generated::MasterMe>::new_zeroed().assume_init() };
        dsp.init(SAMPLE_RATE as i32);
        let mut created = Self { dsp };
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
        }
    }

    pub fn levels(&self) -> Levels {
        let read = |index| self.dsp.get_param(index).unwrap_or_default();
        let meters = &DESCRIPTION.1;
        Levels {
            input: read(meters.input),
            output: read(meters.output),
            gain: read(meters.gain),
        }
    }
}
