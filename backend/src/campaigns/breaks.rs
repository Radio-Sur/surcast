//! Breaks in the queue: putting them behind the song on air and keeping their
//! rows together.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, TimeDelta, Utc};
use rand::RngExt;
use sqlx::PgConnection;
use uuid::Uuid;

use super::models::AdBreak;
use super::{pacing, repository};
use crate::blocks::models::{BlockKind, Placement};
use crate::blocks::plan::{current_end, Block, Content, Item, Jingle, JinglePools, Kind, Playback, Queue, Speech};
use crate::blocks::queue::NOT_STARTED;
use crate::errors::{AppError, DbResult};
use crate::jingles::pool;
use crate::scheduling::validity::air_date;

/// How late a row may be on air, for example because of a DJ, a pause or a
/// restart. After that it is taken out, and its spot goes into a later break.
const LATE: TimeDelta = TimeDelta::minutes(15);

/// How long speech is expected to be before any was made from its template.
const UNKNOWN_SPEECH_MS: i32 = 5_000;

/// The rows of all breaks, whatever they play.
pub(super) const AD_ROWS: &str = "SELECT queue_item_id, ad_break_id, ad_group FROM jingle_blocks WHERE ad_group IS NOT NULL
     UNION ALL SELECT queue_item_id, ad_break_id, ad_group FROM tts_blocks WHERE ad_group IS NOT NULL";

/// What makes a jingle or speech in the queue a part of a break.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AdRow {
    /// `None` once the break is deleted.
    pub break_id: Option<Uuid>,
    /// One occurrence of the break.
    pub group: Uuid,
    /// The place in it: below 0 for the opening, then the spots and the
    /// closing.
    pub order: i16,
    /// When it was expected on air.
    pub airs_at: DateTime<Utc>,
    /// `None` for the opening and the closing.
    pub campaign_id: Option<Uuid>,
}

impl AdRow {
    fn is_closing(&self) -> bool {
        self.campaign_id.is_none() && self.order >= 0
    }
}

/// A row of a break that is not in the queue yet.
struct NewRow {
    content: Content,
    /// Only expected for speech, which is not made yet.
    duration_ms: i32,
    campaign_id: Option<Uuid>,
}

impl NewRow {
    fn jingle(jingle: Jingle) -> Self {
        Self {
            content: Content::Jingle(jingle),
            duration_ms: jingle.duration_ms,
            campaign_id: None,
        }
    }

    /// `last_ms` is the length of what the template said last.
    fn speech(template_id: Uuid, last_ms: Option<i32>) -> Self {
        Self {
            content: Content::Speech(Speech::new(template_id)),
            duration_ms: last_ms.unwrap_or(UNKNOWN_SPEECH_MS),
            campaign_id: None,
        }
    }
}

impl Item {
    fn ad(&self) -> Option<&AdRow> {
        self.block()?.ad.as_ref()
    }
}

impl Queue {
    fn has_begun(&self, item: &Item) -> bool {
        Some(item.id) == self.current || self.consumed.contains(&item.id)
    }

