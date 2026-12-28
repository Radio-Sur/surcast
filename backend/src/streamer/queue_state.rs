use std::collections::HashSet;
use std::time::Duration;

use uuid::Uuid;

use super::{OverlayPlace, SongInfo};
use crate::blocks::bridge::{self, Bridge, Room, Voice};
use crate::blocks::models::Placement;
use crate::blocks::plan::{row_below, Row};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueueAnchor {
    pub consumed_queue_item_ids: HashSet<Uuid>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueCursor {
    pub current_queue_item_id: Option<Uuid>,
    pub consumed_queue_item_ids: Vec<Uuid>,
    pub legacy_position: i32,
}

impl QueueCursor {
    /// Converts a format-0 cursor, which stored only a queue position.
    pub(crate) fn from_position(items: &[SongInfo], legacy_position: i32) -> Self {
        let legacy_position = legacy_position.max(0);
        let start = items
            .iter()
            .position(|item| item.position >= legacy_position)
            .unwrap_or(items.len());
        let current = items[start..].iter().position(|item| item.playable).map(|offset| start + offset);
        Self {
            current_queue_item_id: current.map(|index| items[index].queue_item_id),
            // An overlay may still be waiting for the current item.
            consumed_queue_item_ids: items[..current.unwrap_or(start)]
                .iter()
                .filter(|item| item.overlay.is_none())
                .map(|item| item.queue_item_id)
                .collect(),
            legacy_position,
        }
    }
}

/// What is still to be played after the current item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Upcoming {
    pub items: Vec<Uuid>,
    pub songs: i64,
}

pub(crate) struct QueueState {
    items: Vec<SongInfo>,
    current: Option<SongInfo>,
    consumed: HashSet<Uuid>,
    /// Overlays of which nothing more will be heard, although their boundary
    /// may still be ahead.
    silent: HashSet<Uuid>,
    legacy_position: i32,
}

impl QueueState {
    #[cfg(test)]
    pub(crate) fn new(items: Vec<SongInfo>, current_index: usize) -> Self {
        let current = items.get(current_index).cloned();
        let consumed = items.iter().take(current_index).map(|song| song.queue_item_id).collect();
        let legacy_position = current.as_ref().map_or(0, |song| song.position);
        Self {
            items,
            current,
            consumed,
            silent: HashSet::new(),
            legacy_position,
        }
    }

    pub(crate) fn from_cursor(items: Vec<SongInfo>, cursor: QueueCursor) -> Self {
        let current = cursor
            .current_queue_item_id
            .and_then(|id| items.iter().find(|song| song.queue_item_id == id && song.playable).cloned());
        Self {
            items,
            current,
            consumed: cursor.consumed_queue_item_ids.into_iter().collect(),
            silent: HashSet::new(),
            legacy_position: cursor.legacy_position,
        }
    }

    pub(crate) fn replace(&mut self, items: Vec<SongInfo>, retain_missing_current: bool) {
        let existing = self.current.take();
        self.current = existing.and_then(|current| {
            let row = items.iter().find(|song| song.queue_item_id == current.queue_item_id);
            match row {
                // The pipeline plays the clip it was started with, even when
                // the block is rendered again or loses its audio meanwhile. A
                // song merged into another one stays the track it knows, too.
                Some(row) if retain_missing_current && (!current.kind.is_song() || row.song_id != current.song_id) => Some(SongInfo {
                    position: row.position,
                    ..current
                }),
                Some(row) => row.playable.then(|| row.clone()),
                None => retain_missing_current.then_some(current),
            }
        });
        self.items = items;
        if self.current.is_none() {
            self.current = self.peek_next_song();
        }
        let present: HashSet<_> = self.items.iter().map(|song| song.queue_item_id).collect();
        self.consumed.retain(|id| present.contains(id));
        self.silent.retain(|id| present.contains(id));
    }

    /// Takes the first upcoming item as the current one. Only for a current
    /// item that has not started: it goes back among the upcoming ones.
    pub(crate) fn reselect_current(&mut self) {
        self.current = None;
        self.current = self.peek_next_song();
    }

    pub(crate) fn current_song_index(&self) -> usize {
        self.current
            .as_ref()
            .and_then(|current| self.index_of(current.queue_item_id))
            .unwrap_or(0)
    }

