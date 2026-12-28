//! Keeps the sum of several signals within what a sample can hold.

use super::{CHANNELS, SAMPLE_RATE};

/// Turns everything down at once when it would not fit, and slowly up again.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::OPEN
    }
}

impl Limiter {
    /// Leaves everything as it is.
    pub const OPEN: Self = Self { gain: 1.0 };
    const MAX: f32 = i16::MAX as f32;
    /// Per frame; from silence to full volume in a second.
    const RECOVERY: f32 = 1.0 / SAMPLE_RATE as f32;

    pub fn is_open(&self) -> bool {
        self.gain == 1.0
    }

    /// Lets the time of `frames` pass.
    pub fn recover(&mut self, frames: usize) {
        self.gain = (self.gain + Self::RECOVERY * frames as f32).min(1.0);
    }

    /// `frame` is in units of the result.
    pub fn limit(&mut self, frame: [f32; CHANNELS]) -> [i16; CHANNELS] {
        let peak = frame.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        self.recover(1);
        if peak * self.gain > Self::MAX {
            self.gain = Self::MAX / peak;
        }
        // The conversion saturates.
        frame.map(|sample| (sample * self.gain).round() as i16)
    }
}
