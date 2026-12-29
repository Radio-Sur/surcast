use std::collections::BTreeMap;

use master_me::{parameters, Parameter, Preset, BANDS, PRESETS};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

use crate::broadcast::mastering::Status;
use crate::errors::AppError;
use crate::stereo_tool::session::ProcessingState;

/// LUFS. Less is not worth telling apart.
const SILENCE: f32 = -70.0;
/// Sets the loudness.
const TARGET: &str = "target";

/// Values by the name of the parameter. Switches are 0 or 1.
pub(crate) type Overrides = BTreeMap<String, f32>;

/// What is saved for a station.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub(crate) struct StationMastering {
    pub enabled: bool,
    pub preset: String,
    /// What differs from the preset.
    pub settings: Json<Overrides>,
    #[sqlx(rename = "loudness_enabled")]
    pub has_even_loudness: bool,
    pub loudness_target: f32,
}

impl StationMastering {
    fn preset(&self) -> &'static Preset {
        // A backup of a later version may know more of them.
        Preset::find(&self.preset).unwrap_or(&PRESETS[0])
    }

    /// One for each of [`parameters`].
    fn values(&self) -> Vec<f32> {
        let mut values = self.preset().values();
        for (value, parameter) in values.iter_mut().zip(parameters()) {
            if let Some(changed) = self.settings.get(&parameter.name) {
                *value = *changed;
            }
            // Most of the program has this level already.
            if parameter.name == TARGET && self.has_even_loudness {
                *value = self.loudness_target;
            }
        }
        values
    }

    /// LUFS.
    pub fn target(&self) -> f32 {
        let target = parameters()
            .iter()
            .zip(self.values())
            .find(|(parameter, _)| parameter.name == TARGET);
        target.expect("master_me has a target").1
    }

    /// What the audio thread needs, see `values`; `None` while it is off.
    pub fn chain(&self) -> Option<Vec<f32>> {
        self.enabled.then(|| self.values())
    }

    pub fn apply(&mut self, request: UpdateRequest) -> Result<(), AppError> {
        let invalid = |message: String| AppError::bad_request(message).with_code("MASTER_ME_SETTINGS_INVALID");
        self.enabled = request.enabled.unwrap_or(self.enabled);
        if let Some(preset) = request.preset {
            if Preset::find(&preset).is_none() {
                return Err(invalid(format!("There is no preset \"{preset}\"")));
            }
            if preset != self.preset {
                self.preset = preset;
                self.settings = Json::default();
            }
        }
        if let Some(settings) = request.settings {
            for (name, value) in &settings {
                let parameter = parameters().iter().find(|parameter| parameter.name == *name);
                let parameter = parameter.ok_or_else(|| invalid(format!("There is no parameter \"{name}\"")))?;
                check(parameter, *value).map_err(invalid)?;
            }
            let preset = parameters().iter().zip(self.preset().values());
            let preset: BTreeMap<&str, f32> = preset.map(|(parameter, value)| (parameter.name.as_str(), value)).collect();
            self.settings = Json(settings);
            self.settings.retain(|name, value| preset[name.as_str()] != *value);
        }
        Ok(())
    }
}

fn check(parameter: &Parameter, value: f32) -> Result<(), String> {
    let Parameter { name, min, max, .. } = parameter;
    if parameter.is_switch && value != 0.0 && value != 1.0 {
        return Err(format!("\"{name}\" must be 0 or 1"));
    }
    if (*min..=*max).contains(&value) {
        Ok(())
    } else {
        Err(format!("\"{name}\" must be {min} to {max}"))
    }
}

/// Whatever is absent stays, except that another preset forgets the settings.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateRequest {
    enabled: Option<bool>,
    preset: Option<String>,
    settings: Option<Overrides>,
}