    pub(crate) fn song_count(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub(crate) fn song_at(&self, index: usize) -> Option<SongInfo> {
        self.items.get(index).cloned()
    }

    #[cfg(test)]
    pub(crate) fn songs(&self) -> Vec<SongInfo> {
        self.items.clone()
    }

    pub(crate) fn current_song_info(&self) -> Option<SongInfo> {
        self.current.clone()
    }
    pub(crate) fn song_by_queue_item_id(&self, queue_item_id: Uuid) -> Option<SongInfo> {
        self.items
            .iter()
            .find(|song| song.queue_item_id == queue_item_id)
            .cloned()
            .or_else(|| self.current.as_ref().filter(|song| song.queue_item_id == queue_item_id).cloned())
    }

    /// The first item that is still to be played, besides the current one.
    pub(crate) fn peek_next_song(&self) -> Option<SongInfo> {
        self.first_unconsumed(0, self.passed_rows())
    }

    pub(crate) fn successor_after(&self, key: &super::pipeline::TrackKey) -> Option<SongInfo> {
        match self.index_of(key.queue_item_id) {
            Some(index) => self.first_unconsumed(index + 1, index + 1),
            None => self.peek_next_song(),
        }
    }

    pub(crate) fn anchor_after_current(&self) -> QueueAnchor {
        let mut consumed_queue_item_ids = self.consumed.clone();
        if let Some(current) = &self.current {
            consumed_queue_item_ids.insert(current.queue_item_id);
        }
        QueueAnchor { consumed_queue_item_ids }
    }

    /// Adds the overlays that aired since `anchor` was made: they do so at any
    /// time, unlike the items that take turns.
    pub(crate) fn with_aired_overlays(&self, mut anchor: QueueAnchor) -> QueueAnchor {
        let overlays = self
            .items
            .iter()
            .filter(|item| item.overlay.is_some())
            .map(|item| item.queue_item_id);
        let aired = overlays.filter(|id| self.consumed.contains(id));
        anchor.consumed_queue_item_ids.extend(aired);
        anchor
    }

    /// The engine took an overlay to play it. False for one that is not in
    /// the queue any more.
    pub(crate) fn consume_overlay(&mut self, queue_item_id: Uuid) -> bool {
        self.index_of(queue_item_id).is_some() && self.consumed.insert(queue_item_id)
    }

    /// Nothing more will be heard of this clip, so no item waits for it.
    pub(crate) fn silence_overlay(&mut self, queue_item_id: Uuid) {
        if self.index_of(queue_item_id).is_some() {
            self.silent.insert(queue_item_id);
        }
    }

    /// Nothing waits any more for the bridges heard so far: another item is on
    /// air, or the current one starts from its beginning.
    pub(crate) fn silence_aired_bridges(&mut self) {
        let is_bridge = |item: &&SongInfo| item.overlay.as_deref().is_some_and(|place| place.play.is_bridge());
        let aired = self.items.iter().filter(is_bridge).map(|item| item.queue_item_id);
        self.silent.extend(aired.filter(|id| self.consumed.contains(id)));
    }

    /// How long `next` waits after the end of `previous`, for the clips over
    /// both. Only for those that are there: one without audio keeps nobody
    /// waiting, and one that is heard already still does.
    pub(crate) fn wait_between(&self, previous: Uuid, next: Uuid) -> Duration {
        let (_, bridge) = self.bridge_between(previous, Some(next));
        Duration::from_millis(bridge.wait_ms.unsigned_abs())
    }

    /// The clips that are still to come over the end of the current item and
    /// the beginning of `next`, and when each starts, in milliseconds from
    /// that end.
    pub(crate) fn bridges(&self, next: Option<Uuid>) -> Vec<(SongInfo, i64)> {
        let Some(current) = &self.current else { return Vec::new() };
        let (clips, bridge) = self.bridge_between(current.queue_item_id, next);
        let starts = clips.into_iter().zip(bridge.starts_ms);
        starts
            .filter(|(item, _)| !self.consumed.contains(&item.queue_item_id))
            .map(|(item, start_ms)| (item.clone(), start_ms))
            .collect()
    }

    fn bridge_between(&self, previous: Uuid, next: Option<Uuid>) -> (Vec<&SongInfo>, Bridge) {
        let current = self.current.as_ref().map(|current| current.queue_item_id);
        let is_between = |item: &SongInfo, place: &OverlayPlace| match place.placement {
            // It is heard over the end of the current item, whatever follows
            // that by now.
            _ if self.consumed.contains(&item.queue_item_id) => current == Some(previous),
            Placement::After => place.anchor_item_id == Some(previous),
            Placement::Before => next.is_some() && place.anchor_item_id == next,
        };
        let mut clips = Vec::new();
        let mut voices = Vec::new();
        for item in &self.items {
            let Some(place) = item.overlay.as_deref().filter(|place| place.play.is_bridge()) else {
                continue;
            };
            if place.ready && is_between(item, place) && !self.silent.contains(&item.queue_item_id) {
                clips.push(item);
                voices.push(Voice::new(&place.play, cued_ms(item)));
            }
        }
        if clips.is_empty() {
            return (clips, Bridge::default());
        }
        let previous = self.song_by_queue_item_id(previous);
        let next = next.and_then(|next| self.song_by_queue_item_id(next));
        let is_spoken = |item: &Option<SongInfo>| item.as_ref().is_some_and(|item| item.is_spoken);
        let spoken = (is_spoken(&previous), is_spoken(&next));
        let previous_ms = previous.map_or(0, |item| match cued_ms(&item) {
            // Not analyzed yet.
            0 => i64::from(item.duration) * 1_000,
            cued_ms => cued_ms,
        });
        (clips, bridge::lay(Room::new(previous_ms, spoken.0, spoken.1), &voices))
    }

    /// The overlays with audio that have not been heard, in queue order, and
    /// the item each lies over. Limited to those over the `staged` items and
    /// over whatever plays when they are due (`None`). Bridges are found by
    /// [`Self::bridges`].
    pub(crate) fn overlays(&self, staged: &[Uuid]) -> Vec<(SongInfo, Option<Uuid>)> {
        let anchors = self.anchors_around(staged);
        let pending = self.items.iter().filter_map(|item| {
            let place = item.overlay.as_deref()?;
            (place.ready && !self.consumed.contains(&item.queue_item_id)).then_some((item, place))
        });
        pending
            .filter(|(_, place)| !place.play.is_bridge())
            .filter_map(|(item, place)| {
                if place.airs_at.is_some() {
                    return Some((item.clone(), None));
                }
                let below = self.item_below(place, &anchors)?;
                staged.contains(&below).then(|| (item.clone(), Some(below)))
            })
            .collect()
    }

    /// The rows that an overlay over a `staged` item can be anchored to: the
    /// item itself, and the songs on both sides of a block.
    fn anchors_around(&self, staged: &[Uuid]) -> Vec<(Uuid, usize)> {
        let mut anchors = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            if !staged.contains(&item.queue_item_id) {
                continue;
            }
            anchors.push(index);
            if !item.kind.is_song() {
                let is_song = |index: &usize| self.items[*index].kind.is_song();
                anchors.extend((0..index).rev().find(is_song));
                anchors.extend((index + 1..self.items.len()).find(is_song));
            }
        }
        anchors.into_iter().map(|index| (self.items[index].queue_item_id, index)).collect()
    }