    /// Puts the rows of every break back together, behind the first of them
    /// and in their order: others may have been moved or glued in between.
    /// Speech that was not ready in time stays in front of what has begun, or
    /// it would be heard later in the break.
    pub(crate) fn gather_breaks(&mut self) {
        let mut first_rows: HashMap<Uuid, usize> = HashMap::new();
        for (index, item) in self.items.iter().enumerate() {
            if let Some(ad) = item.ad() {
                first_rows.entry(ad.group).or_insert(index);
            }
        }
        if first_rows.is_empty() {
            return;
        }
        let places: HashMap<Uuid, (usize, i16)> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let place = match item.ad() {
                    Some(ad) => (first_rows[&ad.group], ad.order),
                    None => (index, 0),
                };
                (item.id, place)
            })
            .collect();
        self.items.sort_by_key(|item| places[&item.id]);
    }

    /// Takes out what is too late, and the opening and closing of a break that
    /// has lost its spots. A closing that has begun is heard to its end.
    pub(crate) fn take_late_breaks(&mut self, now: DateTime<Local>) -> Vec<Item> {
        if self.items.iter().all(|item| item.ad().is_none()) {
            return Vec::new();
        }
        let is_late = |item: &Item| item.ad().is_some_and(|ad| ad.airs_at + LATE < now.to_utc());
        let mut removed = self.take_waiting(is_late);
        let needed: HashSet<Uuid> = self
            .items
            .iter()
            .filter_map(|item| Some((item, item.ad()?)))
            .filter(|(item, ad)| ad.campaign_id.is_some() || ad.is_closing() && self.has_begun(item))
            .map(|(_, ad)| ad.group)
            .collect();
        removed.extend(self.take_waiting(|item| item.ad().is_some_and(|ad| !needed.contains(&ad.group))));
        removed
    }

    fn take_waiting(&mut self, condition: impl Fn(&Item) -> bool) -> Vec<Item> {
        let items = std::mem::take(&mut self.items);
        let (taken, kept) = items.into_iter().partition(|item| condition(item) && !self.has_begun(item));
        self.items = kept;
        taken
    }

    /// The spots that are on air or still to come, as (campaign, queue item).
    fn waiting_spots(&self) -> Vec<(Uuid, Uuid)> {
        let waiting = self.items.iter().filter(|item| !self.consumed.contains(&item.id));
        waiting.filter_map(|item| Some((item.ad()?.campaign_id?, item.id))).collect()
    }

    fn has_waiting_break(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.ad().is_some() && !self.consumed.contains(&item.id))
    }

    /// Whether what plays belongs to the song behind it.
    fn plays_intro(&self) -> bool {
        let current = self.current_index().map(|index| &self.items[index]);
        matches!(current.and_then(Item::anchor), Some((_, Placement::Before)))
    }

    /// Whether what plays is over and the next item waits for a voice.
    fn has_played_out(&self, playback: Playback) -> bool {
        // One that is cut is over as well, but nothing waits then.
        let current = self.current_index().map(|index| &self.items[index]);
        let Some(item) = current.filter(|item| !self.consumed.contains(&item.id)) else {
            return false;
        };
        // Without a known length nobody can tell.
        playback.duration > TimeDelta::zero()
            && match item.kind {
                Kind::Song(_) => playback.elapsed >= playback.duration,
                // A cut block is not marked and has exactly its length.
                Kind::Block(_) => playback.elapsed > playback.duration,
            }
    }

    /// The row a break goes behind, and when that ends: what plays, or the
    /// next song if that has played out. `None` when a break has to wait.
    fn place_for_break(&self, now: DateTime<Local>, playback: Playback) -> Option<(Option<usize>, DateTime<Local>)> {
        if !self.has_played_out(playback) {
            return (!self.plays_intro()).then(|| (self.current_index(), current_end(now, playback)));
        }
        let (index, song) = self.ahead().find(|(_, item)| item.song().is_some_and(|song| !song.missing))?;
        let starts_at = self.air_times(now, Some(playback))[index];
        Some((Some(index), starts_at + song.duration()))
    }

    /// Puts a break behind a row, on the side of its song like the block of a
    /// `schedule` rule. Expects [`Self::glue`] afterwards.
    fn insert_break(&mut self, break_id: Uuid, rows: Vec<NewRow>, behind: Option<usize>, airs_at: DateTime<Utc>) {
        let at = behind.map_or_else(|| self.start(), |index| index + 1);
        let neighbour = behind
            .and_then(|index| self.items.get(index))
            .or_else(|| self.items.get(at))
            .or_else(|| self.items.last());
        let anchor_item_id = behind.and_then(|index| {
            let item = &self.items[index];
            match item.kind {
                Kind::Song(_) => Some(item.id),
                Kind::Block(_) => item.anchor().map(|(anchor, _)| anchor),
            }
        });
        let group = Uuid::new_v4();
        let opening = rows.iter().take_while(|row| row.campaign_id.is_none()).count() as i16;
        let mut starts_at = airs_at;
        let items: Vec<Item> = rows
            .into_iter()
            .zip(-opening..)
            .map(|(row, order)| {
                let ad = AdRow {
                    break_id: Some(break_id),
                    group,
                    order,
                    airs_at: starts_at,
                    campaign_id: row.campaign_id,
                };
                starts_at += TimeDelta::milliseconds(row.duration_ms.into());
                let block = Block {
                    anchor_item_id,
                    placement: Placement::After,
                    ad: Some(ad),
                    ..Block::manual(row.content)
                };
                Item::new_block(block, neighbour)
            })
            .collect();
        self.items.splice(at..at, items);
    }
}