#[derive(Serialize)]
pub(super) struct StationResponse {
    enabled: bool,
    preset: String,
    settings: Overrides,
    /// LUFS: that of "Even loudness" while it is on.
    target: f32,
    state: ProcessingState,
    /// `<code>: <detail in English>`.
    error: Option<&'static str>,
    levels: Option<Levels>,
    meters: Option<Meters>,
}

/// The last three seconds in LUFS, and what the leveler adds in dB.
#[derive(Serialize)]
struct Levels {
    input: f32,
    output: f32,
    gain: f32,
}

/// See [`master_me::Meters`].
#[derive(Serialize)]
struct Meters {
    peak_in: [f32; 2],
    peak_out: [f32; 2],
    gate: f32,
    leveler_brake: f32,
    kneecomp: [f32; 2],
    mscomp: [[f32; 2]; BANDS],
    limiter: f32,
    brickwall: f32,
}

impl From<master_me::Meters> for Meters {
    fn from(meters: master_me::Meters) -> Self {
        let level = |value: f32| tenths(value.max(SILENCE));
        Self {
            peak_in: meters.peak_in.map(level),
            peak_out: meters.peak_out.map(level),
            gate: level(meters.gate),
            leveler_brake: meters.leveler_brake.round(),
            kneecomp: meters.kneecomp.map(level),
            mscomp: meters.mscomp.map(|parts| parts.map(level)),
            limiter: level(meters.limiter),
            brickwall: level(meters.brickwall),
        }
    }
}

fn tenths(value: f32) -> f32 {
    // Without the sign of a zero.
    (value * 10.0).round() / 10.0 + 0.0
}

impl StationResponse {
    pub fn new(station: StationMastering, status: Status) -> Self {
        let (state, error) = match status {
            Status::Off => (ProcessingState::Off, None),
            Status::Running { .. } => (ProcessingState::Running, None),
            Status::TooSlow => (
                ProcessingState::Bypassed,
                Some("too_slow: the processor of the server does not keep up with the station"),
            ),
        };
        Self {
            enabled: station.enabled,
            target: station.target(),
            preset: station.preset,
            settings: station.settings.0,
            state,
            error,
            levels: match status {
                Status::Running { levels, .. } => Some(Levels {
                    input: tenths(levels.input.max(SILENCE)),
                    output: tenths(levels.output.max(SILENCE)),
                    gain: tenths(levels.gain),
                }),
                _ => None,
            },
            meters: match status {
                Status::Running { meters, .. } => Some(meters.into()),
                _ => None,
            },
        }
    }
}

#[derive(Serialize)]
pub(super) struct Catalog {
    version: &'static str,
    /// In the order in which the signal passes them.
    parameters: Vec<ParameterResponse>,
    presets: Vec<PresetResponse>,
}

#[derive(Serialize)]
struct ParameterResponse {
    name: &'static str,
    /// `dB`, `ms`, `Hz`, `%` or empty.
    unit: &'static str,
    min: f32,
    max: f32,
    step: f32,
    is_switch: bool,
    /// Suits a scale on which equal distances are equal ratios.
    is_logarithmic: bool,
}

#[derive(Serialize)]
struct PresetResponse {
    id: &'static str,
    values: BTreeMap<&'static str, f32>,
}

impl Catalog {
    pub fn new() -> Self {
        let names = parameters().iter().map(|parameter| parameter.name.as_str());
        Self {
            version: master_me::VERSION,
            parameters: parameters()
                .iter()
                .map(|parameter| ParameterResponse {
                    name: &parameter.name,
                    unit: &parameter.unit,
                    min: parameter.min,
                    max: parameter.max,
                    step: parameter.step,
                    is_switch: parameter.is_switch,
                    is_logarithmic: parameter.is_logarithmic,
                })
                .collect(),
            presets: PRESETS
                .iter()
                .map(|preset| PresetResponse {
                    id: preset.id,
                    values: names.clone().zip(preset.values()).collect(),
                })
                .collect(),
        }
    }
}
