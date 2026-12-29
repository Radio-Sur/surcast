//! The presets of the plugin, from `plugin/master_me-easy-presets.lv2`.

use crate::parameters;

pub struct Preset {
    pub id: &'static str,
    /// Where it is in [`VALUES`].
    column: usize,
}

impl Preset {
    pub fn find(id: &str) -> Option<&'static Self> {
        PRESETS.iter().find(|preset| preset.id == id)
    }

    /// LUFS.
    pub fn target(&self) -> f32 {
        self.value("target")
    }

    /// One value for each of [`parameters`].
    pub fn values(&self) -> Vec<f32> {
        parameters().iter().map(|parameter| self.value(&parameter.name)).collect()
    }

    fn value(&self, name: &str) -> f32 {
        let row = VALUES.iter().find(|(parameter, _)| *parameter == name);
        row.expect("every parameter has a value").1[self.column]
    }
}

pub const PRESETS: [Preset; COLUMNS] = [
    Preset {
        id: "music_general",
        column: 0,
    },
    Preset {
        id: "speech_general",
        column: 1,
    },
    Preset { id: "ebu_r128", column: 2 },
    Preset {
        id: "apple_podcasts",
        column: 3,
    },
    Preset { id: "youtube", column: 4 },
];

const COLUMNS: usize = 5;

/// By preset, in the order of [`PRESETS`].
#[rustfmt::skip]
pub(crate) const VALUES: [(&str, [f32; COLUMNS]); 60] = [
    ("target", [-16.0, -16.0, -23.0, -16.0, -14.0]),
    ("in_gain", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("phase_l", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("phase_r", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("mono", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("dc_blocker", [0.0, 1.0, 1.0, 1.0, 1.0]),
    ("stereo_correct", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("gate_bypass", [1.0, 1.0, 1.0, 1.0, 1.0]),
    ("gate_threshold", [-90.0, -90.0, -90.0, -90.0, -90.0]),
    ("gate_attack", [0.0, 1.0, 1.0, 1.0, 1.0]),
    ("gate_hold", [50.0, 50.0, 50.0, 50.0, 50.0]),
    ("gate_release", [430.5, 500.0, 500.0, 500.0, 500.0]),
    ("eq_bypass", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("eq_highpass_freq", [5.0, 20.0, 20.0, 20.0, 20.0]),
    ("eq_tilt_gain", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("eq_side_gain", [1.0, 0.0, 0.0, 0.0, 0.0]),
    ("eq_side_freq", [600.0, 600.0, 600.0, 600.0, 600.0]),
    ("eq_side_bandwidth", [1.0, 1.0, 1.0, 1.0, 1.0]),
    ("leveler_bypass", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("leveler_speed", [20.0, 40.0, 40.0, 50.0, 50.0]),
    ("leveler_brake_threshold", [-10.0, -20.0, -20.0, -20.0, -20.0]),
    ("leveler_max_plus", [10.0, 30.0, 30.0, 30.0, 30.0]),
    ("leveler_max_minus", [10.0, 30.0, 30.0, 30.0, 30.0]),
    ("kneecomp_bypass", [0.0, 0.0, 1.0, 1.0, 1.0]),
    ("kneecomp_strength", [20.0, 15.0, 15.0, 15.0, 15.0]),
    ("kneecomp_threshold", [-4.0, -6.0, -6.0, -6.0, -6.0]),
    ("kneecomp_attack", [20.0, 5.0, 5.0, 5.0, 5.0]),
    ("kneecomp_release", [340.0, 50.0, 50.0, 50.0, 50.0]),
    ("kneecomp_knee", [6.0, 9.0, 9.0, 9.0, 9.0]),
    ("kneecomp_link", [60.0, 60.0, 60.0, 60.0, 60.0]),
    ("kneecomp_fffb", [50.0, 50.0, 50.0, 50.0, 50.0]),
    ("kneecomp_makeup", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("kneecomp_drywet", [50.0, 50.0, 50.0, 50.0, 50.0]),
    ("mscomp_bypass", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("mscomp_low_strength", [10.0, 20.0, 20.0, 20.0, 20.0]),
    ("mscomp_low_threshold", [-3.0, -5.0, -6.0, -6.0, -6.0]),
    ("mscomp_low_attack", [15.0, 10.0, 10.0, 10.0, 10.0]),
    ("mscomp_low_release", [150.0, 80.0, 80.0, 80.0, 80.0]),
    ("mscomp_low_knee", [12.0, 12.0, 12.0, 12.0, 12.0]),
    ("mscomp_low_link", [70.0, 70.0, 70.0, 70.0, 70.0]),
    ("mscomp_low_crossover", [60.0, 60.0, 60.0, 60.0, 60.0]),
    ("mscomp_high_strength", [30.0, 40.0, 40.0, 40.0, 40.0]),
    ("mscomp_high_threshold", [-12.0, -7.0, -8.0, -8.0, -8.0]),
    ("mscomp_high_attack", [8.0, 0.0, 0.0, 0.0, 0.0]),
    ("mscomp_high_release", [30.0, 50.0, 50.0, 50.0, 50.0]),
    ("mscomp_high_knee", [12.0, 12.0, 12.0, 12.0, 12.0]),
    ("mscomp_high_link", [30.0, 30.0, 30.0, 30.0, 30.0]),
    ("mscomp_high_crossover", [8000.0, 8000.0, 8000.0, 8000.0, 8000.0]),
    ("mscomp_output_gain", [1.0, 1.0, 1.0, 1.0, 1.0]),
    ("limiter_bypass", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("limiter_strength", [80.0, 80.0, 80.0, 80.0, 80.0]),
    ("limiter_threshold", [6.0, 3.0, 3.0, 3.0, 3.0]),
    ("limiter_attack", [3.0, 1.0, 1.0, 1.0, 1.0]),
    ("limiter_release", [40.0, 40.0, 40.0, 40.0, 40.0]),
    ("limiter_knee", [3.0, 3.0, 3.0, 3.0, 3.0]),
    ("limiter_fffb", [50.0, 50.0, 50.0, 50.0, 50.0]),
    ("limiter_makeup", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("brickwall_bypass", [0.0, 0.0, 0.0, 0.0, 0.0]),
    ("brickwall_ceiling", [-1.0, -1.0, -1.0, -1.0, -1.0]),
    ("brickwall_release", [75.0, 75.0, 75.0, 75.0, 75.0]),
];