/// Adds the break that is due by the end of the item on air, not yet in its
/// final place. There is at most one behind a song: when several are due, the
/// longest stands for all of them. Expects `lock_station_queue`.
pub(crate) async fn plan(
    conn: &mut PgConnection,
    station_id: Uuid,
    queue: &mut Queue,
    jingles: &mut JinglePools,
    now: DateTime<Local>,
    playback: Option<Playback>,
) -> Result<(), AppError> {
    let Some((behind, airs_at)) = playback.and_then(|playback| queue.place_for_break(now, playback)) else {
        return Ok(());
    };
    let breaks = repository::enabled_breaks(&mut *conn, station_id).await?;
    let due: Vec<(&AdBreak, DateTime<Utc>)> = breaks
        .iter()
        .filter_map(|ad_break| Some((ad_break, ad_break.due(now, airs_at)?)))
        .collect();
    let Some(&(chosen, _)) = due.iter().min_by_key(|(ad_break, _)| Reverse(ad_break.settings.max_seconds)) else {
        return Ok(());
    };
    repository::mark_fired(&mut *conn, &due).await?;
    if queue.has_waiting_break() {
        return Ok(());
    }

    // The jingles count as played only if there is something between them.
    let settings = &chosen.settings;
    let set_ids: Vec<Uuid> = settings.opening_set_id.into_iter().chain(settings.closing_set_id).collect();
    let unknown: Vec<Uuid> = set_ids.iter().copied().filter(|id| !jingles.contains_key(id)).collect();
    if !unknown.is_empty() {
        jingles.extend(pool::load(&mut *conn, &unknown).await?);
    }
    let mut pools: JinglePools = set_ids.iter().filter_map(|id| Some((*id, jingles.get(id)?.clone()))).collect();
    let mut next = |set_id: Option<Uuid>| pools.get_mut(&set_id?)?.next(now.to_utc(), air_date(airs_at));
    let templates: Vec<Uuid> = settings.template_ids().collect();
    let lengths = repository::speech_lengths(&mut *conn, &templates).await?;
    let speech = |template_id: Option<Uuid>| template_id.map(|id| NewRow::speech(id, lengths.get(&id).copied()));
    let opening = [
        next(settings.opening_set_id).map(NewRow::jingle),
        speech(settings.opening_template_id),
    ];
    let closing = [
        speech(settings.closing_template_id),
        next(settings.closing_set_id).map(NewRow::jingle),
    ];

    let length = |of_speech: bool| -> i64 {
        let rows = opening.iter().chain(&closing).flatten();
        rows.filter(|row| matches!(row.content, Content::Speech(_)) == of_speech)
            .map(|row| i64::from(row.duration_ms))
            .sum()
    };
    let (budget_ms, speech_ms) = (i64::from(settings.max_seconds) * 1000 - length(false), length(true));
    let later: Vec<_> = breaks.iter().flat_map(|ad_break| ad_break.later(airs_at)).collect();
    let contenders = repository::contenders(&mut *conn, station_id, airs_at, &queue.waiting_spots()).await?;
    let fill = |budget_ms| pacing::fill(&contenders, airs_at.time(), &later, budget_ms, |n| rand::rng().random_range(0..n));
    let mut picks = fill(budget_ms - speech_ms);
    if picks.is_empty() && speech_ms > 0 {
        // Long speech makes the break longer, but never costs all of its spots.
        picks = fill(budget_ms);
    }
    if picks.is_empty() {
        return Ok(());
    }

    jingles.extend(pools);
    let spot_ids: Vec<Uuid> = picks.iter().map(|pick| pick.spot_id).collect();
    repository::mark_queued(conn, station_id, &spot_ids).await?;
    let spots = picks.iter().map(|pick| NewRow {
        campaign_id: Some(pick.campaign_id),
        ..NewRow::jingle(Jingle {
            id: pick.spot_id,
            duration_ms: pick.duration_ms,
        })
    });
    let rows = opening
        .into_iter()
        .flatten()
        .chain(spots)
        .chain(closing.into_iter().flatten())
        .collect();
    queue.insert_break(chosen.id, rows, behind, airs_at.to_utc());
    Ok(())
}