    /// The item an anchored overlay lies over, if its anchor is one of
    /// `anchors`.
    fn item_below(&self, place: &OverlayPlace, anchors: &[(Uuid, usize)]) -> Option<Uuid> {
        let current = self.current.as_ref().map(|current| current.queue_item_id);
        let anchor_id = place.anchor_item_id?;
        let Some(&(_, anchor)) = anchors.iter().find(|(id, _)| *id == anchor_id) else {
            // A current item that left the queue still plays.
            return Some(anchor_id).filter(|id| Some(*id) == current);
        };
        let row = |index: usize| {
            let item = &self.items[index];
            if item.kind.is_song() {
                Row::Song
            } else if Some(item.queue_item_id) == current || item.playable && !self.consumed.contains(&item.queue_item_id) {
                Row::Block
            } else {
                Row::Skipped
            }
        };
        let below = row_below(anchor, self.items.len(), place.placement, place.play.overlay_target, row);
        Some(self.items[below].queue_item_id)
    }

    pub(crate) fn commit_current(&mut self, song: SongInfo, anchor: QueueAnchor) -> Option<SongInfo> {
        self.silence_aired_bridges();
        self.consumed = anchor.consumed_queue_item_ids;
        self.legacy_position = song.position;
        self.current = Some(song);
        self.peek_next_song()
    }
    pub(crate) fn finish_current(&mut self) -> Option<(Uuid, QueueCursor)> {
        let current = self.current.take()?;
        self.consumed.insert(current.queue_item_id);
        self.legacy_position = current.position;
        Some((current.queue_item_id, self.persistence_cursor()))
    }

