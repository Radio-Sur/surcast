//! Joins the ends where something was left out of a recording, without a click.

use std::collections::VecDeque;

use crate::broadcast::{samples_in_ms, PcmBlock, CHANNELS};

const FRAME_BYTES: usize = CHANNELS * 2;
/// 10 ms: too short to be heard as a gap.
const FADE_FRAMES: usize = samples_in_ms(10) / CHANNELS;

pub(super) fn frames_of(block: &PcmBlock) -> usize {
    block.size() / FRAME_BYTES
}

/// Fades out before every cut and in after it, which keeps the length of the
/// audio. The last blocks are held back, because a cut is only known once it is
/// there. Take what is ready with [`Self::pop`] after every call.
#[derive(Default)]
pub(super) struct Splicer {
    held: VecDeque<PcmBlock>,
    /// Without the settled blocks.
    held_frames: usize,
    /// The first blocks that no cut can change any more.
    settled: usize,
    /// How far the fade after the last cut got.
    faded_in: Option<usize>,
}

impl Splicer {
    pub fn push(&mut self, block: &PcmBlock) {
        let frames = frames_of(block);
        let block = match self.faded_in {
            Some(done) => {
                let end = done + frames;
                self.faded_in = (end < FADE_FRAMES).then_some(end);
                scaled(block, |frame| gain(done + frame, FADE_FRAMES))
            }
            // Shares the samples.
            None => block.clone(),
        };
        self.held_frames += frames;
        self.held.push_back(block);
    }

    /// Something is left out here. Does nothing before the first block, and
    /// when nothing came since the last cut.
    pub fn cut(&mut self) {
        if self.held.len() == self.settled {
            return;
        }
        let length = self.held_frames.min(FADE_FRAMES);
        let mut left = self.held_frames;
        for block in self.held.iter_mut().skip(self.settled) {
            let (frames, before) = (frames_of(block), left);
            left -= frames;
            if left < length {
                *block = scaled(block, |frame| gain(before - frame - 1, length));
            }
        }
        self.end();
        self.faded_in = Some(0);
    }

    /// Nothing follows, or something that joins without a cut.
    pub fn end(&mut self) {
        self.settled = self.held.len();
        self.held_frames = 0;
    }

    pub fn pop(&mut self) -> Option<PcmBlock> {
        if self.settled > 0 {
            self.settled -= 1;
            return self.held.pop_front();
        }
        let rest = self.held_frames - frames_of(self.held.front()?);
        if rest < FADE_FRAMES {
            return None;
        }
        self.held_frames = rest;
        self.held.pop_front()
    }
}

/// Of a frame that has `position` frames of the fade on its quiet side.
fn gain(position: usize, length: usize) -> f32 {
    ((position as f32 + 0.5) / length as f32).min(1.0)
}

/// A copy with every frame turned down by the gain for its place.
fn scaled(block: &PcmBlock, gain: impl Fn(usize) -> f32) -> PcmBlock {
    let Ok(map) = block.map_readable() else {
        return block.clone();
    };
    let mut bytes = Vec::with_capacity(map.len());
    for (frame, samples) in map.as_chunks::<FRAME_BYTES>().0.iter().enumerate() {
        let gain = gain(frame);
        for sample in samples.as_chunks::<2>().0 {
            let value = f32::from(i16::from_le_bytes(*sample)) * gain;
            bytes.extend_from_slice(&(value as i16).to_le_bytes());
        }
    }
    PcmBlock::from_slice(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOUD: i16 = 20_000;

    fn level(value: i16, frames: usize) -> PcmBlock {
        gstreamer::init().unwrap();
        PcmBlock::from_slice(value.to_le_bytes().repeat(frames * CHANNELS))
    }

    enum Step {
        Audio(i16, usize),
        Cut,
    }

    /// The left channel of what comes out.
    fn join(steps: &[Step]) -> Vec<i16> {
        let mut splicer = Splicer::default();
        let mut out = Vec::new();
        let mut take = |splicer: &mut Splicer| {
            while let Some(block) = splicer.pop() {
                let map = block.map_readable().unwrap();
                out.extend(map.as_chunks::<FRAME_BYTES>().0.iter().map(|frame| {
                    assert_eq!(frame[..2], frame[2..], "both channels are treated alike");
                    i16::from_le_bytes([frame[0], frame[1]])
                }));
            }
        };
        for step in steps {
            match step {
                Step::Audio(value, frames) => splicer.push(&level(*value, *frames)),
                Step::Cut => splicer.cut(),
            }
            take(&mut splicer);
        }
        splicer.end();
        take(&mut splicer);
        out
    }

    fn largest_step(samples: &[i16]) -> i32 {
        samples
            .windows(2)
            .map(|pair| (i32::from(pair[1]) - i32::from(pair[0])).abs())
            .max()
            .unwrap()
    }

    #[test]
    fn without_a_cut_nothing_changes() {
        let joined = join(&[Step::Audio(1, 882), Step::Audio(2, 3), Step::Audio(3, 882)]);
        assert_eq!(joined, [vec![1; 882], vec![2; 3], vec![3; 882]].concat());
    }

    #[test]
    fn the_ends_of_a_cut_meet_without_a_click_and_keep_their_length() {
        let joined = join(&[Step::Audio(LOUD, 2_000), Step::Cut, Step::Audio(-LOUD, 2_000)]);
        assert_eq!(joined.len(), 4_000);
        assert!(largest_step(&joined) < 100, "{}", largest_step(&joined));
        // Nothing else is touched.
        assert!(joined[..2_000 - FADE_FRAMES].iter().all(|sample| *sample == LOUD));
        assert!(joined[2_000 + FADE_FRAMES..].iter().all(|sample| *sample == -LOUD));
    }

    /// Pieces are split exactly where the source changes, so the last one
    /// before a cut may have a single frame.
    #[test]
    fn a_fade_spans_short_blocks() {
        let short = || (0..700).map(|_| Step::Audio(LOUD, 1));
        let steps: Vec<Step> = short().chain([Step::Cut]).chain(short()).collect();
        let joined = join(&steps);
        assert_eq!(joined.len(), 1_400);
        assert!(largest_step(&joined) < 100, "{}", largest_step(&joined));
        assert_eq!((joined[0], joined[1_399]), (LOUD, LOUD));
        assert!(joined[699] < 100 && joined[700] < 100);
    }

    #[test]
    fn what_is_shorter_than_a_fade_between_two_cuts_begins_and_ends_quietly() {
        let joined = join(&[
            Step::Audio(LOUD, 1_000),
            Step::Cut,
            Step::Audio(LOUD, 100),
            Step::Cut,
            Step::Audio(LOUD, 1_000),
        ]);
        assert_eq!(joined.len(), 2_100);
        assert!(joined[1_000] < 100 && joined[1_099] < 100, "{} {}", joined[1_000], joined[1_099]);
        assert!(largest_step(&joined) < 300, "{}", largest_step(&joined));
    }

    #[test]
    fn a_cut_before_the_beginning_and_a_repeated_one_mean_nothing() {
        let joined = join(&[Step::Cut, Step::Audio(LOUD, 1_000)]);
        assert_eq!(joined, vec![LOUD; 1_000]);
        let once = join(&[Step::Audio(LOUD, 1_000), Step::Cut, Step::Audio(LOUD, 1_000)]);
        let twice = join(&[Step::Audio(LOUD, 1_000), Step::Cut, Step::Cut, Step::Audio(LOUD, 1_000)]);
        assert_eq!(once, twice);
    }
}
