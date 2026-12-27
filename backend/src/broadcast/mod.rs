//! What a station puts on air.
//!
//! The playout pipeline (`streamer/`) and a live DJ (`live/`) both deliver
//! PCM. [`engine`] mixes them into one program at real-time pace, lays clips
//! over it ([`overlay`], [`deck`]), and [`output`] encodes that program once
//! per mount and sends it to Icecast.
//! In between, [`processing`] can pass it through an external program.
//! A broken mount, a stalled song or a lost DJ never stops the others, and
//! when no song comes at all, [`emergency`] fills the gap.

pub(crate) mod clip;
pub(crate) mod deck;
pub(crate) mod emergency;
pub mod encoder;
pub(crate) mod engine;
pub mod format;
pub(crate) mod icecast_source;
pub(crate) mod mixer;
pub(crate) mod output;
pub(crate) mod overlay;
pub(crate) mod processing;

use gstreamer as gst;

/// The program is always interleaved S16LE at this rate and channel count.
/// Mounts convert it to their own parameters.
pub const SAMPLE_RATE: u32 = 44_100;
pub const CHANNELS: usize = 2;
/// The engine renders the program in blocks of 20 ms.
pub const BLOCK_FRAMES: usize = SAMPLE_RATE as usize / 50;
pub const BLOCK_SAMPLES: usize = BLOCK_FRAMES * CHANNELS;

/// A piece of the program without timestamps. Cloning shares the memory.
pub type PcmBlock = gst::Buffer;

/// Interleaved samples in `ms` milliseconds.
pub const fn samples_in_ms(ms: u64) -> usize {
    (ms * SAMPLE_RATE as u64 / 1000) as usize * CHANNELS
}
