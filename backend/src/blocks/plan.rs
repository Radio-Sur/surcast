//! Queue planning without a database: which blocks a queue needs, where they
//! belong and when they are due.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use uuid::Uuid;

use super::bridge::{self, Room, Voice};
use super::models::{Mode, OverlayTarget, Placement, PlaySettings, RuleSettings, Trigger};
use crate::campaigns::breaks::AdRow;
use crate::jingles::pool::JinglePool;
use crate::scheduling::holidays::{HolidayRule, Holidays};
use crate::tts::models::{BlockStatus, Pregenerate};

/// How late a `schedule` rule may still fire, e.g. after a station start, and
/// how long an overlay may wait after its time.
const SCHEDULE_GRACE: TimeDelta = TimeDelta::minutes(2);
/// How long before its time an overlay over whatever plays is queued, which
/// leaves room to generate its speech.
const OVERLAY_LEAD: TimeDelta = TimeDelta::minutes(2);
/// How late an overlay of a rule may still start over the beginning of an
/// item. Later it would seem to be about something else.
pub(crate) const BEGINNING_GRACE: TimeDelta = TimeDelta::seconds(10);

#[derive(Debug, Clone)]
pub(crate) struct Song {
    pub id: Uuid,
    pub title: String,
    pub artist: String,
    /// The names behind `artist`.
    pub artists: Vec<String>,
    pub album: String,
    /// Seconds.
    pub duration: i32,
    pub file_path: String,
    /// The file is gone from disk, so playback will skip the song.
    pub missing: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Block {
    pub rule_id: Option<Uuid>,
    pub rule_created_at: Option<DateTime<Utc>>,
    pub anchor_item_id: Option<Uuid>,
    pub placement: Placement,
    pub play: PlaySettings,
    /// For overlays over whatever plays at this time. They have no anchor.
    pub airs_at: Option<DateTime<Utc>>,
    /// Set for the rows of an ad break.
    pub ad: Option<AdRow>,
    pub content: Content,
}

#[derive(Debug, Clone)]
pub(crate) enum Content {
    Speech(Speech),
    Jingle(Jingle),
}

/// A clip that is ready to play.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Jingle {
    pub id: Uuid,
    pub duration_ms: i32,
}

/// A TTS template and the clip rendered from it.
#[derive(Debug, Clone)]
pub(crate) struct Speech {
    pub template_id: Uuid,
    pub pregenerate: Pregenerate,
    pub pregenerate_songs: i32,
    pub status: BlockStatus,
    pub context_key: String,
    pub planned_at: Option<DateTime<Utc>>,
    pub clip_id: Option<Uuid>,
    pub clip_ms: i32,
    pub error: Option<String>,
    pub next_attempt_at: Option<DateTime<Utc>>,
}

impl Speech {
    pub fn new(template_id: Uuid) -> Self {
        Self {
            template_id,
            pregenerate: Pregenerate::None,
            pregenerate_songs: 5,
            status: BlockStatus::Pending,
            context_key: String::new(),
            planned_at: None,
            clip_id: None,
            clip_ms: 0,
            error: None,
            next_attempt_at: None,
        }
    }

    pub fn is_playable(&self) -> bool {
        self.status == BlockStatus::Ready && self.clip_id.is_some()
    }

    /// Generated, but there is nothing to hear.
    fn is_silent(&self) -> bool {
        self.status == BlockStatus::Failed || self.status == BlockStatus::Ready && self.clip_id.is_none()
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Song(Song),
    Block(Block),
}

#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub id: Uuid,
    pub position: i32,
    /// `None` until the row is inserted.
    pub stored_position: Option<i32>,
    pub origin_playlist_id: Option<Uuid>,
    pub is_auto_dj: bool,
    pub playlist_first: bool,
    pub playlist_last: bool,
    /// Rules already evaluated against this song.
    pub rule_ids: Vec<Uuid>,
    pub kind: Kind,
}

impl Item {
    pub fn song(&self) -> Option<&Song> {
        match &self.kind {
            Kind::Song(song) => Some(song),
            Kind::Block(_) => None,
        }
    }

    pub fn block(&self) -> Option<&Block> {
        match &self.kind {
            Kind::Song(_) => None,
            Kind::Block(block) => Some(block),
        }
    }

    /// The block of a row that takes no turn, but lies over other ones.
    pub fn overlay(&self) -> Option<&Block> {
        self.block().filter(|block| !block.play.takes_turn())
    }

    /// The block of a row that lies over the boundary beside its anchor.
    fn bridge(&self) -> Option<&Block> {
        self.block().filter(|block| block.play.is_bridge())
    }

    fn ad_group(&self) -> Option<Uuid> {
        self.block()?.ad.as_ref().map(|ad| ad.group)
    }

    /// Speech and the rows of an ad break. No bridge lies over them.
    fn is_spoken(&self) -> bool {
        self.speech().is_some() || self.ad_group().is_some()
    }

    pub fn speech(&self) -> Option<&Speech> {
        match &self.block()?.content {
            Content::Speech(speech) => Some(speech),
            Content::Jingle(_) => None,
        }
    }

    pub fn anchor(&self) -> Option<(Uuid, Placement)> {
        let block = self.block()?;
        Some((block.anchor_item_id?, block.placement))
    }

    pub fn duration(&self) -> TimeDelta {
        match &self.kind {
            Kind::Song(song) => TimeDelta::seconds(song.duration.into()),
            Kind::Block(block) => TimeDelta::milliseconds(match &block.content {
                Content::Speech(speech) => speech.clip_ms.into(),
                Content::Jingle(jingle) => jingle.duration_ms.into(),
            }),
        }
    }

    /// A new row next to `neighbour`, whose playlist group it joins.
    pub fn new_block(block: Block, neighbour: Option<&Item>) -> Self {
        Self {
            id: Uuid::new_v4(),
            position: neighbour.map_or(0, |item| item.position),
            stored_position: None,
            origin_playlist_id: neighbour.and_then(|item| item.origin_playlist_id),
            is_auto_dj: neighbour.is_some_and(|item| item.is_auto_dj),
            playlist_first: false,
            playlist_last: false,
            rule_ids: Vec::new(),
            kind: Kind::Block(block),
        }
    }
}

/// What the running station plays right now; always the queue's current row.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Playback {
    pub elapsed: TimeDelta,
    pub duration: TimeDelta,
}

/// The jingles rules choose from, by set.
pub(crate) type JinglePools = HashMap<Uuid, JinglePool>;

#[derive(Debug, Clone)]
pub(crate) struct Rule {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub settings: RuleSettings,
    pub holidays: Arc<Holidays>,
    pub content: RuleContent,
    /// The rule's playlist is a chart, so its order is guaranteed.
    pub playlist_is_chart: bool,
    pub songs_counter: i32,
    pub last_fired_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum RuleContent {
    Speech {
        template_id: Uuid,
        pregenerate: Pregenerate,
        pregenerate_songs: i32,
    },
    /// The next jingle of a set.
    Jingle { set_id: Uuid },
}

impl Rule {
    /// A rule about a set without playable jingles waits as if it was off.
    pub fn is_active(&self, jingles: &JinglePools, airs_on: NaiveDate) -> bool {
        self.settings.enabled
            && match self.content {
                RuleContent::Speech { .. } => true,
                RuleContent::Jingle { set_id } => jingles.get(&set_id).is_some_and(|pool| pool.has_playable(airs_on)),
            }
    }

    fn is_valid(&self, at: DateTime<Local>) -> bool {
        self.settings.validity.includes(at.date_naive())
    }