    pub(crate) fn persistence_cursor(&self) -> QueueCursor {
        let mut consumed_queue_item_ids: Vec<_> = self.consumed.iter().copied().collect();
        consumed_queue_item_ids.sort_unstable();
        QueueCursor {
            current_queue_item_id: self.current.as_ref().map(|song| song.queue_item_id),
            consumed_queue_item_ids,
            legacy_position: self.legacy_position,
        }
    }

    fn index_of(&self, queue_item_id: Uuid) -> Option<usize> {
        self.items.iter().position(|item| item.queue_item_id == queue_item_id)
    }

    /// How many leading rows playback has reached. Without a current row in
    /// the queue the last consumed one marks the place.
    fn passed_rows(&self) -> usize {
        self.current
            .as_ref()
            .and_then(|current| self.index_of(current.queue_item_id))
            .or_else(|| {
                let is_played = |item: &SongInfo| item.overlay.is_none() && self.consumed.contains(&item.queue_item_id);
                self.items.iter().rposition(is_played)
            })
            .map_or(0, |index| index + 1)
    }

    pub(crate) fn upcoming(&self) -> Upcoming {
        let passed = self.passed_rows();
        let mut upcoming = Upcoming::default();
        for (index, item) in self.items.iter().enumerate() {
            if item.overlay.is_none() && self.is_unconsumed(item) && (item.kind.is_song() || index >= passed) {
                upcoming.items.push(item.queue_item_id);
                upcoming.songs += i64::from(item.kind.is_song());
            }
        }
        upcoming
    }

    fn is_unconsumed(&self, item: &SongInfo) -> bool {
        !self.consumed.contains(&item.queue_item_id)
            && self
                .current
                .as_ref()
                .is_none_or(|current| current.queue_item_id != item.queue_item_id)
    }

    /// Searches from row `start`; blocks (speech, jingles) count only from row
    /// `blocks_from`, because an earlier one has missed its slot.
    fn first_unconsumed(&self, start: usize, blocks_from: usize) -> Option<SongInfo> {
        self.items
            .iter()
            .enumerate()
            .skip(start)
            .find(|(index, item)| item.playable && (item.kind.is_song() || *index >= blocks_from) && self.is_unconsumed(item))
            .map(|(_, item)| item.clone())
    }
}

