//! How blocks lie over the end of one item and the beginning of the next. The
//! planner and the playout both ask here, so that the panel shows what is
//! heard. All times are in milliseconds.

use super::models::PlaySettings;

/// A clip over a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Voice {
    pub length_ms: i64,
    pub lead_in_ms: i32,
    pub lead_out_ms: i32,
}

impl Voice {
    pub fn new(play: &PlaySettings, length_ms: i64) -> Self {
        Self {
            length_ms,
            lead_in_ms: play.lead_in_ms,
            lead_out_ms: play.lead_out_ms,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Bridge {
    /// When each clip starts, counted from the end of the item before the
    /// boundary.
    pub starts_ms: Vec<i64>,
    /// How long the item behind the boundary waits after that end. Zero leaves
    /// the transition to the station.
    pub wait_ms: i64,
}

/// How much of the items beside a boundary clips may lie over.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Room {
    before_ms: i64,
    after_ms: i64,
}

impl Room {
    /// `previous_ms` is the length of the item before the boundary, which no
    /// clip starts ahead of. Nobody talks over an item that `is_spoken`.
    pub fn new(previous_ms: i64, previous_is_spoken: bool, next_is_spoken: bool) -> Self {
        Self {
            before_ms: if previous_is_spoken { 0 } else { previous_ms.max(0) },
            after_ms: if next_is_spoken { 0 } else { i64::MAX },
        }
    }
}

/// Lays clips over one boundary, without a pause between them: the first one
/// brings the lead in, the last one the lead out.
pub(crate) fn lay(room: Room, voices: &[Voice]) -> Bridge {
    let (Some(first), Some(last)) = (voices.first(), voices.last()) else {
        return Bridge::default();
    };
    let mut at = -i64::from(first.lead_in_ms).min(room.before_ms);
    let starts_ms = voices
        .iter()
        .map(|voice| {
            let start = at;
            at += voice.length_ms;
            start
        })
        .collect();
    Bridge {
        starts_ms,
        wait_ms: (at - i64::from(last.lead_out_ms).min(room.after_ms)).max(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Between two songs of three minutes.
    const SONG: Room = Room {
        before_ms: 180_000,
        after_ms: i64::MAX,
    };

    fn voice(length_ms: i64, lead_in_ms: i32, lead_out_ms: i32) -> Voice {
        Voice {
            length_ms,
            lead_in_ms,
            lead_out_ms,
        }
    }

    #[test]
    fn the_next_item_waits_only_for_what_exceeds_both_leads() {
        for (length_ms, lead_in_ms, lead_out_ms, start_ms, wait_ms) in [
            (20_000, 5_000, 10_000, -5_000, 5_000),
            (15_001, 5_000, 10_000, -5_000, 1),
            (15_000, 5_000, 10_000, -5_000, 0),
            (4_000, 5_000, 10_000, -5_000, 0),
            (8_000, 0, 0, 0, 8_000),
            (8_000, 0, 10_000, 0, 0),
            (8_000, 3_000, 0, -3_000, 5_000),
        ] {
            let bridge = lay(SONG, &[voice(length_ms, lead_in_ms, lead_out_ms)]);
            assert_eq!(
                (bridge.starts_ms.as_slice(), bridge.wait_ms),
                ([start_ms].as_slice(), wait_ms),
                "{length_ms} over {lead_in_ms} and {lead_out_ms}"
            );
        }
    }

    #[test]
    fn several_clips_follow_each_other_between_the_outer_leads() {
        // The lead out of the first one and the lead in of the last do not count.
        let bridge = lay(SONG, &[voice(6_000, 2_000, 60_000), voice(7_000, 60_000, 4_000)]);
        assert_eq!(bridge.starts_ms, [-2_000, 4_000]);
        assert_eq!(bridge.wait_ms, 13_000 - 2_000 - 4_000);
    }

    #[test]
    fn a_short_item_limits_the_lead_in() {
        let bridge = lay(Room::new(3_000, false, false), &[voice(20_000, 5_000, 10_000)]);
        assert_eq!((bridge.starts_ms.as_slice(), bridge.wait_ms), ([-3_000].as_slice(), 7_000));
    }

    #[test]
    fn spoken_items_leave_no_room_for_a_lead() {
        for (previous_is_spoken, next_is_spoken, start_ms, wait_ms) in [
            (false, false, -5_000, 5_000),
            (true, false, 0, 10_000),
            (false, true, -5_000, 15_000),
            (true, true, 0, 20_000),
        ] {
            let room = Room::new(180_000, previous_is_spoken, next_is_spoken);
            let bridge = lay(room, &[voice(20_000, 5_000, 10_000)]);
            assert_eq!((bridge.starts_ms[0], bridge.wait_ms), (start_ms, wait_ms), "{room:?}");
        }
    }

    #[test]
    fn nothing_waits_without_a_clip() {
        assert_eq!(lay(SONG, &[]), Bridge::default());
    }
}
