//! Audio for the tests of this module.

use std::path::Path;
use std::process::Command;

use gstreamer as gst;

use crate::broadcast::{PcmBlock, CHANNELS, SAMPLE_RATE};

/// A 440 Hz tone. `samples` counts both channels.
pub fn tone(samples: usize) -> PcmBlock {
    gst::init().unwrap();
    let bytes: Vec<u8> = (0..samples / CHANNELS)
        .flat_map(|frame| {
            let value = (frame as f64 * 440.0 * std::f64::consts::TAU / f64::from(SAMPLE_RATE)).sin() * 12_000.0;
            [value as i16; CHANNELS]
        })
        .flat_map(i16::to_le_bytes)
        .collect();
    gst::Buffer::from_slice(bytes)
}

/// Encodes a tone with ffmpeg, as DJ software would send it.
pub fn encode(seconds: f64, args: &[&str]) -> Vec<u8> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", &format!("sine=440:d={seconds}")])
        .args(args)
        .arg("-")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

/// Seconds of audio in a file: decoded, and as its header claims.
pub fn duration_of(file: &Path) -> (f64, Option<f64>) {
    let decoded = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-f", "s16le", "-ar", "8000", "-ac", "1", "-"])
        .output()
        .unwrap();
    let probed = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(file)
        .output()
        .unwrap();
    (
        decoded.stdout.len() as f64 / 2.0 / 8000.0,
        String::from_utf8_lossy(&probed.stdout).trim().parse().ok(),
    )
}
