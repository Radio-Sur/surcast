//! Where a song begins and ends for the listeners, and where the next one
//! begins: a port of the `autocue` that Liquidsoap 2.4 brings along (GPL-2.0
//! or later) and AzuraCast uses, so that both choose the same places.
//!
//! The momentary loudness looks 400 ms back, so an abrupt end is noticed about
//! 300 ms late.

use autocue_rs::MeasurePoint;

/// LU relative to the loudness of the song.
const CUE_IN_LEVEL: f64 = -34.0;
const CUE_OUT_LEVEL: f64 = -42.0;
const START_NEXT_LEVEL: f64 = -7.0;

/// Seconds that one point stands for.
const POINT: f64 = 0.1;
/// Liquidsoap never gets to see the last points of a file. Some endings are a
/// close decision, and it falls the same way only without them.
const UNSEEN: usize = 3;
/// Kept before the first audible point: room for the attack, and for the fade
/// of `streamer/gstreamer/transition.rs`.
const LEAD: f64 = 0.3;
/// Not worth skipping.
const SHORTEST_CUE_IN: f64 = 0.2;

/// Points left out on both sides of an ending before it is judged, and how
/// many must remain.
const ENDING_MARGIN: usize = 5;
const SHORTEST_ENDING: usize = 10;
/// An ending is sustained when its second half is hardly quieter than its
/// first, or its first half hardly quieter than the level that began it.
const SUSTAINED_SLOPE: f64 = 0.8;
const SUSTAINED_DROP: f64 = 1.15;
/// How far the levels may go down for a sustained ending, and what is left
/// between them and the ending itself.
const LOWEST_LEVEL: f64 = 2.0;
const ENDING_ROOM: f64 = 0.5;

/// In seconds from the beginning of the file.
#[derive(Debug, PartialEq)]
pub(super) struct Cues {
    pub cue_in: f64,
    pub start_next: f64,
    pub cue_out: f64,
    /// A held or quiet ending that was let ring out further.
    pub sustained: bool,
}

/// `loudness` is that of the whole song, in LUFS. `None` for a song that is
/// silent, or loud in a single point only.
pub(super) fn find(points: &[MeasurePoint], loudness: f64) -> Option<Cues> {
    let end = points.last()?.t + POINT;
    // Digital silence behind music has no loudness at all.
    let points = &points[..points.len().saturating_sub(UNSEEN)];
    let last = points.last()?.t;
    let points: Vec<&MeasurePoint> = points.iter().filter(|point| point.m.is_finite()).collect();
    let end_of = |index: usize| if points[index].t < last { points[index].t + POINT } else { end };
    let last_above = |level: f64, before: usize| points[..before].iter().rposition(|point| point.m > level);

    let first = points.iter().position(|point| point.m > loudness + CUE_IN_LEVEL)?;
    let cue_in = points[first.saturating_sub(1)].t - LEAD;

    let start_level = loudness + START_NEXT_LEVEL;
    let out_level = loudness + CUE_OUT_LEVEL;
    let out = last_above(out_level, points.len())?;
    let start = last_above(start_level, out)?;
    let mut cues = Cues {
        cue_in: if cue_in > SHORTEST_CUE_IN { cue_in } else { 0.0 },
        start_next: points[start].t + POINT,
        cue_out: end_of(out),
        sustained: false,
    };

    if let Some(ending) = sustained_level(&points[start..=out], start_level) {
        let start_sustained = (ending - ENDING_ROOM).max(start_level * LOWEST_LEVEL);
        let out_sustained = (out_level + start_sustained - start_level).max(out_level * LOWEST_LEVEL);
        let out = last_above(out_sustained, points.len())?;
        let start = last_above(start_sustained, out)?;
        cues.start_next = points[start].t + POINT;
        cues.cue_out = end_of(out);
        cues.sustained = true;
    }
    (cues.start_next > cues.cue_in).then_some(cues)
}