/// The length of what is heard of an item. Zero for a song without cue points.
fn cued_ms(item: &SongInfo) -> i64 {
    ((item.cue_out - item.cue_in).max(0.0) * 1_000.0).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::models::{Mode, OverlayTarget, Placement, PlaySettings};
    use crate::stations::models::QueueItemKind;

    fn song(queue_item_id: Uuid, position: i32) -> SongInfo {
        SongInfo {
            queue_item_id,
            song_id: Uuid::new_v4(),
            title: String::new(),
            artist: String::new(),
            artists: Vec::new(),
            duration: 1,
            file_path: String::new(),
            position,
            cue_in: 0.0,
            cue_out: 0.0,
            cross_start_next: 0.0,
            analyzed: false,
            kind: QueueItemKind::Song,
            is_spoken: false,
            show_title: true,
            keep_in_recordings: true,
            loudness: None,
            true_peak_db: None,
            playable: true,
            overlay: None,
        }
    }

    fn block(position: i32, playable: bool) -> SongInfo {
        SongInfo {
            kind: QueueItemKind::Tts,
            keep_in_recordings: false,
            playable,
            ..song(Uuid::new_v4(), position)
        }
    }

    fn overlay(anchor: Uuid, placement: Placement, overlay_target: OverlayTarget) -> SongInfo {
        SongInfo {
            overlay: Some(sqlx::types::Json(OverlayPlace {
                anchor_item_id: Some(anchor),
                placement,
                play: PlaySettings {
                    mode: Mode::Overlay,
                    overlay_target,
                    ..PlaySettings::default()
                },
                airs_at: None,
                by_rule: true,
                ready: true,
            })),
            ..block(0, false)
        }
    }

    #[test]
    fn overlays_are_found_beside_the_staged_items() {
        let [a, b, c] = [0, 1, 2].map(|position| song(Uuid::new_v4(), position));
        let [intro, skipped, outro] = [(0, true), (0, false), (0, true)].map(|(position, playable)| block(position, playable));
        let over = |item: &SongInfo, placement, target| overlay(item.queue_item_id, placement, target);
        let before_a = over(&a, Placement::Before, OverlayTarget::Block);
        let over_intro = over(&b, Placement::Before, OverlayTarget::Block);
        let over_b = over(&b, Placement::After, OverlayTarget::Song);
        let over_outro = over(&b, Placement::After, OverlayTarget::Block);
        let before_c = over(&c, Placement::Before, OverlayTarget::Song);
        // `before_a` has no block beside it.
        let items = [
            &before_a,
            &a,
            &intro,
            &skipped,
            &over_intro,
            &b,
            &over_b,
            &outro,
            &over_outro,
            &before_c,
            &c,
        ];
        let state = QueueState::new(items.into_iter().cloned().collect(), 1);
        let below = |staged: [&SongInfo; 2]| -> Vec<(Uuid, Uuid)> {
            let overlays = state.overlays(&staged.map(|item| item.queue_item_id));
            overlays
                .into_iter()
                .map(|(item, below)| (item.queue_item_id, below.unwrap()))
                .collect()
        };
        let pair = |overlay: &SongInfo, item: &SongInfo| (overlay.queue_item_id, item.queue_item_id);
        assert_eq!(
            below([&a, &intro]),
            [pair(&over_intro, &intro)],
            "the row of the other one was consumed"
        );
        assert_eq!(below([&intro, &b]), [pair(&over_intro, &intro), pair(&over_b, &b)]);
        assert_eq!(below([&b, &outro]), [pair(&over_b, &b), pair(&over_outro, &outro)]);
        assert_eq!(below([&outro, &c]), [pair(&over_outro, &outro), pair(&before_c, &c)]);
    }

    /// A song of three minutes.
    fn long_song(position: i32) -> SongInfo {
        SongInfo {
            cue_out: 180.0,
            ..song(Uuid::new_v4(), position)
        }
    }

    fn bridge(anchor: &SongInfo, placement: Placement, seconds: f64, leads_ms: (i32, i32)) -> SongInfo {
        let mut item = SongInfo {
            cue_in: 0.5,
            cue_out: 0.5 + seconds,
            ..overlay(anchor.queue_item_id, placement, OverlayTarget::Song)
        };
        let play = &mut item.overlay.as_mut().unwrap().0.play;
        play.mode = Mode::Bridge;
        (play.lead_in_ms, play.lead_out_ms) = leads_ms;
        item
    }

    fn wait_ms(state: &QueueState, previous: &SongInfo, next: &SongInfo) -> u128 {
        state.wait_between(previous.queue_item_id, next.queue_item_id).as_millis()
    }

    /// The bridges in front of `next`, and when they start.
    fn starts(state: &QueueState, next: &SongInfo) -> Vec<(Uuid, i64)> {
        let bridges = state.bridges(Some(next.queue_item_id));
        bridges.into_iter().map(|(item, start_ms)| (item.queue_item_id, start_ms)).collect()
    }

    #[test]
    fn the_next_item_waits_only_for_a_bridge_that_is_there() {
        let [a, b, c] = [0, 2, 3].map(long_song);
        for (seconds, leads_ms, expected_ms) in [
            (20.0, (5_000, 10_000), 5_000),
            (15.0, (5_000, 10_000), 0),
            (4.0, (5_000, 10_000), 0),
            (8.0, (0, 0), 8_000),
        ] {
            let voice = bridge(&a, Placement::After, seconds, leads_ms);
            let state = QueueState::new(vec![a.clone(), voice.clone(), b.clone(), c.clone()], 0);
            assert_eq!(wait_ms(&state, &a, &b), expected_ms, "{seconds} s");
            assert_eq!(starts(&state, &b), [(voice.queue_item_id, i64::from(-leads_ms.0))]);
            assert_eq!(wait_ms(&state, &b, &c), 0, "{seconds} s");
            assert_eq!(next_id(&state), Some(b.queue_item_id), "it takes no turn");
            assert!(state.overlays(&[a.queue_item_id, b.queue_item_id]).is_empty());
        }

        let voice = bridge(&a, Placement::After, 20.0, (5_000, 10_000));
        let mut pending = voice.clone();
        pending.overlay.as_mut().unwrap().0.ready = false;
        let mut state = QueueState::new(vec![a.clone(), pending, b.clone()], 0);
        assert_eq!((wait_ms(&state, &a, &b), starts(&state, &b)), (0, vec![]));
        state.replace(vec![a.clone(), voice.clone(), b.clone()], true);
        assert_eq!(wait_ms(&state, &a, &b), 5_000);

        // While it is heard the next item still waits, but it does not return.
        assert!(state.consume_overlay(voice.queue_item_id));
        assert_eq!((wait_ms(&state, &a, &b), starts(&state, &b)), (5_000, vec![]));
        state.silence_overlay(voice.queue_item_id);
        assert_eq!(wait_ms(&state, &a, &b), 0);

        let mut state = QueueState::new(vec![a.clone(), voice.clone(), b.clone()], 0);
        state.consume_overlay(voice.queue_item_id);
        // a is started once more.
        state.silence_aired_bridges();
        assert_eq!(wait_ms(&state, &a, &b), 0);
        state.replace(vec![a.clone(), b.clone()], true);
        assert_eq!(wait_ms(&state, &a, &b), 0);
    }

    #[test]
    fn bridges_from_both_sides_of_a_boundary_follow_each_other() {
        let [a, b, c] = [0, 3, 4].map(long_song);
        let behind_a = bridge(&a, Placement::After, 6.0, (2_000, 60_000));
        let before_b = bridge(&b, Placement::Before, 7.0, (60_000, 4_000));
        let items = [&a, &behind_a, &before_b, &b, &c].map(SongInfo::clone);
        let state = QueueState::new(items.to_vec(), 0);
        assert_eq!(wait_ms(&state, &a, &b), 7_000);
        assert_eq!(
            starts(&state, &b),
            [(behind_a.queue_item_id, -2_000), (before_b.queue_item_id, 4_000)]
        );
        // b is not what follows a.
        assert_eq!(starts(&state, &c), [(behind_a.queue_item_id, -2_000)]);
        // Nothing is queued behind a any more.
        assert_eq!(state.bridges(None).len(), 1);
    }

    #[test]
    fn a_bridge_that_was_heard_makes_nothing_wait_again() {
        let [a, b] = [0, 3].map(long_song);
        let voice = bridge(&b, Placement::Before, 20.0, (5_000, 10_000));
        let mut state = QueueState::new(vec![a.clone(), voice.clone(), b.clone()], 0);
        assert_eq!(wait_ms(&state, &a, &b), 5_000);
        state.consume_overlay(voice.queue_item_id);

        // Something is put in between while it is heard.
        let inserted = block(1, true);
        state.replace(vec![a.clone(), inserted.clone(), voice, b.clone()], true);
        assert_eq!(wait_ms(&state, &a, &inserted), 5_000);
        assert_eq!(wait_ms(&state, &inserted, &b), 0);
        let anchor = state.anchor_after_current();
        state.commit_current(inserted.clone(), anchor);
        assert_eq!((wait_ms(&state, &inserted, &b), starts(&state, &b)), (0, vec![]));
    }

    #[test]
    fn a_bridge_has_no_lead_beside_an_ad_or_speech() {
        let [a, c] = [0, 4].map(long_song);
        let spoken = SongInfo {
            is_spoken: true,
            cue_out: 30.0,
            ..block(2, true)
        };
        let behind_a = bridge(&a, Placement::After, 20.0, (5_000, 10_000));
        let before_c = bridge(&c, Placement::Before, 20.0, (5_000, 10_000));
        let items = [&a, &behind_a, &spoken, &before_c, &c].map(SongInfo::clone);
        let mut state = QueueState::new(items.to_vec(), 0);
        assert_eq!(starts(&state, &spoken), [(behind_a.queue_item_id, -5_000)]);
        assert_eq!(wait_ms(&state, &a, &spoken), 15_000);
        let anchor = state.anchor_after_current();
        state.commit_current(spoken.clone(), anchor);
        assert_eq!(starts(&state, &c), [(before_c.queue_item_id, 0)]);
        assert_eq!(wait_ms(&state, &spoken, &c), 10_000);
    }

    #[test]
    fn the_overlays_of_a_long_queue_are_found_quickly() {
        let mut items = Vec::new();
        for position in 0..20_000 {
            let song = song(Uuid::new_v4(), position);
            items.push(overlay(song.queue_item_id, Placement::Before, OverlayTarget::Song));
            items.push(song);
        }
        let staged = [1, 3].map(|index| items[index].queue_item_id);
        let state = QueueState::new(items, 1);
        let started = std::time::Instant::now();
        assert_eq!(state.overlays(&staged).len(), 1);
        let late = QueueState {
            consumed: state.items.iter().map(|item| item.queue_item_id).collect(),
            ..state
        };
        let anchor = late.with_aired_overlays(QueueAnchor::default());
        assert_eq!(anchor.consumed_queue_item_ids.len(), 20_000);
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
    }

    fn key(item: &SongInfo) -> crate::streamer::pipeline::TrackKey {
        crate::streamer::pipeline::TrackKey {
            queue_item_id: item.queue_item_id,
            song_id: item.song_id,
        }
    }

    fn next_id(state: &QueueState) -> Option<Uuid> {
        state.peek_next_song().map(|item| item.queue_item_id)
    }

    #[test]
    fn unready_block_is_passed_over_until_a_reload_brings_its_audio() {
        let a = song(Uuid::new_v4(), 0);
        let pending = block(1, false);
        let b = song(Uuid::new_v4(), 2);
        let mut state = QueueState::new(vec![a.clone(), pending.clone(), b.clone()], 0);

        assert_eq!(next_id(&state), Some(b.queue_item_id));
        assert_eq!(state.successor_after(&key(&a)).unwrap().queue_item_id, b.queue_item_id);
        assert_eq!(state.song_count(), 3);

        let ready = SongInfo {
            playable: true,
            ..pending.clone()
        };
        state.replace(vec![a.clone(), ready, b], true);
        assert_eq!(next_id(&state), Some(pending.queue_item_id));
        assert_eq!(state.successor_after(&key(&a)).unwrap().queue_item_id, pending.queue_item_id);
    }

    #[test]
    fn block_before_the_current_item_is_never_chosen() {
        let a = song(Uuid::new_v4(), 0);
        let late = block(1, true);
        let b = song(Uuid::new_v4(), 2);
        let c = song(Uuid::new_v4(), 3);
        let items = vec![a.clone(), late.clone(), b.clone(), c.clone()];
        let cursor = QueueCursor {
            current_queue_item_id: Some(b.queue_item_id),
            consumed_queue_item_ids: vec![a.queue_item_id],
            legacy_position: 2,
        };
        let mut state = QueueState::from_cursor(items.clone(), cursor);
        assert_eq!(state.current_song_index(), 2, "clients index into the full queue");
        assert_eq!(next_id(&state), Some(c.queue_item_id));

        // Nor does it play once the queue ran dry behind it.
        state.finish_current();
        state.replace(vec![a, late, b], true);
        assert!(state.current_song_info().is_none());
    }

    #[test]
    fn current_block_keeps_its_audio_when_its_row_changes() {
        let playing = SongInfo {
            file_path: "/tts/old.mp3".into(),
            ..block(0, true)
        };
        let b = song(Uuid::new_v4(), 1);
        let mut state = QueueState::new(vec![playing.clone(), b.clone()], 0);
        let rerendering = SongInfo {
            file_path: String::new(),
            position: 4,
            playable: false,
            ..playing.clone()
        };

        state.replace(vec![rerendering.clone(), b.clone()], true);
        let current = state.current_song_info().unwrap();
        assert_eq!((current.file_path.as_str(), current.position), ("/tts/old.mp3", 4));

        // A stopped station holds no audio, so it starts from the next item.
        state.replace(vec![rerendering, b.clone()], false);
        assert_eq!(state.current_song_info().unwrap().queue_item_id, b.queue_item_id);
    }

    #[test]
    fn current_song_stays_the_track_that_plays_when_it_is_merged_into_another() {
        let playing = song(Uuid::new_v4(), 0);
        let b = song(Uuid::new_v4(), 1);
        let mut state = QueueState::new(vec![playing.clone(), b.clone()], 0);
        let merged = SongInfo {
            position: 3,
            ..song(playing.queue_item_id, 0)
        };

        state.replace(vec![merged.clone(), b.clone()], true);
        let current = state.current_song_info().unwrap();
        assert_eq!((key(&current), current.position), (key(&playing), 3));
        assert_eq!(next_id(&state), Some(b.queue_item_id));

        // Nothing plays, so it starts with the song that is left.
        state.replace(vec![merged.clone(), b], false);
        assert_eq!(key(&state.current_song_info().unwrap()), key(&merged));
    }

    #[test]
    fn restored_cursor_never_starts_on_a_block_without_audio() {
        let a = song(Uuid::new_v4(), 0);
        let pending = block(1, false);
        let b = song(Uuid::new_v4(), 2);
        let items = [a.clone(), pending.clone(), b.clone()];

        let cursor = QueueCursor::from_position(&items, 1);
        assert_eq!(cursor.current_queue_item_id, Some(b.queue_item_id));
        assert_eq!(cursor.consumed_queue_item_ids, vec![a.queue_item_id, pending.queue_item_id]);

        // With nothing playable left the block may still become ready.
        let cursor = QueueCursor::from_position(&items[..2], 1);
        assert_eq!(cursor.current_queue_item_id, None);
        assert_eq!(cursor.consumed_queue_item_ids, vec![a.queue_item_id]);

        let mut state = QueueState::from_cursor(
            items.to_vec(),
            QueueCursor {
                current_queue_item_id: Some(pending.queue_item_id),
                consumed_queue_item_ids: vec![a.queue_item_id],
                legacy_position: 1,
            },
        );
        assert!(state.current_song_info().is_none());
        state.replace(items.to_vec(), true);
        assert_eq!(state.current_song_info().unwrap().queue_item_id, b.queue_item_id);
    }

    #[test]
    fn prepared_anchor_does_not_consume_items_inserted_before_next() {
        let a = song(Uuid::new_v4(), 0);
        let b = song(Uuid::new_v4(), 1);
        let c = song(Uuid::new_v4(), 2);
        let d = song(Uuid::new_v4(), 3);
        let mut state = QueueState::new(vec![a, b.clone(), c.clone(), d.clone()], 0);
        let anchor = state.anchor_after_current();

        state.replace(vec![d.clone(), b.clone(), c], true);
        state.commit_current(b, anchor);

        assert_eq!(state.peek_next_song().unwrap().queue_item_id, d.queue_item_id);
    }

    #[test]
    fn handover_cursor_persists_the_promoted_item_and_only_prior_current() {
        let a = song(Uuid::new_v4(), 0);
        let b = song(Uuid::new_v4(), 1);
        let c = song(Uuid::new_v4(), 2);
        let mut state = QueueState::new(vec![a.clone(), b.clone(), c], 0);
        let anchor = state.anchor_after_current();

        state.commit_current(b.clone(), anchor);

        assert_eq!(
            state.persistence_cursor(),
            QueueCursor {
                current_queue_item_id: Some(b.queue_item_id),
                consumed_queue_item_ids: vec![a.queue_item_id],
                legacy_position: b.position,
            }
        );
    }
    #[test]
    fn finishing_current_clears_it_and_persists_consumed_identity() {
        let a = song(Uuid::new_v4(), 0);
        let mut state = QueueState::new(vec![a.clone()], 0);

        let (previous, cursor) = state.finish_current().unwrap();

        assert_eq!(previous, a.queue_item_id);
        assert!(state.current_song_info().is_none());
        assert_eq!(
            cursor,
            QueueCursor {
                current_queue_item_id: None,
                consumed_queue_item_ids: vec![a.queue_item_id],
                legacy_position: 0,
            }
        );
    }

    #[test]
    fn detached_current_survives_reload_until_handover() {
        let a = song(Uuid::new_v4(), 0);
        let b = song(Uuid::new_v4(), 1);
        let c = song(Uuid::new_v4(), 2);
        let mut state = QueueState::new(vec![a.clone(), b, c.clone()], 0);

        state.replace(vec![c], true);

        assert_eq!(state.current_song_info().unwrap().queue_item_id, a.queue_item_id);
    }

    #[test]
    fn reorder_does_not_change_consumed_identity_set() {
        let a = song(Uuid::new_v4(), 0);
        let b = song(Uuid::new_v4(), 1);
        let c = song(Uuid::new_v4(), 2);
        let mut state = QueueState::new(vec![a.clone(), b.clone(), c.clone()], 0);
        let anchor = state.anchor_after_current();
        state.commit_current(b, anchor);

        state.replace(vec![c.clone(), a, state.current_song_info().unwrap()], true);

        assert_eq!(state.peek_next_song().unwrap().queue_item_id, c.queue_item_id);
    }

    #[test]
    fn cursor_restores_current_and_uses_latest_order_for_successor() {
        let a = song(Uuid::new_v4(), 0);
        let b = song(Uuid::new_v4(), 1);
        let c = song(Uuid::new_v4(), 2);
        let state = QueueState::from_cursor(
            vec![c.clone(), b.clone(), a.clone()],
            QueueCursor {
                current_queue_item_id: Some(b.queue_item_id),
                consumed_queue_item_ids: vec![a.queue_item_id],
                legacy_position: 1,
            },
        );

        assert_eq!(state.current_song_info().unwrap().queue_item_id, b.queue_item_id);
        assert_eq!(state.peek_next_song().unwrap().queue_item_id, c.queue_item_id);
    }
}