    /// `None` for a rule that is not active.
    fn block(
        &self,
        jingles: &mut JinglePools,
        now: DateTime<Local>,
        airs_on: NaiveDate,
        anchor_item_id: Option<Uuid>,
        placement: Placement,
    ) -> Option<Block> {
        let content = match self.content {
            RuleContent::Speech {
                template_id,
                pregenerate,
                pregenerate_songs,
            } => Content::Speech(Speech {
                pregenerate,
                pregenerate_songs,
                ..Speech::new(template_id)
            }),
            RuleContent::Jingle { set_id } => Content::Jingle(jingles.get_mut(&set_id)?.next(now.to_utc(), airs_on)?),
        };
        Some(Block {
            rule_id: Some(self.id),
            rule_created_at: Some(self.created_at),
            anchor_item_id,
            placement,
            play: self.settings.play,
            airs_at: None,
            ad: None,
            content,
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Queue {
    /// In play order.
    pub items: Vec<Item>,
    pub current: Option<Uuid>,
    pub consumed: HashSet<Uuid>,
}

/// What [`Queue::apply_rules`] did besides adding blocks to the queue.
#[derive(Debug, Default)]
pub(crate) struct Evaluation {
    /// (song row, rule) pairs that must not be evaluated again.
    pub marks: Vec<(Uuid, Uuid)>,
    /// Rules whose `songs_counter` or `last_fired_at` changed.
    pub changed_rules: Vec<Uuid>,
}

impl Queue {
    pub fn current_index(&self) -> Option<usize> {
        self.items.iter().position(|item| Some(item.id) == self.current)
    }

    /// After a DJ or an empty queue the item that plays is not stored as the
    /// current one before the next handover.
    pub fn resume_at(&mut self, on_air: Uuid) {
        let is_waiting = |item: &Item| item.id == on_air && !self.consumed.contains(&item.id);
        if self.current_index().is_none() && self.items.iter().any(is_waiting) {
            self.current = Some(on_air);
        }
    }

    /// Index of the current row, or of the first one still to be played.
    pub fn start(&self) -> usize {
        self.current_index().unwrap_or_else(|| {
            self.items
                .iter()
                .position(|item| !self.consumed.contains(&item.id))
                .unwrap_or(self.items.len())
        })
    }

    /// Not yet started rows in play order, with their index. Overlays over
    /// the beginning of the current item stand before it.
    pub fn ahead(&self) -> impl Iterator<Item = (usize, &Item)> {
        let start = self.start();
        self.items
            .iter()
            .enumerate()
            .filter(move |(index, item)| *index >= start || item.overlay().is_some())
            .filter(|(_, item)| Some(item.id) != self.current && !self.consumed.contains(&item.id))
    }

    fn is_started(&self, id: Uuid) -> bool {
        Some(id) == self.current || self.consumed.contains(&id)
    }

    /// Puts glued blocks directly beside their anchor. Takes `before` blocks
    /// and overlays without an anchor out of the queue and returns them.
    pub fn glue(&mut self) -> Vec<Item> {
        // Last, because they may lie over a block that is glued itself.
        let (overlays, items) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|item| item.overlay().is_some() && !self.is_started(item.id));
        self.items = items;
        let mut orphans = self.glue_blocks();
        self.gather_breaks();
        orphans.extend(self.lay_overlays(overlays));
        orphans
    }

    /// Puts overlays next to their anchor, and those over whatever plays
    /// behind the current item. Returns the ones whose anchor is gone.
    fn lay_overlays(&mut self, mut overlays: Vec<Item>) -> Vec<Item> {
        if overlays.is_empty() {
            return overlays;
        }
        overlays.sort_by_key(|item| {
            let block = item.block();
            let created_at = block.and_then(|block| block.rule_created_at);
            let airs_at = block.and_then(|block| block.airs_at);
            (airs_at, created_at.is_none(), created_at, block.and_then(|block| block.rule_id))
        });
        let mut sides: HashMap<(Uuid, Placement), Vec<Item>> = HashMap::new();
        let mut timed = Vec::new();
        for item in overlays {
            match item.anchor() {
                Some(side) => sides.entry(side).or_default().push(item),
                None => timed.push(item),
            }
        }
        for item in std::mem::take(&mut self.items) {
            let id = item.id;
            self.items.extend(sides.remove(&(id, Placement::Before)).unwrap_or_default());
            self.items.push(item);
            if Some(id) == self.current {
                self.items.append(&mut timed);
            }
            self.items.extend(sides.remove(&(id, Placement::After)).unwrap_or_default());
        }
        let start = self.start();
        self.items.splice(start..start, timed);
        sides.into_values().flatten().collect()
    }

    fn glue_blocks(&mut self) -> Vec<Item> {
        let songs: HashSet<Uuid> = self.items.iter().filter(|item| item.song().is_some()).map(|item| item.id).collect();
        let mut sides: HashMap<(Uuid, Placement), Vec<Item>> = HashMap::new();
        let mut rest = Vec::with_capacity(self.items.len());
        let mut orphans = Vec::new();
        for item in std::mem::take(&mut self.items) {
            match item.anchor() {
                // What already started keeps its place in the history.
                Some(side) if !self.is_started(item.id) => {
                    if songs.contains(&side.0) {
                        sides.entry(side).or_default().push(item);
                    } else if side.1 == Placement::Before {
                        orphans.push(item);
                    } else {
                        rest.push(item);
                    }
                }
                _ => rest.push(item),
            }
        }
        for blocks in sides.values_mut() {
            blocks.sort_by_key(|item| {
                let block = item.block();
                let created_at = block.and_then(|block| block.rule_created_at);
                (created_at.is_none(), created_at, block.and_then(|block| block.rule_id))
            });
        }

        let mut after: Option<((Uuid, Placement), Vec<Item>)> = None;
        for item in rest {
            // Upcoming blocks go behind the started ones of the same anchor.
            if after.as_ref().is_some_and(|(side, _)| item.anchor() != Some(*side)) {
                self.items.extend(after.take().into_iter().flat_map(|(_, blocks)| blocks));
            }
            let id = item.id;
            if item.song().is_some() {
                self.items.extend(sides.remove(&(id, Placement::Before)).unwrap_or_default());
                let side = (id, Placement::After);
                after = sides.remove(&side).map(|blocks| (side, blocks));
            }
            self.items.push(item);
        }
        self.items.extend(after.into_iter().flat_map(|(_, blocks)| blocks));
        orphans
    }

    /// Makes positions strictly increasing. Rows only move up, and as little
    /// as possible: a position-based cursor (format 0) must stay valid.
    pub fn renumber(&mut self) {
        let mut lowest_following = i32::MAX;
        for item in self.items.iter_mut().rev() {
            lowest_following = lowest_following.min(item.position);
            item.position = lowest_following;
        }
        let mut next_free = i32::MIN;
        for item in &mut self.items {
            item.position = item.position.max(next_free);
            next_free = item.position + 1;
        }
    }

    /// Takes out blocks that already played or whose slot has passed.
    pub fn take_passed_blocks(&mut self, now: DateTime<Local>) -> Vec<Item> {
        let current = self.current_index().unwrap_or(0);
        let has_passed = |index: usize| index < current || self.consumed.contains(&self.items[index].id);
        let anchors = self.overlay_anchors();
        let boundary_has_passed = |row: &Item, bridge: &Block| match bridge.anchor_item_id.and_then(|id| anchors.get(&id)) {
            // Until the current item is really cut, the next one still waits
            // for a bridge that is heard.
            Some(&anchor) if Some(self.items[anchor].id) == self.current => {
                bridge.placement == Placement::Before || has_passed(anchor) && !self.consumed.contains(&row.id)
            }
            Some(&anchor) => has_passed(anchor),
            None => true,
        };
        let passed: HashSet<Uuid> = (0..self.items.len())
            .filter(|&index| match self.items[index].block() {
                None => false,
                // The next item also waits for one that is heard already.
                Some(block) if block.play.is_bridge() => boundary_has_passed(&self.items[index], block),
                Some(_) if self.consumed.contains(&self.items[index].id) => true,
                Some(block) if block.play.takes_turn() => index < current,
                Some(block) => match block.airs_at {
                    Some(airs_at) => airs_at + SCHEDULE_GRACE < now.to_utc(),
                    None => self.row_below(index, &anchors).is_none_or(has_passed),
                },
            })
            .map(|index| self.items[index].id)
            .collect();
        let (passed, kept) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|item| passed.contains(&item.id));
        self.items = kept;
        passed
    }

    /// The rows by id, for [`Self::row_below`]. Empty without any overlay.
    fn overlay_anchors(&self) -> HashMap<Uuid, usize> {
        if self.items.iter().all(|item| item.overlay().is_none()) {
            return HashMap::new();
        }
        self.items.iter().enumerate().map(|(index, item)| (item.id, index)).collect()
    }

    /// Index of the row that the anchored overlay at `index` lies over. `None`
    /// when its anchor is gone.
    fn row_below(&self, index: usize, anchors: &HashMap<Uuid, usize>) -> Option<usize> {
        let overlay = self.items[index].overlay()?;
        let anchor = *anchors.get(&overlay.anchor_item_id?)?;
        Some(row_below(
            anchor,
            self.items.len(),
            overlay.placement,
            overlay.play.overlay_target,
            |index| {
                let item = &self.items[index];
                let is_silent = item.speech().is_some_and(Speech::is_silent);
                if item.song().is_some() {
                    Row::Song
                } else if item.overlay().is_some() || is_silent || self.consumed.contains(&item.id) {
                    Row::Skipped
                } else {
                    Row::Block
                }
            },
        ))
    }

    /// Index of the row that an overlay put over row `item_id` by hand is
    /// glued to: that row, what it lies over itself, or the current item when
    /// it has passed already.
    pub fn overlay_anchor(&self, item_id: Uuid) -> Option<usize> {
        let find = |id: Uuid| self.items.iter().position(|item| item.id == id);
        let mut index = find(item_id)?;
        while let Some(overlay) = self.items[index].overlay() {
            index = overlay.anchor_item_id.and_then(find).or(self.current_index())?;
        }
        let current = self.current_index();
        let has_passed = self.consumed.contains(&self.items[index].id) || current.is_some_and(|current| index < current);
        if has_passed {
            current
        } else {
            Some(index)
        }
    }

    /// Estimated air time of every row.
    pub fn air_times(&self, now: DateTime<Local>, playback: Option<Playback>) -> Vec<DateTime<Local>> {
        self.timeline(now, playback).0
    }

    /// When everything in the queue has played.
    pub fn ends_at(&self, now: DateTime<Local>, playback: Option<Playback>) -> DateTime<Local> {
        self.timeline(now, playback).1
    }

    fn timeline(&self, now: DateTime<Local>, playback: Option<Playback>) -> (Vec<DateTime<Local>>, DateTime<Local>) {
        let mut at = playback.map_or(now, |playback| current_end(now, playback));
        let mut bridges = self.bridges();
        // The last row that takes time, and when it ends.
        let mut previous: Option<(&Item, TimeDelta, DateTime<Local>)> = None;
        let mut turns = vec![(now, now); self.items.len()];
        for (index, item) in self.items.iter().enumerate() {
            if self.consumed.contains(&item.id) || item.overlay().is_some() {
                continue;
            }
            if let Some(playback) = playback.filter(|_| Some(item.id) == self.current) {
                turns[index] = (now - playback.elapsed, at);
                // It has ended when the next one waits for a bridge.
                previous = Some((item, playback.duration, now + playback.duration - playback.elapsed));
                continue;
            }
            let length = item.duration();
            if item.song().is_some() || length > TimeDelta::zero() {
                if let Some((before, before_length, ended_at)) = previous {
                    let rows = take_boundary(&mut bridges, before.id, Some(item.id));
                    let room = Room::new(before_length.num_milliseconds(), before.is_spoken(), item.is_spoken());
                    at = at.max(ended_at + self.lay_bridges(&rows, room, ended_at, &mut turns));
                }
                previous = Some((item, length, at + length));
            }
            turns[index] = (at, at + length);
            at += length;
        }
        if let Some((last, length, ended_at)) = previous {
            let rows = take_boundary(&mut bridges, last.id, None);
            let room = Room::new(length.num_milliseconds(), last.is_spoken(), false);
            at = at.max(ended_at + self.lay_bridges(&rows, room, ended_at, &mut turns));
        }

        let anchors = self.overlay_anchors();
        let air_times = self.items.iter().enumerate().map(|(index, item)| {
            let is_laid_over_one = |block: &&Block| block.play.is_overlay() && !self.consumed.contains(&item.id);
            let starts_at = item.block().filter(is_laid_over_one).and_then(|overlay| {
                if let Some(airs_at) = overlay.airs_at {
                    return Some(airs_at.with_timezone(&Local));
                }
                let (from, until) = turns[self.row_below(index, &anchors)?];
                let offset = TimeDelta::milliseconds(overlay.play.overlay_offset_ms.into());
                Some(match overlay.placement {
                    Placement::Before => from + offset,
                    Placement::After => (until - offset - item.duration()).max(from),
                })
            });
            starts_at.unwrap_or(turns[index].0).max(now)
        });
        (air_times.collect(), at)
    }

    /// The bridges by the side of the row they are glued to.
    fn bridges(&self) -> Bridges {
        let mut bridges = Bridges::new();
        for (index, item) in self.items.iter().enumerate() {
            if let Some(side) = item.bridge().and_then(|_| item.anchor()) {
                bridges.entry(side).or_default().push(index);
            }
        }
        bridges
    }

    /// Enters when the bridges at `rows` begin, over the end of an item at
    /// `ended_at`. Returns how long the next one waits.
    fn lay_bridges(
        &self,
        rows: &[usize],
        room: Room,
        ended_at: DateTime<Local>,
        turns: &mut [(DateTime<Local>, DateTime<Local>)],
    ) -> TimeDelta {
        let voices = rows.iter().filter_map(|&index| {
            let item = &self.items[index];
            Some((index, Voice::new(&item.bridge()?.play, item.duration().num_milliseconds())))
        });
        // Nothing waits for speech without audio, which has to be there when
        // its own lead in begins.
        let (audible, silent): (Vec<_>, Vec<_>) = voices.partition(|(_, voice)| voice.length_ms > 0);
        let (indices, voices): (Vec<usize>, Vec<Voice>) = audible.into_iter().unzip();
        let laid = bridge::lay(room, &voices);
        for (index, start_ms) in indices.into_iter().zip(laid.starts_ms) {
            turns[index].0 = ended_at + TimeDelta::milliseconds(start_ms);
        }
        for (index, voice) in silent {
            turns[index].0 = ended_at + TimeDelta::milliseconds(bridge::lay(room, &[voice]).starts_ms[0]);
        }
        TimeDelta::milliseconds(laid.wait_ms)
    }

    /// Where a bridge belongs that is to be heard as soon as possible: behind
    /// the current item, or in front of the first one when that has left the
    /// queue.
    pub fn next_boundary(&self) -> Option<(Uuid, Placement)> {
        let (index, placement) = match self.current_index() {
            Some(index) => (index, Placement::After),
            None => (self.ahead().find(|(_, item)| item.overlay().is_none())?.0, Placement::Before),
        };
        let (index, placement) = self.outside_break(index, placement);
        Some((self.items[index].id, placement))
    }

    /// The same side of the row at `index`, or of the whole ad break it is in.
    /// In front of a break that has begun is behind it.
    pub fn outside_break(&self, index: usize, placement: Placement) -> (usize, Placement) {
        let Some(group) = self.items[index].ad_group() else {
            return (index, placement);
        };
        let is_in_break = |item: &Item| item.ad_group() == Some(group);
        let first = self.items.iter().position(is_in_break).unwrap_or(index);
        if placement == Placement::Before && !self.is_started(self.items[first].id) {
            return (first, Placement::Before);
        }
        (self.items.iter().rposition(is_in_break).unwrap_or(index), Placement::After)
    }

    /// Evaluates the rules (oldest first) and adds the blocks they ask for,
    /// not yet in their final place. `members` holds the (playlist, song)
    /// pairs known for songs queued without a playlist.
    pub fn apply_rules(
        &mut self,
        rules: &mut [Rule],
        members: &HashSet<(Uuid, Uuid)>,
        jingles: &mut JinglePools,
        now: DateTime<Local>,
        playback: Option<Playback>,
    ) -> Evaluation {
        let mut evaluation = Evaluation::default();
        let mut blocks = Vec::new();
        let air_times = self.air_times(now, playback);
        let start = self.start();

        for (item, &airs_at) in self.items.iter_mut().zip(&air_times).skip(start) {
            let Kind::Song(song) = &item.kind else { continue };
            if song.missing || self.consumed.contains(&item.id) {
                continue;
            }
            let is_current = Some(item.id) == self.current;
            let airs_on = airs_at.date_naive();
            let mut evaluated = Vec::new();
            for rule in rules.iter_mut() {
                let settings = &rule.settings;
                let due = match settings.trigger {
                    Trigger::Song => true,
                    Trigger::PlaylistStart => item.playlist_first && item.origin_playlist_id == settings.playlist_id,
                    Trigger::PlaylistEnd => item.playlist_last && item.origin_playlist_id == settings.playlist_id,
                    Trigger::Schedule | Trigger::Interval => false,
                };
                // Without playback there is no air time to compare with yet.
                let undecided = has_window(settings) && playback.is_none();
                if !due || undecided || item.rule_ids.contains(&rule.id) || !rule.is_active(jingles, airs_on) {
                    continue;
                }
                evaluated.push(rule.id);
                if !in_window(rule, airs_at) {
                    continue;
                }
                if settings.trigger == Trigger::Song {
                    let in_playlist = settings.playlist_id.is_none_or(|playlist_id| match item.origin_playlist_id {
                        Some(origin) => origin == playlist_id,
                        None => members.contains(&(playlist_id, song.id)),
                    });
                    if !in_playlist || !matches_song(settings, song) {
                        continue;
                    }
                    evaluation.rule_changed(rule.id);
                    if !count(&mut rule.songs_counter, settings.every_n) {
                        continue;
                    }
                }
                let has_begun = || match settings.play.mode {
                    Mode::Overlay => playback.is_some_and(|playback| beginning_has_passed(&settings.play, playback)),
                    Mode::Insert | Mode::Bridge => true,
                };
                let missed = is_current && settings.placement == Placement::Before && has_begun();
                if !missed {
                    let block = rule.block(jingles, now, airs_on, Some(item.id), settings.placement);
                    blocks.extend(block.map(|block| Item::new_block(block, Some(item))));
                }
            }
            evaluation.marks.extend(evaluated.iter().map(|&rule_id| (item.id, rule_id)));
            item.rule_ids.append(&mut evaluated);
        }

        if let Some(playback) = playback {
            blocks.extend(self.apply_clock_rules(rules, jingles, now, current_end(now, playback), &mut evaluation));
            blocks.extend(self.apply_timed_overlays(rules, jingles, now, &mut evaluation));
        }
        self.items.append(&mut blocks);
        evaluation
    }

    /// Places the blocks of `schedule` and `interval` rules that are due by
    /// the end of the current item right behind it, and bridges over that end.
    /// Returns those that are glued to a row and still have to be put beside
    /// it.
    fn apply_clock_rules(
        &mut self,
        rules: &mut [Rule],
        jingles: &mut JinglePools,
        now: DateTime<Local>,
        current_ends: DateTime<Local>,
        evaluation: &mut Evaluation,
    ) -> Vec<Item> {
        let mut glued = Vec::new();
        // An intro is followed by its song; the announcement waits for that.
        let intro = |index: usize| matches!(self.items[index].anchor(), Some((_, Placement::Before)));
        let is_intro = self.current_index().is_some_and(intro);
        // An item that is cut has no end to speak over.
        let is_cut = self.current.is_some_and(|id| self.consumed.contains(&id));
        let mut unglued_at = self.current_index().map_or_else(|| self.start(), |index| index + 1);
        let airs_on = current_ends.date_naive();
        for rule in rules.iter_mut().filter(|rule| !rule.settings.play.is_overlay()) {
            let is_bridge = rule.settings.play.is_bridge();
            let must_wait = if is_bridge { is_cut } else { is_intro };
            if must_wait {
                continue;
            }
            let fired_at = match rule.settings.trigger {
                Trigger::Schedule => occurrences(rule, now, current_ends).max(),
                Trigger::Interval if self.is_waiting(rule.id) => None,
                Trigger::Interval => interval_is_due(rule, current_ends).then_some(current_ends),
                Trigger::Song | Trigger::PlaylistStart | Trigger::PlaylistEnd => None,
            };
            let Some(fired_at) = fired_at.filter(|_| rule.is_valid(current_ends) && rule.is_active(jingles, airs_on)) else {
                continue;
            };

            let current = self.current_index().map(|index| &self.items[index]);
            let side = if is_bridge {
                self.next_boundary()
            } else {
                // Behind a block the announcement joins that block's side.
                current.and_then(|item| match item.kind {
                    Kind::Song(_) => Some((item.id, Placement::After)),
                    Kind::Block(_) => item.anchor(),
                })
            };
            if is_bridge && side.is_none() {
                continue;
            }
            let placement = side.map_or(Placement::After, |(_, placement)| placement);
            let Some(block) = rule.block(jingles, now, airs_on, side.map(|(anchor, _)| anchor), placement) else {
                continue;
            };
            rule.last_fired_at = Some(fired_at.to_utc());
            evaluation.rule_changed(rule.id);

            let neighbour = current.or_else(|| self.items.get(unglued_at)).or_else(|| self.items.last());
            let item = Item::new_block(block, neighbour);
            if side.is_some_and(|(anchor, _)| self.items.iter().any(|item| item.id == anchor)) {
                glued.push(item);
            } else {
                self.items.insert(unglued_at, item);
                unglued_at += 1;
            }
        }
        glued
    }

    /// The overlays of `schedule` and `interval` rules that are due soon. They
    /// air at that time whatever plays then.
    fn apply_timed_overlays(
        &self,
        rules: &mut [Rule],
        jingles: &mut JinglePools,
        now: DateTime<Local>,
        evaluation: &mut Evaluation,
    ) -> Vec<Item> {
        let until = now + OVERLAY_LEAD;
        let neighbour = self.current_index().map(|index| &self.items[index]);
        let mut overlays = Vec::new();
        for rule in rules.iter_mut().filter(|rule| rule.settings.play.is_overlay()) {
            let airs_at = match rule.settings.trigger {
                Trigger::Schedule => {
                    let (passed, coming): (Vec<_>, Vec<_>) = occurrences(rule, now, until).partition(|at| *at <= now);
                    passed.into_iter().max().or(coming.into_iter().min())
                }
                Trigger::Interval if self.is_waiting(rule.id) => None,
                Trigger::Interval => Some(interval_end(rule).max(now)).filter(|at| *at <= until && in_window(rule, *at)),
                Trigger::Song | Trigger::PlaylistStart | Trigger::PlaylistEnd => None,
            };
            let Some(airs_at) = airs_at.filter(|at| rule.is_active(jingles, at.date_naive())) else {
                continue;
            };
            let Some(block) = rule.block(jingles, now, airs_at.date_naive(), None, rule.settings.placement) else {
                continue;
            };
            rule.last_fired_at = Some(airs_at.to_utc());
            evaluation.rule_changed(rule.id);
            let block = Block {
                airs_at: Some(airs_at.to_utc()),
                ..block
            };
            overlays.push(Item::new_block(block, neighbour));
        }
        overlays
    }

    /// Whether a block of the rule is still to be played.
    fn is_waiting(&self, rule_id: Uuid) -> bool {
        self.ahead()
            .filter_map(|(_, item)| item.block())
            .any(|block| block.rule_id == Some(rule_id))
    }
}

impl Evaluation {
    fn rule_changed(&mut self, rule_id: Uuid) {
        if !self.changed_rules.contains(&rule_id) {
            self.changed_rules.push(rule_id);
        }
    }
}

/// Lets `schedule` and `interval` rules fire again whose bridge never got its
/// turn, because the item was skipped or cut or a DJ took over: they are not
/// about that item. Returns the rules it changed.
pub(crate) fn renew_missed_bridges(rules: &mut [Rule], passed: &[Item], consumed: &HashSet<Uuid>, now: DateTime<Local>) -> Vec<Uuid> {
    let mut renewed = Vec::new();
    for item in passed.iter().filter(|item| !consumed.contains(&item.id)) {
        // Speech that failed would fail again.
        let Some(bridge) = item.bridge().filter(|_| !item.speech().is_some_and(Speech::is_silent)) else {
            continue;
        };
        let Some(rule) = rules.iter_mut().find(|rule| Some(rule.id) == bridge.rule_id) else {
            continue;
        };
        let Some(fired_at) = rule.last_fired_at else { continue };
        rule.last_fired_at = Some(match rule.settings.trigger {
            Trigger::Schedule => fired_at - TimeDelta::milliseconds(1),
            Trigger::Interval => fired_at.min(now.to_utc()) - TimeDelta::minutes(rule.settings.every_minutes.into()),
            Trigger::Song | Trigger::PlaylistStart | Trigger::PlaylistEnd => continue,
        });
        renewed.push(rule.id);
    }
    renewed
}

/// Rows of bridges by the side of the row they are glued to.
type Bridges = HashMap<(Uuid, Placement), Vec<usize>>;

/// Takes the bridges over the boundary between two rows, in queue order.
fn take_boundary(bridges: &mut Bridges, previous: Uuid, next: Option<Uuid>) -> Vec<usize> {
    let behind = bridges.remove(&(previous, Placement::After));
    let in_front = next.and_then(|next| bridges.remove(&(next, Placement::Before)));
    behind.into_iter().chain(in_front).flatten().collect()
}

pub(crate) fn current_end(now: DateTime<Local>, playback: Playback) -> DateTime<Local> {
    now + (playback.duration - playback.elapsed).max(TimeDelta::zero())
}

/// Whether it is too late for an overlay over the beginning of the current
/// item.
fn beginning_has_passed(play: &PlaySettings, playback: Playback) -> bool {
    playback.elapsed > TimeDelta::milliseconds(play.overlay_offset_ms.into()) + BEGINNING_GRACE
}

/// What a row is to an overlay that looks for a block to lie over.
pub(crate) enum Row {
    Song,
    /// Takes a turn that is not over yet.
    Block,
    /// Another overlay, or a block without a turn.
    Skipped,
}

/// Index of the row that an overlay lies over. `anchor` is the index of its
/// anchor among `count` rows.
pub(crate) fn row_below(anchor: usize, count: usize, placement: Placement, target: OverlayTarget, row: impl Fn(usize) -> Row) -> usize {
    if target == OverlayTarget::Song || !matches!(row(anchor), Row::Song) {
        return anchor;
    }
    let next = |&index: &usize| match placement {
        Placement::Before => index.checked_sub(1),
        Placement::After => Some(index + 1).filter(|index| *index < count),
    };
    std::iter::successors(next(&anchor), next)
        .map(|index| (index, row(index)))
        .find(|(_, row)| !matches!(row, Row::Skipped))
        .filter(|(_, row)| matches!(row, Row::Block))
        .map_or(anchor, |(index, _)| index)
}

impl Block {
    /// A block nobody but the user places.
    pub fn manual(content: Content) -> Self {
        Self {
            rule_id: None,
            rule_created_at: None,
            anchor_item_id: None,
            placement: Placement::Before,
            play: PlaySettings::default(),
            airs_at: None,
            ad: None,
            content,
        }
    }
}

/// Counts one matching song; true for every `every_n`-th.
fn count(counter: &mut i32, every_n: i32) -> bool {
    *counter += 1;
    let fires = *counter >= every_n;
    if fires {
        *counter = 0;
    }
    fires
}

fn matches_song(rule: &RuleSettings, song: &Song) -> bool {
    contains(&song.title, &rule.match_title) && matches_artist(rule, song) && contains(&song.album, &rule.match_album)
}

/// By the credit as written, or by any of its artists.
fn matches_artist(rule: &RuleSettings, song: &Song) -> bool {
    contains(&song.artist, &rule.match_artist) || song.artists.iter().any(|artist| contains(artist, &rule.match_artist))
}

fn contains(text: &str, pattern: &str) -> bool {
    pattern.is_empty() || text.to_lowercase().contains(&pattern.to_lowercase())
}

fn has_window(rule: &RuleSettings) -> bool {
    !rule.days.is_empty()
        || rule.window_start.is_some()
        || rule.window_end.is_some()
        || rule.holiday_rule != HolidayRule::Any
        || rule.validity.is_limited()
}

fn on_day(rule: &Rule, date: NaiveDate) -> bool {
    let days = &rule.settings.days;
    (days.is_empty() || days.contains(&(date.weekday().num_days_from_monday() as i16)))
        && rule.settings.holiday_rule.allows(rule.holidays.contains(date))
}

fn in_window(rule: &Rule, at: DateTime<Local>) -> bool {
    if !rule.is_valid(at) {
        return false;
    }
    let (date, time) = (at.date_naive(), at.time());
    let start = rule.settings.window_start.unwrap_or(NaiveTime::MIN);
    match rule.settings.window_end {
        None => time >= start && on_day(rule, date),
        Some(end) if start < end => (start..end).contains(&time) && on_day(rule, date),
        Some(_) if time >= start => on_day(rule, date),
        // Past midnight the window still belongs to the day it opened on.
        Some(end) => time < end && on_day(rule, date - Days::new(1)),
    }
}

/// The clock times of the rule that fall due by `until` and have not fired
/// yet. Several at one boundary make one announcement.
fn occurrences(rule: &Rule, now: DateTime<Local>, until: DateTime<Local>) -> impl Iterator<Item = DateTime<Local>> + '_ {
    let earliest = now - SCHEDULE_GRACE;
    let fired_at = rule.last_fired_at.unwrap_or(rule.created_at);
    earliest
        .date_naive()
        .iter_days()
        .take_while(move |date| *date <= until.date_naive())
        .filter(move |date| on_day(rule, *date))
        .flat_map(|date| {
            rule.settings
                .times
                .iter()
                .filter_map(move |time| Local.from_local_datetime(&date.and_time(*time)).earliest())
        })
        .filter(move |at| *at >= earliest && *at <= until && *at > fired_at && rule.is_valid(*at))
}

/// Whether `every_minutes` have passed when the block would air. Counting from
/// air time to air time also keeps a paused station from catching up.
fn interval_is_due(rule: &Rule, airs_at: DateTime<Local>) -> bool {
    airs_at >= interval_end(rule) && in_window(rule, airs_at)
}

fn interval_end(rule: &Rule) -> DateTime<Local> {
    let fired_at = rule.last_fired_at.unwrap_or(rule.created_at);
    (fired_at + TimeDelta::minutes(rule.settings.every_minutes.into())).with_timezone(&Local)
}

/// Indices of the playlist songs, from `first` on, that the rule will place a
/// block at once they enter the queue. `starts_at` is the air time of `first`,
/// `None` while the station does not play.
pub(crate) fn future_anchors(rule: &Rule, songs: &[&Song], first: usize, starts_at: Option<DateTime<Local>>) -> Vec<usize> {
    let settings = &rule.settings;
    if starts_at.is_none() && has_window(settings) {
        return Vec::new();
    }
    let mut counter = rule.songs_counter;
    let mut at = starts_at;
    let mut anchors = Vec::new();
    for (index, song) in songs.iter().enumerate().skip(first) {
        let in_window = at.is_none_or(|at| in_window(rule, at));
        at = at.map(|at| at + TimeDelta::seconds(song.duration.into()));
        let fires = match settings.trigger {
            Trigger::Song => in_window && matches_song(settings, song) && count(&mut counter, settings.every_n),
            Trigger::PlaylistEnd => in_window && index + 1 == songs.len(),
            // The run is in progress, so its start is already in the queue.
            Trigger::PlaylistStart | Trigger::Schedule | Trigger::Interval => false,
        };
        if fires {
            anchors.push(index);
        }
    }
    anchors
}

/// Finds who takes over the `playlist_first` (`forward`) or `playlist_last`
/// role of the row at `index` once the `removed` rows are gone.
pub(crate) fn role_heir(queue: &Queue, index: usize, removed: &HashSet<Uuid>, forward: bool) -> Option<usize> {
    let row = &queue.items[index];
    let same_run = |at: &usize| {
        let item = &queue.items[*at];
        item.song().is_some() && item.origin_playlist_id == row.origin_playlist_id
    };
    let ends_run = |item: &Item| if forward { item.playlist_last } else { item.playlist_first };
    let starts_other_run = |item: &Item| if forward { item.playlist_first } else { item.playlist_last };
    if ends_run(row) {
        return None;
    }
    let candidates: Box<dyn Iterator<Item = usize>> = if forward {
        Box::new(index + 1..queue.items.len())
    } else {
        Box::new((0..index).rev())
    };
    for at in candidates.filter(same_run) {
        let item = &queue.items[at];
        if starts_other_run(item) || queue.consumed.contains(&item.id) {
            return None;
        }
        if !removed.contains(&item.id) {
            return Some(at);
        }
        if ends_run(item) {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::models::Mode;
    use crate::jingles::models::PlaybackOrder;
    use crate::scheduling::validity::Validity;

    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        // 2026-12-26 is a Saturday.
        Local.with_ymd_and_hms(2026, 12, 26, hour, minute, 0).unwrap()
    }

    fn time(hour: u32, minute: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap()
    }

    fn rule(trigger: Trigger, placement: Placement) -> Rule {
        // Creation order follows construction order.
        static AGE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        let age = AGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let created_at = DateTime::from_timestamp(age, 0).unwrap();
        Rule {
            id: Uuid::new_v4(),
            created_at,
            settings: RuleSettings {
                name: String::new(),
                enabled: true,
                trigger,
                placement,
                playlist_id: None,
                match_title: String::new(),
                match_artist: String::new(),
                match_album: String::new(),
                every_n: 1,
                every_minutes: 60,
                days: Vec::new(),
                times: Vec::new(),
                window_start: None,
                window_end: None,
                holiday_rule: HolidayRule::Any,
                validity: Validity::default(),
                play: PlaySettings::default(),
            },
            holidays: Arc::default(),
            content: RuleContent::Speech {
                template_id: Uuid::new_v4(),
                pregenerate: Pregenerate::None,
                pregenerate_songs: 5,
            },
            playlist_is_chart: false,
            songs_counter: 0,
            last_fired_at: None,
        }
    }

    impl Rule {
        fn with(mut self, change: impl FnOnce(&mut RuleSettings)) -> Self {
            change(&mut self.settings);
            self
        }

        fn about_jingles(self, set_id: Uuid) -> Self {
            Self {
                content: RuleContent::Jingle { set_id },
                ..self
            }
        }

        /// New Year's Day is a holiday.
        fn on_holidays(self, holiday_rule: HolidayRule) -> Self {
            Self {
                holidays: Arc::new(Holidays::from_iter([(new_year(), true)])),
                ..self.with(|rule| rule.holiday_rule = holiday_rule)
            }
        }
    }

    fn new_year() -> NaiveDate {
        NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()
    }

    fn until_the_old_year_ends() -> Validity {
        Validity {
            valid_from: None,
            valid_until: new_year().pred_opt(),
        }
    }

    fn from_the_new_year_on() -> Validity {
        Validity {
            valid_from: Some(new_year()),
            valid_until: None,
        }
    }

    /// Two minutes before the year ends.
    fn new_years_eve() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 31, 23, 58, 0).unwrap()
    }