/// The level of a sustained ending. `tail` begins with the last point above
/// `start_level` and ends with the last audible one.
fn sustained_level(tail: &[&MeasurePoint], start_level: f64) -> Option<f64> {
    let last = tail.len() - 1;
    let length = last.checked_sub(2 * ENDING_MARGIN).filter(|length| *length >= SHORTEST_ENDING)?;
    // Backwards, and every point counts as much as all that follow it.
    let level = |from: usize, to: usize| {
        let levels = tail[from..to].iter().rev().map(|point| point.m);
        levels.reduce(|level, next| (level + next) / 2.0)
    };
    let stop = last - ENDING_MARGIN;
    let first_half = level(ENDING_MARGIN + 1, stop - length / 2)?;
    let second_half = level(stop - length.div_ceil(2) + 1, stop)?;
    // Levels are negative: the smaller quotient belongs to the bigger drop.
    if first_half / second_half > SUSTAINED_SLOPE {
        Some(second_half)
    } else if first_half > start_level * SUSTAINED_DROP {
        Some(first_half)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One point per level, for a song of -10 LUFS.
    fn cues(levels: impl IntoIterator<Item = f64>) -> Option<Cues> {
        let point = |(index, m)| MeasurePoint {
            t: index as f64 * POINT,
            m,
            i: -10.0,
            rest: Vec::new(),
        };
        let points: Vec<_> = levels.into_iter().enumerate().map(point).collect();
        find(&points, -10.0)
    }

    fn assert_cues(levels: Vec<f64>, [cue_in, start_next, cue_out]: [f64; 3], sustained: bool, case: &str) {
        let cues = cues(levels).unwrap();
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(
            near(cues.cue_in, cue_in) && near(cues.start_next, start_next) && near(cues.cue_out, cue_out),
            "{case}: {cues:?}"
        );
        assert_eq!(cues.sustained, sustained, "{case}");
    }

    /// From one level towards another in steps of a point.
    fn slope(from: f64, to: f64, points: usize) -> impl Iterator<Item = f64> {
        (0..points).map(move |index| from + (to - from) * index as f64 / points as f64)
    }

    #[test]
    fn songs_are_cut_where_the_sound_begins_and_ends() {
        let music = || std::iter::repeat_n(-9.0, 200);
        // As ffmpeg measures a tone from 2 s to 22.3 s.
        let abrupt = std::iter::repeat_n(-120.7, 20)
            .chain([-14.5, -11.5, -9.8])
            .chain(music())
            .chain([-11.5, -14.5, -48.2])
            .chain(std::iter::repeat_n(f64::NEG_INFINITY, 30));
        assert_cues(abrupt.collect(), [1.6, 22.5, 22.6], false, "abrupt");
        assert_cues(music().collect(), [0.0, 19.6, 20.0], false, "no silence at all");
        let soon = std::iter::repeat_n(-80.0, 5).chain(music());
        assert_cues(soon.collect(), [0.0, 20.1, 20.5], false, "a beginning not worth a cut");
    }

    #[test]
    fn the_next_song_starts_where_the_ending_gets_quiet() {
        let music = || std::iter::repeat_n(-9.0, 200);
        // Below -17 LUFS after 1 s, below -52 LUFS after 5.4 s.
        let fades = music().chain(slope(-9.0, -73.0, 80));
        assert_cues(fades.collect(), [0.0, 21.0, 25.4], false, "fades out");
        // A chord that is held at -20 LUFS for four seconds.
        let held = music().chain(slope(-20.0, -21.0, 40)).chain(slope(-30.0, -60.0, 20));
        let held = held.chain(std::iter::repeat_n(-80.0, 10));
        assert_cues(held.collect(), [0.0, 24.0, 25.8], true, "held");
    }

    #[test]
    fn a_silent_song_has_no_cues() {
        assert_eq!(cues([f64::NEG_INFINITY; 50]), None);
        assert_eq!(cues([]), None);
    }
}
