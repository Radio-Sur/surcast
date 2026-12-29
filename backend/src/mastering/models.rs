use std::collections::BTreeMap;

use master_me::{parameters, Parameter, Preset, PRESETS};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

use crate::broadcast::mastering::{Settings, Status};
use crate::errors::AppError;
use crate::stereo_tool::session::ProcessingState;

/// LUFS. Less is not worth telling apart.
const SILENCE: f32 = -70.0;
/// Sets the loudness.
const TARGET: &str = "target";

/// What is mastered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scope {
    All,
    /// Only what "Even loudness" cannot bring to the level of the station.
    Unmeasured,
}

/// Values by the name of the parameter. Switches are 0 or 1.
pub(crate) type Overrides = BTreeMap<String, f32>;

/// What is saved for a station.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub(crate) struct StationMastering {
    pub enabled: bool,
    pub preset: String,
    /// What differs from the preset.
    pub settings: Json<Overrides>,
    pub scope: Scope,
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
            // Measured items have this level.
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

    /// What the audio thread needs; `None` while it is off.
    pub fn chain(&self) -> Option<Settings> {
        self.enabled.then(|| Settings {
            values: self.values(),
            only_unmeasured: self.scope == Scope::Unmeasured && self.has_even_loudness,
        })
    }

    pub fn apply(&mut self, request: UpdateRequest) -> Result<(), AppError> {
        let invalid = |message: String| AppError::bad_request(message).with_code("MASTER_ME_SETTINGS_INVALID");
        self.enabled = request.enabled.unwrap_or(self.enabled);
        self.scope = request.scope.unwrap_or(self.scope);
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
    scope: Option<Scope>,
}

#[derive(Serialize)]
pub(super) struct StationResponse {
    enabled: bool,
    preset: String,
    settings: Overrides,
    scope: Scope,
    /// LUFS: that of "Even loudness" while it is on.
    target: f32,
    state: ProcessingState,
    /// `<code>: <detail in English>`.
    error: Option<&'static str>,
    /// Whether listeners hear the mastered signal, or a measured item as it is.
    is_heard: bool,
    levels: Option<Levels>,
}

/// The last three seconds in LUFS, and what the leveler adds in dB.
#[derive(Serialize)]
struct Levels {
    input: f32,
    output: f32,
    gain: f32,
}

impl StationResponse {
    pub fn new(station: StationMastering, status: Status) -> Self {
        let tenths = |value: f32| (value * 10.0).round() / 10.0;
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
            scope: station.scope,
            state,
            error,
            is_heard: matches!(status, Status::Running { is_heard: true, .. }),
            levels: match status {
                Status::Running { levels, .. } => Some(Levels {
                    input: tenths(levels.input.max(SILENCE)),
                    output: tenths(levels.output.max(SILENCE)),
                    gain: tenths(levels.gain),
                }),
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