    #[test]
    fn the_air_time_decides_whether_a_date_fits() {
        // a begins at 23:58, b at 0:01 and c at 0:04.
        let mut queue = queue("abc");
        let overnight = |rule: &mut RuleSettings| {
            rule.window_start = Some(time(22, 0));
            rule.window_end = Some(time(4, 0));
        };
        let after = || rule(Trigger::Song, Placement::After);
        let mut rules = [
            after().with(|rule| rule.validity = until_the_old_year_ends()),
            after().with(|rule| rule.validity = from_the_new_year_on()),
            after().on_holidays(HolidayRule::Only),
            after().on_holidays(HolidayRule::Skip),
            // Their hours began on the day before the holiday.
            after().on_holidays(HolidayRule::Only).with(overnight),
            after().on_holidays(HolidayRule::Skip).with(overnight),
        ];
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, new_years_eve(), playback);
        assert_eq!(layout(&queue, &rules), "a146b236c236");
    }

    #[test]
    fn dates_wait_for_an_air_time() {
        let mut queue = queue("ab");
        let mut rules = [
            rule(Trigger::Song, Placement::After).with(|rule| rule.validity = until_the_old_year_ends()),
            rule(Trigger::Song, Placement::After).on_holidays(HolidayRule::Skip),
        ];
        tick_at(&mut queue, &mut rules, new_years_eve(), None);
        assert_eq!(layout(&queue, &rules), "ab");
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, new_years_eve(), playback);
        assert_eq!(layout(&queue, &rules), "a12b");
    }

    #[test]
    fn clock_times_belong_to_the_date_they_are_on() {
        let at_time = |hour, minute| rule(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(hour, minute)]);
        let now = new_years_eve() + TimeDelta::minutes(1);
        // The song ends at 23:59:30, or at 0:01.
        for (elapsed, expected) in [(150, "a1b"), (60, "a3b")] {
            let mut queue = queue("ab");
            let mut rules = [
                at_time(23, 59).with(|rule| rule.validity = until_the_old_year_ends()),
                at_time(23, 59).on_holidays(HolidayRule::Only),
                at_time(0, 0).on_holidays(HolidayRule::Only),
                at_time(0, 0).on_holidays(HolidayRule::Skip),
            ];
            let playback = playing(&queue, elapsed);
            tick_at(&mut queue, &mut rules, now, playback);
            assert_eq!(layout(&queue, &rules), expected, "{elapsed}");
        }
    }

    #[test]
    fn jingles_are_chosen_for_the_date_they_air_on() {
        let set_id = Uuid::new_v4();
        let mut pool = JinglePool::sample(PlaybackOrder::Sequential, 2, 0);
        pool.limit(0, from_the_new_year_on());
        pool.limit(1, until_the_old_year_ends());
        let mut jingles = JinglePools::from([(set_id, pool)]);
        let mut queue = queue("abc");
        let mut rules = [rule(Trigger::Song, Placement::After).about_jingles(set_id)];
        let playback = playing(&queue, 0);
        tick_with(&mut queue, &mut rules, &mut jingles, new_years_eve(), playback);
        let chosen: Vec<u128> = queue
            .items
            .iter()
            .filter_map(|item| match item.block()?.content {
                Content::Jingle(jingle) => Some(jingle.id.as_u128()),
                Content::Speech(_) => None,
            })
            .collect();
        assert_eq!(chosen, [2, 1, 1]);
    }

    fn song(title: &str, position: i32) -> Item {
        Item {
            id: Uuid::new_v4(),
            position,
            stored_position: Some(position),
            origin_playlist_id: None,
            is_auto_dj: false,
            playlist_first: false,
            playlist_last: false,
            rule_ids: Vec::new(),
            kind: Kind::Song(Song {
                id: Uuid::new_v4(),
                title: title.into(),
                artist: String::new(),
                artists: Vec::new(),
                album: String::new(),
                duration: 180,
                file_path: String::new(),
                missing: false,
            }),
        }
    }

    /// Songs named after the letters; the first one is current.
    fn queue(titles: &str) -> Queue {
        let items: Vec<Item> = titles
            .chars()
            .zip(0..)
            .map(|(title, position)| song(&title.to_string(), position))
            .collect();
        Queue {
            current: items.first().map(|item| item.id),
            items,
            consumed: HashSet::new(),
        }
    }

    fn playing(queue: &Queue, elapsed: i64) -> Option<Playback> {
        queue.current.map(|_| Playback {
            elapsed: TimeDelta::seconds(elapsed),
            duration: TimeDelta::seconds(180),
        })
    }

    fn tick_at(queue: &mut Queue, rules: &mut [Rule], now: DateTime<Local>, playback: Option<Playback>) -> Vec<Item> {
        tick_with(queue, rules, &mut JinglePools::new(), now, playback)
    }

    fn tick_with(
        queue: &mut Queue,
        rules: &mut [Rule],
        jingles: &mut JinglePools,
        now: DateTime<Local>,
        playback: Option<Playback>,
    ) -> Vec<Item> {
        let mut removed = queue.glue();
        removed.extend(queue.take_passed_blocks(now));
        queue.apply_rules(rules, &HashSet::new(), jingles, now, playback);
        removed.extend(queue.glue());
        queue.renumber();
        assert!(queue.items.windows(2).all(|pair| pair[0].position < pair[1].position));
        removed
    }

    fn tick(queue: &mut Queue, rules: &mut [Rule]) -> Vec<Item> {
        let playback = playing(queue, 0);
        tick_at(queue, rules, at(12, 0), playback)
    }

    /// Songs by title, blocks as the 1-based number of their rule.
    fn layout(queue: &Queue, rules: &[Rule]) -> String {
        queue
            .items
            .iter()
            .map(|item| match &item.kind {
                Kind::Song(song) => song.title.clone(),
                Kind::Block(block) => match rules.iter().position(|rule| Some(rule.id) == block.rule_id) {
                    Some(index) => (index + 1).to_string(),
                    None => "m".into(),
                },
            })
            .collect()
    }

    fn advance(queue: &mut Queue) {
        let index = queue.current_index().unwrap();
        queue.consumed.insert(queue.items[index].id);
        queue.current = Some(queue.items[index + 1].id);
    }

    #[test]
    fn blocks_stack_beside_their_song_in_rule_order() {
        let mut queue = queue("abc");
        let mut rules = [
            rule(Trigger::Song, Placement::Before),
            rule(Trigger::Song, Placement::After),
            rule(Trigger::Song, Placement::Before),
            rule(Trigger::Song, Placement::After),
        ];
        tick(&mut queue, &mut rules);
        // Nothing can precede the current song any more.
        assert_eq!(layout(&queue, &rules), "a2413b2413c24");

        // A second evaluation adds nothing.
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a2413b2413c24");
    }

    #[test]
    fn conditions_are_case_insensitive_substrings() {
        let mut queue = queue("a");
        queue.items.push(song("Ślepy ZAUŁEK", 1));
        let mut rules = [rule(Trigger::Song, Placement::After).with(|rule| rule.match_title = "zaułek".into())];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "aŚlepy ZAUŁEK1");
    }

    #[test]
    fn an_artist_matches_by_the_credit_or_by_any_of_the_names() {
        let performed_by = |title: &str, position, artist: &str, artists: &[&str]| {
            let mut item = song(title, position);
            if let Kind::Song(song) = &mut item.kind {
                song.artist = artist.into();
                song.artists = artists.iter().map(|&name| name.into()).collect();
            }
            item
        };
        let mut queue = queue("a");
        queue.items.extend([
            performed_by("b", 1, "Oliver Heldens / Hi-Lo", &["Oliver Heldens", "Hi-Lo"]),
            performed_by("c", 2, "Oliver Heldens", &["Oliver Heldens"]),
            // The names were corrected by hand.
            performed_by("d", 3, "O. Heldens as HL", &["Oliver Heldens", "Hi-Lo"]),
        ]);
        let about = |artist: &str| rule(Trigger::Song, Placement::After).with(|rule| rule.match_artist = artist.into());
        let mut rules = [about("hi-lo"), about("heldens / hi"), about("Nobody")];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "ab12cd1");
    }

    #[test]
    fn every_n_counts_across_refills() {
        let mut queue = queue("abcd");
        let mut rules = [rule(Trigger::Song, Placement::After).with(|rule| rule.every_n = 3)];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "abc1d");

        queue.items.push(song("e", 10));
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "abc1de");
        queue.items.push(song("f", 11));
        queue.items.push(song("g", 12));
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "abc1def1g");
    }

    #[test]
    fn playlist_filter_uses_the_origin_and_falls_back_to_membership() {
        let (chart, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut queue = queue("abcd");
        queue.items[1].origin_playlist_id = Some(chart);
        queue.items[2].origin_playlist_id = Some(other);
        let members = [2, 3].map(|index| (chart, queue.items[index].song().unwrap().id)).into();
        let mut rules = [rule(Trigger::Song, Placement::After).with(|rule| rule.playlist_id = Some(chart))];
        queue.apply_rules(&mut rules, &members, &mut JinglePools::new(), at(12, 0), None);
        queue.glue();
        assert_eq!(layout(&queue, &rules), "ab1cd1");
    }

    #[test]
    fn playlist_edges_fire_even_when_the_end_is_known_late() {
        let playlist = Some(Uuid::new_v4());
        let mut queue = queue("abcd");
        for item in &mut queue.items[1..=2] {
            item.origin_playlist_id = playlist;
        }
        queue.items[1].playlist_first = true;
        let edge = |trigger, placement| rule(trigger, placement).with(|rule| rule.playlist_id = playlist);
        let mut rules = [
            edge(Trigger::PlaylistStart, Placement::Before),
            edge(Trigger::PlaylistEnd, Placement::After),
        ];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1bcd");

        let last = queue
            .items
            .iter()
            .position(|item| item.song().is_some_and(|song| song.title == "c"))
            .unwrap();
        queue.items[last].playlist_last = true;
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1bc2d");
        assert!(
            queue.items[4].origin_playlist_id == playlist,
            "the block belongs to the playlist group"
        );
    }

    #[test]
    fn window_wraps_midnight_and_belongs_to_its_opening_day() {
        let night = rule(Trigger::Song, Placement::After).with(|rule| {
            // Saturday only.
            rule.days = vec![5];
            rule.window_start = Some(time(22, 0));
            rule.window_end = Some(time(2, 0));
        });
        assert!(!in_window(&night, at(21, 59)));
        assert!(in_window(&night, at(23, 0)));
        assert!(in_window(&night, at(1, 0) + Days::new(1)));
        assert!(!in_window(&night, at(1, 0)), "Friday's night");
        assert!(!in_window(&night, at(2, 0) + Days::new(1)));
    }

    #[test]
    fn window_is_checked_against_the_air_time_of_each_song() {
        let mut queue = queue("abc");
        let mut rules = [rule(Trigger::Song, Placement::After).with(|rule| {
            rule.window_start = Some(time(12, 5));
            rule.window_end = Some(time(13, 0));
        })];
        // A station that does not play cannot tell when a song airs.
        tick_at(&mut queue, &mut rules, at(12, 30), None);
        assert_eq!(layout(&queue, &rules), "abc");
        // b airs at 12:03, c at 12:06.
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "abc1");
    }

    #[test]
    fn schedule_fires_once_after_the_song_playing_at_that_time() {
        let mut queue = queue("abc");
        let mut rules = [rule(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(12, 0), time(13, 0)])];
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(11, 50), playback);
        assert_eq!(layout(&queue, &rules), "abc");
        tick_at(&mut queue, &mut rules, at(11, 58), playback);
        assert_eq!(layout(&queue, &rules), "a1bc");
        tick_at(&mut queue, &mut rules, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "a1bc");

        // The hour after, while the announcement of the last one plays.
        advance(&mut queue);
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 59), playback);
        assert_eq!(layout(&queue, &rules), "a11bc");
        assert_eq!(queue.current_index(), Some(1));
    }

    #[test]
    fn schedule_does_not_come_between_an_intro_and_its_song() {
        let mut queue = queue("ab");
        let mut rules = [
            rule(Trigger::Song, Placement::Before),
            rule(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(12, 0)]),
        ];
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(11, 50), playback);
        advance(&mut queue);
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(11, 59), playback);
        assert_eq!(layout(&queue, &rules), "a1b");

        advance(&mut queue);
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "ab2");
    }

    #[test]
    fn schedule_ignores_times_before_the_rule_and_long_gone_ones() {
        let mut queue = queue("ab");
        let created_at = at(12, 0).to_utc() + TimeDelta::seconds(30);
        let mut rules = [
            Rule {
                created_at,
                ..rule(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(12, 0)])
            },
            rule(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(11, 55)]),
        ];
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 1), playback);
        assert_eq!(layout(&queue, &rules), "ab");
    }

    #[test]
    fn deleted_block_stays_deleted() {
        let mut queue = queue("ab");
        let mut rules = [rule(Trigger::Song, Placement::Before)];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1b");
        queue.items.remove(1);
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "ab");
    }

    #[test]
    fn blocks_follow_their_anchor_and_leave_with_it() {
        let mut queue = queue("abcd");
        let mut rules = [rule(Trigger::Song, Placement::Before).with(|rule| rule.match_title = "c".into())];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "ab1cd");

        let moved = queue.items.remove(3);
        queue.items.push(moved);
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "abd1c");

        queue.items.pop();
        let removed = tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "abd");
        assert_eq!(removed.len(), 1);
    }

    #[test]
    fn block_after_a_trimmed_anchor_still_plays() {
        let mut queue = queue("ab");
        let mut rules = [rule(Trigger::Song, Placement::After), rule(Trigger::Song, Placement::After)];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a12b12");
        advance(&mut queue);
        queue.items.remove(0);
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "12b12");
    }

    #[test]
    fn started_block_stays_ahead_of_its_siblings() {
        let mut queue = queue("ab");
        let mut rules = [
            rule(Trigger::Song, Placement::After),
            rule(Trigger::Song, Placement::After),
            rule(Trigger::Song, Placement::Before),
            rule(Trigger::Song, Placement::Before),
        ];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1234b12");
        for expected in ["a1234b12", "a234b12", "a34b12", "a4b12", "ab12"] {
            advance(&mut queue);
            tick(&mut queue, &mut rules);
            assert_eq!(layout(&queue, &rules), expected);
        }
    }

    #[test]
    fn missed_block_is_removed() {
        let mut queue = queue("abc");
        let mut rules = [rule(Trigger::Song, Placement::Before)];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1b1c");
        // Playback passed over the block because it had no audio.
        queue.consumed.insert(queue.items[0].id);
        queue.current = Some(queue.items[2].id);
        let removed = tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "ab1c");
        assert_eq!(removed.len(), 1);
    }

    #[test]
    fn renumbering_only_moves_what_is_in_the_way() {
        let mut queue = queue("abc");
        for (item, position) in queue.items.iter_mut().zip([3, 7, 20]) {
            item.position = position;
        }
        let mut rules = [rule(Trigger::Song, Placement::Before).with(|rule| rule.match_title = "b".into())];
        tick(&mut queue, &mut rules);
        let positions: Vec<i32> = queue.items.iter().map(|item| item.position).collect();
        assert_eq!(positions, [3, 7, 8, 20]);
    }

    #[test]
    fn future_anchors_continue_the_counter() {
        let queue = queue("abcdefg");
        let songs: Vec<&Song> = queue.items.iter().filter_map(Item::song).collect();
        let every_third = Rule {
            songs_counter: 1,
            ..rule(Trigger::Song, Placement::Before).with(|rule| rule.every_n = 3)
        };
        assert_eq!(future_anchors(&every_third, &songs, 2, None), [3, 6]);
        let end = rule(Trigger::PlaylistEnd, Placement::After);
        assert_eq!(future_anchors(&end, &songs, 2, None), [6]);
    }

    #[test]
    fn playlist_roles_pass_to_a_song_of_the_same_run() {
        let playlist = Some(Uuid::new_v4());
        let mut queue = queue("xabcdef");
        // Two runs of one playlist, abc and def, with x playing.
        for item in &mut queue.items[1..] {
            item.origin_playlist_id = playlist;
        }
        for (first, last) in [(1, 3), (4, 6)] {
            queue.items[first].playlist_first = true;
            queue.items[last].playlist_last = true;
        }
        let removed = |indices: &[usize]| indices.iter().map(|&index| queue.items[index].id).collect::<HashSet<_>>();
        assert_eq!(role_heir(&queue, 1, &removed(&[1, 2]), true), Some(3));
        assert_eq!(role_heir(&queue, 3, &removed(&[3]), false), Some(2));
        assert_eq!(role_heir(&queue, 1, &removed(&[1, 2, 3]), true), None);
        assert_eq!(role_heir(&queue, 4, &removed(&[4]), true), Some(5));
    }

    #[test]
    fn interval_counts_from_the_last_time_and_waits_behind_the_song() {
        let mut queue = queue("abcd");
        let mut rules = [Rule {
            last_fired_at: Some(at(12, 0).to_utc()),
            ..rule(Trigger::Interval, Placement::Before).with(|rule| rule.every_minutes = 5)
        }];
        // Off air nothing is due.
        tick_at(&mut queue, &mut rules, at(12, 30), None);
        assert_eq!(layout(&queue, &rules), "abcd");
        // a ends at 12:03, b at 12:06.
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "abcd");
        advance(&mut queue);
        for elapsed in [0, 60, 170] {
            let playback = playing(&queue, elapsed);
            tick_at(&mut queue, &mut rules, at(12, 3) + TimeDelta::seconds(elapsed), playback);
            assert_eq!(layout(&queue, &rules), "ab1cd");
        }
        // Paused for long: the one that waits is enough.
        let playback = playing(&queue, 170);
        tick_at(&mut queue, &mut rules, at(13, 0), playback);
        assert_eq!(layout(&queue, &rules), "ab1cd");

        // The next one comes five minutes after 12:06, behind the song that
        // ends at 12:12, although the block and c came between.
        advance(&mut queue);
        let playback = playing(&queue, 175);
        tick_at(&mut queue, &mut rules, at(12, 6), playback);
        advance(&mut queue);
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 6), playback);
        assert_eq!(layout(&queue, &rules), "abcd");
        advance(&mut queue);
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 9), playback);
        assert_eq!(layout(&queue, &rules), "abcd1");
    }

    #[test]
    fn interval_respects_days_and_window() {
        // Saturday, and the song ends at 12:03.
        for (days, window, fires) in [
            (vec![5], None, true),
            (vec![6], None, false),
            (vec![], Some((12, 13)), true),
            (vec![], Some((13, 14)), false),
        ] {
            let mut queue = queue("ab");
            let mut rules = [rule(Trigger::Interval, Placement::Before).with(|rule| {
                rule.days = days.clone();
                rule.window_start = window.map(|(from, _)| time(from, 0));
                rule.window_end = window.map(|(_, to)| time(to, 0));
            })];
            tick(&mut queue, &mut rules);
            assert_eq!(layout(&queue, &rules), if fires { "a1b" } else { "ab" }, "{days:?} {window:?}");
        }
    }

    #[test]
    fn speech_and_jingles_stack_on_one_song_in_rule_order() {
        let set_id = Uuid::new_v4();
        let mut jingles = JinglePools::from([(set_id, JinglePool::sample(PlaybackOrder::Sequential, 3, 0))]);
        let mut queue = queue("ab");
        let mut rules = [
            rule(Trigger::Song, Placement::Before),
            rule(Trigger::Song, Placement::Before).about_jingles(set_id),
            rule(Trigger::Song, Placement::Before),
            rule(Trigger::Schedule, Placement::Before)
                .with(|rule| rule.times = vec![time(12, 0)])
                .about_jingles(set_id),
            rule(Trigger::Song, Placement::After),
        ];
        let playback = playing(&queue, 0);
        tick_with(&mut queue, &mut rules, &mut jingles, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "a45123b5");
        let chosen: Vec<u128> = queue
            .items
            .iter()
            .filter_map(|item| match item.block()?.content {
                Content::Jingle(jingle) => Some(jingle.id.as_u128()),
                Content::Speech(_) => None,
            })
            .collect();
        assert_eq!(chosen.len(), 2);
        assert_ne!(chosen[0], chosen[1]);
        // The announcements take their time in the queue: 4 s for a jingle.
        let air_times = queue.air_times(at(12, 0), playback);
        assert_eq!(air_times[3], at(12, 3) + TimeDelta::seconds(4));

        // Both kinds move with their song, and leave with it.
        queue.items.insert(1, song("c", 0));
        tick_with(&mut queue, &mut rules, &mut jingles, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "a45123c5123b5");
        queue.items.retain(|item| item.song().is_none_or(|song| song.title != "b"));
        tick_with(&mut queue, &mut rules, &mut jingles, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "a45123c55");
    }

    #[test]
    fn a_set_without_playable_jingles_costs_a_rule_nothing() {
        let set_id = Uuid::new_v4();
        let mut empty = JinglePools::from([(set_id, JinglePool::sample(PlaybackOrder::Shuffle, 2, 2))]);
        let mut queue = queue("abc");
        let mut rules = [
            rule(Trigger::Song, Placement::After).with(|rule| rule.every_n = 2),
            rule(Trigger::Interval, Placement::After),
            rule(Trigger::Schedule, Placement::After).with(|rule| rule.times = vec![time(12, 0)]),
        ]
        .map(|rule| rule.about_jingles(set_id));
        let playback = playing(&queue, 0);
        tick_with(&mut queue, &mut rules, &mut empty, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "abc");
        assert!(rules.iter().all(|rule| rule.last_fired_at.is_none() && rule.songs_counter == 0));

        let mut filled = JinglePools::from([(set_id, JinglePool::sample(PlaybackOrder::Shuffle, 2, 0))]);
        tick_with(&mut queue, &mut rules, &mut filled, at(12, 0), playback);
        assert_eq!(layout(&queue, &rules), "a23b1c");
    }

    fn overlay(trigger: Trigger, placement: Placement) -> Rule {
        rule(trigger, placement).with(|rule| rule.play.mode = Mode::Overlay)
    }

    #[test]
    fn overlays_stand_beside_their_anchor_and_take_no_time() {
        let mut queue = queue("abc");
        let mut rules = [
            overlay(Trigger::Song, Placement::Before),
            rule(Trigger::Song, Placement::Before),
            overlay(Trigger::Song, Placement::After),
            rule(Trigger::Song, Placement::After),
        ];
        tick(&mut queue, &mut rules);
        // The beginning of the current song is still to come for an overlay.
        assert_eq!(layout(&queue, &rules), "1a3421b3421c34");
        assert!(tick(&mut queue, &mut rules).is_empty());
        assert_eq!(layout(&queue, &rules), "1a3421b3421c34");

        let (times, end) = queue.timeline(at(12, 0), playing(&queue, 0));
        let speech = queue.items[3].duration();
        assert_eq!(end, at(12, 9) + speech * 5);
        let b = at(12, 3) + speech * 2;
        assert_eq!(times[6], b);
        assert_eq!(times[5], b + TimeDelta::seconds(1), "a second after the beginning");
        assert_eq!(times[7], b + TimeDelta::seconds(179) - speech, "ends a second before the end");
    }

    #[test]
    fn a_long_queue_of_overlays_is_planned_quickly() {
        let mut queue = queue("");
        queue.items.extend((0..20_000).map(|position| song("a", position)));
        queue.current = Some(queue.items[0].id);
        let mut rules = [overlay(Trigger::Song, Placement::Before), overlay(Trigger::Song, Placement::After)];
        tick(&mut queue, &mut rules);
        assert_eq!(queue.items.len(), 60_000);
        let started = std::time::Instant::now();
        tick(&mut queue, &mut rules);
        // Looking through the queue for every anchor takes a hundred times as long.
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(3), "{elapsed:?}");
    }

    #[test]
    fn an_overlay_follows_its_anchor_and_goes_with_it() {
        let mut queue = queue("abc");
        let mut rules = [overlay(Trigger::Song, Placement::Before), overlay(Trigger::Song, Placement::After)];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "1a21b21c2");

        let b = queue.items.remove(4);
        queue.items.push(b.clone());
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "1a21c21b2");

        queue.items.retain(|item| item.id != b.id);
        assert_eq!(tick(&mut queue, &mut rules).len(), 2, "the overlays of b");
        assert_eq!(layout(&queue, &rules), "1a21c2");

        // The song has finished without the overlay over its end.
        advance_to(&mut queue, "c");
        let gone = tick(&mut queue, &mut rules);
        assert_eq!(gone.len(), 2);
        assert_eq!(layout(&queue, &rules), "a1c2");
    }

    fn advance_to(queue: &mut Queue, title: &str) {
        let is_target = |item: &Item| item.song().is_some_and(|song| song.title == title);
        let index = queue.items.iter().position(is_target).unwrap();
        queue.consumed.extend(queue.current);
        queue.current = Some(queue.items[index].id);
    }

    #[test]
    fn an_overlay_over_the_beginning_is_planned_only_while_it_makes_sense() {
        let mut rules = [overlay(Trigger::Song, Placement::Before)];
        for (elapsed, expected) in [(11, "1a"), (12, "a")] {
            let mut queue = queue("a");
            let playback = playing(&queue, elapsed);
            tick_at(&mut queue, &mut rules, at(12, 0), playback);
            assert_eq!(layout(&queue, &rules), expected);
        }
    }

    #[test]
    fn an_overlay_can_lie_over_the_block_beside_its_song() {
        let over_block = |placement| overlay(Trigger::Song, placement).with(|rule| rule.play.overlay_target = OverlayTarget::Block);
        let mut queue = queue("ab");
        let mut rules = [
            over_block(Placement::Before),
            overlay(Trigger::Song, Placement::Before),
            rule(Trigger::Song, Placement::Before),
        ];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "12a312b");
        let block = queue.items[3].id;
        let below = |queue: &Queue, index| queue.row_below(index, &queue.overlay_anchors());
        assert_eq!(below(&queue, 4), Some(3), "the inserted block, not the overlay between");
        assert_eq!(below(&queue, 5), Some(6));
        assert_eq!(below(&queue, 0), Some(2), "there is none beside a");

        // The block is over before its song begins.
        queue.consumed.extend(queue.current);
        queue.current = Some(block);
        assert_eq!(tick(&mut queue, &mut rules).len(), 2, "the overlays of a");
        assert_eq!(layout(&queue, &rules), "a312b");
        advance_to(&mut queue, "b");
        queue.consumed.insert(block);
        tick(&mut queue, &mut rules);
        let left = queue.items.iter().filter(|item| item.overlay().is_some()).count();
        assert_eq!(left, 2, "without the block both lie over the song");

        // A failed announcement has no beginning to lie over.
        let mut queue = self::queue("ab");
        tick(&mut queue, &mut rules);
        let Kind::Block(Block {
            content: Content::Speech(speech),
            ..
        }) = &mut queue.items[3].kind
        else {
            panic!("an announcement");
        };
        speech.status = BlockStatus::Failed;
        assert_eq!(below(&queue, 4), Some(6));
    }

    #[test]
    fn a_scheduled_overlay_airs_at_the_time_itself() {
        let mut queue = queue("ab");
        let mut rules = [overlay(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(12, 0)])];
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(11, 57), playback);
        assert_eq!(layout(&queue, &rules), "ab");
        // Early enough to generate its speech.
        tick_at(&mut queue, &mut rules, at(11, 58), playback);
        assert_eq!(layout(&queue, &rules), "a1b");
        assert_eq!(queue.timeline(at(11, 58), playback).0[1], at(12, 0));
        assert_eq!(queue.items[1].overlay().unwrap().anchor_item_id, None);
        tick_at(&mut queue, &mut rules, at(12, 1), playback);
        assert_eq!(layout(&queue, &rules), "a1b", "it does not fire again");

        // It is over what plays then.
        advance_to(&mut queue, "b");
        tick_at(&mut queue, &mut rules, at(12, 2), playback);
        assert_eq!(layout(&queue, &rules), "ab1");
        let too_late = at(12, 2) + TimeDelta::seconds(1);
        assert_eq!(tick_at(&mut queue, &mut rules, too_late, playback).len(), 1);
        assert_eq!(layout(&queue, &rules), "ab");
    }

    #[test]
    fn an_interval_overlay_waits_for_its_time_and_window() {
        let mut queue = queue("a");
        let mut rules = [overlay(Trigger::Interval, Placement::Before).with(|rule| {
            rule.every_minutes = 30;
            rule.window_end = Some(time(13, 0));
            rule.window_start = Some(time(8, 0));
        })];
        rules[0].last_fired_at = Some(at(12, 0).to_utc());
        let playback = playing(&queue, 0);
        tick_at(&mut queue, &mut rules, at(12, 27), playback);
        assert_eq!(layout(&queue, &rules), "a");
        tick_at(&mut queue, &mut rules, at(12, 28), playback);
        assert_eq!(layout(&queue, &rules), "a1");
        assert_eq!(queue.items[1].overlay().unwrap().airs_at, Some(at(12, 30).to_utc()));

        queue.consumed.insert(queue.items[1].id);
        tick_at(&mut queue, &mut rules, at(12, 59), playback);
        assert_eq!(layout(&queue, &rules), "a", "13:00 is outside its hours");
    }

    #[test]
    fn overlays_do_not_count_for_other_rules() {
        let mut queue = queue("abcd");
        let mut rules = [
            overlay(Trigger::Song, Placement::After),
            rule(Trigger::Song, Placement::After).with(|rule| rule.every_n = 3),
        ];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1b1c12d1");
    }

    #[test]
    fn an_overlay_put_over_another_row_finds_what_to_hold_on_to() {
        let mut queue = queue("abc");
        let mut rules = [
            overlay(Trigger::Song, Placement::After),
            overlay(Trigger::Schedule, Placement::Before).with(|rule| rule.times = vec![time(12, 0)]),
        ];
        advance(&mut queue);
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "ab21c1");
        let anchor = |index: usize| queue.overlay_anchor(queue.items[index].id);
        assert_eq!(anchor(4), Some(4));
        assert_eq!(anchor(5), Some(4), "what the overlay there lies over");
        assert_eq!(anchor(2), Some(1), "over what plays");
        assert_eq!(anchor(0), Some(1), "a has passed");
        assert_eq!(queue.overlay_anchor(Uuid::new_v4()), None);
    }

    fn bridge(trigger: Trigger, placement: Placement, lead_in_ms: i32, lead_out_ms: i32) -> Rule {
        rule(trigger, placement).with(|rule| {
            rule.play = PlaySettings {
                mode: Mode::Bridge,
                lead_in_ms,
                lead_out_ms,
                ..PlaySettings::default()
            }
        })
    }

    fn about(rule: Rule, title: &str) -> Rule {
        rule.with(|rule| rule.match_title = title.into())
    }

    /// Gives the speech at `index` a clip of this length; none when it is zero.
    fn speak(queue: &mut Queue, index: usize, clip_ms: i32) {
        let Kind::Block(Block {
            content: Content::Speech(speech),
            ..
        }) = &mut queue.items[index].kind
        else {
            panic!("no speech at {index}");
        };
        speech.status = if clip_ms > 0 { BlockStatus::Ready } else { BlockStatus::Rendering };
        speech.clip_id = (clip_ms > 0).then(Uuid::new_v4);
        speech.clip_ms = clip_ms;
    }

    #[test]
    fn the_item_behind_a_bridge_waits_for_what_exceeds_both_leads() {
        let ms = TimeDelta::milliseconds;
        for (clip_ms, lead_in_ms, lead_out_ms, wait_ms) in [
            (20_000, 5_000, 10_000, 5_000),
            (15_000, 5_000, 10_000, 0),
            (4_000, 5_000, 10_000, 0),
            (8_000, 0, 0, 8_000),
            // Not generated yet: nobody waits, but it is needed that early.
            (0, 5_000, 10_000, 0),
        ] {
            for (placement, title) in [(Placement::After, "a"), (Placement::Before, "b")] {
                let mut queue = queue("abc");
                let mut rules = [about(bridge(Trigger::Song, placement, lead_in_ms, lead_out_ms), title)];
                tick(&mut queue, &mut rules);
                assert_eq!(layout(&queue, &rules), "a1bc");
                speak(&mut queue, 1, clip_ms);
                let (times, end) = queue.timeline(at(12, 0), playing(&queue, 0));
                let a_ends = at(12, 3);
                let wait = ms(wait_ms);
                assert_eq!(times[1], a_ends - ms(lead_in_ms.into()), "{clip_ms}");
                assert_eq!(times[2], a_ends + wait, "{clip_ms}");
                assert_eq!(times[3], at(12, 6) + wait, "{clip_ms}");
                assert_eq!(end, at(12, 9) + wait, "{clip_ms}");
            }
        }
    }

    #[test]
    fn two_bridges_at_one_boundary_share_its_leads() {
        let seconds = TimeDelta::seconds;
        let mut queue = queue("abc");
        let mut rules = [
            about(bridge(Trigger::Song, Placement::After, 2_000, 60_000), "a"),
            about(bridge(Trigger::Song, Placement::Before, 60_000, 4_000), "b"),
        ];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a12bc");
        speak(&mut queue, 1, 6_000);
        speak(&mut queue, 2, 7_000);
        let playback = playing(&queue, 0);
        let times = queue.air_times(at(12, 0), playback);
        assert_eq!(
            times[1..4],
            [at(12, 3) - seconds(2), at(12, 3) + seconds(4), at(12, 3) + seconds(7)]
        );

        // The first one alone is shorter than its leads.
        speak(&mut queue, 2, 0);
        let times = queue.air_times(at(12, 0), playback);
        assert_eq!(times[1..4], [at(12, 3) - seconds(2), at(12, 2), at(12, 3)]);
    }

    #[test]
    fn the_wait_goes_on_while_a_bridge_is_heard() {
        let mut queue = queue("ab");
        let mut rules = [about(bridge(Trigger::Song, Placement::After, 5_000, 10_000), "a")];
        tick(&mut queue, &mut rules);
        speak(&mut queue, 1, 20_000);
        queue.consumed.insert(queue.items[1].id);
        // a ended three seconds ago.
        let now = at(12, 3) + TimeDelta::seconds(3);
        let playback = playing(&queue, 183);
        assert!(tick_at(&mut queue, &mut rules, now, playback).is_empty());
        assert_eq!(queue.air_times(now, playback)[2], at(12, 3) + TimeDelta::seconds(5));
        advance_to(&mut queue, "b");
        assert_eq!(tick_at(&mut queue, &mut rules, now, playback).len(), 1);
        assert_eq!(layout(&queue, &rules), "ab");
    }

    /// A jingle of 4 s put there by hand, in an ad break if it has a group.
    fn jingle_row(group: Option<Uuid>) -> Item {
        let jingle = Jingle {
            id: Uuid::new_v4(),
            duration_ms: 4_000,
        };
        let ad = group.map(|group| AdRow {
            break_id: None,
            group,
            order: 0,
            airs_at: at(12, 0).to_utc(),
            campaign_id: Some(Uuid::new_v4()),
        });
        let block = Block {
            ad,
            ..Block::manual(Content::Jingle(jingle))
        };
        Item::new_block(block, None)
    }

    #[test]
    fn bridges_lie_over_music_and_jingles_but_not_over_ads_and_speech() {
        let seconds = TimeDelta::seconds;
        let speech = Item::new_block(Block::manual(Content::Speech(Speech::new(Uuid::new_v4()))), None);
        // When the first bridge, the row, the second bridge and b begin.
        let spoken = [-5, 3, 7, 7];
        for (row, starts) in [
            (jingle_row(None), [-5, 0, 0, 4]),
            (jingle_row(Some(Uuid::new_v4())), spoken),
            (speech, spoken),
        ] {
            let mut queue = queue("ab");
            queue.items.insert(1, row);
            let mut rules = [
                about(bridge(Trigger::Song, Placement::After, 5_000, 10_000), "a"),
                about(bridge(Trigger::Song, Placement::Before, 5_000, 10_000), "b"),
            ];
            tick(&mut queue, &mut rules);
            assert_eq!(layout(&queue, &rules), "a1m2b");
            speak(&mut queue, 1, 8_000);
            speak(&mut queue, 3, 8_000);
            if queue.items[2].speech().is_some() {
                speak(&mut queue, 2, 4_000);
            }
            let times = queue.air_times(at(12, 0), playing(&queue, 0));
            assert_eq!(times[1..], starts.map(|start| at(12, 3) + seconds(start)));
        }
    }

    #[test]
    fn a_bridge_is_never_placed_inside_a_break() {
        let group = Some(Uuid::new_v4());
        let mut on_air = queue("ab");
        on_air.items.splice(1..1, [jingle_row(group), jingle_row(group)]);
        on_air.renumber();
        // Put there by hand, before the break begins.
        assert_eq!(on_air.outside_break(1, Placement::After), (2, Placement::After));
        assert_eq!(on_air.outside_break(2, Placement::Before), (1, Placement::Before));
        assert_eq!(on_air.outside_break(3, Placement::Before), (3, Placement::Before));

        on_air.consumed.extend(on_air.current);
        on_air.current = Some(on_air.items[1].id);
        assert_eq!(on_air.outside_break(2, Placement::Before), (2, Placement::After));
        let mut rules = [bridge(Trigger::Schedule, Placement::Before, 5_000, 10_000).with(|rule| rule.times = vec![time(12, 1)])];
        tick(&mut on_air, &mut rules);
        assert_eq!(layout(&on_air, &rules), "amm1b");
    }

    #[test]
    fn a_cut_leaves_only_a_bridge_that_is_heard() {
        for (is_heard, expected) in [(true, "a1b"), (false, "ab")] {
            let mut queue = queue("ab");
            let mut rules = [about(bridge(Trigger::Song, Placement::After, 5_000, 10_000), "a")];
            tick(&mut queue, &mut rules);
            assert_eq!(layout(&queue, &rules), "a1b");
            // A slot is about to end a, which is still on air.
            queue.consumed.insert(queue.items[0].id);
            if is_heard {
                queue.consumed.insert(queue.items[1].id);
            }
            tick(&mut queue, &mut rules);
            assert_eq!(layout(&queue, &rules), expected);
        }
    }

    #[test]
    fn a_bridge_needs_a_boundary_that_is_still_ahead() {
        let mut queue = queue("abc");
        let mut rules = [bridge(Trigger::Song, Placement::Before, 5_000, 10_000)];
        tick(&mut queue, &mut rules);
        assert_eq!(layout(&queue, &rules), "a1b1c");
        // b was skipped to before the clip began.
        advance_to(&mut queue, "b");
        assert_eq!(tick(&mut queue, &mut rules).len(), 1);
        assert_eq!(layout(&queue, &rules), "ab1c");
    }

    #[test]
    fn a_clock_bridge_takes_the_next_boundary_and_another_one_when_that_is_skipped() {
        for trigger in [Trigger::Schedule, Trigger::Interval] {
            let mut queue = queue("abc");
            let mut rules = [bridge(trigger, Placement::Before, 5_000, 10_000).with(|rule| rule.times = vec![time(12, 1)])];
            let playback = playing(&queue, 0);
            tick_at(&mut queue, &mut rules, at(12, 0), playback);
            assert_eq!(layout(&queue, &rules), "a1bc", "{trigger:?}");
            assert_eq!(queue.items[1].anchor(), Some((queue.items[0].id, Placement::After)));

            advance_to(&mut queue, "b");
            let now = at(12, 2);
            let passed = tick_at(&mut queue, &mut rules, now, playback);
            assert_eq!(passed.len(), 1);
            assert_eq!(layout(&queue, &rules), "abc", "{trigger:?}");
            let heard = HashSet::from([passed[0].id]);
            assert!(renew_missed_bridges(&mut rules, &passed, &heard, now).is_empty());
            assert_eq!(renew_missed_bridges(&mut rules, &passed, &queue.consumed, now), [rules[0].id]);
            tick_at(&mut queue, &mut rules, now, playback);
            assert_eq!(layout(&queue, &rules), "ab1c", "{trigger:?}");
        }
    }
}