/// Stores what makes a row a part of a break.
pub(crate) async fn save_row(conn: &mut PgConnection, item_id: Uuid, kind: BlockKind, ad: &AdRow) -> Result<(), AppError> {
    sqlx::query(&format!(
        "UPDATE {} SET ad_break_id = $2, ad_group = $3, ad_order = $4, ad_airs_at = $5 WHERE queue_item_id = $1",
        kind.blocks_table()
    ))
    .bind(item_id)
    .bind(ad.break_id)
    .bind(ad.group)
    .bind(ad.order)
    .bind(ad.airs_at)
    .execute(conn)
    .await
    .db_error("failed to queue a break")?;
    Ok(())
}

/// The part of [`crate::blocks::queue::before_cut`] for breaks: one at a time
/// of day that is still to come waits for that time.
pub(crate) async fn before_cut(conn: &mut PgConnection, station_id: Uuid, now: DateTime<Utc>) -> Result<(), AppError> {
    sqlx::query(&format!(
        "WITH early AS (
             UPDATE station_ad_breaks SET last_fired_at = $2 WHERE station_id = $1 AND last_fired_at > $2 RETURNING id, every_minutes
         )
         DELETE FROM station_queue sq USING ({AD_ROWS}) b, early, stations st
         WHERE b.queue_item_id = sq.id AND b.ad_break_id = early.id AND early.every_minutes IS NULL
           AND st.id = sq.station_id AND {NOT_STARTED}"
    ))
    .bind(station_id)
    .bind(now)
    .execute(conn)
    .await
    .db_error("failed to put off a break")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::plan::Song;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 26, hour, minute, 0).unwrap()
    }

    fn song(title: &str, position: i32) -> Item {
        let jingle = Jingle {
            id: Uuid::nil(),
            duration_ms: 0,
        };
        Item {
            position,
            stored_position: Some(position),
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
            ..Item::new_block(Block::manual(Content::Jingle(jingle)), None)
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

    const CAMPAIGN: Option<Uuid> = Some(Uuid::from_u128(7));

    /// 30 seconds.
    fn jingle_row(campaign_id: Option<Uuid>) -> NewRow {
        let jingle = Jingle {
            id: Uuid::new_v4(),
            duration_ms: 30_000,
        };
        NewRow {
            campaign_id,
            ..NewRow::jingle(jingle)
        }
    }

    fn speech_row() -> NewRow {
        NewRow::speech(Uuid::new_v4(), None)
    }

    /// An opening `(`, two spots and a closing `)`, behind what is on air.
    fn insert(queue: &mut Queue, airs_at: DateTime<Local>) {
        let rows = [None, CAMPAIGN, CAMPAIGN, None].map(jingle_row);
        queue.insert_break(Uuid::new_v4(), rows.into(), queue.current_index(), airs_at.to_utc());
        settle(queue);
    }

    /// The same with speech between the jingles and the spots, `<` and `>`.
    fn insert_spoken(queue: &mut Queue, behind: usize, airs_at: DateTime<Local>) {
        let rows = vec![
            jingle_row(None),
            speech_row(),
            jingle_row(CAMPAIGN),
            jingle_row(CAMPAIGN),
            speech_row(),
            jingle_row(None),
        ];
        queue.insert_break(Uuid::new_v4(), rows, Some(behind), airs_at.to_utc());
        settle(queue);
    }

    fn settle(queue: &mut Queue) -> usize {
        let orphans = queue.glue().len();
        queue.renumber();
        orphans
    }

    /// Songs by title, spots by number, the jingles around them as `(` and
    /// `)`, speech as `<` and `>`, other blocks as `m`.
    fn layout(queue: &Queue) -> String {
        let name = |item: &Item| match (item.song(), item.ad()) {
            (Some(song), _) => song.title.clone(),
            (None, Some(ad)) if ad.campaign_id.is_some() => (ad.order + 1).to_string(),
            (None, Some(ad)) => match (ad.is_closing(), item.speech().is_some()) {
                (false, false) => "(".into(),
                (false, true) => "<".into(),
                (true, true) => ">".into(),
                (true, false) => ")".into(),
            },
            (None, None) => "m".into(),
        };
        queue.items.iter().map(name).collect()
    }

    fn advance(queue: &mut Queue) {
        let index = queue.current_index().unwrap();
        queue.consumed.insert(queue.items[index].id);
        queue.current = Some(queue.items[index + 1].id);
    }

    fn manual() -> Item {
        let jingle = Jingle {
            id: Uuid::new_v4(),
            duration_ms: 4_000,
        };
        Item::new_block(Block::manual(Content::Jingle(jingle)), None)
    }

    #[test]
    fn a_break_stands_behind_the_song_on_air() {
        let mut queue = queue("abc");
        insert(&mut queue, at(12, 0));
        assert_eq!(layout(&queue), "a(12)bc");
        let air_times: Vec<_> = queue.items[1..5].iter().map(|item| item.ad().unwrap().airs_at).collect();
        assert_eq!(air_times[3], at(12, 1).to_utc() + TimeDelta::seconds(30));
        assert_eq!(queue.waiting_spots().len(), 2);
        assert!(queue.has_waiting_break());
    }

    #[test]
    fn a_break_stays_together_when_the_queue_changes_around_it() {
        let mut queue = queue("abcd");
        insert(&mut queue, at(12, 0));
        // Somebody drags songs and jingles into it, and one of its rows away.
        let d = queue.items.pop().unwrap();
        queue.items.insert(2, d);
        queue.items.insert(4, manual());
        let spot = queue.items.remove(5);
        queue.items.push(spot);
        assert_eq!(layout(&queue), "a(d1m)bc2");
        assert_eq!(settle(&mut queue), 0);
        assert_eq!(layout(&queue), "a(12)dmbc");

        // The same while it plays, also once its song has left the queue.
        advance(&mut queue);
        advance(&mut queue);
        queue.items.remove(0);
        let b = queue.items.remove(6);
        queue.items.insert(2, b);
        queue.items.insert(3, manual());
        assert_eq!(layout(&queue), "(1bm2)dmc");
        settle(&mut queue);
        assert_eq!(layout(&queue), "(12)bmdmc");
        assert_eq!(queue.current_index(), Some(1));
    }

    #[test]
    fn a_break_that_missed_its_time_is_taken_out() {
        let mut queue = queue("ab");
        insert(&mut queue, at(12, 0));
        assert!(queue.take_late_breaks(at(12, 14)).is_empty());
        advance(&mut queue);
        // The row on air stays; the ones behind it are half a minute apart.
        assert_eq!(queue.take_late_breaks(at(12, 16)).len(), 1);
        assert_eq!(layout(&queue), "a(2)b");
        // The closing is not late yet, but has nothing to close.
        assert_eq!(queue.take_late_breaks(at(12, 16) + TimeDelta::seconds(1)).len(), 2);
        assert_eq!(layout(&queue), "a(b");
        assert!(queue.waiting_spots().is_empty());
    }

    #[test]
    fn jingles_do_not_play_without_their_spots() {
        let mut queue = queue("ab");
        insert(&mut queue, at(12, 0));
        queue.items.retain(|item| item.ad().is_none_or(|ad| ad.campaign_id.is_none()));
        assert_eq!(layout(&queue), "a()b");
        assert_eq!(queue.take_late_breaks(at(12, 0)).len(), 2);
        assert_eq!(layout(&queue), "ab");
    }

    #[test]
    fn the_closing_plays_after_the_last_spot() {
        let mut queue = queue("ab");
        insert(&mut queue, at(12, 0));
        for _ in 0..4 {
            advance(&mut queue);
            queue.take_passed_blocks(at(12, 1));
            queue.take_late_breaks(at(12, 1));
        }
        assert_eq!(layout(&queue), "a)b");
    }

    #[test]
    fn speech_stands_between_the_jingles_and_the_spots() {
        let mut queue = queue("ab");
        insert_spoken(&mut queue, 0, at(12, 0));
        let seconds: Vec<i64> = queue
            .items
            .iter()
            .filter_map(|item| Some((item.ad()?.airs_at - at(12, 0).to_utc()).num_seconds()))
            .collect();
        assert_eq!(seconds, [0, 30, 35, 65, 95, 100]);

        // The closing jingle still follows when the spots have left the queue.
        for expected in ["a(<12>)b", "a<12>)b", "a12>)b", "a2>)b", "a>)b", "a)b"] {
            advance(&mut queue);
            queue.glue();
            queue.take_passed_blocks(at(12, 1));
            assert!(queue.take_late_breaks(at(12, 1)).is_empty());
            assert_eq!(layout(&queue), expected);
        }
    }

    #[test]
    fn speech_that_was_not_ready_is_not_heard_later_in_the_break() {
        let mut queue = queue("ab");
        insert_spoken(&mut queue, 0, at(12, 0));
        advance(&mut queue);
        // Playback passes over the speech, and the first spot is on air.
        queue.consumed.insert(queue.items[1].id);
        queue.current = Some(queue.items[3].id);
        assert_eq!(settle(&mut queue), 0);
        assert_eq!(layout(&queue), "a(<12>)b");
        assert_eq!(queue.take_passed_blocks(at(12, 1)).len(), 2);
        assert_eq!(layout(&queue), "a12>)b");
    }

    #[test]
    fn a_break_with_speech_moves_with_its_song() {
        let mut queue = queue("abcd");
        insert_spoken(&mut queue, 1, at(12, 0));
        assert_eq!(layout(&queue), "ab(<12>)cd");
        let b = queue.items.remove(1);
        queue.items.insert(8, b);
        assert_eq!(settle(&mut queue), 0);
        assert_eq!(layout(&queue), "acb(<12>)d");
    }

    #[test]
    fn speech_leaves_with_the_spots() {
        let mut queue = queue("ab");
        let rows = vec![speech_row(), jingle_row(CAMPAIGN), speech_row()];
        queue.insert_break(Uuid::new_v4(), rows, Some(0), at(12, 0).to_utc());
        settle(&mut queue);
        assert_eq!(layout(&queue), "a<1>b");
        // The spot is expected five seconds after the opening. The closing is
        // not late yet.
        let removed = queue.take_late_breaks(at(12, 15) + TimeDelta::seconds(6));
        assert_eq!(removed.len(), 3);
        assert_eq!(layout(&queue), "ab");
    }
}
